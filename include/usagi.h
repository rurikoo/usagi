#ifndef USAGI_H
#define USAGI_H

#include <jni.h>
#include <stddef.h>
#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

#define USAGI_ABI_VERSION 2

typedef struct UsagiVm UsagiVm;
typedef struct UsagiObject UsagiObject;

enum {
  USAGI_OK = 0,
  USAGI_ERROR = -1,
  USAGI_BUFFER_TOO_SMALL = -2,
  USAGI_EXCEPTION = -3
};

typedef enum UsagiObjectKind {
  USAGI_OBJECT_KIND_OBJECT = 0,
  USAGI_OBJECT_KIND_CLASS = 1,
  USAGI_OBJECT_KIND_STRING = 2,
  USAGI_OBJECT_KIND_ARRAY = 3
} UsagiObjectKind;

typedef enum UsagiArrayKind {
  USAGI_ARRAY_KIND_NONE = 0,
  USAGI_ARRAY_KIND_BOOLEAN = 1,
  USAGI_ARRAY_KIND_BYTE = 2,
  USAGI_ARRAY_KIND_CHAR = 3,
  USAGI_ARRAY_KIND_SHORT = 4,
  USAGI_ARRAY_KIND_INT = 5,
  USAGI_ARRAY_KIND_LONG = 6,
  USAGI_ARRAY_KIND_FLOAT = 7,
  USAGI_ARRAY_KIND_DOUBLE = 8,
  USAGI_ARRAY_KIND_OBJECT = 9
} UsagiArrayKind;
/* create and destroy a VM */
UsagiVm *usagi_vm_create(void);
void usagi_vm_destroy(UsagiVm *vm);
void usagi_vm_shutdown(UsagiVm *vm);

/* access the JNI interfaces */
JavaVM *usagi_vm_get_java_vm(UsagiVm *vm);
JNIEnv *usagi_vm_get_jni_env(UsagiVm *vm);

/* thread lifecycle; out_attached is set to 1 only if this call attached the thread */
jint usagi_vm_attach_current_thread(UsagiVm *vm, JNIEnv **out_env,
                                    int *out_attached);

jint usagi_vm_detach_current_thread(UsagiVm *vm);

/* generate diagnostic stubs when libjnivm debug flag is enabled */
jint usagi_vm_generate_class_dump(UsagiVm *vm, const char *path);

/* class lookup returns an owned object handle */
UsagiObject *usagi_vm_find_class(UsagiVm *vm, const char *internal_name);

UsagiObject *usagi_vm_new_string_utf16(UsagiVm *vm, const uint16_t *units,
                                       size_t length);

/* releases the reference and the handle */
void usagi_object_destroy(UsagiObject *object);

int usagi_object_kind(const UsagiObject *object);
int usagi_object_array_kind(const UsagiObject *object);
const char *usagi_object_array_element_class(const UsagiObject *object);
const char *usagi_object_class_name(const UsagiObject *object);
jint usagi_object_is_instance_of_name(const UsagiObject *object,
                                      const char *class_name,
                                      int *out_is_instance);
jint usagi_object_is_instance_of(const UsagiObject *object,
                                 const UsagiObject *class_object,
                                 int *out_is_instance);
jint usagi_object_is_same(const UsagiObject *a, const UsagiObject *b,
                          int *out_is_same);
jint usagi_class_is_assignable_from_names(const UsagiObject *object,
                                          const char *sub_class_name,
                                          const char *super_class_name,
                                          int *out_is_assignable);
jint usagi_class_is_assignable_from(const UsagiObject *sub_class,
                                    const UsagiObject *super_class,
                                    int *out_is_assignable);
jint usagi_class_set_superclass(UsagiObject *class_object,
                                const UsagiObject *super_class);
jint usagi_class_add_interface(UsagiObject *class_object,
                               const UsagiObject *interface_class);
jint usagi_class_get_superclass(const UsagiObject *class_object,
                                UsagiObject **out_superclass);
jobject usagi_object_jobject(const UsagiObject *object);
jobject usagi_object_to_local_ref(JNIEnv *env, const UsagiObject *object);
UsagiObject *usagi_wrap_jobject(UsagiVm *vm, JNIEnv *env, jobject ref,
                                int expected_kind);

/* object allocation, constructors, and attached Rust data */
typedef void (*UsagiDataDrop)(void *data);
/* allocates an instance of class_object with optional opaque data
   when drop is non-NULL, takes ownership of data on both success and failure
   (calling drop(data) before returning NULL on error); when drop is NULL,
   the caller retains ownership of data */
UsagiObject *usagi_vm_alloc_object(UsagiVm *vm, const UsagiObject *class_object,
                                   void *data, UsagiDataDrop drop);
/* allocates an instance of class_object with opaque data tagged by a caller-chosen
   pointer identity (such as the address of a static) */
