#include "internal.hpp"

#include <algorithm>
#include <mutex>
#include <type_traits>
#include <unordered_map>
#include <unordered_set>
#include <utility>
#include <vector>

namespace {

bool valid_field_kind(char kind) noexcept {
  switch (kind) {
  case 'Z':
  case 'B':
  case 'C':
  case 'S':
  case 'I':
  case 'J':
  case 'F':
  case 'D':
  case 'L':
  case '[':
    return true;
  default:
    return false;
  }
}

bool valid_return_kind(char kind) noexcept {
  return kind == 'V' || valid_field_kind(kind);
}

template <class T> constexpr bool matches_return_kind(char kind) noexcept {
  if constexpr (std::is_same_v<T, void>) {
    return kind == 'V';
  } else if constexpr (std::is_same_v<T, jboolean>) {
    return kind == 'Z';
  } else if constexpr (std::is_same_v<T, jbyte>) {
    return kind == 'B';
  } else if constexpr (std::is_same_v<T, jchar>) {
    return kind == 'C';
  } else if constexpr (std::is_same_v<T, jshort>) {
    return kind == 'S';
  } else if constexpr (std::is_same_v<T, jint>) {
    return kind == 'I';
  } else if constexpr (std::is_same_v<T, jlong>) {
    return kind == 'J';
  } else if constexpr (std::is_same_v<T, jfloat>) {
    return kind == 'F';
  } else if constexpr (std::is_same_v<T, jdouble>) {
    return kind == 'D';
  } else if constexpr (std::is_same_v<T, jobject>) {
    return kind == 'L' || kind == '[';
  } else {
    return false;
  }
}

template <class T> T jvalue_value(const jvalue &value) noexcept {
  if constexpr (std::is_same_v<T, void>) {
    return;
  } else if constexpr (std::is_same_v<T, jboolean>) {
    return value.z != JNI_FALSE ? JNI_TRUE : JNI_FALSE;
  } else if constexpr (std::is_same_v<T, jbyte>) {
    return value.b;
  } else if constexpr (std::is_same_v<T, jchar>) {
    return value.c;
  } else if constexpr (std::is_same_v<T, jshort>) {
    return value.s;
  } else if constexpr (std::is_same_v<T, jint>) {
    return value.i;
  } else if constexpr (std::is_same_v<T, jlong>) {
    return value.j;
  } else if constexpr (std::is_same_v<T, jfloat>) {
    return value.f;
  } else if constexpr (std::is_same_v<T, jdouble>) {
    return value.d;
  } else if constexpr (std::is_same_v<T, jobject>) {
    return value.l;
  }
}

void throw_java_exception(jnivm::ENV *jenv,
                          const std::string &message) noexcept {
  if (!jenv) {
    return;
  }

  try {
    JNIEnv *env = jenv->GetJNIEnv();
    if (!env) {
      return;
    }

    jclass ex_cls = env->FindClass("java/lang/RuntimeException");
    if (!ex_cls) {
      return;
    }

    usagi::LocalRefGuard guard{env, ex_cls};
    env->ThrowNew(ex_cls, message.empty() ? "usagi method callback failed"
                                          : message.c_str());
  } catch (...) {
  }
}

struct CallbackSlot {
  void *user_data;
  UsagiMethodCallback callback;
  UsagiMethodDrop drop;

  CallbackSlot(void *user_data, UsagiMethodCallback callback,
               UsagiMethodDrop drop) noexcept
      : user_data(user_data), callback(callback), drop(drop) {}

  ~CallbackSlot() {
    if (drop) {
      drop(user_data);
    }
  }
};

class UsagiMethodHandle : public jnivm::MethodHandle {
public:
  UsagiMethodHandle(bool is_static, char return_kind,
                    std::shared_ptr<CallbackSlot> slot)
      : is_static_(is_static), return_kind_(return_kind),
        slot_(std::move(slot)) {}

