use std::{
    ffi::CString,
    sync::{
        Arc,
        atomic::{AtomicI32, AtomicUsize, Ordering},
    },
};

use usagi::{Error, Output, Value, Vm};

#[test]
fn instance_methods_receive_this_and_access_rust_data() {
    struct Counter {
        value: AtomicI32,
    }

    let vm = Vm::new().unwrap();
    let env = vm.env().unwrap();
    let cls = env.define_class("usagi/Counter").unwrap();

    cls.register_method("add", "(I)I", |_env, this, args| {
        let state = this
            .downcast_ref::<Counter>()
            .ok_or_else(|| Error::new("callback", "missing Counter state"))?;
        match args {
            [Value::Int(delta)] => {
                let next = state.value.fetch_add(*delta, Ordering::SeqCst) + *delta;
                Ok(Value::Int(next))
            }
            _ => Err(Error::new("callback", "unexpected args")),
        }
    })
    .unwrap();

    cls.register_method("selfRef", "()Lusagi/Counter;", |_env, this, _| {
        Ok(Value::Object(this.clone()))
    })
    .unwrap();

    let a = env
        .new_object_with_data(
            &cls,
            Counter {
                value: AtomicI32::new(10),
            },
        )
        .unwrap();
    let b = env
        .new_object_with_data(
            &cls,
            Counter {
                value: AtomicI32::new(100),
            },
        )
        .unwrap();

    assert!(a.is_instance_of(&cls).unwrap());
    assert!(a.is_same_object(&a.clone()).unwrap());
    assert!(!a.is_same_object(&b).unwrap());
    assert!(a.downcast_ref::<String>().is_none());

    let add = cls.method("add", "(I)I").unwrap();
    assert!(matches!(
        add.call(Some(&a), &[Value::Int(5)]).unwrap(),
        Output::Int(15)
    ));
    assert!(matches!(
        add.call(Some(&b), &[Value::Int(7)]).unwrap(),
        Output::Int(107)
    ));
    assert!(matches!(
        add.call(Some(&a), &[Value::Int(1)]).unwrap(),
        Output::Int(16)
    ));

    let self_ref = cls.method("selfRef", "()Lusagi/Counter;").unwrap();
    match self_ref.call(Some(&a), &[]).unwrap() {
        Output::Object(Some(returned)) => {
            assert!(returned.is_same_object(&a).unwrap());
            assert_eq!(
                returned
                    .downcast_ref::<Counter>()
                    .unwrap()
                    .value
                    .load(Ordering::SeqCst),
                16
            );
        }
        _ => panic!("expected Counter object"),
    }

    assert!(add.call(None, &[Value::Int(1)]).is_err());
    let wrong = env.new_string("not a counter").unwrap();
    let wrong_err = add
        .call(Some(wrong.as_object()), &[Value::Int(1)])
        .map(|_| ())
        .unwrap_err();
    assert_eq!(wrong_err.operation(), "method call");

    assert!(
        cls.register_method("<init>", "()V", |_, _, _| Ok(Value::Void))
            .is_err()
    );
    assert!(
        cls.register_static_method("<init>", "()V", |_, _| Ok(Value::Void))
            .is_err()
    );

    // instance methods reserve slot 0 for this, leaving 254 parameter slots
    let ok_sig = format!("({})V", "J".repeat(127));
    assert!(
        cls.register_method("okSlots", &ok_sig, |_, _, _| Ok(Value::Void))
            .is_ok()
    );
    let too_many_sig = format!("({}I)V", "J".repeat(127));
    assert!(
        cls.register_method("tooManySlots", &too_many_sig, |_, _, _| Ok(Value::Void))
            .is_err()
    );
}

#[test]
fn instance_method_errors_and_panics_propagate_and_callbacks_drop_on_vm_shutdown() {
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
        let cls = env.define_class("usagi/InstanceErrors").unwrap();
        let captured = cls.to_global();
        let spy = DropSpy(Arc::clone(&drops));

        cls.register_method("fail", "()I", move |_, _, _| {
            let _ = (&captured, &spy);
            Err(Error::new("callback", "instance failure"))
        })
        .unwrap();
        cls.register_method("explode", "()I", |_, _, _| -> Result<Value<'_>, Error> {
            panic!("instance panic")
        })
        .unwrap();

        let obj = env.alloc_object(&cls).unwrap();
        let fail = cls.method("fail", "()I").unwrap();
        let err = fail.call(Some(&obj), &[]).map(|_| ()).unwrap_err();
        assert_eq!(err.operation(), "java exception");
        assert!(err.message().contains("instance failure"));

        let explode = cls.method("explode", "()I").unwrap();
        let err = explode.call(Some(&obj), &[]).map(|_| ()).unwrap_err();
        assert_eq!(err.operation(), "java exception");
        assert!(err.message().contains("instance panic"));

        // a raw JNI call with a null receiver sets a pending exception instead of crashing
        let raw_env = env.raw_jni_env().as_ptr();
        let cls_name = CString::new("usagi/InstanceErrors").unwrap();
        let m_name = CString::new("fail").unwrap();
        let m_sig = CString::new("()I").unwrap();
        unsafe {
            let v1_1 = (**raw_env).v1_1;
            let v1_2 = (**raw_env).v1_2;
            let jcls = (v1_1.FindClass)(raw_env, cls_name.as_ptr());
            let mid = (v1_1.GetMethodID)(raw_env, jcls, m_name.as_ptr(), m_sig.as_ptr());
            let _ = (v1_1.CallIntMethodA)(raw_env, std::ptr::null_mut(), mid, std::ptr::null());
            assert!((v1_2.ExceptionCheck)(raw_env));
            (v1_1.ExceptionClear)(raw_env);
            (v1_1.DeleteLocalRef)(raw_env, jcls);
        }
    }

    assert_eq!(drops.load(Ordering::SeqCst), 1);
}
