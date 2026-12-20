#include "internal.hpp"

#include <algorithm>
#include <limits>
#include <mutex>
#include <unordered_map>
#include <unordered_set>
#include <vector>

namespace usagi {

namespace {

struct ClassHierarchy {
  std::mutex mtx;
  std::weak_ptr<jnivm::Class> super;
  std::vector<std::weak_ptr<jnivm::Class>> interfaces;
};

std::mutex hierarchies_mtx;
std::unordered_map<
    const jnivm::VM *,
    std::unordered_map<const jnivm::Class *, std::shared_ptr<ClassHierarchy>>>
    vm_hierarchies;

struct DataOwner {
  void *data;
  UsagiDataDrop drop;
  bool released = false;

  ~DataOwner() {
    if (!released && drop && data) {
      drop(data);
    }
  }

  void release() noexcept { released = true; }
};

bool has_base_class_recursive(
    jnivm::ENV *jenv, const jnivm::Class *cur, const jnivm::Class *target,
    std::unordered_set<const jnivm::Class *> &visited) {
  if (!cur || !target) {
    return false;
  }
  if (cur == target) {
    return true;
  }
  if (!visited.insert(cur).second) {
    return false;
  }
  if (cur->baseclasses) {
    for (const auto &base : cur->baseclasses(jenv)) {
      if (base &&
          has_base_class_recursive(jenv, base.get(), target, visited)) {
        return true;
      }
    }
  }
  return false;
}

std::shared_ptr<ClassHierarchy>
find_hierarchy(const jnivm::VM *vm, const jnivm::Class *cl) {
  std::lock_guard<std::mutex> lock(hierarchies_mtx);
  auto vit = vm_hierarchies.find(vm);
  if (vit == vm_hierarchies.end()) {
    return nullptr;
  }
  auto cit = vit->second.find(cl);
  return cit == vit->second.end() ? nullptr : cit->second;
}

std::shared_ptr<ClassHierarchy>
ensure_hierarchy_unlocked(const std::shared_ptr<jnivm::VM> &vm,
                          const std::shared_ptr<jnivm::Class> &cl) {
  if (auto h = find_hierarchy(vm.get(), cl.get())) {
    return h;
  }
  std::lock_guard<std::mutex> vlock(vm->mtx);
  init_class_hierarchy_locked(vm.get(), cl);
  return find_hierarchy(vm.get(), cl.get());
}

UsagiArrayKind detect_array_kind(jnivm::Object *obj) noexcept {
  if (dynamic_cast<jnivm::impl::Array<jboolean> *>(obj)) {
    return USAGI_ARRAY_KIND_BOOLEAN;
  }
  if (dynamic_cast<jnivm::impl::Array<jbyte> *>(obj)) {
    return USAGI_ARRAY_KIND_BYTE;
  }
  if (dynamic_cast<jnivm::impl::Array<jchar> *>(obj)) {
    return USAGI_ARRAY_KIND_CHAR;
  }
  if (dynamic_cast<jnivm::impl::Array<jshort> *>(obj)) {
    return USAGI_ARRAY_KIND_SHORT;
  }
  if (dynamic_cast<jnivm::impl::Array<jint> *>(obj)) {
    return USAGI_ARRAY_KIND_INT;
  }
  if (dynamic_cast<jnivm::impl::Array<jlong> *>(obj)) {
    return USAGI_ARRAY_KIND_LONG;
  }
  if (dynamic_cast<jnivm::impl::Array<jfloat> *>(obj)) {
    return USAGI_ARRAY_KIND_FLOAT;
  }
  if (dynamic_cast<jnivm::impl::Array<jdouble> *>(obj)) {
    return USAGI_ARRAY_KIND_DOUBLE;
  }
  if (dynamic_cast<jnivm::impl::Array<jnivm::Object> *>(obj)) {
    return USAGI_ARRAY_KIND_OBJECT;
  }
  return USAGI_ARRAY_KIND_NONE;
}

} // namespace

UsagiObject *make_object_handle(const std::shared_ptr<jnivm::VM> &vm,
                                JNIEnv *env, jobject ref,
                                UsagiObjectKind expected_kind) {
  if (!vm || !env || !ref) {
    set_error("invalid VM, JNI environment, or object reference");
    return nullptr;
  }

  auto *jenv = jnivm::ENV::FromJNIEnv(env);
  std::shared_ptr<jnivm::Object> unpacked =
      jnivm::JNITypes<std::shared_ptr<jnivm::Object>>::JNICast(jenv, ref);
  if (!unpacked) {
    set_error("null or invalid JNI object reference");
    return nullptr;
  }

  UsagiObjectKind actual_kind = USAGI_OBJECT_KIND_OBJECT;
  UsagiArrayKind array_kind = USAGI_ARRAY_KIND_NONE;
  std::string array_element_class;
  std::string class_name;
  void *rust_data = nullptr;
  const void *rust_data_tag = nullptr;

  if (auto *cls = dynamic_cast<jnivm::Class *>(unpacked.get())) {
    actual_kind = USAGI_OBJECT_KIND_CLASS;
    class_name = cls->nativeprefix;
  } else if (dynamic_cast<jnivm::String *>(unpacked.get())) {
    actual_kind = USAGI_OBJECT_KIND_STRING;
  } else if (dynamic_cast<jnivm::impl::Array<void> *>(unpacked.get())) {
    actual_kind = USAGI_OBJECT_KIND_ARRAY;
    array_kind = detect_array_kind(unpacked.get());
    if (array_kind == USAGI_ARRAY_KIND_OBJECT) {
      if (auto arr_cls = unpacked->clazz.lock()) {
        const std::string &name = arr_cls->nativeprefix;
        if (name.size() >= 3 && name[0] == '[' && name[1] == 'L' &&
            name.back() == ';') {
          array_element_class = name.substr(2, name.size() - 3);
        } else if (name.size() >= 2 && name[0] == '[') {
          array_element_class = name.substr(1);
        }
      }
    }
  } else if (auto *data_obj = dynamic_cast<DataObject *>(unpacked.get())) {
    rust_data = data_obj->data;
    rust_data_tag = data_obj->tag;
  }

  if (expected_kind == USAGI_OBJECT_KIND_CLASS &&
      actual_kind != USAGI_OBJECT_KIND_CLASS) {
    set_error("object is not a java class");
    return nullptr;
  }
  if (expected_kind == USAGI_OBJECT_KIND_STRING &&
      actual_kind != USAGI_OBJECT_KIND_STRING) {
    set_error("object is not a java/lang/String");
    return nullptr;
  }
  if (expected_kind == USAGI_OBJECT_KIND_ARRAY &&
      (actual_kind != USAGI_OBJECT_KIND_ARRAY ||
       array_kind == USAGI_ARRAY_KIND_NONE)) {
    set_error("object is not a java array");
    return nullptr;
  }

  jobject global_ref = env->NewGlobalRef(ref);
  if (!global_ref) {
    take_exception(env);
    set_error_if_empty("failed to create global JNI reference");
    return nullptr;
  }

  auto handle = std::make_unique<UsagiObject>();
  handle->owner = vm;
  handle->global_ref = global_ref;
  handle->kind = actual_kind;
  handle->array_kind = array_kind;
  handle->array_element_class = std::move(array_element_class);
  handle->class_name = std::move(class_name);
  handle->rust_data = rust_data;
  handle->rust_data_tag = rust_data_tag;
  return handle.release();
}

bool has_base_class_safe(jnivm::ENV *jenv, const jnivm::Class *cur,
                         const jnivm::Class *target) {
  std::unordered_set<const jnivm::Class *> visited;
  return has_base_class_recursive(jenv, cur, target, visited);
}

bool is_instance_of_safe(JNIEnv *env, jobject obj, jclass cls) {
  if (!env || !obj || !cls) {
    return false;
  }
  jclass obj_cls = env->GetObjectClass(obj);
  if (!obj_cls) {
    return false;
  }
  LocalRefGuard guard{env, obj_cls};
  return env->IsAssignableFrom(obj_cls, cls) != JNI_FALSE;
}

std::shared_ptr<jnivm::Class>
find_class_no_create(const std::shared_ptr<jnivm::VM> &vm,
                     const char *class_name) {
  if (!vm || !class_name || class_name[0] == '\0') {
    return nullptr;
  }
  std::lock_guard<std::mutex> lock(vm->mtx);
  auto it = vm->classes.find(class_name);
  if (it == vm->classes.end()) {
    return nullptr;
  }
  init_class_hierarchy_locked(vm.get(), it->second);
  return it->second;
}

void init_class_hierarchy_locked(jnivm::VM *vm,
                                 const std::shared_ptr<jnivm::Class> &cl) {
  if (!vm || !cl) {
    return;
  }
  if (cl->nativeprefix == "java/lang/Object" ||
      (!cl->nativeprefix.empty() && cl->nativeprefix[0] == '[')) {
    return;
  }
  auto *uvm = dynamic_cast<UsagiJniVm *>(vm);
  if (!uvm || !uvm->object_class) {
    return;
  }
  std::shared_ptr<ClassHierarchy> h;
  {
    std::lock_guard<std::mutex> lock(hierarchies_mtx);
    auto &cls_map = vm_hierarchies[vm];
    if (cls_map.find(cl.get()) != cls_map.end()) {
      return;
    }
    h = std::make_shared<ClassHierarchy>();
    h->super = uvm->object_class;
    cls_map.emplace(cl.get(), h);
  }
  std::lock_guard<std::mutex> clock(cl->mtx);
  cl->baseclasses = [h](jnivm::ENV *) {
    std::lock_guard<std::mutex> hlock(h->mtx);
    std::vector<std::shared_ptr<jnivm::Class>> out;
    out.reserve(1 + h->interfaces.size());
    out.push_back(h->super.lock());
    for (const auto &w : h->interfaces) {
      if (auto iface = w.lock()) {
        out.push_back(std::move(iface));
      }
    }
    return out;
  };
}

void clear_class_hierarchies_for_vm(const jnivm::VM *vm) noexcept {
  if (!vm) {
    return;
  }
  std::lock_guard<std::mutex> lock(hierarchies_mtx);
  vm_hierarchies.erase(vm);
}

} // namespace usagi

