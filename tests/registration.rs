use std::{
    ffi::CString,
    sync::{
        Arc,
        atomic::{AtomicI32, AtomicUsize, Ordering},
    },
};

use jni_sys::jvalue;
use usagi::{Error, Output, Value, Vm};

#[test]
fn registers_and_calls_a_static_method() {
    let vm = Vm::new().expect("VM creation should succeed");
    let env = vm.env().expect("JNI env");
    let class = env.define_class("usagi/Test").expect("class definition");

    class
        .register_static_method("add", "(II)I", |_env, args| match args {
            [Value::Int(a), Value::Int(b)] => Ok(Value::Int(a + b)),
            _ => Err(Error::new("callback", "unexpected arguments")),
        })
        .expect("add(II)I should register");

    let add = class
        .static_method("add", "(II)I")
        .expect("add(II)I should be found");

    match add
        .call(None, &[Value::Int(3), Value::Int(4)])
        .expect("call")
    {
        Output::Int(sum) => assert_eq!(sum, 7),
        _ => panic!("add should return an int"),
    }
}

#[test]
fn registers_and_calls_void_static_method_with_side_effects() {
    let vm = Vm::new().expect("VM creation should succeed");
    let env = vm.env().expect("JNI env");
    let class = env.define_class("usagi/SideEffect").expect("class");

    let counter = Arc::new(AtomicI32::new(0));
    let counter_cb = Arc::clone(&counter);

    class
        .register_static_method("inc", "(I)V", move |_env, args| match args {
            [Value::Int(delta)] => {
                counter_cb.fetch_add(*delta, Ordering::SeqCst);
                Ok(Value::Void)
            }
            _ => Err(Error::new("callback", "unexpected arguments")),
        })
        .expect("inc(I)V should register");

    let inc = class.static_method("inc", "(I)V").expect("lookup");
    assert!(matches!(
        inc.call(None, &[Value::Int(5)]).expect("call"),
        Output::Void
    ));
    assert_eq!(counter.load(Ordering::SeqCst), 5);
}

#[test]
fn converts_every_primitive_argument() {
    let vm = Vm::new().expect("VM creation should succeed");
    let env = vm.env().expect("JNI env");
    let class = env.define_class("usagi/Mixed").expect("class definition");

    class
        .register_static_method("mix", "(ZBCSIJFD)D", |_env, args| match args {
            [
                Value::Boolean(z),
                Value::Byte(b),
                Value::Char(c),
                Value::Short(s),
                Value::Int(i),
                Value::Long(j),
                Value::Float(f),
                Value::Double(d),
            ] => {
                assert!(*z);
                assert_eq!(*b, -1);
                assert_eq!(*c, 2);
                assert_eq!(*s, -3);
                assert_eq!(*i, 4);
                assert_eq!(*j, -5);
                assert_eq!(*f, 6.5);
                assert_eq!(*d, -7.5);
                Ok(Value::Double(1.5))
            }
            _ => Err(Error::new("callback", "unexpected arguments")),
        })
        .expect("mix signature should register");

    let mix = class
        .static_method("mix", "(ZBCSIJFD)D")
        .expect("mix should be found");

    let args = [
        Value::Boolean(true),
        Value::Byte(-1),
        Value::Char(2),
        Value::Short(-3),
        Value::Int(4),
        Value::Long(-5),
        Value::Float(6.5),
        Value::Double(-7.5),
    ];

    match mix.call(None, &args).expect("call") {
        Output::Double(value) => assert_eq!(value, 1.5),
        _ => panic!("mix should return a double"),
    }
}

#[test]
fn callback_error_message_reaches_the_caller() {
    let vm = Vm::new().expect("VM creation should succeed");
    let env = vm.env().expect("JNI env");
    let class = env.define_class("usagi/Test").expect("class definition");

    class
        .register_static_method("fail", "()I", |_, _| {
            Err(Error::new("callback", "callback says no"))
        })
        .expect("fail()I should register");

    let fail = class
        .static_method("fail", "()I")
        .expect("fail()I should be found");

    let error = fail.call(None, &[]).map(|_| ()).unwrap_err();

    assert_eq!(error.operation(), "java exception");
    assert!(
        error.message().contains("callback says no"),
        "{}",
        error.message()
    );
}

