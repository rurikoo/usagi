use std::{
    ffi::CString,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
};

use jni_sys::jvalue;
use usagi::{Error, GlobalRef, Type, Value, Vm, check_args};

#[test]
fn object_allocation_constructors_and_rust_data_lifecycle() {
    let drops = Arc::new(AtomicUsize::new(0));
    struct State {
        id: i32,
        held_ref: GlobalRef,
        drops: Arc<AtomicUsize>,
    }
    impl Drop for State {
        fn drop(&mut self) {
            let _ = &self.held_ref;
            self.drops.fetch_add(1, Ordering::SeqCst);
        }
    }

    let vm = Arc::new(Vm::new().unwrap());
    let env = vm.env().unwrap();
    let cls = env.define_class("usagi/Widget").unwrap();
    let cls_global = cls.to_global();
    let drops_ctor = Arc::clone(&drops);

    cls.register_constructor("(ILjava/lang/String;)V", move |env, args| match args {
        [Value::Int(id), Value::String(label)] => {
            let widget_cls = cls_global.as_class(env)?;
            env.new_object_with_data(
                &widget_cls,
                State {
                    id: *id,
                    held_ref: label.to_global(),
                    drops: Arc::clone(&drops_ctor),
                },
            )
        }
        _ => Err(Error::new("ctor", "unexpected args")),
    })
    .unwrap();

    let label = env.new_string("button").unwrap();
    let widget = env
        .new_object(
            &cls,
            "(ILjava/lang/String;)V",
            &[Value::Int(42), Value::String(label)],
        )
        .unwrap();
    assert!(widget.is_instance_of(&cls).unwrap());
    {
        let st = widget.downcast_ref::<State>().unwrap();
        assert_eq!(st.id, 42);
        assert_eq!(
            st.held_ref
                .as_string(&env)
                .unwrap()
                .to_string_lossy()
                .unwrap(),
            "button"
        );
    }

    // dropping a DataObject that owns a GlobalRef must not deadlock on VM::mtx
    let global_widget = widget.into_global();
    std::thread::spawn(move || drop(global_widget))
        .join()
        .unwrap();
    assert_eq!(drops.load(Ordering::SeqCst), 1);

    // test constructor invocation and AllocObject through raw JNI
    let raw_env = env.raw_jni_env().as_ptr();
    let cls_c = CString::new("usagi/Widget").unwrap();
    let init_c = CString::new("<init>").unwrap();
    let sig_c = CString::new("(ILjava/lang/String;)V").unwrap();
    let s2 = env.new_string("from_jni").unwrap();

    unsafe {
        let v1_1 = (**raw_env).v1_1;
        let jcls = (v1_1.FindClass)(raw_env, cls_c.as_ptr());
        let ctor_id = (v1_1.GetMethodID)(raw_env, jcls, init_c.as_ptr(), sig_c.as_ptr());
        assert!(!ctor_id.is_null());

        let args = [jvalue { i: 99 }, jvalue { l: s2.as_raw() }];
        let raw_obj = (v1_1.NewObjectA)(raw_env, jcls, ctor_id, args.as_ptr());
        assert!(!raw_obj.is_null());

        let wrapped = env.from_raw_object(raw_obj).unwrap().unwrap();
        assert_eq!(wrapped.downcast_ref::<State>().unwrap().id, 99);
        (v1_1.DeleteLocalRef)(raw_env, raw_obj);

        // raw DeleteGlobalRef on a DataObject holding a GlobalRef must not deadlock
        let gref = (v1_1.NewGlobalRef)(raw_env, wrapped.as_raw());
        drop(wrapped);
        (v1_1.DeleteGlobalRef)(raw_env, gref);

        // libjnivm's default AllocObject returns null; usagi hooks it to allocate an instance
        let raw_alloc = (v1_1.AllocObject)(raw_env, jcls);
        assert!(!raw_alloc.is_null());
        let alloc_wrapped = env.from_raw_object(raw_alloc).unwrap().unwrap();
        assert!(alloc_wrapped.is_instance_of(&cls).unwrap());
        assert!(alloc_wrapped.downcast_ref::<State>().is_none());
        (v1_1.DeleteLocalRef)(raw_env, raw_alloc);
        (v1_1.DeleteLocalRef)(raw_env, jcls);
    }
    assert_eq!(drops.load(Ordering::SeqCst), 2);

    // failed allocations return an error and drop attached Rust data
    let int_arr_cls = env.find_class("[I").unwrap();
    assert!(env.alloc_object(&int_arr_cls).is_err());

    let str_cls = env.find_class("java/lang/String").unwrap();
    let failed_drops = Arc::new(AtomicUsize::new(0));
    struct FailedDrop(Arc<AtomicUsize>);
    impl Drop for FailedDrop {
        fn drop(&mut self) {
            self.0.fetch_add(1, Ordering::SeqCst);
        }
    }
    assert!(
        env.new_object_with_data(&str_cls, FailedDrop(Arc::clone(&failed_drops)))
            .is_err()
    );
    assert_eq!(failed_drops.load(Ordering::SeqCst), 1);

    // a panic inside a DataObject's Drop impl does not abort across FFI
    struct PanicDrop;
    impl Drop for PanicDrop {
        fn drop(&mut self) {
            panic!("data drop panic");
        }
    }
    let doomed = env.new_object_with_data(&cls, PanicDrop).unwrap();
    drop(doomed);
}

