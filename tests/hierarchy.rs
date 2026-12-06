use usagi::{Error, Output, Value, Vm};

#[test]
fn class_hierarchy_inheritance_polymorphism_and_cycle_rejection() {
    let vm = Vm::new().unwrap();
    let env = vm.env().unwrap();

    let obj_cls = env.find_class("java/lang/Object").unwrap();
    let runnable = env.define_class("java/lang/Runnable").unwrap();
    let closeable = env.define_class("java/io/Closeable").unwrap();
    let context = env.define_class("android/content/Context").unwrap();
    let ctx_wrapper = env.define_class("android/content/ContextWrapper").unwrap();
    let activity = env.define_class("android/app/Activity").unwrap();

    context.add_interface(&closeable).unwrap();
    ctx_wrapper.set_superclass(&context).unwrap();
    activity.set_superclass(&ctx_wrapper).unwrap();
    activity.add_interface(&runnable).unwrap();

    // java/lang/Object has no superclass, and add_interface defaults superclass to Object
    assert!(obj_cls.superclass().unwrap().is_none());
    assert_eq!(
        context.superclass().unwrap().unwrap().name(),
        "java/lang/Object"
    );
    assert_eq!(
        ctx_wrapper.superclass().unwrap().unwrap().name(),
        "android/content/Context"
    );
    assert_eq!(
        activity.superclass().unwrap().unwrap().name(),
        "android/content/ContextWrapper"
    );

    assert!(context.is_assignable_from(&activity).unwrap());
    assert!(ctx_wrapper.is_assignable_from(&activity).unwrap());
    assert!(runnable.is_assignable_from(&activity).unwrap());
    assert!(closeable.is_assignable_from(&activity).unwrap());
    assert!(obj_cls.is_assignable_from(&activity).unwrap());
    assert!(!activity.is_assignable_from(&context).unwrap());
    assert!(!runnable.is_assignable_from(&context).unwrap());

    // reject inheritance cycles, bases on java/lang/Object, and array classes
    assert!(activity.set_superclass(&activity).is_err());
    assert!(context.set_superclass(&activity).is_err());
    assert!(context.add_interface(&activity).is_err());
    assert!(obj_cls.set_superclass(&context).is_err());
    assert!(obj_cls.add_interface(&runnable).is_err());
    let arr_cls = env.find_class("[I").unwrap();
    assert!(activity.set_superclass(&arr_cls).is_err());
    assert!(arr_cls.set_superclass(&obj_cls).is_err());

    context
        .register_method("getPackageName", "()Ljava/lang/String;", |env, _, _| {
            Ok(Value::String(env.new_string("com.roblox.client")?))
        })
        .unwrap();
    context
        .register_method("describe", "()Ljava/lang/String;", |env, _, _| {
            Ok(Value::String(env.new_string("Context")?))
        })
        .unwrap();
    activity
        .register_method("describe", "()Ljava/lang/String;", |env, _, _| {
            Ok(Value::String(env.new_string("Activity")?))
        })
        .unwrap();

    let helper = env.define_class("usagi/Helper").unwrap();
    helper
        .register_static_method(
            "inspect",
            "(Landroid/content/Context;)Ljava/lang/String;",
            |env, args| match args {
                [Value::Object(ctx)] => {
                    let ctx_cls = env.find_class("android/content/Context")?;
                    let pkg = ctx_cls
                        .method("getPackageName", "()Ljava/lang/String;")?
                        .call(Some(ctx), &[])?;
                    match pkg {
                        Output::String(Some(s)) => Ok(Value::String(s)),
                        _ => Err(Error::new("test", "expected string")),
                    }
                }
                _ => Err(Error::new("test", "expected Context")),
            },
        )
        .unwrap();

    let act_obj = env.alloc_object(&activity).unwrap();
    assert!(act_obj.is_instance_of(&activity).unwrap());
    assert!(act_obj.is_instance_of(&context).unwrap());
    assert!(act_obj.is_instance_of(&runnable).unwrap());
    assert!(act_obj.is_instance_of(&closeable).unwrap());
    assert!(act_obj.is_instance_of(&obj_cls).unwrap());

    let pkg_m = activity
        .method("getPackageName", "()Ljava/lang/String;")
        .unwrap();
    match pkg_m.call(Some(&act_obj), &[]).unwrap() {
        Output::String(Some(s)) => assert_eq!(s.to_string_lossy().unwrap(), "com.roblox.client"),
        _ => panic!("expected String"),
    }

    // calling Context's method handle on an Activity dispatches Activity's override
    let desc_via_ctx = context.method("describe", "()Ljava/lang/String;").unwrap();
    match desc_via_ctx.call(Some(&act_obj), &[]).unwrap() {
        Output::String(Some(s)) => assert_eq!(s.to_string_lossy().unwrap(), "Activity"),
        _ => panic!("expected Activity"),
    }

    let inspect = helper
        .static_method("inspect", "(Landroid/content/Context;)Ljava/lang/String;")
        .unwrap();
    match inspect.call(None, &[Value::Object(act_obj)]).unwrap() {
        Output::String(Some(s)) => assert_eq!(s.to_string_lossy().unwrap(), "com.roblox.client"),
        _ => panic!("expected String"),
    }
}