#[test]
fn raw_jni_caller_gets_pending_exception_without_cpp_unwind() {
    let vm = Vm::new().unwrap();
    let env = vm.env().unwrap();
    let class = env.define_class("usagi/RawJni").unwrap();

    class
        .register_static_method("boom", "()I", |_, _| {
            Err(Error::new("callback", "boom from rust"))
        })
        .unwrap();

    class
        .register_static_method("isTrue", "(Z)Z", |_env, args| match args {
            [Value::Boolean(v)] => Ok(Value::Boolean(*v)),
            _ => Err(Error::new("callback", "unexpected arguments")),
        })
        .unwrap();

    let raw_env = env.raw_jni_env().as_ptr();
    let cls_name = CString::new("usagi/RawJni").unwrap();
    let boom_name = CString::new("boom").unwrap();
    let boom_sig = CString::new("()I").unwrap();
    let bool_name = CString::new("isTrue").unwrap();
    let bool_sig = CString::new("(Z)Z").unwrap();

    unsafe {
        let v1_1 = (**raw_env).v1_1;
        let v1_2 = (**raw_env).v1_2;

        let cls = (v1_1.FindClass)(raw_env, cls_name.as_ptr());
        assert!(!cls.is_null());

        let boom_mid =
            (v1_1.GetStaticMethodID)(raw_env, cls, boom_name.as_ptr(), boom_sig.as_ptr());
        assert!(!boom_mid.is_null());

        // must return normally with a pending JNI exception
        let _ = (v1_1.CallStaticIntMethodA)(raw_env, cls, boom_mid, std::ptr::null());
        assert!((v1_2.ExceptionCheck)(raw_env));
        (v1_1.ExceptionClear)(raw_env);
        assert!(!(v1_2.ExceptionCheck)(raw_env));

        let bool_mid =
            (v1_1.GetStaticMethodID)(raw_env, cls, bool_name.as_ptr(), bool_sig.as_ptr());
        assert!(!bool_mid.is_null());
        let non_canonical = [jvalue { b: 42 }];
        let result =
            (v1_1.CallStaticBooleanMethodA)(raw_env, cls, bool_mid, non_canonical.as_ptr());
        assert!(result);

        (v1_1.DeleteLocalRef)(raw_env, cls);
    }
}

#[test]
fn panicking_drop_in_replaced_callback_does_not_abort() {
    struct Bomb;
    impl Drop for Bomb {
        fn drop(&mut self) {
            panic!("drop panic inside callback holder");
        }
    }

    let vm = Vm::new().unwrap();
    let env = vm.env().unwrap();
    let class = env.define_class("usagi/DropTest").unwrap();

    let bomb = Bomb;
    class
        .register_static_method("f", "()I", move |_, _| {
            let _ = &bomb;
            Ok(Value::Int(1))
        })
        .unwrap();

    class
        .register_static_method("f", "()I", |_, _| Ok(Value::Int(2)))
        .unwrap();

    let f = class.static_method("f", "()I").unwrap();
    assert!(matches!(f.call(None, &[]).unwrap(), Output::Int(2)));
}

#[test]
fn multi_threaded_calls_via_attach_guard() {
    let vm = Arc::new(Vm::new().unwrap());
    {
        let env = vm.env().unwrap();
        let class = env.define_class("usagi/Threaded").unwrap();
        class
            .register_static_method("mul", "(II)I", |_env, args| match args {
                [Value::Int(a), Value::Int(b)] => Ok(Value::Int(a * b)),
                _ => Err(Error::new("callback", "unexpected arguments")),
            })
            .unwrap();
    }

    let handles: Vec<_> = (1..=4)
        .map(|i| {
            let vm = Arc::clone(&vm);
            std::thread::spawn(move || {
                let guard = vm.attach_current_thread().unwrap();
                let class = guard.find_class("usagi/Threaded").unwrap();
                let mul = class.static_method("mul", "(II)I").unwrap();
                match mul.call(None, &[Value::Int(i), Value::Int(10)]).unwrap() {
                    Output::Int(v) => assert_eq!(v, i * 10),
                    _ => panic!("expected int"),
                }
            })
        })
        .collect();

    for handle in handles {
        handle.join().unwrap();
    }
}

#[test]
fn reentrant_replacement_and_error_isolation_work() {
    let vm = Vm::new().unwrap();
    let env = vm.env().unwrap();
    let class = env.define_class("usagi/ReentrantReplace").unwrap();
    let class_global = class.to_global();

    class
        .register_static_method("selfReplace", "()I", move |env, _| {
            let cls = class_global.as_class(env)?;
            cls.register_static_method("selfReplace", "()I", |_, _| Ok(Value::Int(99)))?;
            Ok(Value::Int(42))
        })
        .unwrap();

    let m = class.static_method("selfReplace", "()I").unwrap();
    assert!(matches!(m.call(None, &[]).unwrap(), Output::Int(42)));
    assert!(matches!(m.call(None, &[]).unwrap(), Output::Int(99)));
}

