use std::{
    ffi::CString,
    sync::{
        Arc, Mutex,
        atomic::{AtomicI32, AtomicUsize, Ordering},
    },
};

use jni_sys::jclass;
use usagi::{Error, GlobalRef, Output, RawJNIEnv, Value, Vm};

#[test]
fn static_and_instance_fields_support_all_types_inheritance_and_cleanup() {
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

        let build = env.define_class("android/os/Build").unwrap();
        let sdk = Arc::new(AtomicI32::new(33));
        let sdk_g = Arc::clone(&sdk);
        let sdk_s = Arc::clone(&sdk);

        build
            .register_static_field_getter("SDK_INT", "I", move |_env| {
                Ok(Value::Int(sdk_g.load(Ordering::SeqCst)))
            })
            .unwrap();
        build
            .register_static_field_setter("SDK_INT", "I", move |_env, val| match val {
                Value::Int(v) => {
                    sdk_s.store(v, Ordering::SeqCst);
                    Ok(())
                }
                _ => Err(Error::new("setter", "expected int")),
            })
            .unwrap();

        let captured = build.to_global();
        let spy = DropSpy(Arc::clone(&drops));
        build
            .register_static_field_getter("UNREPLACED", "I", move |_env| {
                let _ = (&captured, &spy);
                Ok(Value::Int(7))
            })
            .unwrap();

        build
            .register_static_field_getter("MODEL", "Ljava/lang/String;", |env| {
                Ok(Value::String(env.new_string("Pixel 8")?))
            })
            .unwrap();

        let sink = Arc::new(AtomicI32::new(0));
        let sink_cb = Arc::clone(&sink);
        build
            .register_static_field_setter("WRITE_ONLY", "I", move |_, val| match val {
                Value::Int(v) => {
                    sink_cb.store(v, Ordering::SeqCst);
                    Ok(())
                }
                _ => Err(Error::new("setter", "expected int")),
            })
            .unwrap();

        let sdk_field = build.static_field("SDK_INT", "I").unwrap();
        assert!(matches!(sdk_field.get(None).unwrap(), Output::Int(33)));
        sdk_field.set(None, &Value::Int(34)).unwrap();
        assert!(matches!(sdk_field.get(None).unwrap(), Output::Int(34)));

        assert!(sdk_field.set(None, &Value::Long(35)).is_err());

        let model_field = build.static_field("MODEL", "Ljava/lang/String;").unwrap();
        match model_field.get(None).unwrap() {
            Output::String(Some(s)) => assert_eq!(s.to_string_lossy().unwrap(), "Pixel 8"),
            _ => panic!("expected String"),
        }
        let other_model = env.new_string("Other").unwrap();
        assert!(model_field.set(None, &Value::String(other_model)).is_err());

        let write_only = build.static_field("WRITE_ONLY", "I").unwrap();
        assert!(write_only.get(None).is_err());
        write_only.set(None, &Value::Int(55)).unwrap();
        assert_eq!(sink.load(Ordering::SeqCst), 55);

        struct Metrics {
            density: Mutex<f32>,
            tag: Mutex<Option<GlobalRef>>,
        }
        let base_metrics = env.define_class("usagi/BaseMetrics").unwrap();
        let sub_metrics = env.define_class("usagi/DisplayMetrics").unwrap();
        sub_metrics.set_superclass(&base_metrics).unwrap();

        base_metrics
            .register_field_getter("density", "F", |_env, this| {
                let m = this.downcast_ref::<Metrics>().unwrap();
                Ok(Value::Float(*m.density.lock().unwrap()))
            })
            .unwrap();
        base_metrics
            .register_field_setter("density", "F", |_env, this, val| match val {
                Value::Float(f) => {
                    let m = this.downcast_ref::<Metrics>().unwrap();
                    *m.density.lock().unwrap() = f;
                    Ok(())
                }
                _ => Err(Error::new("setter", "expected float")),
            })
            .unwrap();
        base_metrics
            .register_field_getter("tag", "Ljava/lang/String;", |env, this| {
                let m = this.downcast_ref::<Metrics>().unwrap();
                match m.tag.lock().unwrap().as_ref() {
                    Some(g) => Ok(Value::String(g.as_string(env)?)),
                    None => Ok(Value::Null),
                }
            })
            .unwrap();
        base_metrics
            .register_field_setter("tag", "Ljava/lang/String;", |_env, this, val| {
                let m = this.downcast_ref::<Metrics>().unwrap();
                let mut guard = m.tag.lock().unwrap();
                match val {
                    Value::String(s) => *guard = Some(s.into_global()),
                    Value::Null => *guard = None,
                    _ => return Err(Error::new("setter", "expected String or null")),
                }
                Ok(())
            })
            .unwrap();

        let obj = env
            .new_object_with_data(
                &sub_metrics,
                Metrics {
                    density: Mutex::new(2.5),
                    tag: Mutex::new(None),
                },
            )
            .unwrap();

        let density_f = sub_metrics.field("density", "F").unwrap();
        assert!(matches!(
            density_f.get(Some(&obj)).unwrap(),
            Output::Float(v) if (v - 2.5).abs() < f32::EPSILON
        ));
        density_f.set(Some(&obj), &Value::Float(3.0)).unwrap();
        assert!(matches!(
            density_f.get(Some(&obj)).unwrap(),
            Output::Float(v) if (v - 3.0).abs() < f32::EPSILON
        ));

        let tag_f = sub_metrics.field("tag", "Ljava/lang/String;").unwrap();
        assert!(matches!(
            tag_f.get(Some(&obj)).unwrap(),
            Output::String(None)
        ));
        let hi = env.new_string("hdpi").unwrap();
        tag_f.set(Some(&obj), &Value::String(hi)).unwrap();
        match tag_f.get(Some(&obj)).unwrap() {
            Output::String(Some(s)) => assert_eq!(s.to_string_lossy().unwrap(), "hdpi"),
            _ => panic!("expected hdpi"),
        }
        tag_f.set(Some(&obj), &Value::Null).unwrap();
        assert!(matches!(
            tag_f.get(Some(&obj)).unwrap(),
            Output::String(None)
        ));

        // replacing a field getter keeps the registered setter
        build
            .register_static_field_getter("SDK_INT", "I", |_| Ok(Value::Int(99)))
            .unwrap();
        assert!(matches!(sdk_field.get(None).unwrap(), Output::Int(99)));
        sdk_field.set(None, &Value::Int(123)).unwrap();
        assert_eq!(sdk.load(Ordering::SeqCst), 123);

        // a failing field getter surfaces as a java exception
        build
            .register_static_field_getter("BROKEN", "I", |_| Err(Error::new("field", "boom")))
            .unwrap();
        let broken = build.static_field("BROKEN", "I").unwrap();
        let err = broken.get(None).map(|_| ()).unwrap_err();
        assert_eq!(err.operation(), "java exception");
        assert!(err.message().contains("boom"));

        assert_eq!(drops.load(Ordering::SeqCst), 0);
    }

    // dropping the VM releases field callbacks that captured a GlobalRef
    assert_eq!(drops.load(Ordering::SeqCst), 1);
}

