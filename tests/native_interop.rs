use std::ffi::{CStr, CString, c_void};

use jni_sys::{JNINativeMethod, jclass, jfloat, jint, jobject, jstring, jvalue};
use usagi::{Error, RawJNIEnv, RawJavaVM, Value, Vm};

// simulates a native library using raw JNI and RegisterNatives
unsafe extern "C" fn fake_native_init(
    env: *mut RawJNIEnv,
    _cls: jclass,
    activity: jobject,
    app_name: jstring,
) -> jstring {
    unsafe {
        let v1_1 = (**env).v1_1;

        let build_name = CString::new("android/os/Build").unwrap();
        let sdk_name = CString::new("SDK_INT").unwrap();
        let int_sig = CString::new("I").unwrap();
        let build_cls = (v1_1.FindClass)(env, build_name.as_ptr());
        let sdk_fid = (v1_1.GetStaticFieldID)(env, build_cls, sdk_name.as_ptr(), int_sig.as_ptr());
        let sdk_int: jint = (v1_1.GetStaticIntField)(env, build_cls, sdk_fid);

        let ctx_name = CString::new("android/content/Context").unwrap();
        let pkg_name = CString::new("getPackageName").unwrap();
        let pkg_sig = CString::new("()Ljava/lang/String;").unwrap();
        let ctx_cls = (v1_1.FindClass)(env, ctx_name.as_ptr());
        let pkg_mid = (v1_1.GetMethodID)(env, ctx_cls, pkg_name.as_ptr(), pkg_sig.as_ptr());
        let pkg_jstr = (v1_1.CallObjectMethodA)(env, activity, pkg_mid, std::ptr::null());

        let disp_name = CString::new("com/roblox/DisplayInfo").unwrap();
        let init_name = CString::new("<init>").unwrap();
        let init_sig = CString::new("(F)V").unwrap();
        let disp_cls = (v1_1.FindClass)(env, disp_name.as_ptr());
        let disp_ctor = (v1_1.GetMethodID)(env, disp_cls, init_name.as_ptr(), init_sig.as_ptr());
        let ctor_arg = [jvalue { f: 2.0 }];
        let disp_obj = (v1_1.NewObjectA)(env, disp_cls, disp_ctor, ctor_arg.as_ptr());

        let dens_name = CString::new("density").unwrap();
        let float_sig = CString::new("F").unwrap();
        let dens_fid = (v1_1.GetFieldID)(env, disp_cls, dens_name.as_ptr(), float_sig.as_ptr());
        let density: jfloat = (v1_1.GetFloatField)(env, disp_obj, dens_fid);

        let app_chars = (v1_1.GetStringUTFChars)(env, app_name, std::ptr::null_mut());
        let pkg_chars = (v1_1.GetStringUTFChars)(env, pkg_jstr, std::ptr::null_mut());
        let app_str = CStr::from_ptr(app_chars).to_string_lossy().into_owned();
        let pkg_str = CStr::from_ptr(pkg_chars).to_string_lossy().into_owned();
        (v1_1.ReleaseStringUTFChars)(env, app_name, app_chars);
        (v1_1.ReleaseStringUTFChars)(env, pkg_jstr, pkg_chars);

        let reply =
            CString::new(format!("{app_str}@{pkg_str}:sdk={sdk_int}:dpi={density}")).unwrap();
        let out = (v1_1.NewStringUTF)(env, reply.as_ptr());

        (v1_1.DeleteLocalRef)(env, disp_obj);
        (v1_1.DeleteLocalRef)(env, disp_cls);
        (v1_1.DeleteLocalRef)(env, pkg_jstr);
        (v1_1.DeleteLocalRef)(env, ctx_cls);
        (v1_1.DeleteLocalRef)(env, build_cls);

        out
    }
}

unsafe extern "C" fn fake_native_v2(_env: *mut RawJNIEnv, _cls: jclass) -> jint {
    200
}

unsafe extern "C" fn fake_native_v1(_env: *mut RawJNIEnv, _cls: jclass) -> jint {
    100
}

unsafe fn fake_jni_on_load(vm: *mut RawJavaVM) -> jint {
    unsafe {
        let mut raw_env: *mut RawJNIEnv = std::ptr::null_mut();
        let get_env = (**vm).v1_2.GetEnv;
        assert_eq!(
            get_env(vm, (&raw mut raw_env).cast(), jni_sys::JNI_VERSION_1_6),
            0
        );

        let v1_1 = (**raw_env).v1_1;
        let cls_name = CString::new("com/roblox/client/RobloxNative").unwrap();
        let cls = (v1_1.FindClass)(raw_env, cls_name.as_ptr());

        let init_name = CString::new("nativeInit").unwrap();
        let init_sig =
            CString::new("(Landroid/app/Activity;Ljava/lang/String;)Ljava/lang/String;").unwrap();
        let ver_name = CString::new("nativeVersion").unwrap();
        let ver_sig = CString::new("()I").unwrap();

        let methods = [
            JNINativeMethod {
                name: init_name.as_ptr().cast_mut(),
                signature: init_sig.as_ptr().cast_mut(),
                fnPtr: fake_native_init as *mut c_void,
            },
            JNINativeMethod {
                name: ver_name.as_ptr().cast_mut(),
                signature: ver_sig.as_ptr().cast_mut(),
                fnPtr: fake_native_v1 as *mut c_void,
            },
        ];
        assert_eq!(
            (v1_1.RegisterNatives)(raw_env, cls, methods.as_ptr(), methods.len() as jint),
            0
        );

        // re-registering nativeVersion replaces the earlier function pointer
        let override_method = JNINativeMethod {
            name: ver_name.as_ptr().cast_mut(),
            signature: ver_sig.as_ptr().cast_mut(),
            fnPtr: fake_native_v2 as *mut c_void,
        };
        assert_eq!((v1_1.RegisterNatives)(raw_env, cls, &override_method, 1), 0);

        (v1_1.DeleteLocalRef)(raw_env, cls);
        jni_sys::JNI_VERSION_1_6
    }
}

