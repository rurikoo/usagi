use std::{
    ffi::{c_char, c_int, c_void},
    marker::PhantomData,
    ptr::NonNull,
    sync::Arc,
};

use crate::{
    callback::{self, CallbackKind},
    env::Env,
    error::Error,
    ffi,
    field::Field,
    method::{Method, return_code},
    object::{GlobalRef, Object},
    sig::{Signature, Type},
    value::Value,
    vm::encode_modified_utf8,
};

#[derive(Debug, Clone)]
pub struct Class<'env> {
    object: Object<'env>,
}

impl<'env> Class<'env> {
    pub(crate) fn from_object(object: Object<'env>) -> Self {
        Self { object }
    }

    /// returns the JVM internal class name, such as "java/lang/String"
    pub fn name(&self) -> &str {
        self.object.class_name().unwrap_or("")
    }

    /// returns the raw JNI global jclass pointer, valid while this handle is alive
    pub fn as_raw(&self) -> ffi::jclass {
        self.object.as_raw()
    }

    /// the underlying object handle
    pub fn as_object(&self) -> &Object<'env> {
        &self.object
    }

    pub fn to_global(&self) -> GlobalRef {
        self.object.to_global()
    }

    pub fn into_global(self) -> GlobalRef {
        self.object.into_global()
    }

    pub fn set_superclass(&self, superclass: &Class<'_>) -> Result<(), Error> {
        if !self.object.belongs_to_inner(superclass.object.vm_inner()) {
            return Err(Error::new(
                "class hierarchy",
                "superclass belongs to a different vm",
            ));
        }
        let status = unsafe {
            ffi::usagi_class_set_superclass(
                self.object.raw().as_ptr(),
                superclass.object.raw().as_ptr().cast_const(),
            )
        };
        if status != ffi::USAGI_OK {
            return Err(Error::from_native(
                "class hierarchy",
                "failed to set superclass",
            ));
        }
        Ok(())
    }

    pub fn add_interface(&self, interface: &Class<'_>) -> Result<(), Error> {
        if !self.object.belongs_to_inner(interface.object.vm_inner()) {
            return Err(Error::new(
                "class hierarchy",
                "interface belongs to a different vm",
            ));
        }
        let status = unsafe {
            ffi::usagi_class_add_interface(
                self.object.raw().as_ptr(),
                interface.object.raw().as_ptr().cast_const(),
            )
        };
        if status != ffi::USAGI_OK {
            return Err(Error::from_native(
                "class hierarchy",
                "failed to add interface",
            ));
        }
        Ok(())
    }

    pub fn superclass(&self) -> Result<Option<Class<'env>>, Error> {
        let mut out: *mut ffi::UsagiObject = std::ptr::null_mut();
        let status = unsafe {
            ffi::usagi_class_get_superclass(self.object.raw().as_ptr().cast_const(), &mut out)
        };
        if status != ffi::USAGI_OK {
            return Err(Error::from_native(
                "class hierarchy",
                "failed to get superclass",
            ));
        }
        if out.is_null() {
            return Ok(None);
        }
        let obj = Object::from_raw(
            Arc::clone(self.object.vm_inner()),
            out,
            "class hierarchy",
            "invalid superclass handle",
        )?;
        Ok(Some(Class::from_object(obj)))
    }

    /// returns true if an instance of other is assignable to self, matching Java Class.isAssignableFrom
    pub fn is_assignable_from(&self, other: &Class<'_>) -> Result<bool, Error> {
        if !self.object.belongs_to_inner(other.object.vm_inner()) {
            return Err(Error::new(
                "class hierarchy",
                "classes belong to different vms",
            ));
        }
        let mut out = 0;
        let status = unsafe {
            ffi::usagi_class_is_assignable_from(
                other.object.raw().as_ptr().cast_const(),
                self.object.raw().as_ptr().cast_const(),
                &mut out,
            )
        };
        if status != ffi::USAGI_OK {
            return Err(Error::from_native(
                "class hierarchy",
                "failed to check class assignability",
            ));
        }
        Ok(out != 0)
    }

    pub fn method<'class>(
        &'class self,
        name: &str,
        signature: &str,
    ) -> Result<Method<'class, 'env>, Error> {
        self.lookup(name, signature, false)
    }

    pub fn static_method<'class>(
        &'class self,
        name: &str,
        signature: &str,
    ) -> Result<Method<'class, 'env>, Error> {
        self.lookup(name, signature, true)
    }

    /// returns the raw function pointer registered through JNI RegisterNatives
    pub fn native_method_ptr(&self, name: &str, signature: &str) -> Result<NonNull<c_void>, Error> {
        let signature = Signature::parse(signature)?;
        if name.is_empty() || name.contains('\0') {
            return Err(Error::new(
                "native method lookup",
                "method name must be nonempty and contain no NUL",
            ));
        }
        let name = encode_modified_utf8(name);
        let signature_text = encode_modified_utf8(signature.as_str());
        let raw = unsafe {
            ffi::usagi_class_get_native_method(
                self.object.raw().as_ptr().cast_const(),
                name.as_ptr().cast(),
                signature_text.as_ptr().cast(),
            )
        };
        NonNull::new(raw).ok_or_else(|| {
            Error::from_native("native method lookup", "native method not registered")
        })
    }

    pub fn field<'class>(
        &'class self,
        name: &str,
        descriptor: &str,
    ) -> Result<Field<'class, 'env>, Error> {
        self.lookup_field(name, descriptor, false)
    }

    pub fn static_field<'class>(
        &'class self,
        name: &str,
        descriptor: &str,
    ) -> Result<Field<'class, 'env>, Error> {
        self.lookup_field(name, descriptor, true)
    }

    /// registers or replaces a static method with a Rust callback
    pub fn register_static_method<F>(
        &self,
        name: &str,
        signature: &str,
        handler: F,
    ) -> Result<(), Error>
    where
        F: for<'a, 'vm> Fn(&'a mut Env<'vm>, &[Value<'a>]) -> Result<Value<'a>, Error>
            + Send
            + Sync
            + 'static,
    {
        if name == "<init>" {
            return Err(Error::new(
                "method registration",
                "use register_constructor for <init>",
            ));
        }
        let signature = Signature::parse(signature)?;
        check_param_slots(&signature, true)?;
        let ret_kind = return_code(signature.ret()) as c_char;
        let sig_str = signature.as_str().to_owned();
        self.register_method_inner(
            name,
            &sig_str,
            true,
            ret_kind,
            CallbackKind::StaticMethod {
                signature,
                callback: Box::new(handler),
            },
        )
    }

    /// registers or replaces an instance method with a Rust callback that receives the receiver object
    pub fn register_method<F>(&self, name: &str, signature: &str, handler: F) -> Result<(), Error>
    where
        F: for<'a, 'vm> Fn(&'a mut Env<'vm>, &Object<'a>, &[Value<'a>]) -> Result<Value<'a>, Error>
            + Send
            + Sync
            + 'static,
    {
        if name == "<init>" {
            return Err(Error::new(
                "method registration",
                "use register_constructor for <init>",
            ));
        }
        let signature = Signature::parse(signature)?;
        check_param_slots(&signature, false)?;
        let ret_kind = return_code(signature.ret()) as c_char;
        let sig_str = signature.as_str().to_owned();
        self.register_method_inner(
            name,
            &sig_str,
            false,
            ret_kind,
            CallbackKind::InstanceMethod {
                signature,
                callback: Box::new(handler),
            },
        )
    }

    /// registers or replaces a constructor (<init>) with a Rust callback that returns the new object
    pub fn register_constructor<F>(&self, signature: &str, handler: F) -> Result<(), Error>
    where
        F: for<'a, 'vm> Fn(&'a mut Env<'vm>, &[Value<'a>]) -> Result<Object<'a>, Error>
            + Send
            + Sync
            + 'static,
    {
        let parsed = Signature::parse(signature)?;
        if *parsed.ret() != Type::Void {
            return Err(Error::new(
                "constructor registration",
                "constructor descriptor must return void (V)",
            ));
        }
        check_param_slots(&parsed, false)?;
        let class_name = self.name();
        if class_name.is_empty() || class_name.starts_with('[') {
            return Err(Error::new(
                "constructor registration",
                "cannot register constructor on array or unnamed class",
            ));
        }
        // libjnivm rewrites GetMethodID(<init>, "(...)V") to a static lookup that returns L<class>;
        let rewritten = format!(
            "{}L{};",
            &parsed.as_str()[..parsed.as_str().len() - 1],
            class_name
        );
        let internal_sig = Signature::parse(&rewritten)?;
        self.register_method_inner(
            "<init>",
            &rewritten,
            true,
            b'L' as c_char,
            CallbackKind::Constructor {
                signature: internal_sig,
                callback: Box::new(handler),
            },
        )
    }

    /// registers or replaces a static field getter callback
    pub fn register_static_field_getter<F>(
        &self,
        name: &str,
        descriptor: &str,
        getter: F,
    ) -> Result<(), Error>
    where
        F: for<'a, 'vm> Fn(&'a mut Env<'vm>) -> Result<Value<'a>, Error> + Send + Sync + 'static,
    {
        let ty = Type::parse(descriptor)?;
        let kind = return_code(&ty) as c_char;
        self.register_field_inner(
            name,
            descriptor,
            true,
            false,
            kind,
            CallbackKind::StaticFieldGetter {
                ty,
                callback: Box::new(getter),
            },
        )
    }

    /// registers or replaces a static field setter callback
    pub fn register_static_field_setter<F>(
        &self,
        name: &str,
        descriptor: &str,
        setter: F,
    ) -> Result<(), Error>
    where
        F: for<'a, 'vm> Fn(&'a mut Env<'vm>, Value<'a>) -> Result<(), Error>
            + Send
            + Sync
            + 'static,
    {
        let ty = Type::parse(descriptor)?;
        let kind = return_code(&ty) as c_char;
        self.register_field_inner(
            name,
            descriptor,
            true,
            true,
            kind,
            CallbackKind::StaticFieldSetter {
                ty,
                callback: Box::new(setter),
            },
        )
    }

    /// registers or replaces an instance field getter callback
    pub fn register_field_getter<F>(
        &self,
        name: &str,
        descriptor: &str,
        getter: F,
    ) -> Result<(), Error>
    where
        F: for<'a, 'vm> Fn(&'a mut Env<'vm>, &Object<'a>) -> Result<Value<'a>, Error>
            + Send
            + Sync
            + 'static,
    {
        let ty = Type::parse(descriptor)?;
        let kind = return_code(&ty) as c_char;
        self.register_field_inner(
            name,
            descriptor,
            false,
            false,
            kind,
            CallbackKind::InstanceFieldGetter {
                ty,
                callback: Box::new(getter),
            },
        )
    }

    /// registers or replaces an instance field setter callback
    pub fn register_field_setter<F>(
        &self,
        name: &str,
        descriptor: &str,
        setter: F,
    ) -> Result<(), Error>
    where
        F: for<'a, 'vm> Fn(&'a mut Env<'vm>, &Object<'a>, Value<'a>) -> Result<(), Error>
            + Send
            + Sync
            + 'static,
    {
        let ty = Type::parse(descriptor)?;
        let kind = return_code(&ty) as c_char;
        self.register_field_inner(
            name,
            descriptor,
            false,
            true,
            kind,
            CallbackKind::InstanceFieldSetter {
                ty,
                callback: Box::new(setter),
            },
        )
    }

    fn register_method_inner(
        &self,
        name: &str,
        signature_str: &str,
        is_static: bool,
        ret_kind: c_char,
        kind: CallbackKind,
    ) -> Result<(), Error> {
        if name.is_empty() || name.contains('\0') {
            return Err(Error::new(
                "method registration",
                "method name must be nonempty and contain no NUL",
            ));
        }

        let name = encode_modified_utf8(name);
        let signature_text = encode_modified_utf8(signature_str);
        let user_data = callback::into_raw(Arc::downgrade(self.object.vm_inner()), kind);

        let status = unsafe {
            ffi::usagi_class_register_method(
                self.object.raw().as_ptr(),
                name.as_ptr().cast(),
                signature_text.as_ptr().cast(),
                c_int::from(is_static),
                ret_kind,
                user_data,
                Some(callback::trampoline),
                Some(callback::drop_holder),
            )
        };

        if status != ffi::USAGI_OK {
            return Err(Error::from_native(
                "method registration",
                "failed to register method",
            ));
        }

        Ok(())
    }

    fn register_field_inner(
        &self,
        name: &str,
        descriptor: &str,
        is_static: bool,
        is_setter: bool,
        field_kind: c_char,
        kind: CallbackKind,
    ) -> Result<(), Error> {
        if name.is_empty() || name.contains('\0') {
            return Err(Error::new(
                "field registration",
                "field name must be nonempty and contain no NUL",
            ));
        }

        let name = encode_modified_utf8(name);
        let sig_text = encode_modified_utf8(descriptor);
        let user_data = callback::into_raw(Arc::downgrade(self.object.vm_inner()), kind);

        let status = unsafe {
            ffi::usagi_class_register_field(
                self.object.raw().as_ptr(),
                name.as_ptr().cast(),
                sig_text.as_ptr().cast(),
                c_int::from(is_static),
                c_int::from(is_setter),
                field_kind,
                user_data,
                Some(callback::trampoline),
                Some(callback::drop_holder),
            )
        };

        if status != ffi::USAGI_OK {
            return Err(Error::from_native(
                "field registration",
                "failed to register field callback",
            ));
        }

        Ok(())
    }

    fn lookup_field<'class>(
        &'class self,
        name: &str,
        descriptor: &str,
        is_static: bool,
    ) -> Result<Field<'class, 'env>, Error> {
        let ty = Type::parse(descriptor)?;

        if name.is_empty() || name.contains('\0') {
            return Err(Error::new(
                "field lookup",
                "field name must be nonempty and contain no NUL",
            ));
        }

        let name = encode_modified_utf8(name);
        let sig_text = encode_modified_utf8(descriptor);
        let mut raw_declaring: *mut ffi::UsagiObject = std::ptr::null_mut();

        let raw = unsafe {
            ffi::usagi_class_get_field(
                self.object.raw().as_ptr().cast_const(),
                name.as_ptr().cast(),
                sig_text.as_ptr().cast(),
                c_int::from(is_static),
                &mut raw_declaring,
            )
        };

        let id = NonNull::new(raw)
            .ok_or_else(|| Error::from_native("field lookup", "failed to find field"))?;

        let declaring_class = Object::from_raw(
            Arc::clone(self.object.vm_inner()),
            raw_declaring,
            "field lookup",
            "failed to resolve field declaring class",
        )?;

        Ok(Field {
            id,
            ty,
            is_static,
            declaring_class,
            vm: Arc::clone(self.object.vm_inner()),
            _class: PhantomData,
        })
    }

    fn lookup<'class>(
        &'class self,
        name: &str,
        signature: &str,
        is_static: bool,
    ) -> Result<Method<'class, 'env>, Error> {
        // parse first so invalid text never reaches C++!!
        let signature = Signature::parse(signature)?;

        if name.is_empty() || name.contains('\0') {
            return Err(Error::new(
                "method lookup",
                "method name must be nonempty and contain no NUL",
            ));
        }

        let name = encode_modified_utf8(name);
        let signature_text = encode_modified_utf8(signature.as_str());
        let mut raw_declaring: *mut ffi::UsagiObject = std::ptr::null_mut();

        let raw = unsafe {
            ffi::usagi_class_get_method(
                self.object.raw().as_ptr(),
                name.as_ptr().cast(),
                signature_text.as_ptr().cast(),
                c_int::from(is_static),
                &mut raw_declaring,
            )
        };

        let id = NonNull::new(raw)
            .ok_or_else(|| Error::from_native("method lookup", "failed to find method"))?;

        let declaring_class = Object::from_raw(
            Arc::clone(self.object.vm_inner()),
            raw_declaring,
            "method lookup",
            "failed to resolve method declaring class",
        )?;

        Ok(Method {
            id,
            signature,
            is_static,
            declaring_class,
            vm: Arc::clone(self.object.vm_inner()),
            _class: PhantomData,
        })
    }
}

fn check_param_slots(signature: &Signature, is_static: bool) -> Result<(), Error> {
    let slots: usize = signature
        .args()
        .iter()
        .map(|ty| match ty {
            Type::Long | Type::Double => 2,
            _ => 1,
        })
        .sum();
    let max_slots = if is_static { 255 } else { 254 };
    if slots > max_slots {
        return Err(Error::new(
            "method registration",
            "method descriptor exceeds 255 parameter slots",
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use crate::{Env, Error, Output, Value, Vm};

    #[test]
    fn registers_a_static_method() {
        let vm = Vm::new().expect("VM creation should succeed");
        let env = vm.env().expect("JNI env");

        let class = env
            .define_class("usagi/Test")
            .expect("usagi/Test should exist");

        class
            .register_static_method("add", "(II)I", |_env, args| match args {
                [Value::Int(a), Value::Int(b)] => Ok(Value::Int(a + b)),
                _ => Err(Error::new("callback", "unexpected arguments")),
            })
            .expect("add(II)I should register");

        class
            .static_method("add", "(II)I")
            .expect("add(II)I should be found after registration");
    }

    #[test]
    fn registers_and_calls_void_static_method() {
        let vm = Vm::new().unwrap();
        let env = vm.env().unwrap();
        let class = env.define_class("usagi/VoidTest").unwrap();

        class
            .register_static_method("noop", "()V", |_, _| Ok(Value::Void))
            .expect("()V should register");

        let noop = class.static_method("noop", "()V").unwrap();
        assert!(matches!(noop.call(None, &[]).unwrap(), Output::Void));
    }

    #[test]
    fn supports_reference_signatures() {
        let vm = Vm::new().unwrap();
        let env = vm.env().unwrap();
        let class = env.define_class("usagi/Test").unwrap();

        fn handler<'a>(_: &'a mut Env<'_>, _: &[Value<'a>]) -> Result<Value<'a>, Error> {
            Ok(Value::Int(0))
        }

        fn null_handler<'a>(_: &'a mut Env<'_>, _: &[Value<'a>]) -> Result<Value<'a>, Error> {
            Ok(Value::Null)
        }

        assert!(
            class
                .register_static_method("a", "(Ljava/lang/String;)I", handler)
                .is_ok()
        );
        assert!(
            class
                .register_static_method("b", "()[I", null_handler)
                .is_ok()
        );
        assert!(
            class
                .register_static_method("c", "()Ljava/lang/String;", null_handler)
                .is_ok()
        );
    }

    #[test]
    fn rejects_descriptors_exceeding_255_parameter_slots() {
        let vm = Vm::new().unwrap();
        let env = vm.env().unwrap();
        let class = env.define_class("usagi/SlotLimit").unwrap();

        let ok_sig = format!("({}I)V", "J".repeat(127));
        assert!(
            class
                .register_static_method("ok", &ok_sig, |_, _| Ok(Value::Void))
                .is_ok()
        );

        let too_many_sig = format!("({})V", "J".repeat(128));
        assert!(
            class
                .register_static_method("tooMany", &too_many_sig, |_, _| Ok(Value::Void))
                .is_err()
        );
    }
}
