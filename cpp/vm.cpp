#include "internal.hpp"

#include <cstring>
#include <forward_list>
#include <vector>

namespace usagi {

namespace {

jobject usagi_alloc_object_hook(JNIEnv *env, jclass cl) {
  if (!env || !cl) {
    return nullptr;
  }
  auto *jenv = jnivm::ENV::FromJNIEnv(env);
  auto clazz =
      jnivm::JNITypes<std::shared_ptr<jnivm::Class>>::JNICast(jenv, cl);
  if (!clazz ||
      (!clazz->nativeprefix.empty() && clazz->nativeprefix[0] == '[')) {
    return nullptr;
  }
  std::shared_ptr<jnivm::Object> obj;
  if (clazz->Instantiate) {
    obj = clazz->Instantiate(jenv);
  } else {
    obj = std::make_shared<jnivm::Object>();
    obj->clazz = clazz;
  }
  if (!obj) {
    return nullptr;
  }
  return jnivm::JNITypes<std::shared_ptr<jnivm::Object>>::ToJNIReturnType(
      jenv, std::move(obj));
}

void usagi_delete_global_ref_hook(JNIEnv *env, jobject obj) {
  if (!env || !obj) {
    return;
  }
  std::shared_ptr<jnivm::Object> keep_alive;
  try {
    auto *jenv = jnivm::ENV::FromJNIEnv(env);
    keep_alive =
        jnivm::JNITypes<std::shared_ptr<jnivm::Object>>::JNICast(jenv, obj);
  } catch (...) {
  }
  static const auto orig =
      jnivm::VM::GetNativeInterfaceTemplate<false>().DeleteGlobalRef;
  orig(env, obj);
}

jclass usagi_find_class_hook(JNIEnv *env, const char *name) {
  if (!env || !name) {
    return nullptr;
  }
  auto *jenv = jnivm::ENV::FromJNIEnv(env);
  auto *vm = jenv->GetVM();
  std::shared_ptr<jnivm::Class> cl;
  {
    std::lock_guard<std::mutex> lock(vm->mtx);
    cl = jnivm::InternalFindClass(jenv, name, false, true);
    if (cl) {
      init_class_hierarchy_locked(vm, cl);
      if (std::strchr(name, '$')) {
        for (const auto &kv : vm->classes) {
          if (kv.second) {
            init_class_hierarchy_locked(vm, kv.second);
          }
        }
      }
    }
  }
  return jnivm::JNITypes<std::shared_ptr<jnivm::Class>>::ToJNIType(jenv, cl);
}

jint usagi_attach_current_thread_hook(JavaVM *java_vm, JNIEnv **penv,
                                      void *args) {
  auto *vm = dynamic_cast<UsagiJniVm *>(jnivm::VM::FromJavaVM(java_vm));
  if (!vm || !vm->orig_attach) {
    return JNI_ERR;
  }
  const jint status = vm->orig_attach(java_vm, penv, args);
  if (status == JNI_OK) {
    std::lock_guard<std::mutex> lock(vm->threads_mtx);
    vm->attached_threads.insert(std::this_thread::get_id());
  }
  return status;
}

jint usagi_get_env_hook(JavaVM *java_vm, void **penv, jint version) {
  if (penv) {
    *penv = nullptr;
  }
  auto *vm = dynamic_cast<UsagiJniVm *>(jnivm::VM::FromJavaVM(java_vm));
  if (!vm || !vm->orig_get_env) {
    return JNI_ERR;
  }
  {
    std::lock_guard<std::mutex> lock(vm->threads_mtx);
    if (vm->attached_threads.find(std::this_thread::get_id()) ==
        vm->attached_threads.end()) {
      return JNI_EDETACHED;
    }
  }
  return vm->orig_get_env(java_vm, penv, version);
}

jint usagi_detach_current_thread_hook(JavaVM *java_vm) {
  auto *base_vm = jnivm::VM::FromJavaVM(java_vm);
  auto *vm = dynamic_cast<UsagiJniVm *>(base_vm);
  if (!vm || !vm->orig_detach) {
    return JNI_ERR;
  }

  bool was_attached = false;
  {
    std::lock_guard<std::mutex> lock(vm->threads_mtx);
    was_attached = vm->attached_threads.find(std::this_thread::get_id()) !=
                   vm->attached_threads.end();
  }
  if (!was_attached) {
    return JNI_OK;
  }

  // Drain thread-local references before orig_detach locks VM::mtx so
  // ~DataObject (which may drop Rust GlobalRefs) never runs under VM::mtx.
#ifdef EnableJNIVMGC
  std::forward_list<std::vector<std::shared_ptr<jnivm::Object>>> drained;
  JNIEnv *raw_env = nullptr;
  if (vm->orig_get_env &&
      vm->orig_get_env(java_vm, reinterpret_cast<void **>(&raw_env),
                       JNI_VERSION_1_6) == JNI_OK &&
      raw_env) {
    auto *jenv = jnivm::ENV::FromJNIEnv(raw_env);
    drained.swap(jenv->localframe);
    jenv->localframe.emplace_front();
  }
#endif
  {
    std::lock_guard<std::mutex> lock(vm->threads_mtx);
    vm->attached_threads.erase(std::this_thread::get_id());
  }
  return vm->orig_detach(java_vm);
}

jint usagi_throw_new_hook(JNIEnv *env, jclass c, const char *message) {
  static const auto orig =
      jnivm::VM::GetNativeInterfaceTemplate<false>().ThrowNew;
  const jint status = orig(env, c, message ? message : "");
  if (status == JNI_OK && env && c) {
    auto *jenv = jnivm::ENV::FromJNIEnv(env);
    if (jenv && jenv->current_exception) {
      auto cls =
          jnivm::JNITypes<std::shared_ptr<jnivm::Class>>::JNICast(jenv, c);
      if (cls) {
        jenv->current_exception->clazz = cls;
      }
    }
  }
  return status;
}

} // namespace

UsagiJniVm::UsagiJniVm() : jnivm::VM(true) {
  JNIInvokeInterface ii = *GetJavaVM()->functions;
  orig_attach = ii.AttachCurrentThread;
  orig_detach = ii.DetachCurrentThread;
  orig_get_env = ii.GetEnv;
  ii.AttachCurrentThread = usagi_attach_current_thread_hook;
  ii.AttachCurrentThreadAsDaemon = usagi_attach_current_thread_hook;
  ii.GetEnv = usagi_get_env_hook;
  ii.DetachCurrentThread = usagi_detach_current_thread_hook;
  OverrideJNIInvokeInterface(ii);

  AddHook([](JNINativeInterface &ni) {
    ni.AllocObject = usagi_alloc_object_hook;
    ni.DeleteGlobalRef = usagi_delete_global_ref_hook;
    ni.FindClass = usagi_find_class_hook;
    ni.ThrowNew = usagi_throw_new_hook;
  });

  initialize();
  attached_threads.insert(std::this_thread::get_id());
  auto it = classes.find("java/lang/Object");
  if (it != classes.end()) {
    object_class = it->second;
  }
  for (const auto &kv : classes) {
    if (kv.second) {
      init_class_hierarchy_locked(this, kv.second);
    }
  }
}

UsagiJniVm::~UsagiJniVm() {
  clear_registered_methods_for_vm(this, true);
  clear_class_hierarchies_for_vm(this);
}

JNIEnv *current_env(const std::shared_ptr<jnivm::VM> &vm) {
  if (!vm) {
    set_error("invalid native VM");
    return nullptr;
  }

  JavaVM *java_vm = vm->GetJavaVM();
  if (!java_vm) {
    set_error("JavaVM unavailable");
    return nullptr;
  }

  JNIEnv *env = nullptr;
  const jint status =
      java_vm->GetEnv(reinterpret_cast<void **>(&env), JNI_VERSION_1_6);

  if (status != JNI_OK || !env) {
    set_error("JNI environment unavailable (thread not attached)");
    return nullptr;
  }

  return env;
}

JNIEnv *current_env(UsagiVm *vm) {
  if (!valid_vm(vm)) {
    return nullptr;
  }
  return current_env(vm->inner);
}

} // namespace usagi

