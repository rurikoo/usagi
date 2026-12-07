use std::{
    any::Any,
    ffi::{CStr, CString, c_void},
    fmt,
    marker::PhantomData,
    panic::{AssertUnwindSafe, catch_unwind},
    ptr::NonNull,
    rc::Rc,
    sync::Arc,
};

use crate::{
    array::{ArrayKind, JavaArray},
    callback::drop_panic_payload,
    class::Class,
    env::Env,
    error::Error,
    ffi,
    string::JavaString,
    vm::{Vm, VmInner, decode_modified_utf8, encode_modified_utf8},
};

struct RustData(Box<dyn Any + Send + Sync>);

static RUST_DATA_TAG: u8 = 0;

pub(crate) fn rust_data_tag() -> *const c_void {
    (&raw const RUST_DATA_TAG).cast()
}

pub(crate) fn pack_rust_data<T: Any + Send + Sync + 'static>(data: T) -> *mut c_void {
    Box::into_raw(Box::new(RustData(Box::new(data)))).cast()
}

pub(crate) unsafe extern "C" fn drop_rust_data(data: *mut c_void) {
    if !data.is_null() {
        if let Err(payload) = catch_unwind(AssertUnwindSafe(|| {
            drop(unsafe { Box::from_raw(data.cast::<RustData>()) });
        })) {
            drop_panic_payload(payload);
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ObjectKind {
    Object,
    Class,
    String,
    Array(ArrayKind),
}

pub(crate) struct OwnedObject {
    pub(crate) raw: NonNull<ffi::UsagiObject>,
    pub(crate) vm: Arc<VmInner>,
    pub(crate) kind: ObjectKind,
    pub(crate) array_element_class: Option<String>,
    pub(crate) class_name: Option<String>,
}

unsafe impl Send for OwnedObject {}
unsafe impl Sync for OwnedObject {}

impl Drop for OwnedObject {
    fn drop(&mut self) {
        unsafe {
            ffi::usagi_object_destroy(self.raw.as_ptr());
        }
    }
}

#[derive(Clone)]
pub struct Object<'env> {
    inner: Arc<OwnedObject>,
    _marker: PhantomData<(&'env (), Rc<()>)>,
}

impl fmt::Debug for Object<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Object")
            .field("kind", &self.inner.kind)
            .finish()
    }
}

impl<'env> Object<'env> {
    pub(crate) fn from_raw(
        vm: Arc<VmInner>,
        raw: *mut ffi::UsagiObject,
        operation: &'static str,
        fallback: &str,
    ) -> Result<Self, Error> {
        let raw = NonNull::new(raw).ok_or_else(|| Error::from_native(operation, fallback))?;
        let kind = match unsafe { ffi::usagi_object_kind(raw.as_ptr()) } {
            ffi::USAGI_OBJECT_KIND_CLASS => ObjectKind::Class,
            ffi::USAGI_OBJECT_KIND_STRING => ObjectKind::String,
            ffi::USAGI_OBJECT_KIND_ARRAY => {
                let array_kind =
                    ArrayKind::from_ffi(unsafe { ffi::usagi_object_array_kind(raw.as_ptr()) })
                        .ok_or_else(|| Error::new(operation, "unknown java array kind"))?;
                ObjectKind::Array(array_kind)
            }
            _ => ObjectKind::Object,
        };
        let array_element_class = if matches!(kind, ObjectKind::Array(ArrayKind::Object)) {
            let ptr = unsafe { ffi::usagi_object_array_element_class(raw.as_ptr()) };
            if ptr.is_null() {
                None
            } else {
                Some(decode_modified_utf8(
                    unsafe { CStr::from_ptr(ptr) }.to_bytes(),
                ))
            }
        } else {
            None
        };

        let class_name = if kind == ObjectKind::Class {
            let ptr = unsafe { ffi::usagi_object_class_name(raw.as_ptr()) };
            if ptr.is_null() {
                None
            } else {
                Some(decode_modified_utf8(
                    unsafe { CStr::from_ptr(ptr) }.to_bytes(),
                ))
            }
        } else {
            None
        };

        Ok(Self {
            inner: Arc::new(OwnedObject {
                raw,
                vm,
                kind,
                array_element_class,
                class_name,
            }),
            _marker: PhantomData,
        })
    }

    pub(crate) fn from_owned(inner: Arc<OwnedObject>) -> Self {
        Self {
            inner,
            _marker: PhantomData,
        }
    }

    pub(crate) fn raw(&self) -> NonNull<ffi::UsagiObject> {
        self.inner.raw
    }

    /// returns the raw JNI global jobject pointer, valid while this handle is alive
    pub fn as_raw(&self) -> ffi::jobject {
        unsafe { ffi::usagi_object_jobject(self.inner.raw.as_ptr().cast_const()) }
    }

    /// returns the Rust data attached with Env::new_object_with_data, or None if absent or a different type
    pub fn downcast_ref<T: Any + Send + Sync + 'static>(&self) -> Option<&T> {
        let ptr = unsafe {
            ffi::usagi_object_get_data_with_tag(
                self.inner.raw.as_ptr().cast_const(),
                rust_data_tag(),
            )
        };
        if ptr.is_null() {
            return None;
        }
        // only payloads tagged with RUST_DATA_TAG hold RustData; this handle's JNI global reference keeps it alive
        let holder = unsafe { &*ptr.cast::<RustData>() };
        holder.0.downcast_ref::<T>()
    }

    /// returns true if this object is an instance of class
    pub fn is_instance_of(&self, class: &Class<'_>) -> Result<bool, Error> {
        if !self.belongs_to_inner(class.as_object().vm_inner()) {
            return Err(Error::new(
                "instance check",
                "object and class belong to different vms",
            ));
        }
        let mut out = 0;
        let status = unsafe {
            ffi::usagi_object_is_instance_of(
                self.raw().as_ptr().cast_const(),
                class.as_object().raw().as_ptr().cast_const(),
                &mut out,
            )
        };
        if status != ffi::USAGI_OK {
            return Err(Error::from_native(
                "instance check",
                "failed to check object instance",
            ));
        }
        Ok(out != 0)
    }

    /// returns true if both handles refer to the same Java object
    pub fn is_same_object(&self, other: &Object<'_>) -> Result<bool, Error> {
        let mut out = 0;
        let status = unsafe {
            ffi::usagi_object_is_same(
                self.raw().as_ptr().cast_const(),
                other.raw().as_ptr().cast_const(),
                &mut out,
            )
        };
        if status != ffi::USAGI_OK {
            return Err(Error::from_native(
                "object equality",
                "failed to compare java objects",
            ));
        }
        Ok(out != 0)
    }

    pub(crate) fn kind(&self) -> ObjectKind {
        self.inner.kind
    }

    pub(crate) fn array_element_class(&self) -> Option<&str> {
        self.inner.array_element_class.as_deref()
    }

    pub(crate) fn class_name(&self) -> Option<&str> {
        self.inner.class_name.as_deref()
    }

    pub(crate) fn is_instance_of_name(&self, class_name: &str) -> bool {
        if class_name.contains('\0') {
            return false;
        }
        let name = encode_modified_utf8(class_name);
        let Ok(cname) = CString::from_vec_with_nul(name) else {
            return false;
        };
        let mut out = 0;
        let status = unsafe {
            ffi::usagi_object_is_instance_of_name(
                self.raw().as_ptr().cast_const(),
                cname.as_ptr(),
                &mut out,
            )
        };
        status == ffi::USAGI_OK && out != 0
    }

    pub(crate) fn is_class_assignable(&self, sub_class: &str, super_class: &str) -> bool {
        if sub_class.contains('\0') || super_class.contains('\0') {
            return false;
        }
        let Ok(sub) = CString::from_vec_with_nul(encode_modified_utf8(sub_class)) else {
            return false;
        };
        let Ok(sup) = CString::from_vec_with_nul(encode_modified_utf8(super_class)) else {
            return false;
        };
        let mut out = 0;
        let status = unsafe {
            ffi::usagi_class_is_assignable_from_names(
                self.raw().as_ptr().cast_const(),
                sub.as_ptr(),
                sup.as_ptr(),
                &mut out,
            )
        };
        status == ffi::USAGI_OK && out != 0
    }

    pub(crate) fn vm_inner(&self) -> &Arc<VmInner> {
        &self.inner.vm
    }

    pub(crate) fn belongs_to_inner(&self, vm: &Arc<VmInner>) -> bool {
        Arc::ptr_eq(&self.inner.vm, vm)
    }

    /// true when this object belongs to vm
    pub fn belongs_to(&self, vm: &Vm) -> bool {
        vm.same_vm(&self.inner.vm)
    }

    pub fn into_string(self) -> Result<JavaString<'env>, Error> {
        if self.inner.kind != ObjectKind::String {
            return Err(Error::new("object cast", "object is not a java string"));
        }
        Ok(JavaString::from_object(self))
    }

    pub fn into_class(self) -> Result<Class<'env>, Error> {
        if self.inner.kind != ObjectKind::Class {
            return Err(Error::new("object cast", "object is not a java class"));
        }
        Ok(Class::from_object(self))
    }

    pub fn into_array(self) -> Result<JavaArray<'env>, Error> {
        if !matches!(self.inner.kind, ObjectKind::Array(_)) {
            return Err(Error::new("object cast", "object is not a java array"));
        }
        Ok(JavaArray::from_object(self))
    }

    /// promotes a clone of this handle to GlobalRef
    pub fn to_global(&self) -> GlobalRef {
        GlobalRef {
            inner: Arc::clone(&self.inner),
        }
    }

    /// converts this handle into GlobalRef
    pub fn into_global(self) -> GlobalRef {
        GlobalRef { inner: self.inner }
    }
}

