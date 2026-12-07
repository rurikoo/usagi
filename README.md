<h1 vertical-align="baseline">
  <img src=".github/assets/alice.webp" height="42" align="bottom" /> usagi
</h1>

Rust bindings for the C++ library `libjnivm`, for using pseudo **JNI** (Java Native Interface) functions in Rust.

> [!WARNING]
> This library is experimental and a work in progress. API and behavior may change, and bugs are possible! `.w.`

## Status
Currently, Linux (**x86_64** / **aarch64**) is officially supported. Any other platforms is not supported.

## Build Flags
You can configure the bundled `libjnivm` build through Cargo features:

- `jnivm-debug` (enabled by default): enables stub generation for `Vm::generate_class_dump`.
- `jnivm-trace` (disabled by default): enables `libjnivm` call logging.

Three build-time environment variables can override defaults (`1`, `true`, `yes`, or `on` enables a flag, and any other value disables it):

- `USAGI_JNIVM_DEBUG` and `USAGI_JNIVM_TRACE`: override the corresponding Cargo feature.
- `USAGI_JNIVM_GC`: defaults to `true`, because the pinned `libjnivm` submodule requires `JNIVM_ENABLE_GC=ON` to compile.
