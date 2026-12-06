#include "internal.hpp"

#include <unordered_set>

namespace {

struct FoundField {
  std::shared_ptr<jnivm::Class> declaring_class;
  jnivm::Field *field = nullptr;
};

FoundField find_field_no_create(
    jnivm::ENV *jenv, const std::shared_ptr<jnivm::Class> &cl, const char *name,
    const char *signature, bool is_static,
    std::unordered_set<const jnivm::Class *> &visited) {
  if (!cl || !visited.insert(cl.get()).second) {
    return {};
  }
  std::function<std::vector<std::shared_ptr<jnivm::Class>>(jnivm::ENV *)> bases;
  {
    std::lock_guard<std::mutex> lock(cl->mtx);
    for (const auto &f : cl->fields) {
      if (f && f->_static == is_static && f->name == name &&
          f->type == signature) {
        return {cl, f.get()};
      }
    }
    bases = cl->baseclasses;
  }
  if (bases) {
    for (const auto &base : bases(jenv)) {
      auto found =
          find_field_no_create(jenv, base, name, signature, is_static, visited);
      if (found.field) {
        return found;
      }
    }
  }
  return {};
}

} // namespace

extern "C" {

void *usagi_class_get_field(const UsagiObject *class_object, const char *name,
                            const char *signature, int is_static,
                            UsagiObject **out_declaring_class) {
  if (out_declaring_class) {
    *out_declaring_class = nullptr;
  }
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
          usagi::set_error("invalid field name or signature");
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
          usagi::set_error("jnivm could not resolve class");
          return nullptr;
        }

        std::unordered_set<const jnivm::Class *> visited;
        auto found = find_field_no_create(jenv, cl, name, signature,
                                          is_static != 0, visited);
        if (!found.field || !found.declaring_class) {
          usagi::set_error("field not found");
          return nullptr;
        }

        if (out_declaring_class) {
          jclass decl_local =
              jnivm::JNITypes<std::shared_ptr<jnivm::Class>>::ToJNIType(
                  jenv, found.declaring_class);
          if (!decl_local) {
            usagi::set_error("failed to wrap declaring class");
            return nullptr;
          }
          usagi::LocalRefGuard decl_guard{env, decl_local};
          UsagiObject *decl_handle = usagi::make_object_handle(
              class_object->owner, env, decl_local, USAGI_OBJECT_KIND_CLASS);
          if (!decl_handle) {
            return nullptr;
          }
          *out_declaring_class = decl_handle;
        }

        usagi::clear_error();
        return reinterpret_cast<void *>(found.field);
      },
      "unexpected exception during field lookup");
}

jint usagi_field_get(const UsagiObject *class_object,
                     const UsagiObject *receiver, void *field_id, int is_static,
                     char field_kind, jvalue *out_value, int out_object_kind,
                     UsagiObject **out_object) {
  if (!out_value || !out_object) {
    usagi::set_error("null output pointer");
    return USAGI_ERROR;
  }

  *out_object = nullptr;
  out_value->j = 0;

  return usagi::catch_to_status(
      [&]() -> jint {
        if (!usagi::valid_object(class_object)) {
          return USAGI_ERROR;
        }
        if (!field_id) {
          usagi::set_error("null field id");
          return USAGI_ERROR;
        }
        if (class_object->kind != USAGI_OBJECT_KIND_CLASS) {
          usagi::set_error("object is not a Java class");
          return USAGI_ERROR;
        }
        if (!usagi::valid_object_kind(out_object_kind)) {
          usagi::set_error("invalid output object kind");
          return USAGI_ERROR;
        }

        auto *field = static_cast<jnivm::Field *>(field_id);
        if (!usagi::field_has_accessor(field, false)) {
          usagi::set_error("field has no registered getter");
          return USAGI_ERROR;
        }

        JNIEnv *env = usagi::current_env(class_object->owner);
        if (!env) {
          return USAGI_ERROR;
        }

        jclass cls = static_cast<jclass>(class_object->global_ref);
        jfieldID fid = static_cast<jfieldID>(field_id);
        jobject self = nullptr;

        if (!is_static) {
          if (!usagi::valid_object(receiver)) {
            return USAGI_ERROR;
          }
          if (receiver->owner != class_object->owner) {
            usagi::set_error("receiver belongs to a different vm");
            return USAGI_ERROR;
          }
          if (class_object->class_name != "java/lang/Object" &&
              !usagi::is_instance_of_safe(env, receiver->global_ref, cls)) {
            usagi::set_error(
                "receiver is not an instance of the field's declaring class");
            return USAGI_ERROR;
          }
          self = receiver->global_ref;
        }

        jobject result = nullptr;
        bool threw = false;
        std::string what;

        try {
          switch (field_kind) {
          case 'Z': {
            const jboolean raw = is_static ? env->GetStaticBooleanField(cls, fid)
                                           : env->GetBooleanField(self, fid);
            out_value->z = raw != JNI_FALSE ? JNI_TRUE : JNI_FALSE;
            break;
          }
          case 'B':
            out_value->b = is_static ? env->GetStaticByteField(cls, fid)
                                     : env->GetByteField(self, fid);
            break;
          case 'C':
            out_value->c = is_static ? env->GetStaticCharField(cls, fid)
                                     : env->GetCharField(self, fid);
            break;
          case 'S':
            out_value->s = is_static ? env->GetStaticShortField(cls, fid)
                                     : env->GetShortField(self, fid);
            break;
          case 'I':
            out_value->i = is_static ? env->GetStaticIntField(cls, fid)
                                     : env->GetIntField(self, fid);
            break;
          case 'J':
            out_value->j = is_static ? env->GetStaticLongField(cls, fid)
                                     : env->GetLongField(self, fid);
            break;
          case 'F':
            out_value->f = is_static ? env->GetStaticFloatField(cls, fid)
                                     : env->GetFloatField(self, fid);
            break;
          case 'D':
            out_value->d = is_static ? env->GetStaticDoubleField(cls, fid)
                                     : env->GetDoubleField(self, fid);
            break;
          case 'L':
          case '[':
            result = is_static ? env->GetStaticObjectField(cls, fid)
                               : env->GetObjectField(self, fid);
            break;
          default:
            usagi::set_error("unknown field kind");
            return USAGI_ERROR;
          }
        } catch (const std::exception &e) {
          threw = true;
          what = e.what();
        } catch (...) {
          threw = true;
        }

        usagi::LocalRefGuard guard{env, result};
        const bool pending = usagi::take_exception(env);
        if (threw || pending) {
          out_value->j = 0;
          if (!what.empty()) {
            usagi::set_error(what.c_str());
          } else if (usagi::current_error().empty()) {
            usagi::set_error("java field getter threw an exception");
          }
          return USAGI_EXCEPTION;
        }

        if (result) {
          const auto kind = static_cast<UsagiObjectKind>(out_object_kind);
          UsagiObject *handle =
              usagi::make_object_handle(class_object->owner, env, result, kind);
          if (!handle) {
            return USAGI_ERROR;
          }
          *out_object = handle;
        }

        usagi::clear_error();
        return USAGI_OK;
      },
      "unexpected exception reading Java field");
}