/// static java global reference that can be shared across threads
#[derive(Clone)]
pub struct GlobalRef {
    inner: Arc<OwnedObject>,
}

impl GlobalRef {
    pub fn belongs_to(&self, vm: &Vm) -> bool {
        vm.same_vm(&self.inner.vm)
    }

    /// binds this global reference to an attached Env as an Object
    pub fn as_object<'env>(&self, env: &'env Env<'_>) -> Result<Object<'env>, Error> {
        if !env.vm().same_vm(&self.inner.vm) {
            return Err(Error::new(
                "global reference",
                "global reference belongs to a different vm",
            ));
        }

        Ok(Object::from_owned(Arc::clone(&self.inner)))
    }

    /// binds this global reference as a Class if it refers to a java class
    pub fn as_class<'env>(&self, env: &'env Env<'_>) -> Result<Class<'env>, Error> {
        if self.inner.kind != ObjectKind::Class {
            return Err(Error::new(
                "global reference",
                "global reference is not a Java class",
            ));
        }

        Ok(Class::from_object(self.as_object(env)?))
    }

    /// binds this global reference as a JavaString if it refers to a Java string
    pub fn as_string<'env>(&self, env: &'env Env<'_>) -> Result<JavaString<'env>, Error> {
        if self.inner.kind != ObjectKind::String {
            return Err(Error::new(
                "global reference",
                "global reference is not a Java string",
            ));
        }

        Ok(JavaString::from_object(self.as_object(env)?))
    }