#[test]
fn end_to_end_simulated_so_jni_onload_register_natives_and_callbacks() {
    struct DisplayState {
        density: f32,
    }

    let vm = Vm::new().unwrap();
    let env = vm.env().unwrap();

    let build = env.define_class("android/os/Build").unwrap();
    build
        .register_static_field_getter("SDK_INT", "I", |_| Ok(Value::Int(33)))
        .unwrap();

    let context = env.define_class("android/content/Context").unwrap();
    context
        .register_method("getPackageName", "()Ljava/lang/String;", |env, _, _| {
            Ok(Value::String(env.new_string("com.roblox.client")?))
        })
        .unwrap();

    let activity_cls = env.define_class("android/app/Activity").unwrap();
    activity_cls.set_superclass(&context).unwrap();

    let display_cls = env.define_class("com/roblox/DisplayInfo").unwrap();
    let display_global = display_cls.to_global();
    display_cls
        .register_constructor("(F)V", move |env, args| match args {
            [Value::Float(d)] => {
                let cls = display_global.as_class(env)?;
                env.new_object_with_data(&cls, DisplayState { density: *d })
            }
            _ => Err(Error::new("ctor", "expected float")),
        })
        .unwrap();
    display_cls
        .register_field_getter("density", "F", |_, this| {
            let st = this.downcast_ref::<DisplayState>().unwrap();
            Ok(Value::Float(st.density))
        })
        .unwrap();

    let ver = unsafe { fake_jni_on_load(vm.get_java_vm().unwrap().as_ptr()) };
    assert_eq!(ver, jni_sys::JNI_VERSION_1_6);

    let roblox_cls = env.find_class("com/roblox/client/RobloxNative").unwrap();
    let init_ptr = roblox_cls
        .native_method_ptr(
            "nativeInit",
            "(Landroid/app/Activity;Ljava/lang/String;)Ljava/lang/String;",
        )
        .unwrap();
    let init_fn: unsafe extern "C" fn(*mut RawJNIEnv, jclass, jobject, jstring) -> jstring =
        unsafe { std::mem::transmute(init_ptr.as_ptr()) };

    let activity = env.alloc_object(&activity_cls).unwrap();
    let app_name = env.new_string("RobloxLinux").unwrap();
    let local_app = env.to_local_ref(app_name.as_object()).unwrap();

    let raw_ret = unsafe {
        init_fn(
            env.raw_jni_env().as_ptr(),
            roblox_cls.as_raw(),
            activity.as_raw(),
            local_app,
        )
    };
    let ret_str = unsafe { env.from_raw_object(raw_ret) }
        .unwrap()
        .unwrap()
        .into_string()
        .unwrap();
    assert_eq!(
        ret_str.to_string_lossy().unwrap(),
        "RobloxLinux@com.roblox.client:sdk=33:dpi=2"
    );

    unsafe {
        let raw_env = env.raw_jni_env().as_ptr();
        let v1_1 = (**raw_env).v1_1;
        (v1_1.DeleteLocalRef)(raw_env, raw_ret);
        (v1_1.DeleteLocalRef)(raw_env, local_app);
    }

    let ver_ptr = roblox_cls
        .native_method_ptr("nativeVersion", "()I")
        .unwrap();
    let ver_fn: unsafe extern "C" fn(*mut RawJNIEnv, jclass) -> jint =
        unsafe { std::mem::transmute(ver_ptr.as_ptr()) };
    let v = unsafe { ver_fn(env.raw_jni_env().as_ptr(), roblox_cls.as_raw()) };
    assert_eq!(v, 200);

    let sub_roblox = env
        .define_class("com/roblox/client/SubRobloxNative")
        .unwrap();
    sub_roblox.set_superclass(&roblox_cls).unwrap();
    assert_eq!(
        sub_roblox
            .native_method_ptr("nativeVersion", "()I")
            .unwrap(),
        ver_ptr
    );

    unsafe {
        let raw_env = env.raw_jni_env().as_ptr();
        let v1_1 = (**raw_env).v1_1;
        assert_eq!((v1_1.UnregisterNatives)(raw_env, roblox_cls.as_raw()), 0);
    }
    assert!(
        roblox_cls
            .native_method_ptr("nativeVersion", "()I")
            .is_err()
    );

    assert!(
        unsafe { env.from_raw_object(std::ptr::null_mut()) }
            .unwrap()
            .is_none()
    );
}