  std::shared_ptr<CallbackSlot>
  swap_slot(std::shared_ptr<CallbackSlot> next) noexcept {
    std::lock_guard<std::mutex> lock(slot_mtx_);
    std::shared_ptr<CallbackSlot> prev = std::move(slot_);
    slot_ = std::move(next);
    return prev;
  }

  bool has_callback() noexcept {
    std::lock_guard<std::mutex> lock(slot_mtx_);
    return slot_ && slot_->callback;
  }

#define USAGI_DEFINE_INVOKE(type)                                              \
  type StaticInvoke(jnivm::ENV *jenv, jnivm::Class *, const jvalue *values,    \
                    jnivm::impl::MethodHandleBase<type>) override {            \
    return invoke<type>(jenv, true, nullptr, values);                          \
  }                                                                            \
  type InstanceInvoke(jnivm::ENV *jenv, jobject obj, const jvalue *values,     \
                      jnivm::impl::MethodHandleBase<type>) override {          \
    return invoke<type>(jenv, false, obj, values);                             \
  }                                                                            \
  type NonVirtualInstanceInvoke(                                               \
      jnivm::ENV *jenv, jobject obj, const jvalue *values,                     \
      jnivm::impl::MethodHandleBase<type>) override {                          \
    return invoke<type>(jenv, false, obj, values);                             \
  }

  USAGI_DEFINE_INVOKE(jobject)
  USAGI_DEFINE_INVOKE(jboolean)
  USAGI_DEFINE_INVOKE(jbyte)
  USAGI_DEFINE_INVOKE(jchar)
  USAGI_DEFINE_INVOKE(jshort)
  USAGI_DEFINE_INVOKE(jint)
  USAGI_DEFINE_INVOKE(jlong)
  USAGI_DEFINE_INVOKE(jfloat)
  USAGI_DEFINE_INVOKE(jdouble)
  USAGI_DEFINE_INVOKE(void)

#undef USAGI_DEFINE_INVOKE

private:
  template <class T> T default_value() noexcept {
    if constexpr (std::is_void_v<T>) {
      return;
    } else {
      return T{};
    }
  }

  std::shared_ptr<CallbackSlot> current_slot() noexcept {
    std::lock_guard<std::mutex> lock(slot_mtx_);
    return slot_;
  }

  template <class T>
  T invoke(jnivm::ENV *jenv, bool called_static, jobject receiver,
           const jvalue *values) {
    if (called_static != is_static_) {
      usagi::set_error(is_static_
                           ? "static method invoked as an instance method"
                           : "instance method invoked as a static method");
      throw_java_exception(jenv, usagi::current_error());
      return default_value<T>();
    }

    if (!called_static && !receiver) {
      usagi::set_error("instance method invoked with null receiver");
      throw_java_exception(jenv, usagi::current_error());
      return default_value<T>();
    }

    if (!matches_return_kind<T>(return_kind_)) {
      usagi::set_error("method invoked with mismatched JNI return type");
      throw_java_exception(jenv, usagi::current_error());
      return default_value<T>();
    }

    JNIEnv *env = jenv ? jenv->GetJNIEnv() : nullptr;
    if (!env) {
      usagi::set_error("JNIEnv unavailable in callback");
      throw_java_exception(jenv, usagi::current_error());
      return default_value<T>();
    }

    std::shared_ptr<CallbackSlot> slot = current_slot();
    if (!slot || !slot->callback) {
      usagi::set_error("registered method callback was cleared");
      throw_java_exception(jenv, usagi::current_error());
      return default_value<T>();
    }

    usagi::clear_error();
    jvalue out{};
    if (slot->callback(slot->user_data, env, receiver, values, &out) !=
        USAGI_OK) {
      if (usagi::current_error().empty()) {
        usagi::set_error("usagi method callback failed");
      }
      throw_java_exception(jenv, usagi::current_error());
      return default_value<T>();
    }

    return jvalue_value<T>(out);
  }

  bool is_static_;
  char return_kind_;
  std::mutex slot_mtx_;
  std::shared_ptr<CallbackSlot> slot_;
};

class UsagiFieldHandle : public jnivm::MethodHandle {
public:
  UsagiFieldHandle(bool is_static, char field_kind,
                   std::shared_ptr<CallbackSlot> slot)
      : is_static_(is_static), field_kind_(field_kind),
        slot_(std::move(slot)) {}

