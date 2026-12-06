use std::{
    ffi::{c_char, c_int, c_void},
    marker::PhantomData,
    ptr::NonNull,
    sync::Arc,
};

use crate::{
    class::Class,
    error::Error,
    ffi::{self, jvalue},
    method::{Output, decode_output, ffi_object_kind, return_code, to_jvalue},
    object::Object,
    sig::Type,
    value::{Value, fits},
    vm::VmInner,
};

pub struct Field<'class, 'env> {
    pub(crate) id: NonNull<c_void>,
    pub(crate) ty: Type,
    pub(crate) is_static: bool,
    pub(crate) declaring_class: Object<'env>,
    pub(crate) vm: Arc<VmInner>,
    pub(crate) _class: PhantomData<&'class Class<'env>>,
}

impl<'class, 'env> Field<'class, 'env> {
    pub fn ty(&self) -> &Type {
        &self.ty
    }

    pub fn is_static(&self) -> bool {
        self.is_static
    }

    /// reads the field value; pass None as receiver for static fields
    pub fn get(&self, receiver: Option<&Object<'_>>) -> Result<Output<'env>, Error> {
        let receiver_ptr = self.resolve_receiver(receiver, "field read")?;

        let mut value = jvalue { j: 0 };
        let mut out_object: *mut ffi::UsagiObject = std::ptr::null_mut();

        let status = unsafe {
            ffi::usagi_field_get(
                self.declaring_class.raw().as_ptr().cast_const(),
                receiver_ptr,
                self.id.as_ptr(),
                c_int::from(self.is_static),
                return_code(&self.ty) as c_char,
                &mut value,
                ffi_object_kind(&self.ty),
                &mut out_object,
            )
        };

        if status != ffi::USAGI_OK {
            let operation = if status == ffi::USAGI_EXCEPTION {
                "java exception"
            } else {
                "field read"
            };
            return Err(Error::from_native(operation, "java field read failed"));
        }

        decode_output(&self.vm, &self.ty, value, out_object, "field read")
    }

    /// writes the field value; pass None as receiver for static fields
    pub fn set(&self, receiver: Option<&Object<'_>>, value: &Value<'_>) -> Result<(), Error> {
        if !fits(value, &self.ty) {
            return Err(Error::new(
                "field write",
                format!("expected {} value, got {}", self.ty.name(), value.name()),
            ));
        }

        if let Some(object) = value.as_object() {
            if !object.belongs_to_inner(&self.vm) {
                return Err(Error::new("field write", "value belongs to a different vm"));
            }
        }

        let receiver_ptr = self.resolve_receiver(receiver, "field write")?;
        let jval = to_jvalue(value);

        let status = unsafe {
            ffi::usagi_field_set(
                self.declaring_class.raw().as_ptr().cast_const(),
                receiver_ptr,
                self.id.as_ptr(),
                c_int::from(self.is_static),
                return_code(&self.ty) as c_char,
                jval,
            )
        };

        if status != ffi::USAGI_OK {
            let operation = if status == ffi::USAGI_EXCEPTION {
                "java exception"
            } else {
                "field write"
            };
            return Err(Error::from_native(operation, "java field write failed"));
        }

        Ok(())
    }

    fn resolve_receiver(
        &self,
        receiver: Option<&Object<'_>>,
        operation: &'static str,
    ) -> Result<*const ffi::UsagiObject, Error> {
        match (self.is_static, receiver) {
            (true, None) => Ok(std::ptr::null()),
            (true, Some(_)) => Err(Error::new(operation, "static field takes no receiver")),
            (false, None) => Err(Error::new(operation, "instance field needs a receiver")),
            (false, Some(object)) => {
                if !object.belongs_to_inner(&self.vm) {
                    return Err(Error::new(operation, "receiver belongs to a different vm"));
                }
                Ok(object.raw().as_ptr().cast_const())
            }
        }
    }
}