#[test]
fn default_superclass_three_level_dispatch_builtin_interfaces_and_precedence() {
    let vm = Vm::new().unwrap();
    let env = vm.env().unwrap();

    // fresh ordinary classes report java/lang/Object before any hierarchy mutation
    let plain = env.define_class("pkg/Plain").unwrap();
    assert_eq!(
        plain.superclass().unwrap().unwrap().name(),
        "java/lang/Object"
    );

    // three-level hierarchy: C extends B extends A, with override on B
    let a = env.define_class("pkg/A").unwrap();
    let b = env.define_class("pkg/B").unwrap();
    let c = env.define_class("pkg/C").unwrap();
    b.set_superclass(&a).unwrap();
    c.set_superclass(&b).unwrap();

    a.register_method("m", "()I", |_, _, _| Ok(Value::Int(1)))
        .unwrap();
    b.register_method("m", "()I", |_, _, _| Ok(Value::Int(2)))
        .unwrap();

    let a_m = a.method("m", "()I").unwrap();
    let b_obj = env.alloc_object(&b).unwrap();
    let c_obj = env.alloc_object(&c).unwrap();
    assert!(matches!(
        a_m.call(Some(&b_obj), &[]).unwrap(),
        Output::Int(2)
    ));
    assert!(matches!(
        a_m.call(Some(&c_obj), &[]).unwrap(),
        Output::Int(2)
    ));

    // adding an interface to java/lang/String allows passing JavaString as that interface
    let marker = env.define_class("pkg/Marker").unwrap();
    let str_cls = env.find_class("java/lang/String").unwrap();
    str_cls.add_interface(&marker).unwrap();
    assert!(marker.is_assignable_from(&str_cls).unwrap());

    let acceptor = env.define_class("pkg/Acceptor").unwrap();
    acceptor
        .register_static_method("take", "(Lpkg/Marker;)Z", |_, _| Ok(Value::Boolean(true)))
        .unwrap();
    let take = acceptor.static_method("take", "(Lpkg/Marker;)Z").unwrap();
    let text = env.new_string("marked").unwrap();
    assert!(matches!(
        take.call(None, &[Value::String(text.clone())]).unwrap(),
        Output::Boolean(true)
    ));
    assert!(matches!(
        take.call(None, &[Value::Object(text.as_object().clone())])
            .unwrap(),
        Output::Boolean(true)
    ));

    // re-adding an interface keeps its original lookup precedence
    let i1 = env.define_class("pkg/I1").unwrap();
    let i2 = env.define_class("pkg/I2").unwrap();
    let impl_cls = env.define_class("pkg/Impl").unwrap();
    i1.register_method("which", "()I", |_, _, _| Ok(Value::Int(1)))
        .unwrap();
    i2.register_method("which", "()I", |_, _, _| Ok(Value::Int(2)))
        .unwrap();
    impl_cls.add_interface(&i1).unwrap();
    impl_cls.add_interface(&i2).unwrap();
    impl_cls.add_interface(&i1).unwrap();

    let impl_obj = env.alloc_object(&impl_cls).unwrap();
    let which = impl_cls.method("which", "()I").unwrap();
    assert!(matches!(
        which.call(Some(&impl_obj), &[]).unwrap(),
        Output::Int(1)
    ));
}

#[test]
fn concurrent_hierarchy_updates_never_form_a_cycle() {
    use std::sync::{Arc, Barrier};

    let vm = Arc::new(Vm::new().unwrap());
    for i in 0..16 {
        let a_name = format!("pkg/RaceA{i}");
        let b_name = format!("pkg/RaceB{i}");
        {
            let env = vm.env().unwrap();
            let _ = env.define_class(&a_name).unwrap();
            let _ = env.define_class(&b_name).unwrap();
        }

        let barrier = Arc::new(Barrier::new(2));
        let vm1 = Arc::clone(&vm);
        let b1 = Arc::clone(&barrier);
        let a1 = a_name.clone();
        let bn1 = b_name.clone();
        let t1 = std::thread::spawn(move || {
            let guard = vm1.attach_current_thread().unwrap();
            let a = guard.find_class(&a1).unwrap();
            let b = guard.find_class(&bn1).unwrap();
            b1.wait();
            a.set_superclass(&b)
        });

        let vm2 = Arc::clone(&vm);
        let b2 = Arc::clone(&barrier);
        let a2 = a_name.clone();
        let bn2 = b_name.clone();
        let t2 = std::thread::spawn(move || {
            let guard = vm2.attach_current_thread().unwrap();
            let a = guard.find_class(&a2).unwrap();
            let b = guard.find_class(&bn2).unwrap();
            b2.wait();
            b.add_interface(&a)
        });

        let r1 = t1.join().unwrap();
        let r2 = t2.join().unwrap();
        match (r1, r2) {
            (Ok(()), Err(err)) | (Err(err), Ok(())) => {
                assert!(
                    err.message().contains("inheritance cycle detected"),
                    "unexpected error: {err}"
                );
            }
            (Ok(()), Ok(())) => panic!("concurrent edits created a hierarchy cycle"),
            (Err(e1), Err(e2)) => panic!("both edits failed: {e1}; {e2}"),
        }
    }
}

#[test]
fn inherited_method_handle_rejects_receiver_after_reparenting() {
    let vm = Vm::new().unwrap();
    let env = vm.env().unwrap();

    let a = env.define_class("pkg/MethodA").unwrap();
    let b = env.define_class("pkg/MethodB").unwrap();
    let c = env.define_class("pkg/MethodC").unwrap();
    b.set_superclass(&a).unwrap();

    a.register_method("m", "()I", |_, _, _| Ok(Value::Int(1)))
        .unwrap();
    c.register_method("m", "()I", |_, _, _| Ok(Value::Int(2)))
        .unwrap();

    let inherited = b.method("m", "()I").unwrap();
    let b_obj = env.alloc_object(&b).unwrap();
    assert!(matches!(
        inherited.call(Some(&b_obj), &[]).unwrap(),
        Output::Int(1)
    ));

    b.set_superclass(&c).unwrap();
    let err = inherited.call(Some(&b_obj), &[]).map(|_| ()).unwrap_err();
    assert_eq!(err.operation(), "method call");
}