#[test]
fn field_lookup_is_noncreating_and_validates_declaring_class() {
    let vm = Vm::new().unwrap();
    let env = vm.env().unwrap();

    let parent = env.define_class("usagi/FieldParent").unwrap();
    let child = env.define_class("usagi/FieldChild").unwrap();
    let unrelated = env.define_class("usagi/FieldUnrelated").unwrap();
    child.set_superclass(&parent).unwrap();

    // missing lookup on child must not shadow a field later registered on parent
    assert!(child.field("x", "I").is_err());
    parent
        .register_field_getter("x", "I", |_, _| Ok(Value::Int(77)))
        .unwrap();

    let inherited = child.field("x", "I").unwrap();
    let child_obj = env.alloc_object(&child).unwrap();
    assert!(matches!(
        inherited.get(Some(&child_obj)).unwrap(),
        Output::Int(77)
    ));

    // reparenting child breaks inheritance from parent, so the cached field rejects child_obj
    child.set_superclass(&unrelated).unwrap();
    assert!(inherited.get(Some(&child_obj)).is_err());
}

#[test]
fn static_fields_cover_all_primitive_and_array_types_including_raw_jni_bool() {
    let vm = Vm::new().unwrap();
    let env = vm.env().unwrap();
    let cls = env.define_class("usagi/AllFields").unwrap();

    let z_val = Arc::new(Mutex::new(false));
    let b_val = Arc::new(Mutex::new(0i8));
    let c_val = Arc::new(Mutex::new(0u16));
    let s_val = Arc::new(Mutex::new(0i16));
    let j_val = Arc::new(Mutex::new(0i64));
    let d_val = Arc::new(Mutex::new(0.0f64));

    {
        let z_g = Arc::clone(&z_val);
        let z_s = Arc::clone(&z_val);
        cls.register_static_field_getter("z", "Z", move |_| {
            Ok(Value::Boolean(*z_g.lock().unwrap()))
        })
        .unwrap();
        cls.register_static_field_setter("z", "Z", move |_, v| match v {
            Value::Boolean(b) => {
                *z_s.lock().unwrap() = b;
                Ok(())
            }
            _ => Err(Error::new("setter", "expected bool")),
        })
        .unwrap();
    }
    {
        let b_g = Arc::clone(&b_val);
        let b_s = Arc::clone(&b_val);
        cls.register_static_field_getter("b", "B", move |_| Ok(Value::Byte(*b_g.lock().unwrap())))
            .unwrap();
        cls.register_static_field_setter("b", "B", move |_, v| match v {
            Value::Byte(x) => {
                *b_s.lock().unwrap() = x;
                Ok(())
            }
            _ => Err(Error::new("setter", "expected byte")),
        })
        .unwrap();
    }
    {
        let c_g = Arc::clone(&c_val);
        let c_s = Arc::clone(&c_val);
        cls.register_static_field_getter("c", "C", move |_| Ok(Value::Char(*c_g.lock().unwrap())))
            .unwrap();
        cls.register_static_field_setter("c", "C", move |_, v| match v {
            Value::Char(x) => {
                *c_s.lock().unwrap() = x;
                Ok(())
            }
            _ => Err(Error::new("setter", "expected char")),
        })
        .unwrap();
    }
    {
        let s_g = Arc::clone(&s_val);
        let s_s = Arc::clone(&s_val);
        cls.register_static_field_getter("s", "S", move |_| Ok(Value::Short(*s_g.lock().unwrap())))
            .unwrap();
        cls.register_static_field_setter("s", "S", move |_, v| match v {
            Value::Short(x) => {
                *s_s.lock().unwrap() = x;
                Ok(())
            }
            _ => Err(Error::new("setter", "expected short")),
        })
        .unwrap();
    }
    {
        let j_g = Arc::clone(&j_val);
        let j_s = Arc::clone(&j_val);
        cls.register_static_field_getter("j", "J", move |_| Ok(Value::Long(*j_g.lock().unwrap())))
            .unwrap();
        cls.register_static_field_setter("j", "J", move |_, v| match v {
            Value::Long(x) => {
                *j_s.lock().unwrap() = x;
                Ok(())
            }
            _ => Err(Error::new("setter", "expected long")),
        })
        .unwrap();
    }
    {
        let d_g = Arc::clone(&d_val);
        let d_s = Arc::clone(&d_val);
        cls.register_static_field_getter("d", "D", move |_| {
            Ok(Value::Double(*d_g.lock().unwrap()))
        })
        .unwrap();
        cls.register_static_field_setter("d", "D", move |_, v| match v {
            Value::Double(x) => {
                *d_s.lock().unwrap() = x;
                Ok(())
            }
            _ => Err(Error::new("setter", "expected double")),
        })
        .unwrap();
    }

    cls.register_static_field_getter("ABIS", "[Ljava/lang/String;", |env| {
        let str_cls = env.find_class("java/lang/String")?;
        let abi = env.new_string("arm64-v8a")?;
        let arr = env.new_object_array(1, &str_cls, Some(abi.as_object()))?;
        Ok(Value::Array(arr))
    })
    .unwrap();

    let fb = cls.static_field("b", "B").unwrap();
    fb.set(None, &Value::Byte(-42)).unwrap();
    assert!(matches!(fb.get(None).unwrap(), Output::Byte(-42)));

    let fc = cls.static_field("c", "C").unwrap();
    fc.set(None, &Value::Char(0x3042)).unwrap();
    assert!(matches!(fc.get(None).unwrap(), Output::Char(0x3042)));

    let fs = cls.static_field("s", "S").unwrap();
    fs.set(None, &Value::Short(-1234)).unwrap();
    assert!(matches!(fs.get(None).unwrap(), Output::Short(-1234)));

    let fj = cls.static_field("j", "J").unwrap();
    fj.set(None, &Value::Long(i64::MAX - 7)).unwrap();
    assert!(matches!(fj.get(None).unwrap(), Output::Long(v) if v == i64::MAX - 7));

    let fd = cls.static_field("d", "D").unwrap();
    fd.set(None, &Value::Double(3.25)).unwrap();
    assert!(matches!(fd.get(None).unwrap(), Output::Double(v) if (v - 3.25).abs() < f64::EPSILON));

    // non-canonical jboolean byte 42 from raw JNI normalizes to true
    let raw_env = env.raw_jni_env().as_ptr();
    let f_name = CString::new("z").unwrap();
    let f_sig = CString::new("Z").unwrap();
    unsafe {
        let v1_1 = (**raw_env).v1_1;
        let fid = (v1_1.GetStaticFieldID)(raw_env, cls.as_raw(), f_name.as_ptr(), f_sig.as_ptr());
        let set_bool: unsafe extern "C" fn(*mut RawJNIEnv, jclass, jni_sys::jfieldID, u8) =
            std::mem::transmute(v1_1.SetStaticBooleanField);
        set_bool(raw_env, cls.as_raw(), fid, 42);
    }
    let fz = cls.static_field("z", "Z").unwrap();
    assert!(matches!(fz.get(None).unwrap(), Output::Boolean(true)));

    let fabis = cls.static_field("ABIS", "[Ljava/lang/String;").unwrap();
    match fabis.get(None).unwrap() {
        Output::Array(Some(arr)) => {
            let elem = arr.get_object_element(0).unwrap().unwrap();
            assert_eq!(
                elem.into_string().unwrap().to_string_lossy().unwrap(),
                "arm64-v8a"
            );
        }
        _ => panic!("expected String[]"),
    }
}