#[test]
fn replaced_callback_capturing_global_ref_allows_vm_drop() {
    let drops = Arc::new(AtomicUsize::new(0));
    struct DropSpy(Arc<AtomicUsize>);
    impl Drop for DropSpy {
        fn drop(&mut self) {
            self.0.fetch_add(1, Ordering::SeqCst);
        }
    }

    {
        let vm = Vm::new().unwrap();
        let env = vm.env().unwrap();
        let class = env.define_class("usagi/RetireDrop").unwrap();
        let global = class.to_global();
        let spy = DropSpy(Arc::clone(&drops));

        class
            .register_static_method("f", "()I", move |_, _| {
                let _ = (&global, &spy);
                Ok(Value::Int(1))
            })
            .unwrap();
        class
            .register_static_method("f", "()I", |_, _| Ok(Value::Int(2)))
            .unwrap();
        assert_eq!(drops.load(Ordering::SeqCst), 1);
    }

    assert_eq!(drops.load(Ordering::SeqCst), 1);
}

#[test]
fn unreplaced_callback_capturing_global_ref_drops_on_vm_drop() {
    let drops = Arc::new(AtomicUsize::new(0));
    struct DropSpy(Arc<AtomicUsize>);
    impl Drop for DropSpy {
        fn drop(&mut self) {
            self.0.fetch_add(1, Ordering::SeqCst);
        }
    }

    let external_global = {
        let vm = Vm::new().unwrap();
        let env = vm.env().unwrap();
        let class = env.define_class("usagi/UnreplacedCapture").unwrap();
        let captured = class.to_global();
        let ext = env.new_string("external").unwrap().into_global();
        let spy = DropSpy(Arc::clone(&drops));

        class
            .register_static_method("f", "()I", move |_, _| {
                let _ = (&captured, &spy);
                Ok(Value::Int(7))
            })
            .unwrap();

        let f = class.static_method("f", "()I").unwrap();
        assert!(matches!(f.call(None, &[]).unwrap(), Output::Int(7)));
        assert_eq!(drops.load(Ordering::SeqCst), 0);
        ext
    };

    assert_eq!(drops.load(Ordering::SeqCst), 1);
    drop(external_global);
}

#[test]
fn panicking_payload_drop_does_not_abort_in_trampoline_or_drop_holder() {
    struct EvilPayload;
    impl Drop for EvilPayload {
        fn drop(&mut self) {
            panic!("payload drop panic");
        }
    }

    let vm = Vm::new().unwrap();
    let env = vm.env().unwrap();
    let class = env.define_class("usagi/DoublePanic").unwrap();

    class
        .register_static_method("explode", "()I", |_, _| -> Result<Value<'_>, Error> {
            std::panic::panic_any(EvilPayload);
        })
        .unwrap();

    let explode = class.static_method("explode", "()I").unwrap();
    assert!(explode.call(None, &[]).is_err());

    struct Bomb;
    impl Drop for Bomb {
        fn drop(&mut self) {
            std::panic::panic_any(EvilPayload);
        }
    }
    let bomb = Bomb;
    class
        .register_static_method("replace", "()I", move |_, _| {
            let _ = &bomb;
            Ok(Value::Int(1))
        })
        .unwrap();
    class
        .register_static_method("replace", "()I", |_, _| Ok(Value::Int(2)))
        .unwrap();
    let replace = class.static_method("replace", "()I").unwrap();
    assert!(matches!(replace.call(None, &[]).unwrap(), Output::Int(2)));
}

#[test]
fn concurrent_vm_drop_while_callback_dispatches_nested_method_does_not_crash() {
    use std::sync::Barrier;

    for _ in 0..8 {
        let vm = Vm::new().unwrap();
        let worker_ready = Arc::new(Barrier::new(2));
        let main_dropped = Arc::new(Barrier::new(2));
        let result = {
            let env = vm.env().unwrap();
            let class = env.define_class("usagi/ConcurrentShutdown").unwrap();
            class
                .register_static_method("ping", "()I", |_, _| Ok(Value::Int(7)))
                .unwrap();

            let class_for_cb = class.to_global();
            let ready_cb = Arc::clone(&worker_ready);
            let dropped_cb = Arc::clone(&main_dropped);
            class
                .register_static_method("outer", "()I", move |env, _| {
                    ready_cb.wait();
                    dropped_cb.wait();
                    let cls = class_for_cb.as_class(env)?;
                    let ping = cls.static_method("ping", "()I")?;
                    match ping.call(None, &[])? {
                        Output::Int(v) => Ok(Value::Int(v)),
                        _ => Err(Error::new("test", "unexpected output")),
                    }
                })
                .unwrap();

            // Keep a GlobalRef alive on the worker thread so VmInner stays alive across Vm::drop.
            let worker_class = class.to_global();
            let raw_vm = vm.get_java_vm().unwrap().as_ptr() as usize;
            std::thread::spawn(move || {
                let java_vm = raw_vm as *mut usagi::RawJavaVM;
                let mut raw_env: *mut usagi::RawJNIEnv = std::ptr::null_mut();
                let threw = unsafe {
                    let attach = (**java_vm).v1_1.AttachCurrentThread;
                    assert_eq!(
                        attach(java_vm, (&raw mut raw_env).cast(), std::ptr::null_mut()),
                        0
                    );
                    let v1_1 = (**raw_env).v1_1;
                    let v1_2 = (**raw_env).v1_2;
                    let cls_name = CString::new("usagi/ConcurrentShutdown").unwrap();
                    let outer_name = CString::new("outer").unwrap();
                    let outer_sig = CString::new("()I").unwrap();
                    let cls = (v1_1.FindClass)(raw_env, cls_name.as_ptr());
                    let mid = (v1_1.GetStaticMethodID)(
                        raw_env,
                        cls,
                        outer_name.as_ptr(),
                        outer_sig.as_ptr(),
                    );
                    let _ = (v1_1.CallStaticIntMethodA)(raw_env, cls, mid, std::ptr::null());
                    let threw = (v1_2.ExceptionCheck)(raw_env);
                    if threw {
                        (v1_1.ExceptionClear)(raw_env);
                    }
                    (v1_1.DeleteLocalRef)(raw_env, cls);
                    let detach = (**java_vm).v1_1.DetachCurrentThread;
                    assert_eq!(detach(java_vm), 0);
                    threw
                };
                drop(worker_class);
                threw
            })
        };

        worker_ready.wait();
        drop(vm);
        main_dropped.wait();
        assert!(result.join().unwrap());
    }
}