  std::shared_ptr<CallbackSlot>
  swap_slot(std::shared_ptr<CallbackSlot> next) noexcept {
    std::lock_guard<std::mutex> lock(slot_mtx_);
    std::shared_ptr<CallbackSlot> prev = std::move(slot_);
    slot_ = std::move(next);
    return prev;
  }

  bool has_callback() noexcept {
    std::lock_guard<std::mutex> lock(slot_mtx_);
    return slot_ && slot_->callback;
  }

#define USAGI_DEFINE_FIELD(type)                                               \
  type StaticGet(jnivm::ENV *jenv, jnivm::Class *, const jvalue *,             \
                 jnivm::impl::MethodHandleBase<type>) override {               \
    return invoke_get<type>(jenv, true, nullptr);                              \
  }                                                                            \
  type InstanceGet(jnivm::ENV *jenv, jobject obj, const jvalue *,              \
                   jnivm::impl::MethodHandleBase<type>) override {             \
    return invoke_get<type>(jenv, false, obj);                                 \
  }                                                                            \
  type NonVirtualInstanceGet(jnivm::ENV *jenv, jobject obj, const jvalue *,    \
                             jnivm::impl::MethodHandleBase<type>) override {   \
    return invoke_get<type>(jenv, false, obj);                                 \
  }                                                                            \
  void StaticSet(jnivm::ENV *jenv, jnivm::Class *, const jvalue *values,       \
                 jnivm::impl::MethodHandleBase<type>) override {               \
    invoke_set<type>(jenv, true, nullptr, values);                             \
  }                                                                            \
  void InstanceSet(jnivm::ENV *jenv, jobject obj, const jvalue *values,        \
                   jnivm::impl::MethodHandleBase<type>) override {             \
    invoke_set<type>(jenv, false, obj, values);                                \
  }

  USAGI_DEFINE_FIELD(jobject)
  USAGI_DEFINE_FIELD(jboolean)
  USAGI_DEFINE_FIELD(jbyte)
  USAGI_DEFINE_FIELD(jchar)
  USAGI_DEFINE_FIELD(jshort)
  USAGI_DEFINE_FIELD(jint)
  USAGI_DEFINE_FIELD(jlong)
  USAGI_DEFINE_FIELD(jfloat)
  USAGI_DEFINE_FIELD(jdouble)

#undef USAGI_DEFINE_FIELD

private:
  std::shared_ptr<CallbackSlot> current_slot() noexcept {
    std::lock_guard<std::mutex> lock(slot_mtx_);
    return slot_;
  }

  template <class T>
  T invoke_get(jnivm::ENV *jenv, bool called_static, jobject receiver) noexcept {
    if (called_static != is_static_) {
      usagi::set_error(is_static_ ? "static field read as an instance field"
                                  : "instance field read as a static field");
      throw_java_exception(jenv, usagi::current_error());
      return T{};
    }
    if (!called_static && !receiver) {
      usagi::set_error("instance field read with null receiver");
      throw_java_exception(jenv, usagi::current_error());
      return T{};
    }
    if (!matches_return_kind<T>(field_kind_)) {
      usagi::set_error("field read with mismatched JNI type");
      throw_java_exception(jenv, usagi::current_error());
      return T{};
    }
    JNIEnv *env = jenv ? jenv->GetJNIEnv() : nullptr;
    if (!env) {
      usagi::set_error("JNIEnv unavailable in field getter");
      throw_java_exception(jenv, usagi::current_error());
      return T{};
    }
    std::shared_ptr<CallbackSlot> slot = current_slot();
    if (!slot || !slot->callback) {
      usagi::set_error("registered field getter was cleared");
      throw_java_exception(jenv, usagi::current_error());
      return T{};
    }
    usagi::clear_error();
    jvalue out{};
    if (slot->callback(slot->user_data, env, receiver, nullptr, &out) !=
        USAGI_OK) {
      if (usagi::current_error().empty()) {
        usagi::set_error("usagi field getter failed");
      }
      throw_java_exception(jenv, usagi::current_error());
      return T{};
    }
    return jvalue_value<T>(out);
  }

