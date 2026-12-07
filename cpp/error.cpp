#include "internal.hpp"

namespace usagi {

namespace {
thread_local std::string last_error;
} // namespace

void clear_error() noexcept { last_error.clear(); }

void set_error(const char *message) noexcept {
  try {
    last_error = message ? message : "unknown native error";
  } catch (...) {
    last_error.clear();
  }
}

void set_error_if_empty(const char *message) noexcept {
  if (last_error.empty()) {
    set_error(message);
  }
}

const std::string &current_error() noexcept { return last_error; }

bool valid_vm(const UsagiVm *vm) noexcept {
  if (!vm || !vm->inner) {
    set_error("invalid UsagiVm handle");
    return false;
  }
  return true;
}

bool valid_object(const UsagiObject *object) noexcept {
  if (!object || !object->owner || !object->global_ref) {
    set_error("invalid UsagiObject handle");
    return false;
  }
  return true;
}

bool valid_object_kind(int kind) noexcept {
  return kind == USAGI_OBJECT_KIND_OBJECT || kind == USAGI_OBJECT_KIND_CLASS ||
         kind == USAGI_OBJECT_KIND_STRING || kind == USAGI_OBJECT_KIND_ARRAY;
}

bool valid_primitive_array_kind(int kind) noexcept {
  return kind >= USAGI_ARRAY_KIND_BOOLEAN && kind <= USAGI_ARRAY_KIND_DOUBLE;
}

bool take_exception(JNIEnv *env) noexcept {
  if (!env) {
    return false;
  }

  bool had_exception = false;
  try {
    if (!env->ExceptionCheck()) {
      return false;
    }
    had_exception = true;

    std::shared_ptr<jnivm::Throwable> exc;
    if (auto *jenv = jnivm::ENV::FromJNIEnv(env)) {
      exc = jenv->current_exception;
    }
    env->ExceptionClear();

    if (last_error.empty() && exc) {
      std::string class_name;
      if (auto cls = exc->clazz.lock()) {
        class_name = cls->nativeprefix;
      }

      std::string detail;
      if (exc->except) {
        try {
          std::rethrow_exception(exc->except);
        } catch (const std::exception &e) {
          if (e.what() && e.what()[0] != '\0') {
            detail = e.what();
          }
        } catch (...) {
        }
      }

      if (!class_name.empty() && !detail.empty()) {
        last_error = class_name + ": " + detail;
      } else if (!detail.empty()) {
        last_error = std::move(detail);
      } else if (!class_name.empty()) {
        last_error = std::move(class_name);
      }
    }
    return true;
  } catch (...) {
  }

  return had_exception;
}

} // namespace usagi

extern "C" {

void usagi_set_error(const char *message) { usagi::set_error(message); }

const char *usagi_last_error(void) { return usagi::current_error().c_str(); }

} // extern "C"