extern "C" {

UsagiVm *usagi_vm_create(void) {
  return usagi::catch_to_ptr<UsagiVm>(
      []() -> UsagiVm * {
        auto handle = std::make_unique<UsagiVm>();
        handle->inner = std::make_shared<usagi::UsagiJniVm>();
        usagi::clear_error();
        return handle.release();
      },
      "failed to create JNI VM");
}

void usagi_vm_destroy(UsagiVm *vm) { delete vm; }
void usagi_vm_shutdown(UsagiVm *vm) {
  if (!vm || !vm->inner) {
    return;
  }
  usagi::clear_registered_methods_for_vm(vm->inner.get(), false);
}

JavaVM *usagi_vm_get_java_vm(UsagiVm *vm) {
  return usagi::catch_to_ptr<JavaVM>(
      [&]() -> JavaVM * {
        if (!usagi::valid_vm(vm)) {
          return nullptr;
        }

        JavaVM *java_vm = vm->inner->GetJavaVM();
        if (!java_vm) {
          usagi::set_error("JavaVM unavailable");
          return nullptr;
        }

        usagi::clear_error();
        return java_vm;
      },
      "failed to get JavaVM");
}

JNIEnv *usagi_vm_get_jni_env(UsagiVm *vm) {
  return usagi::catch_to_ptr<JNIEnv>(
      [&]() -> JNIEnv * {
        JNIEnv *env = usagi::current_env(vm);
        if (!env) {
          return nullptr;
        }

        usagi::clear_error();
        return env;
      },
      "failed to get JNIEnv");
}

jint usagi_vm_attach_current_thread(UsagiVm *vm, JNIEnv **out_env,
                                    int *out_attached) {
  if (out_env) {
    *out_env = nullptr;
  }
  if (out_attached) {
    *out_attached = 0;
  }

  return usagi::catch_to_status(
      [&]() -> jint {
        if (!usagi::valid_vm(vm) || !out_env) {
          usagi::set_error("invalid VM or output pointer");
          return JNI_ERR;
        }

        JavaVM *java_vm = vm->inner->GetJavaVM();
        if (!java_vm) {
          usagi::set_error("JavaVM unavailable");
          return JNI_ERR;
        }

        JNIEnv *env = nullptr;
        if (java_vm->GetEnv(reinterpret_cast<void **>(&env), JNI_VERSION_1_6) ==
                JNI_OK &&
            env) {
          *out_env = env;
          if (out_attached) {
            *out_attached = 0;
          }
          usagi::clear_error();
          return JNI_OK;
        }

        const jint status = java_vm->AttachCurrentThread(&env, nullptr);
        if (status != JNI_OK || !env) {
          usagi::set_error("failed to attach current thread");
          return status == JNI_OK ? JNI_ERR : status;
        }

        *out_env = env;
        if (out_attached) {
          *out_attached = 1;
        }
        usagi::clear_error();
        return JNI_OK;
      },
      "unexpected error attaching thread", JNI_ERR);
}

jint usagi_vm_detach_current_thread(UsagiVm *vm) {
  return usagi::catch_to_status(
      [&]() -> jint {
        if (!usagi::valid_vm(vm)) {
          return JNI_ERR;
        }

        JavaVM *java_vm = vm->inner->GetJavaVM();
        if (!java_vm) {
          usagi::set_error("JavaVM unavailable");
          return JNI_ERR;
        }

        const jint status = java_vm->DetachCurrentThread();
        if (status != JNI_OK) {
          usagi::set_error("failed to detach current thread");
          return status;
        }

        usagi::clear_error();
        return JNI_OK;
      },
      "unexpected error detaching thread", JNI_ERR);
}

jint usagi_vm_generate_class_dump(UsagiVm *vm, const char *path) {
  return usagi::catch_to_status(
      [&]() -> jint {
        if (!usagi::valid_vm(vm) || !path || path[0] == '\0') {
          usagi::set_error("invalid VM or dump path");
          return JNI_ERR;
        }

#ifdef JNI_DEBUG
        vm->inner->GenerateClassDump(path);
        usagi::clear_error();
        return JNI_OK;
#else
        usagi::set_error("libjnivm was built without JNI_DEBUG");
        return JNI_ERR;
#endif
      },
      "failed to generate class dump", JNI_ERR);
}

UsagiObject *usagi_vm_find_class(UsagiVm *vm, const char *internal_name) {
  return usagi::catch_to_ptr<UsagiObject>(
      [&]() -> UsagiObject * {
        if (!usagi::valid_vm(vm) || !internal_name ||
            internal_name[0] == '\0') {
          usagi::set_error("invalid VM or class name");
          return nullptr;
        }

        JNIEnv *env = usagi::current_env(vm);
        if (!env) {
          return nullptr;
        }

        jclass local = env->FindClass(internal_name);
        if (!local) {
          usagi::take_exception(env);
          usagi::set_error_if_empty("FindClass returned null");
          return nullptr;
        }

        usagi::LocalRefGuard guard{env, local};
        UsagiObject *object = usagi::make_object_handle(
            vm->inner, env, local, USAGI_OBJECT_KIND_CLASS);

        if (object) {
          usagi::clear_error();
        }
        return object;
      },
      "unexpected exception during class lookup");
}

} // extern "C"