#[test]
fn raw_jni_throw_new_preserves_class_and_message() {
    let vm = Vm::new().unwrap();
    let env = vm.env().unwrap();
    let class = env.define_class("usagi/ThrowMessage").unwrap();

    class
        .register_static_method("throwMsg", "()I", |env, _| {
            let raw_env = env.raw_jni_env().as_ptr();
            let ex_name = CString::new("java/lang/IllegalStateException").unwrap();
            let ex_msg = CString::new("invalid surface state").unwrap();
            unsafe {
                let v1_1 = (**raw_env).v1_1;
                let ex_cls = (v1_1.FindClass)(raw_env, ex_name.as_ptr());
                assert_eq!((v1_1.ThrowNew)(raw_env, ex_cls, ex_msg.as_ptr()), 0);
                (v1_1.DeleteLocalRef)(raw_env, ex_cls);
            }
            Ok(Value::Int(0))
        })
        .unwrap();

    class
        .register_static_method("throwNullMsg", "()I", |env, _| {
            let raw_env = env.raw_jni_env().as_ptr();
            let ex_name = CString::new("java/lang/IllegalStateException").unwrap();
            unsafe {
                let v1_1 = (**raw_env).v1_1;
                let ex_cls = (v1_1.FindClass)(raw_env, ex_name.as_ptr());
                assert_eq!((v1_1.ThrowNew)(raw_env, ex_cls, std::ptr::null()), 0);
                (v1_1.DeleteLocalRef)(raw_env, ex_cls);
            }
            Ok(Value::Int(0))
        })
        .unwrap();

    class
        .register_static_field_getter("brokenField", "I", |env| {
            let raw_env = env.raw_jni_env().as_ptr();
            let ex_name = CString::new("java/lang/IllegalArgumentException").unwrap();
            let ex_msg = CString::new("bad field value").unwrap();
            unsafe {
                let v1_1 = (**raw_env).v1_1;
                let ex_cls = (v1_1.FindClass)(raw_env, ex_name.as_ptr());
                assert_eq!((v1_1.ThrowNew)(raw_env, ex_cls, ex_msg.as_ptr()), 0);
                (v1_1.DeleteLocalRef)(raw_env, ex_cls);
            }
            Ok(Value::Int(0))
        })
        .unwrap();

    let m = class.static_method("throwMsg", "()I").unwrap();
    let err = m
        .call(None, &[])
        .err()
        .expect("call should fail")
        .to_string();
    assert!(
        err.contains("java/lang/IllegalStateException") && err.contains("invalid surface state"),
        "unexpected error message: {err}"
    );

    let m_null = class.static_method("throwNullMsg", "()I").unwrap();
    let err_null = m_null
        .call(None, &[])
        .err()
        .expect("call with null message should fail")
        .to_string();
    assert!(
        err_null.contains("java/lang/IllegalStateException"),
        "unexpected null-message error: {err_null}"
    );

    let field = class.static_field("brokenField", "I").unwrap();
    let field_err = field
        .get(None)
        .err()
        .expect("field get should fail")
        .to_string();
    assert!(
        field_err.contains("java/lang/IllegalArgumentException")
            && field_err.contains("bad field value"),
        "unexpected field error message: {field_err}"
    );
}