jint usagi_field_set(const UsagiObject *class_object,
                     const UsagiObject *receiver, void *field_id, int is_static,
                     char field_kind, jvalue value) {
  return usagi::catch_to_status(
      [&]() -> jint {
        if (!usagi::valid_object(class_object)) {
          return USAGI_ERROR;
        }
        if (!field_id) {
          usagi::set_error("null field id");
          return USAGI_ERROR;
        }
        if (class_object->kind != USAGI_OBJECT_KIND_CLASS) {
          usagi::set_error("object is not a Java class");
          return USAGI_ERROR;
        }

        auto *field = static_cast<jnivm::Field *>(field_id);
        if (!usagi::field_has_accessor(field, true)) {
          usagi::set_error("field has no registered setter");
          return USAGI_ERROR;
        }

        JNIEnv *env = usagi::current_env(class_object->owner);
        if (!env) {
          return USAGI_ERROR;
        }

        jclass cls = static_cast<jclass>(class_object->global_ref);
        jfieldID fid = static_cast<jfieldID>(field_id);
        jobject self = nullptr;

        if (!is_static) {
          if (!usagi::valid_object(receiver)) {
            return USAGI_ERROR;
          }
          if (receiver->owner != class_object->owner) {
            usagi::set_error("receiver belongs to a different vm");
            return USAGI_ERROR;
          }
          if (class_object->class_name != "java/lang/Object" &&
              !usagi::is_instance_of_safe(env, receiver->global_ref, cls)) {
            usagi::set_error(
                "receiver is not an instance of the field's declaring class");
            return USAGI_ERROR;
          }
          self = receiver->global_ref;
        }

        bool threw = false;
        std::string what;

        try {
          switch (field_kind) {
          case 'Z': {
            const jboolean v = value.z != JNI_FALSE ? JNI_TRUE : JNI_FALSE;
            if (is_static) {
              env->SetStaticBooleanField(cls, fid, v);
            } else {
              env->SetBooleanField(self, fid, v);
            }
            break;
          }
          case 'B':
            if (is_static) {
              env->SetStaticByteField(cls, fid, value.b);
            } else {
              env->SetByteField(self, fid, value.b);
            }
            break;
          case 'C':
            if (is_static) {
              env->SetStaticCharField(cls, fid, value.c);
            } else {
              env->SetCharField(self, fid, value.c);
            }
            break;
          case 'S':
            if (is_static) {
              env->SetStaticShortField(cls, fid, value.s);
            } else {
              env->SetShortField(self, fid, value.s);
            }
            break;
          case 'I':
            if (is_static) {
              env->SetStaticIntField(cls, fid, value.i);
            } else {
              env->SetIntField(self, fid, value.i);
            }
            break;
          case 'J':
            if (is_static) {
              env->SetStaticLongField(cls, fid, value.j);
            } else {
              env->SetLongField(self, fid, value.j);
            }
            break;
          case 'F':
            if (is_static) {
              env->SetStaticFloatField(cls, fid, value.f);
            } else {
              env->SetFloatField(self, fid, value.f);
            }
            break;
          case 'D':
            if (is_static) {
              env->SetStaticDoubleField(cls, fid, value.d);
            } else {
              env->SetDoubleField(self, fid, value.d);
            }
            break;
          case 'L':
          case '[':
            if (is_static) {
              env->SetStaticObjectField(cls, fid, value.l);
            } else {
              env->SetObjectField(self, fid, value.l);
            }
            break;
          default:
            usagi::set_error("unknown field kind");
            return USAGI_ERROR;
          }
        } catch (const std::exception &e) {
          threw = true;
          what = e.what();
        } catch (...) {
          threw = true;
        }

        const bool pending = usagi::take_exception(env);
        if (threw || pending) {
          if (!what.empty()) {
            usagi::set_error(what.c_str());
          } else if (usagi::current_error().empty()) {
            usagi::set_error("java field setter threw an exception");
          }
          return USAGI_EXCEPTION;
        }

        usagi::clear_error();
        return USAGI_OK;
      },
      "unexpected exception writing Java field");
}

} // extern "C"