#[test]
fn supplementary_unicode_class_name_roundtrips_and_constructs() {
    let vm = Vm::new().unwrap();
    let env = vm.env().unwrap();

    let cls = env.define_class("pkg/\u{10400}").unwrap();
    assert_eq!(cls.name(), "pkg/\u{10400}");

    let cls_global = cls.to_global();
    cls.register_constructor("(I)V", move |env, args| match args {
        [Value::Int(n)] => {
            let c = cls_global.as_class(env)?;
            env.new_object_with_data(&c, *n)
        }
        _ => Err(Error::new("ctor", "expected int")),
    })
    .unwrap();

    let obj = env.new_object(&cls, "(I)V", &[Value::Int(123)]).unwrap();
    assert_eq!(obj.downcast_ref::<i32>(), Some(&123));
}

#[test]
fn detaching_worker_with_local_only_data_object_does_not_deadlock() {
    let drops = Arc::new(AtomicUsize::new(0));
    struct LocalHolder {
        held: GlobalRef,
        drops: Arc<AtomicUsize>,
    }
    impl Drop for LocalHolder {
        fn drop(&mut self) {
            let _ = &self.held;
            self.drops.fetch_add(1, Ordering::SeqCst);
        }
    }

    let vm = Arc::new(Vm::new().unwrap());
    let env = vm.env().unwrap();
    let cls = env.define_class("usagi/LocalOnly").unwrap();
    let cls_global = cls.to_global();
    let held_str1 = env.new_string("held1").unwrap().into_global();
    let held_str2 = env.new_string("held2").unwrap().into_global();

    let vm_worker = Arc::clone(&vm);
    let drops_worker = Arc::clone(&drops);
    std::thread::spawn(move || {
        for (expected_after, held_str) in [(1, held_str1), (2, held_str2)] {
            let guard = vm_worker.attach_current_thread().unwrap();
            let worker_cls = cls_global.as_class(&guard).unwrap();
            let obj = guard
                .new_object_with_data(
                    &worker_cls,
                    LocalHolder {
                        held: held_str,
                        drops: Arc::clone(&drops_worker),
                    },
                )
                .unwrap();
            let _local = guard.to_local_ref(&obj).unwrap();
            drop(obj);
            assert_eq!(drops_worker.load(Ordering::SeqCst), expected_after - 1);
            drop(guard);
            assert_eq!(drops_worker.load(Ordering::SeqCst), expected_after);
        }
    })
    .join()
    .unwrap();

    assert_eq!(drops.load(Ordering::SeqCst), 2);
}

#[test]
fn type_checks_do_not_pollute_class_dump() {
    let vm = Vm::new().unwrap();
    let env = vm.env().unwrap();

    let cls = env.define_class("usagi/DumpCheck").unwrap();
    let instance = env.alloc_object(&cls).unwrap();
    let s = env.new_string("hello").unwrap();
    let str_cls = env.find_class("java/lang/String").unwrap();
    let arr = env.new_object_array(1, &str_cls, None).unwrap();

    assert!(
        check_args(
            &[Value::Object(instance)],
            &[Type::Object("usagi/NeverCreatedObj".to_owned())],
        )
        .is_err()
    );
    assert!(
        check_args(
            &[Value::String(s.clone())],
            &[Type::Object("usagi/NeverCreatedStr".to_owned())],
        )
        .is_err()
    );
    assert!(
        check_args(
            &[Value::Array(arr.clone())],
            &[Type::Array(Box::new(Type::Object(
                "usagi/NeverCreatedElem".to_owned(),
            )))],
        )
        .is_err()
    );
    arr.set_object_element(0, Some(s.as_object())).unwrap();

    let dump_path =
        std::env::temp_dir().join(format!("usagi_dump_check_{}.cpp", std::process::id()));
    let dump_str = dump_path.to_str().unwrap();
    vm.generate_class_dump(dump_str).unwrap();
    let dump = std::fs::read_to_string(&dump_path).unwrap();
    let _ = std::fs::remove_file(&dump_path);

    assert!(dump.contains("DumpCheck"));
    assert!(!dump.contains("NeverCreatedObj"));
    assert!(!dump.contains("NeverCreatedStr"));
    assert!(!dump.contains("NeverCreatedElem"));
}

#[test]
fn object_instance_and_identity_helpers_cover_edges() {
    let vm1 = Vm::new().unwrap();
    let env1 = vm1.env().unwrap();
    let cls_a = env1.define_class("usagi/HelperA").unwrap();
    let cls_b = env1.define_class("usagi/HelperB").unwrap();
    let a1 = env1.alloc_object(&cls_a).unwrap();
    let a2 = env1.alloc_object(&cls_a).unwrap();

    assert!(a1.is_instance_of(&cls_a).unwrap());
    assert!(!a1.is_instance_of(&cls_b).unwrap());

    let local = env1.to_local_ref(&a1).unwrap();
    let wrapped = unsafe { env1.from_raw_object(local) }.unwrap().unwrap();
    unsafe {
        let raw_env = env1.raw_jni_env().as_ptr();
        ((**raw_env).v1_1.DeleteLocalRef)(raw_env, local);
    }
    assert!(a1.is_same_object(&wrapped).unwrap());
    assert!(!a1.is_same_object(&a2).unwrap());

    let vm2 = Vm::new().unwrap();
    let env2 = vm2.env().unwrap();
    let other_cls = env2.define_class("usagi/HelperA").unwrap();
    let other_obj = env2.alloc_object(&other_cls).unwrap();
    assert!(a1.is_instance_of(&other_cls).is_err());
    assert!(!a1.is_same_object(&other_obj).unwrap());
}