extern "C" {

UsagiObject *usagi_vm_new_string_utf16(UsagiVm *vm, const uint16_t *units,
                                       size_t length) {
  return usagi::catch_to_ptr<UsagiObject>(
      [&]() -> UsagiObject * {
        if (!usagi::valid_vm(vm)) {
          return nullptr;
        }

        if (length > static_cast<size_t>(std::numeric_limits<jsize>::max())) {
          usagi::set_error("string exceeds maximum JNI length");
          return nullptr;
        }

        if (length != 0 && !units) {
          usagi::set_error("null UTF-16 buffer with nonzero length");
          return nullptr;
        }

        JNIEnv *env = usagi::current_env(vm);
        if (!env) {
          return nullptr;
        }

        static_assert(sizeof(jchar) == sizeof(uint16_t));

        const jchar empty = 0;
        const jchar *chars =
            length == 0 ? &empty : reinterpret_cast<const jchar *>(units);

        jstring local = env->NewString(chars, static_cast<jsize>(length));
        if (!local) {
          usagi::take_exception(env);
          usagi::set_error_if_empty("NewString returned null");
          return nullptr;
        }

        usagi::LocalRefGuard guard{env, local};
        UsagiObject *object = usagi::make_object_handle(
            vm->inner, env, local, USAGI_OBJECT_KIND_STRING);

        if (object) {
          usagi::clear_error();
        }
        return object;
      },
      "unexpected exception creating Java string");
}

void usagi_object_destroy(UsagiObject *object) {
  if (!object) {
    return;
  }

  try {
    if (object->owner && object->global_ref) {
      JavaVM *java_vm = object->owner->GetJavaVM();
      if (java_vm) {
        JNIEnv *env = nullptr;
        bool attached_here = false;

        const jint status =
            java_vm->GetEnv(reinterpret_cast<void **>(&env), JNI_VERSION_1_6);
        if (status != JNI_OK || !env) {
          if (java_vm->AttachCurrentThread(&env, nullptr) == JNI_OK && env) {
            attached_here = true;
          }
        }

        if (env) {
          env->DeleteGlobalRef(object->global_ref);
          object->global_ref = nullptr;
        }

        if (attached_here) {
          java_vm->DetachCurrentThread();
        }
      }
    }
  } catch (...) {
    // destructors must never throw
  }

  delete object;
}

int usagi_object_kind(const UsagiObject *object) {
  return object ? static_cast<int>(object->kind) : -1;
}

int usagi_object_array_kind(const UsagiObject *object) {
  return object ? static_cast<int>(object->array_kind) : USAGI_ARRAY_KIND_NONE;
}

const char *usagi_object_array_element_class(const UsagiObject *object) {
  if (!object || object->array_element_class.empty()) {
    return nullptr;
  }
  return object->array_element_class.c_str();
}

const char *usagi_object_class_name(const UsagiObject *object) {
  if (!object || object->class_name.empty()) {
    return nullptr;
  }
  return object->class_name.c_str();
}

void *usagi_object_get_data(const UsagiObject *object) {
  return object ? object->rust_data : nullptr;
}

void *usagi_object_get_data_with_tag(const UsagiObject *object,
                                     const void *expected_tag) {
  if (!object || !object->rust_data ||
      object->rust_data_tag != expected_tag) {
    return nullptr;
  }
  return object->rust_data;
}

jint usagi_object_is_instance_of(const UsagiObject *object,
                                 const UsagiObject *class_object,
                                 int *out_is_instance) {
  if (out_is_instance) {
    *out_is_instance = 0;
  }
  return usagi::catch_to_status(
      [&]() -> jint {
        if (!usagi::valid_object(object) ||
            !usagi::valid_object(class_object) || !out_is_instance) {
          usagi::set_error("invalid object, class, or output pointer");
          return USAGI_ERROR;
        }
        if (class_object->kind != USAGI_OBJECT_KIND_CLASS) {
          usagi::set_error("target is not a Java class");
          return USAGI_ERROR;
        }
        if (object->owner != class_object->owner) {
          usagi::set_error("object and class belong to different VMs");
          return USAGI_ERROR;
        }
        JNIEnv *env = usagi::current_env(object->owner);
        if (!env) {
          return USAGI_ERROR;
        }
        if (class_object->class_name == "java/lang/Object") {
          *out_is_instance = 1;
        } else {
          *out_is_instance =
              usagi::is_instance_of_safe(
                  env, object->global_ref,
                  static_cast<jclass>(class_object->global_ref))
                  ? 1
                  : 0;
        }
        usagi::clear_error();
        return USAGI_OK;
      },
      "unexpected exception checking Java object instance");
}

jint usagi_object_is_same(const UsagiObject *a, const UsagiObject *b,
                          int *out_is_same) {
  if (out_is_same) {
    *out_is_same = 0;
  }
  return usagi::catch_to_status(
      [&]() -> jint {
        if (!usagi::valid_object(a) || !usagi::valid_object(b) ||
            !out_is_same) {
          usagi::set_error("invalid object or output pointer");
          return USAGI_ERROR;
        }
        if (a->owner != b->owner) {
          *out_is_same = 0;
          usagi::clear_error();
          return USAGI_OK;
        }
        JNIEnv *env = usagi::current_env(a->owner);
        if (!env) {
          return USAGI_ERROR;
        }
        *out_is_same = env->IsSameObject(a->global_ref, b->global_ref) ? 1 : 0;
        usagi::clear_error();
        return USAGI_OK;
      },
      "unexpected exception comparing Java objects");
}

jint usagi_class_is_assignable_from(const UsagiObject *sub_class,
                                    const UsagiObject *super_class,
                                    int *out_is_assignable) {
  if (out_is_assignable) {
    *out_is_assignable = 0;
  }
  return usagi::catch_to_status(
      [&]() -> jint {
        if (!usagi::valid_object(sub_class) ||
            !usagi::valid_object(super_class) || !out_is_assignable) {
          usagi::set_error("invalid class or output pointer");
          return USAGI_ERROR;
        }
        if (sub_class->kind != USAGI_OBJECT_KIND_CLASS ||
            super_class->kind != USAGI_OBJECT_KIND_CLASS) {
          usagi::set_error("argument is not a Java class");
          return USAGI_ERROR;
        }
        if (sub_class->owner != super_class->owner) {
          usagi::set_error("classes belong to different VMs");
          return USAGI_ERROR;
        }
        JNIEnv *env = usagi::current_env(sub_class->owner);
        if (!env) {
          return USAGI_ERROR;
        }
        if (super_class->class_name == "java/lang/Object") {
          *out_is_assignable = 1;
        } else {
          *out_is_assignable =
              env->IsAssignableFrom(
                  static_cast<jclass>(sub_class->global_ref),
                  static_cast<jclass>(super_class->global_ref))
                  ? 1
                  : 0;
        }
        usagi::clear_error();
        return USAGI_OK;
      },
      "unexpected exception checking class assignability");
}

jint usagi_class_set_superclass(UsagiObject *class_object,
                                const UsagiObject *super_class) {
  return usagi::catch_to_status(
      [&]() -> jint {
        if (!usagi::valid_object(class_object) ||
            !usagi::valid_object(super_class)) {
          return USAGI_ERROR;
        }
        if (class_object->kind != USAGI_OBJECT_KIND_CLASS ||
            super_class->kind != USAGI_OBJECT_KIND_CLASS) {
          usagi::set_error("argument is not a Java class");
          return USAGI_ERROR;
        }
        if (class_object->owner != super_class->owner) {
          usagi::set_error("superclass belongs to a different vm");
          return USAGI_ERROR;
        }
        if (class_object->class_name == "java/lang/Object") {
          usagi::set_error("cannot set superclass on java/lang/Object");
          return USAGI_ERROR;
        }
        if ((!class_object->class_name.empty() &&
             class_object->class_name[0] == '[') ||
            (!super_class->class_name.empty() &&
             super_class->class_name[0] == '[')) {
          usagi::set_error("array classes cannot participate in inheritance");
          return USAGI_ERROR;
        }

        JNIEnv *env = usagi::current_env(class_object->owner);
        if (!env) {
          return USAGI_ERROR;
        }
        auto *jenv = jnivm::ENV::FromJNIEnv(env);
        auto cl = jnivm::JNITypes<std::shared_ptr<jnivm::Class>>::JNICast(
            jenv, static_cast<jclass>(class_object->global_ref));
        auto sup = jnivm::JNITypes<std::shared_ptr<jnivm::Class>>::JNICast(
            jenv, static_cast<jclass>(super_class->global_ref));
        if (!cl || !sup) {
          usagi::set_error("jnivm could not resolve class");
          return USAGI_ERROR;
        }
        if (cl == sup) {
          usagi::set_error("class cannot extend itself");
          return USAGI_ERROR;
        }
        auto *uvm = dynamic_cast<usagi::UsagiJniVm *>(class_object->owner.get());
        if (!uvm) {
          usagi::set_error("invalid VM instance");
          return USAGI_ERROR;
        }
        std::lock_guard<std::mutex> mlock(uvm->hierarchy_mutation_mtx);
        if (usagi::has_base_class_safe(jenv, sup.get(), cl.get())) {
          usagi::set_error("inheritance cycle detected");
          return USAGI_ERROR;
        }

        auto h = usagi::ensure_hierarchy_unlocked(class_object->owner, cl);
        if (!h) {
          usagi::set_error("failed to resolve class hierarchy");
          return USAGI_ERROR;
        }
        {
          std::lock_guard<std::mutex> hlock(h->mtx);
          h->super = sup;
        }
        usagi::clear_error();
        return USAGI_OK;
      },
      "unexpected exception setting superclass");
}

jint usagi_class_add_interface(UsagiObject *class_object,
                               const UsagiObject *interface_class) {
  return usagi::catch_to_status(
      [&]() -> jint {
        if (!usagi::valid_object(class_object) ||
            !usagi::valid_object(interface_class)) {
          return USAGI_ERROR;
        }
        if (class_object->kind != USAGI_OBJECT_KIND_CLASS ||
            interface_class->kind != USAGI_OBJECT_KIND_CLASS) {
          usagi::set_error("argument is not a Java class");
          return USAGI_ERROR;
        }
        if (class_object->owner != interface_class->owner) {
          usagi::set_error("interface belongs to a different vm");
          return USAGI_ERROR;
        }
        if (class_object->class_name == "java/lang/Object") {
          usagi::set_error("cannot add interface to java/lang/Object");
          return USAGI_ERROR;
        }
        if ((!class_object->class_name.empty() &&
             class_object->class_name[0] == '[') ||
            (!interface_class->class_name.empty() &&
             interface_class->class_name[0] == '[')) {
          usagi::set_error("array classes cannot participate in inheritance");
          return USAGI_ERROR;
        }

        JNIEnv *env = usagi::current_env(class_object->owner);
        if (!env) {
          return USAGI_ERROR;
        }
        auto *jenv = jnivm::ENV::FromJNIEnv(env);
        auto cl = jnivm::JNITypes<std::shared_ptr<jnivm::Class>>::JNICast(
            jenv, static_cast<jclass>(class_object->global_ref));
        auto iface = jnivm::JNITypes<std::shared_ptr<jnivm::Class>>::JNICast(
            jenv, static_cast<jclass>(interface_class->global_ref));
        if (!cl || !iface) {
          usagi::set_error("jnivm could not resolve class");
          return USAGI_ERROR;
        }
        if (cl == iface) {
          usagi::set_error("class cannot implement itself");
          return USAGI_ERROR;
        }
        auto *uvm = dynamic_cast<usagi::UsagiJniVm *>(class_object->owner.get());
        if (!uvm) {
          usagi::set_error("invalid VM instance");
          return USAGI_ERROR;
        }
        std::lock_guard<std::mutex> mlock(uvm->hierarchy_mutation_mtx);
        if (usagi::has_base_class_safe(jenv, iface.get(), cl.get())) {
          usagi::set_error("inheritance cycle detected");
          return USAGI_ERROR;
        }

        auto h = usagi::ensure_hierarchy_unlocked(class_object->owner, cl);
        if (!h) {
          usagi::set_error("failed to resolve class hierarchy");
          return USAGI_ERROR;
        }
        {
          std::lock_guard<std::mutex> hlock(h->mtx);
          bool already_present = false;
          h->interfaces.erase(
              std::remove_if(h->interfaces.begin(), h->interfaces.end(),
                             [&](const std::weak_ptr<jnivm::Class> &w) {
                               auto locked = w.lock();
                               if (!locked) {
                                 return true;
                               }
                               if (locked == iface) {
                                 already_present = true;
                               }
                               return false;
                             }),
              h->interfaces.end());
          if (!already_present) {
            h->interfaces.push_back(iface);
          }
        }
        usagi::clear_error();
        return USAGI_OK;
      },
      "unexpected exception adding interface");
}

jint usagi_class_get_superclass(const UsagiObject *class_object,
                                UsagiObject **out_superclass) {
  if (out_superclass) {
    *out_superclass = nullptr;
  }
  return usagi::catch_to_status(
      [&]() -> jint {
        if (!usagi::valid_object(class_object) || !out_superclass) {
          usagi::set_error("invalid class or output pointer");
          return USAGI_ERROR;
        }
        if (class_object->kind != USAGI_OBJECT_KIND_CLASS) {
          usagi::set_error("object is not a Java class");
          return USAGI_ERROR;
        }
        JNIEnv *env = usagi::current_env(class_object->owner);
        if (!env) {
          return USAGI_ERROR;
        }
        jclass sup =
            env->GetSuperclass(static_cast<jclass>(class_object->global_ref));
        if (usagi::take_exception(env)) {
          usagi::set_error_if_empty("GetSuperclass threw an exception");
          return USAGI_ERROR;
        }
        if (sup) {
          // jnivm GetSuperclass returns a raw Class* without pushing a local reference.
          UsagiObject *handle = usagi::make_object_handle(
              class_object->owner, env, sup, USAGI_OBJECT_KIND_CLASS);
          if (!handle) {
            return USAGI_ERROR;
          }
          *out_superclass = handle;
        }
        usagi::clear_error();
        return USAGI_OK;
      },
      "unexpected exception getting superclass");
}

UsagiObject *usagi_vm_alloc_object_tagged(UsagiVm *vm,
                                          const UsagiObject *class_object,
                                          void *data, const void *tag,
                                          UsagiDataDrop drop) {
  usagi::DataOwner owner{data, drop};
  return usagi::catch_to_ptr<UsagiObject>(
      [&]() -> UsagiObject * {
        if (!usagi::valid_vm(vm) || !usagi::valid_object(class_object)) {
          return nullptr;
        }
        if (class_object->kind != USAGI_OBJECT_KIND_CLASS) {
          usagi::set_error("object is not a Java class");
          return nullptr;
        }
        if (class_object->owner != vm->inner) {
          usagi::set_error("class belongs to a different vm");
          return nullptr;
        }
        if (!class_object->class_name.empty() &&
            class_object->class_name[0] == '[') {
          usagi::set_error("cannot allocate array class with alloc_object");
          return nullptr;
        }
        if (data && (class_object->class_name == "java/lang/Class" ||
                     class_object->class_name == "java/lang/String")) {
          usagi::set_error(
              "cannot attach custom Rust data to builtin Class or String");
          return nullptr;
        }

        JNIEnv *env = usagi::current_env(vm);
        if (!env) {
          return nullptr;
        }
        auto *jenv = jnivm::ENV::FromJNIEnv(env);
        auto cl = jnivm::JNITypes<std::shared_ptr<jnivm::Class>>::JNICast(
            jenv, static_cast<jclass>(class_object->global_ref));
        if (!cl) {
          usagi::set_error("jnivm could not resolve class");
          return nullptr;
        }

        std::shared_ptr<jnivm::Object> instance;
        if (data) {
          auto data_obj = std::make_shared<usagi::DataObject>(data, tag, drop);
          owner.release();
          data_obj->clazz = cl;
          instance = std::move(data_obj);
        } else if (cl->Instantiate) {
          instance = cl->Instantiate(jenv);
        } else {
          instance = std::make_shared<jnivm::Object>();
          instance->clazz = cl;
        }

        if (!instance) {
          usagi::set_error("failed to allocate Java object");
          return nullptr;
        }

        jobject local =
            jnivm::JNITypes<std::shared_ptr<jnivm::Object>>::ToJNIType(
                jenv, instance);
        if (!local) {
          usagi::set_error("failed to convert allocated object to JNI ref");
          return nullptr;
        }

        usagi::LocalRefGuard guard{env, local};
        UsagiObject *handle = usagi::make_object_handle(
            vm->inner, env, local, USAGI_OBJECT_KIND_OBJECT);
        if (handle) {
          usagi::clear_error();
        }
        return handle;
      },
      "unexpected exception allocating Java object");
}

UsagiObject *usagi_vm_alloc_object(UsagiVm *vm, const UsagiObject *class_object,
                                   void *data, UsagiDataDrop drop) {
  return usagi_vm_alloc_object_tagged(vm, class_object, data, nullptr, drop);
}

UsagiObject *usagi_vm_new_object(UsagiVm *vm, const UsagiObject *class_object,
                                 const char *signature, jvalue *args) {
  return usagi::catch_to_ptr<UsagiObject>(
      [&]() -> UsagiObject * {
        if (!usagi::valid_vm(vm) || !usagi::valid_object(class_object)) {
          return nullptr;
        }
        if (class_object->kind != USAGI_OBJECT_KIND_CLASS) {
          usagi::set_error("object is not a Java class");
          return nullptr;
        }
        if (class_object->owner != vm->inner) {
          usagi::set_error("class belongs to a different vm");
          return nullptr;
        }
        if (!signature || signature[0] == '\0') {
          usagi::set_error("invalid constructor signature");
          return nullptr;
        }

        JNIEnv *env = usagi::current_env(vm);
        if (!env) {
          return nullptr;
        }

        jclass cls = static_cast<jclass>(class_object->global_ref);
        jmethodID ctor = env->GetMethodID(cls, "<init>", signature);
        if (!ctor) {
          usagi::take_exception(env);
          usagi::set_error_if_empty("constructor lookup returned null");
          return nullptr;
        }

        jobject local = nullptr;
        bool threw = false;
        std::string what;
        try {
          local = env->NewObjectA(cls, ctor, args);
        } catch (const std::exception &e) {
          threw = true;
          what = e.what();
        } catch (...) {
          threw = true;
        }

        usagi::LocalRefGuard guard{env, local};
        const bool pending = usagi::take_exception(env);
        if (threw || pending) {
          if (!what.empty()) {
            usagi::set_error(what.c_str());
          } else if (usagi::current_error().empty()) {
            usagi::set_error("java constructor threw an exception");
          }
          return nullptr;
        }

        if (!local) {
          usagi::set_error("NewObjectA returned null (constructor may not be registered)");
          return nullptr;
        }

        UsagiObject *handle = usagi::make_object_handle(
            vm->inner, env, local, USAGI_OBJECT_KIND_OBJECT);
        if (handle) {
          usagi::clear_error();
        }
        return handle;
      },
      "unexpected exception constructing Java object");
}

jint usagi_object_is_instance_of_name(const UsagiObject *object,
                                      const char *class_name,
                                      int *out_is_instance) {
  if (out_is_instance) {
    *out_is_instance = 0;
  }
  return usagi::catch_to_status(
      [&]() -> jint {
        if (!usagi::valid_object(object) || !class_name ||
            class_name[0] == '\0' || !out_is_instance) {
          usagi::set_error("invalid object, class name, or output pointer");
          return USAGI_ERROR;
        }
        JNIEnv *env = usagi::current_env(object->owner);
        if (!env) {
          return USAGI_ERROR;
        }
        auto target_cl = usagi::find_class_no_create(object->owner, class_name);
        if (!target_cl) {
          *out_is_instance = 0;
          usagi::clear_error();
          return USAGI_OK;
        }
        auto *jenv = jnivm::ENV::FromJNIEnv(env);
        jclass target = jnivm::JNITypes<std::shared_ptr<jnivm::Class>>::ToJNIType(
            jenv, target_cl);
        usagi::LocalRefGuard target_guard{env, target};
        *out_is_instance =
            usagi::is_instance_of_safe(env, object->global_ref, target) ? 1 : 0;
        usagi::clear_error();
        return USAGI_OK;
      },
      "unexpected exception checking Java object class");
}

jint usagi_class_is_assignable_from_names(const UsagiObject *object,
                                          const char *sub_class_name,
                                          const char *super_class_name,
                                          int *out_is_assignable) {
  if (out_is_assignable) {
    *out_is_assignable = 0;
  }
  return usagi::catch_to_status(
      [&]() -> jint {
        if (!usagi::valid_object(object) || !sub_class_name ||
            sub_class_name[0] == '\0' || !super_class_name ||
            super_class_name[0] == '\0' || !out_is_assignable) {
          usagi::set_error("invalid object, class name, or output pointer");
          return USAGI_ERROR;
        }
        JNIEnv *env = usagi::current_env(object->owner);
        if (!env) {
          return USAGI_ERROR;
        }
        auto sub_cl = usagi::find_class_no_create(object->owner, sub_class_name);
        auto sup_cl =
            usagi::find_class_no_create(object->owner, super_class_name);
        if (!sub_cl || !sup_cl) {
          *out_is_assignable = 0;
          usagi::clear_error();
          return USAGI_OK;
        }
        auto *jenv = jnivm::ENV::FromJNIEnv(env);
        jclass sub =
            jnivm::JNITypes<std::shared_ptr<jnivm::Class>>::ToJNIType(jenv, sub_cl);
        usagi::LocalRefGuard sub_guard{env, sub};
        jclass sup =
            jnivm::JNITypes<std::shared_ptr<jnivm::Class>>::ToJNIType(jenv, sup_cl);
        usagi::LocalRefGuard sup_guard{env, sup};
        *out_is_assignable = env->IsAssignableFrom(sub, sup) ? 1 : 0;
        usagi::clear_error();
        return USAGI_OK;
      },
      "unexpected exception checking class assignability");
}

jobject usagi_object_jobject(const UsagiObject *object) {
  return object ? object->global_ref : nullptr;
}

jobject usagi_object_to_local_ref(JNIEnv *env, const UsagiObject *object) {
  return usagi::catch_to_ptr<struct _jobject>(
      [&]() -> jobject {
        if (!env || !usagi::valid_object(object)) {
          if (!env) {
            usagi::set_error("null JNIEnv");
          }
          return nullptr;
        }

        jobject local = env->NewLocalRef(object->global_ref);
        if (!local) {
          usagi::take_exception(env);
          usagi::set_error_if_empty("failed to create local JNI reference");
          return nullptr;
        }

        usagi::clear_error();
        return local;
      },
      "unexpected exception creating local JNI reference");
}

UsagiObject *usagi_wrap_jobject(UsagiVm *vm, JNIEnv *env, jobject ref,
                                int expected_kind) {
  return usagi::catch_to_ptr<UsagiObject>(
      [&]() -> UsagiObject * {
        if (!usagi::valid_vm(vm) || !env || !ref) {
          if (usagi::valid_vm(vm) && (!env || !ref)) {
            usagi::set_error("null JNIEnv or object reference");
          }
          return nullptr;
        }

        if (!usagi::valid_object_kind(expected_kind)) {
          usagi::set_error("invalid object kind");
          return nullptr;
        }

        UsagiObject *object = usagi::make_object_handle(
            vm->inner, env, ref, static_cast<UsagiObjectKind>(expected_kind));
        if (object) {
          usagi::clear_error();
        }
        return object;
      },
      "unexpected exception wrapping JNI object");
}

jint usagi_string_utf16_length(const UsagiObject *object, size_t *out_length) {
  return usagi::catch_to_status(
      [&]() -> jint {
        if (!usagi::valid_object(object) || !out_length) {
          usagi::set_error("invalid object or output pointer");
          return USAGI_ERROR;
        }

        if (object->kind != USAGI_OBJECT_KIND_STRING) {
          usagi::set_error("object is not a Java string");
          return USAGI_ERROR;
        }

        JNIEnv *env = usagi::current_env(object->owner);
        if (!env) {
          return USAGI_ERROR;
        }

        const jsize length =
            env->GetStringLength(static_cast<jstring>(object->global_ref));
        if (length < 0) {
          usagi::take_exception(env);
          usagi::set_error_if_empty("failed to obtain Java string length");
          return USAGI_ERROR;
        }

        *out_length = static_cast<size_t>(length);
        usagi::clear_error();
        return USAGI_OK;
      },
      "unexpected exception obtaining string length");
}

jint usagi_string_copy_utf16(const UsagiObject *object, uint16_t *buffer,
                             size_t capacity, size_t *out_length) {
  return usagi::catch_to_status(
      [&]() -> jint {
        if (!usagi::valid_object(object) || !out_length) {
          usagi::set_error("invalid object or output pointer");
          return USAGI_ERROR;
        }

        if (object->kind != USAGI_OBJECT_KIND_STRING) {
          usagi::set_error("object is not a Java string");
          return USAGI_ERROR;
        }

        JNIEnv *env = usagi::current_env(object->owner);
        if (!env) {
          return USAGI_ERROR;
        }

        jstring string = static_cast<jstring>(object->global_ref);
        const jsize length = env->GetStringLength(string);
        if (length < 0) {
          usagi::take_exception(env);
          usagi::set_error_if_empty("failed to obtain Java string length");
          return USAGI_ERROR;
        }

        const size_t required = static_cast<size_t>(length);
        *out_length = required;

        if (capacity < required) {
          usagi::set_error("UTF-16 output buffer is too small");
          return USAGI_BUFFER_TOO_SMALL;
        }

        if (required != 0 && !buffer) {
          usagi::set_error("null output buffer");
          return USAGI_ERROR;
        }

        const jchar *chars = env->GetStringChars(string, nullptr);
        usagi::StringCharsGuard guard{env, string, chars};

        if (!chars && required != 0) {
          usagi::take_exception(env);
          usagi::set_error_if_empty("failed to access Java string characters");
          return USAGI_ERROR;
        }

        for (size_t i = 0; i < required; ++i) {
          buffer[i] = static_cast<uint16_t>(chars[i]);
        }

        usagi::clear_error();
        return USAGI_OK;
      },
      "unexpected exception copying Java string");
}

} // extern "C"