  template <class T>
  void invoke_set(jnivm::ENV *jenv, bool called_static, jobject receiver,
                  const jvalue *values) noexcept {
    if (called_static != is_static_) {
      usagi::set_error(is_static_ ? "static field written as an instance field"
                                  : "instance field written as a static field");
      throw_java_exception(jenv, usagi::current_error());
      return;
    }
    if (!called_static && !receiver) {
      usagi::set_error("instance field written with null receiver");
      throw_java_exception(jenv, usagi::current_error());
      return;
    }
    if (!matches_return_kind<T>(field_kind_)) {
      usagi::set_error("field written with mismatched JNI type");
      throw_java_exception(jenv, usagi::current_error());
      return;
    }
    if (!values) {
      usagi::set_error("null field value pointer");
      throw_java_exception(jenv, usagi::current_error());
      return;
    }
    JNIEnv *env = jenv ? jenv->GetJNIEnv() : nullptr;
    if (!env) {
      usagi::set_error("JNIEnv unavailable in field setter");
      throw_java_exception(jenv, usagi::current_error());
      return;
    }
    std::shared_ptr<CallbackSlot> slot = current_slot();
    if (!slot || !slot->callback) {
      usagi::set_error("registered field setter was cleared");
      throw_java_exception(jenv, usagi::current_error());
      return;
    }
    usagi::clear_error();
    if (slot->callback(slot->user_data, env, receiver, values, nullptr) !=
        USAGI_OK) {
      if (usagi::current_error().empty()) {
        usagi::set_error("usagi field setter failed");
      }
      throw_java_exception(jenv, usagi::current_error());
    }
  }

  bool is_static_;
  char field_kind_;
  std::mutex slot_mtx_;
  std::shared_ptr<CallbackSlot> slot_;
};

void *find_native_in_hierarchy(jnivm::ENV *jenv,
                               const std::shared_ptr<jnivm::Class> &cl,
                               const char *name, const char *signature,
                               std::unordered_set<const jnivm::Class *> &visited) {
  if (!cl || !visited.insert(cl.get()).second) {
    return nullptr;
  }
  std::function<std::vector<std::shared_ptr<jnivm::Class>>(jnivm::ENV *)> bases;
  {
    std::lock_guard<std::mutex> lock(cl->mtx);
    for (auto it = cl->methods.rbegin(); it != cl->methods.rend(); ++it) {
      const auto &m = *it;
      if (m && m->native && m->name == name && m->signature == signature) {
        return m->native;
      }
    }
    bases = cl->baseclasses;
  }
  if (bases) {
    for (const auto &base : bases(jenv)) {
      if (void *fn =
              find_native_in_hierarchy(jenv, base, name, signature, visited)) {
        return fn;
      }
    }
  }
  return nullptr;
}
struct CallbackOwner {
  void *data;
  UsagiMethodDrop drop;
  bool released = false;

  ~CallbackOwner() {
    if (!released && drop) {
      drop(data);
    }
  }

  void release() noexcept { released = true; }
};

std::mutex registered_classes_mtx;
std::unordered_map<const jnivm::VM *, std::vector<std::weak_ptr<jnivm::Class>>>
    registered_classes;
std::unordered_set<const jnivm::VM *> shutdown_vms;

bool vm_is_shut_down(const jnivm::VM *vm) {
  std::lock_guard<std::mutex> lock(registered_classes_mtx);
  return shutdown_vms.find(vm) != shutdown_vms.end();
}

bool track_registered_class(const std::shared_ptr<jnivm::VM> &vm,
                            const std::shared_ptr<jnivm::Class> &cl) {
  std::lock_guard<std::mutex> lock(registered_classes_mtx);
  if (shutdown_vms.find(vm.get()) != shutdown_vms.end()) {
    return false;
  }
  auto &list = registered_classes[vm.get()];
  list.erase(std::remove_if(list.begin(), list.end(),
                            [&cl](const std::weak_ptr<jnivm::Class> &w) {
                              auto locked = w.lock();
                              return !locked || locked == cl;
                            }),
             list.end());
  list.push_back(cl);
  return true;
}

} // namespace