UsagiObject *usagi_vm_alloc_object_tagged(UsagiVm *vm,
                                          const UsagiObject *class_object,
                                          void *data, const void *tag,
                                          UsagiDataDrop drop);
UsagiObject *usagi_vm_new_object(UsagiVm *vm, const UsagiObject *class_object,
                                 const char *signature, jvalue *args);
void *usagi_object_get_data(const UsagiObject *object);
/* returns the attached data pointer only if its tag equals expected_tag;
   otherwise returns NULL */
void *usagi_object_get_data_with_tag(const UsagiObject *object,
                                     const void *expected_tag);

jint usagi_string_utf16_length(const UsagiObject *object, size_t *out_length);

jint usagi_string_copy_utf16(const UsagiObject *object, uint16_t *buffer,
                             size_t capacity, size_t *out_length);

/* arrays */
UsagiObject *usagi_vm_new_primitive_array(UsagiVm *vm, int array_kind,
                                          size_t length);
UsagiObject *usagi_vm_new_object_array(UsagiVm *vm, size_t length,
                                       const UsagiObject *element_class,
                                       const UsagiObject *init);
jint usagi_array_length(const UsagiObject *array, size_t *out_length);
jint usagi_object_array_get(const UsagiObject *array, size_t index,
                            UsagiObject **out_element);
jint usagi_object_array_set(UsagiObject *array, size_t index,
                            const UsagiObject *value);
jint usagi_array_get_region(const UsagiObject *array, int element_kind,
                            size_t start, size_t length, void *buffer);
jint usagi_array_set_region(UsagiObject *array, int element_kind,
                            size_t start, size_t length, const void *buffer);
jint usagi_array_get_elements(UsagiObject *array, int element_kind,
                              void **out_ptr, jboolean *out_is_copy);
jint usagi_array_release_elements(UsagiObject *array, int element_kind,
                                  void *ptr, jint mode);

/* direct ByteBuffer */
UsagiObject *usagi_vm_new_direct_byte_buffer(UsagiVm *vm, void *address,
                                             jlong capacity);
jint usagi_direct_buffer_address(const UsagiObject *buffer, void **out_address);
jint usagi_direct_buffer_capacity(const UsagiObject *buffer,
                                  jlong *out_capacity);

/* jmethodID, or NULL on failure; outputs declaring class when non-NULL */
void *usagi_class_get_method(const UsagiObject *class_object, const char *name,
                             const char *signature, int is_static,
                             UsagiObject **out_declaring_class);

/* looks up a RegisterNatives function pointer, or returns NULL if unregistered */
void *usagi_class_get_native_method(const UsagiObject *class_object,
                                    const char *name, const char *signature);

/* return_kind: JNI type char of the return type
   out_object_kind: UsagiObjectKind for L / [ results */
jint usagi_call_method(const UsagiObject *class_object,
                       const UsagiObject *receiver, void *method_id,
                       int is_static, char return_kind, jvalue *args,
                       jvalue *out_value, int out_object_kind,
                       UsagiObject **out_object);

/* fields: non-creating lookup that also outputs the declaring class handle
   when out_declaring_class is non-NULL */
void *usagi_class_get_field(const UsagiObject *class_object, const char *name,
                            const char *signature, int is_static,
                            UsagiObject **out_declaring_class);
jint usagi_field_get(const UsagiObject *class_object,
                     const UsagiObject *receiver, void *field_id, int is_static,
                     char field_kind, jvalue *out_value, int out_object_kind,
                     UsagiObject **out_object);
jint usagi_field_set(const UsagiObject *class_object,
                     const UsagiObject *receiver, void *field_id, int is_static,
                     char field_kind, jvalue value);

/* rust callback that receives JNIEnv, receiver (NULL for static), and
   arguments, and writes the return value */
typedef jint (*UsagiMethodCallback)(void *user_data, JNIEnv *env,
                                    jobject receiver, const jvalue *args,
                                    jvalue *out_value);

/* frees user_data; called when the method is replaced or the VM is destroyed */
typedef void (*UsagiMethodDrop)(void *user_data);

/* registers or replaces a method; takes ownership of user_data on every path;
   fails if the VM is shutting down */
jint usagi_class_register_method(UsagiObject *class_object, const char *name,
                                 const char *signature, int is_static,
                                 char return_kind, void *user_data,
                                 UsagiMethodCallback callback,
                                 UsagiMethodDrop drop);

/* registers or replaces a field getter/setter; takes ownership of user_data on
   every path; fails if the VM is shutting down */
jint usagi_class_register_field(UsagiObject *class_object, const char *name,
                                const char *signature, int is_static,
                                int is_setter, char field_kind, void *user_data,
                                UsagiMethodCallback callback,
                                UsagiMethodDrop drop);

/* sets the thread-local native error message, used by Rust callbacks */
void usagi_set_error(const char *message);

/* error from the last failed call on this thread */
const char *usagi_last_error(void);

#ifdef __cplusplus
}
#endif

#endif /* USAGI_H */
