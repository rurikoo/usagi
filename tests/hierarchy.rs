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