    /// binds this global reference as a JavaArray if it refers to a java array
    pub fn as_array<'env>(&self, env: &'env Env<'_>) -> Result<JavaArray<'env>, Error> {
        if !matches!(self.inner.kind, ObjectKind::Array(_)) {
            return Err(Error::new(
                "global reference",
                "global reference is not a java array",
            ));
        }

        Ok(JavaArray::from_object(self.as_object(env)?))
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use crate::Vm;

    #[test]
    fn objects_belong_only_to_their_vm() {
        let a = Vm::new().unwrap();
        let b = Vm::new().unwrap();

        let env_a = a.env().unwrap();
        let string = env_a.new_string("hi").unwrap();

        assert!(string.as_object().belongs_to(&a));
        assert!(!string.as_object().belongs_to(&b));
    }

    #[test]
    fn global_ref_works_across_threads_and_drops_on_detached_thread() {
        let vm = Arc::new(Vm::new().unwrap());
        let vm_worker = Arc::clone(&vm);

        let global = std::thread::spawn(move || {
            let guard = vm_worker.attach_current_thread().unwrap();
            guard.new_string("from worker").unwrap().into_global()
        })
        .join()
        .unwrap();

        let env = vm.env().unwrap();
        let bound = global.as_string(&env).unwrap();
        assert_eq!(bound.to_string_lossy().unwrap(), "from worker");
        drop(bound);

        std::thread::spawn(move || drop(global)).join().unwrap();
    }

    #[test]
    fn downcast_ref_ignores_non_rust_native_data_payload() {
        use std::ffi::c_void;

        unsafe extern "C" fn foreign_drop(ptr: *mut c_void) {
            drop(unsafe { Box::from_raw(ptr.cast::<u64>()) });
        }

        let vm = Vm::new().unwrap();
        let env = vm.env().unwrap();
        let cls = env.define_class("usagi/ForeignData").unwrap();
        let raw_payload = Box::into_raw(Box::new(0xDEAD_BEEF_u64)).cast::<c_void>();

        let raw_obj = unsafe {
            crate::ffi::usagi_vm_alloc_object(
                vm.raw_ptr(),
                cls.as_object().raw().as_ptr().cast_const(),
                raw_payload,
                Some(foreign_drop),
            )
        };
        let obj = super::Object::from_raw(Arc::clone(vm.inner()), raw_obj, "test", "alloc failed")
            .unwrap();

        assert!(obj.downcast_ref::<u64>().is_none());
    }
}
