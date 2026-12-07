#ifndef USAGI_INTERNAL_HPP
#define USAGI_INTERNAL_HPP

#include "usagi.h"

#include <jnivm.h>

#include <exception>
#include <memory>
#include <mutex>
#include <string>
#include <thread>
#include <unordered_set>

struct UsagiVm {
  std::shared_ptr<jnivm::VM> inner;
};

struct UsagiObject {
  std::shared_ptr<jnivm::VM> owner;
  jobject global_ref = nullptr;
  UsagiObjectKind kind = USAGI_OBJECT_KIND_OBJECT;
  UsagiArrayKind array_kind = USAGI_ARRAY_KIND_NONE;
  std::string array_element_class;
  std::string class_name;
  void *rust_data = nullptr;
  const void *rust_data_tag = nullptr;
};

namespace usagi {

struct UsagiJniVm : public jnivm::VM {
  std::shared_ptr<jnivm::Class> object_class;
  std::mutex hierarchy_mutation_mtx;
  std::mutex threads_mtx;
  std::unordered_set<std::thread::id> attached_threads;
  jint (*orig_attach)(JavaVM *, JNIEnv **, void *) = nullptr;
  jint (*orig_detach)(JavaVM *) = nullptr;
  jint (*orig_get_env)(JavaVM *, void **, jint) = nullptr;

  UsagiJniVm();
  ~UsagiJniVm();
};

struct DataObject : public jnivm::Object {
  void *data = nullptr;
  const void *tag = nullptr;
  UsagiDataDrop drop_fn = nullptr;

  DataObject(void *data, const void *tag, UsagiDataDrop drop_fn) noexcept
      : data(data), tag(tag), drop_fn(drop_fn) {}

  ~DataObject() noexcept {
    if (drop_fn && data) {
      drop_fn(data);
    }
  }
};

void clear_error() noexcept;
void set_error(const char *message) noexcept;
void set_error_if_empty(const char *message) noexcept;
const std::string &current_error() noexcept;

bool valid_vm(const UsagiVm *vm) noexcept;
bool valid_object(const UsagiObject *object) noexcept;
bool valid_object_kind(int kind) noexcept;
bool valid_primitive_array_kind(int kind) noexcept;

JNIEnv *current_env(const std::shared_ptr<jnivm::VM> &vm);
JNIEnv *current_env(UsagiVm *vm);

bool take_exception(JNIEnv *env) noexcept;
bool is_instance_of_safe(JNIEnv *env, jobject obj, jclass cls);
bool has_base_class_safe(jnivm::ENV *jenv, const jnivm::Class *cur,
                         const jnivm::Class *target);
std::shared_ptr<jnivm::Class>
find_class_no_create(const std::shared_ptr<jnivm::VM> &vm,
                     const char *class_name);

UsagiObject *make_object_handle(const std::shared_ptr<jnivm::VM> &vm,
                                JNIEnv *env, jobject ref,
                                UsagiObjectKind expected_kind);
void init_class_hierarchy_locked(jnivm::VM *vm,
                                 const std::shared_ptr<jnivm::Class> &cl);
void clear_registered_methods_for_vm(const jnivm::VM *vm,
                                     bool erasing_vm) noexcept;
void clear_class_hierarchies_for_vm(const jnivm::VM *vm) noexcept;
bool field_has_accessor(const jnivm::Field *field, bool is_setter) noexcept;

struct LocalRefGuard {
  JNIEnv *env;
  jobject ref;

  ~LocalRefGuard() noexcept {
    if (!env || !ref) {
      return;
    }

    try {
      env->DeleteLocalRef(ref);
    } catch (...) {
    }
  }
};

struct StringCharsGuard {
  JNIEnv *env;
  jstring string;
  const jchar *chars;

  ~StringCharsGuard() noexcept {
    if (!env || !string || !chars) {
      return;
    }

    try {
      env->ReleaseStringChars(string, chars);
    } catch (...) {
    }
  }
};

template <class Fn>
jint catch_to_status(Fn &&fn, const char *fallback,
                     jint err_code = USAGI_ERROR) noexcept {
  clear_error();
  try {
    return fn();
  } catch (const std::exception &e) {
    set_error(e.what());
  } catch (...) {
    set_error(fallback);
  }
  return err_code;
}

template <class T, class Fn>
T *catch_to_ptr(Fn &&fn, const char *fallback) noexcept {
  clear_error();
  try {
    return fn();
  } catch (const std::exception &e) {
    set_error(e.what());
  } catch (...) {
    set_error(fallback);
  }
  return nullptr;
}

} // namespace usagi

#endif /* USAGI_INTERNAL_HPP */
