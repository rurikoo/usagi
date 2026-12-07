<h1 vertical-align="baseline">
  <img src=".github/assets/alice.webp" height="42" align="bottom" /> usagi
</h1>

Rust bindings for the C++ library `libjnivm`, for using pseudo **JNI** (Java Native Interface) functions in Rust.

> [!WARNING]
> This library is experimental and a work in progress. API and behavior may change, and bugs are possible! `.w.`

## Status

Currently, Linux (**x86_64** / **aarch64**) is officially supported. Any other platforms is not supported.

## Usage

```rust
use usagi::{Error, Output, Value, Vm};

fn main() -> Result<(), Error> {
    let vm = Vm::new()?;
    let env = vm.env()?;

    let math = env.define_class("com/example/Math")?;
    math.register_static_method("add", "(II)I", |_env, args| match args {
        [Value::Int(a), Value::Int(b)] => Ok(Value::Int(a + b)),
        _ => Err(Error::new("callback", "expected two ints")),
    })?;

    let add = math.static_method("add", "(II)I")?;
    if let Output::Int(sum) = add.call(None, &[Value::Int(2), Value::Int(3)])? {
        assert_eq!(sum, 5);
    }

    Ok(())
}
```

## Debugging JNI calls

Run with `USAGI_JNIVM_TRACE=1` or the `jnivm-trace` feature to log JNI lookups and calls from `libjnivm`.

Call `vm.generate_class_dump("stubs.cpp")?` after running your native library to dump stubs for everything it looked up. Needs `jnivm-debug`, on by default.

## Build flags

| Feature       | Env override        | Default | What it does                                  |
| ------------- | ------------------- | ------- | --------------------------------------------- |
| `jnivm-debug` | `USAGI_JNIVM_DEBUG` |   on    | Enables `Vm::generate_class_dump`             |
| `jnivm-trace` | `USAGI_JNIVM_TRACE` |   off   | Logs `libjnivm` JNI calls                     |
|     none      | `USAGI_JNIVM_GC`    |   on    | Keep on, pinned `libjnivm` breaks without it  |