namespace usagi {

bool field_has_accessor(const jnivm::Field *field, bool is_setter) noexcept {
  if (!field) {
    return false;
  }
  const auto &handle =
      is_setter ? field->setnativehandle : field->getnativehandle;
  if (!handle) {
    return false;
  }
  if (auto ufh = std::dynamic_pointer_cast<UsagiFieldHandle>(handle)) {
    return ufh->has_callback();
  }
  return true;
}

void clear_registered_methods_for_vm(const jnivm::VM *vm,
                                     bool erasing_vm) noexcept {
  if (!vm) {
    return;
  }
  {
    std::lock_guard<std::mutex> lock(registered_classes_mtx);
    shutdown_vms.insert(vm);
  }
  for (;;) {
    std::vector<std::weak_ptr<jnivm::Class>> classes;
    {
      std::lock_guard<std::mutex> lock(registered_classes_mtx);
      auto it = registered_classes.find(vm);
      if (it == registered_classes.end() || it->second.empty()) {
        if (it != registered_classes.end()) {
          registered_classes.erase(it);
        }
        if (erasing_vm) {
          shutdown_vms.erase(vm);
        }
        break;
      }
      classes = std::move(it->second);
      registered_classes.erase(it);
    }
    for (const auto &weak_cls : classes) {
      auto cl = weak_cls.lock();
      if (!cl) {
        continue;
      }
      std::vector<std::shared_ptr<UsagiMethodHandle>> method_handles;
      std::vector<std::shared_ptr<UsagiFieldHandle>> field_handles;
      {
        std::lock_guard<std::mutex> lock(cl->mtx);
        for (const auto &m : cl->methods) {
          if (m) {
            if (auto handle = std::dynamic_pointer_cast<UsagiMethodHandle>(
                    m->nativehandle)) {
              method_handles.push_back(std::move(handle));
            }
          }
        }
        for (const auto &f : cl->fields) {
          if (f) {
            if (auto handle = std::dynamic_pointer_cast<UsagiFieldHandle>(
                    f->getnativehandle)) {
              field_handles.push_back(std::move(handle));
            }
            if (auto handle = std::dynamic_pointer_cast<UsagiFieldHandle>(
                    f->setnativehandle)) {
              field_handles.push_back(std::move(handle));
            }
          }
        }
      }
      for (auto &handle : method_handles) {
        handle->swap_slot(nullptr);
      }
      for (auto &handle : field_handles) {
        handle->swap_slot(nullptr);
      }
    }
  }
}

} // namespace usagi

extern "C" {

jint usagi_class_register_method(UsagiObject *class_object, const char *name,
                                 const char *signature, int is_static,
                                 char return_kind, void *user_data,
                                 UsagiMethodCallback callback,
                                 UsagiMethodDrop drop) {
  CallbackOwner owner{user_data, drop};

  return usagi::catch_to_status(
      [&]() -> jint {
        if (!callback) {
          usagi::set_error("null method callback");
          return USAGI_ERROR;
        }

        if (!usagi::valid_object(class_object)) {
          return USAGI_ERROR;
        }

        if (class_object->kind != USAGI_OBJECT_KIND_CLASS) {
          usagi::set_error("object is not a Java class");
          return USAGI_ERROR;
        }

        if (!name || name[0] == '\0' || !signature || signature[0] == '\0') {
          usagi::set_error("invalid method name or signature");
          return USAGI_ERROR;
        }

        if (!valid_return_kind(return_kind)) {
          usagi::set_error("invalid method return kind");
          return USAGI_ERROR;
        }

        JNIEnv *env = usagi::current_env(class_object->owner);
        if (!env) {
          return USAGI_ERROR;
        }

        auto *jenv = jnivm::ENV::FromJNIEnv(env);
        std::shared_ptr<jnivm::Class> cl =
            jnivm::JNITypes<std::shared_ptr<jnivm::Class>>::JNICast(
                jenv, static_cast<jclass>(class_object->global_ref));

        if (!cl) {
          usagi::set_error("jnivm could not provide the Java class");
          return USAGI_ERROR;
        }

        if (vm_is_shut_down(class_object->owner.get())) {
          usagi::set_error("VM is shutting down");
          return USAGI_ERROR;
        }

        auto slot = std::make_shared<CallbackSlot>(user_data, callback, drop);
        owner.release();

        std::shared_ptr<CallbackSlot> old_slot;
        std::shared_ptr<jnivm::MethodHandle> old_handle;
        std::shared_ptr<UsagiMethodHandle> active_handle;
        {
          std::lock_guard<std::mutex> lock(cl->mtx);
          auto existing = std::find_if(
              cl->methods.begin(), cl->methods.end(),
              [name, signature, is_static](
                  const std::shared_ptr<jnivm::Method> &candidate) {
                return candidate && !candidate->native &&
                       candidate->_static == (is_static != 0) &&
                       candidate->name == name &&
                       candidate->signature == signature;
              });

          if (existing != cl->methods.end()) {
            if (auto handle = std::dynamic_pointer_cast<UsagiMethodHandle>(
                    (*existing)->nativehandle)) {
              old_slot = handle->swap_slot(std::move(slot));
              active_handle = std::move(handle);
              (*existing)->native = nullptr;
            } else {
              old_handle = std::move((*existing)->nativehandle);
              active_handle = std::make_shared<UsagiMethodHandle>(
                  is_static != 0, return_kind, std::move(slot));
              (*existing)->nativehandle = active_handle;
              (*existing)->native = nullptr;
            }
          } else {
            auto method = std::make_shared<jnivm::Method>();
            method->name = name;
            method->signature = signature;
            method->_static = is_static != 0;
            method->native = nullptr;
            active_handle = std::make_shared<UsagiMethodHandle>(
                method->_static, return_kind, std::move(slot));
            method->nativehandle = active_handle;
            cl->methods.push_back(std::move(method));
          }
        }
        if (!track_registered_class(class_object->owner, cl)) {
          if (active_handle) {
            active_handle->swap_slot(nullptr);
          }
          old_slot.reset();
          old_handle.reset();
          usagi::set_error("VM is shutting down");
          return USAGI_ERROR;
        }
        old_slot.reset();
        old_handle.reset();
        usagi::clear_error();
        return USAGI_OK;
      },
      "unexpected exception registering method");
}

jint usagi_class_register_field(UsagiObject *class_object, const char *name,
                                const char *signature, int is_static,
                                int is_setter, char field_kind, void *user_data,
                                UsagiMethodCallback callback,
                                UsagiMethodDrop drop) {
  CallbackOwner owner{user_data, drop};

  return usagi::catch_to_status(
      [&]() -> jint {
        if (!callback) {
          usagi::set_error("null field callback");
          return USAGI_ERROR;
        }
        if (!usagi::valid_object(class_object)) {
          return USAGI_ERROR;
        }
        if (class_object->kind != USAGI_OBJECT_KIND_CLASS) {
          usagi::set_error("object is not a Java class");
          return USAGI_ERROR;
        }
        if (!name || name[0] == '\0' || !signature || signature[0] == '\0') {
          usagi::set_error("invalid field name or signature");
          return USAGI_ERROR;
        }
        if (!valid_field_kind(field_kind)) {
          usagi::set_error("invalid field type kind");
          return USAGI_ERROR;
        }

        JNIEnv *env = usagi::current_env(class_object->owner);
        if (!env) {
          return USAGI_ERROR;
        }

        auto *jenv = jnivm::ENV::FromJNIEnv(env);
        std::shared_ptr<jnivm::Class> cl =
            jnivm::JNITypes<std::shared_ptr<jnivm::Class>>::JNICast(
                jenv, static_cast<jclass>(class_object->global_ref));
        if (!cl) {
          usagi::set_error("jnivm could not provide the Java class");
          return USAGI_ERROR;
        }

        if (vm_is_shut_down(class_object->owner.get())) {
          usagi::set_error("VM is shutting down");
          return USAGI_ERROR;
        }

        auto slot = std::make_shared<CallbackSlot>(user_data, callback, drop);
        owner.release();

        std::shared_ptr<CallbackSlot> old_slot;
        std::shared_ptr<jnivm::MethodHandle> old_handle;
        std::shared_ptr<UsagiFieldHandle> active_handle;
        {
          std::lock_guard<std::mutex> lock(cl->mtx);
          auto existing = std::find_if(
              cl->fields.begin(), cl->fields.end(),
              [name, signature, is_static](
                  const std::shared_ptr<jnivm::Field> &candidate) {
                return candidate && candidate->_static == (is_static != 0) &&
                       candidate->name == name &&
                       candidate->type == signature;
              });

          if (existing != cl->fields.end()) {
            auto &target = is_setter ? (*existing)->setnativehandle
                                     : (*existing)->getnativehandle;
            if (auto handle =
                    std::dynamic_pointer_cast<UsagiFieldHandle>(target)) {
              old_slot = handle->swap_slot(std::move(slot));
              active_handle = std::move(handle);
            } else {
              old_handle = std::move(target);
              active_handle = std::make_shared<UsagiFieldHandle>(
                  is_static != 0, field_kind, std::move(slot));
              target = active_handle;
            }
          } else {
            auto field = std::make_shared<jnivm::Field>();
            field->name = name;
            field->type = signature;
            field->_static = is_static != 0;
            auto get_handle = std::make_shared<UsagiFieldHandle>(
                is_static != 0, field_kind,
                is_setter ? nullptr : std::move(slot));
            auto set_handle = std::make_shared<UsagiFieldHandle>(
                is_static != 0, field_kind,
                is_setter ? std::move(slot) : nullptr);
            active_handle = is_setter ? set_handle : get_handle;
            field->getnativehandle = std::move(get_handle);
            field->setnativehandle = std::move(set_handle);
            cl->fields.push_back(std::move(field));
          }
        }
        if (!track_registered_class(class_object->owner, cl)) {
          if (active_handle) {
            active_handle->swap_slot(nullptr);
          }
          old_slot.reset();
          old_handle.reset();
          usagi::set_error("VM is shutting down");
          return USAGI_ERROR;
        }
        old_slot.reset();
        old_handle.reset();
        usagi::clear_error();
        return USAGI_OK;
      },
      "unexpected exception registering field callback");
}

void *usagi_class_get_native_method(const UsagiObject *class_object,
                                    const char *name, const char *signature) {
  return usagi::catch_to_ptr<void>(
      [&]() -> void * {
        if (!usagi::valid_object(class_object)) {
          return nullptr;
        }
        if (class_object->kind != USAGI_OBJECT_KIND_CLASS) {
          usagi::set_error("object is not a Java class");
          return nullptr;
        }
        if (!name || name[0] == '\0' || !signature || signature[0] == '\0') {
          usagi::set_error("invalid method name or signature");
          return nullptr;
        }
        JNIEnv *env = usagi::current_env(class_object->owner);
        if (!env) {
          return nullptr;
        }
        auto *jenv = jnivm::ENV::FromJNIEnv(env);
        auto cl = jnivm::JNITypes<std::shared_ptr<jnivm::Class>>::JNICast(
            jenv, static_cast<jclass>(class_object->global_ref));
        if (!cl) {
          usagi::set_error("jnivm could not provide the Java class");
          return nullptr;
        }
        std::unordered_set<const jnivm::Class *> visited;
        void *fn =
            find_native_in_hierarchy(jenv, cl, name, signature, visited);
        if (!fn) {
          usagi::set_error("native method not registered");
          return nullptr;
        }
        usagi::clear_error();
        return fn;
      },
      "unexpected exception looking up native method");
}

} // extern "C"
