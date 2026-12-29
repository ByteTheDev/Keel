# Native modules

The native SDK is a preview for calling trusted Rust, C or C++ code from a Rendrix application. Native modules run machine code in the application process: Rendrix permissions do not sandbox them. Building, checking, testing and inspecting a module can also execute code. Only work with sources and dependencies you trust.

## Create and inspect a module

With the CLI, a Rust desktop toolchain and a C/C++ compiler installed, create a module in a trusted directory:

```sh
rendrix native init my-module rust
cd my-module
rendrix native check
rendrix native inspect
rendrix native test
rendrix native types
rendrix native build --release
rendrix native package
```

`init` also accepts `c` and `cpp`. If the CLI is installed separately from the repository, set `RENDRIX_ENGINE` to the absolute engine source directory. The generated Rust template references the SDK by absolute path; the full guide describes how to make the source package portable.

## Use and distribute

Authorize each module and its link mode through `nativeModules` in the application's `rendrix.json`. Build, run, dev and package generate a matching launcher. Native development restarts the process on changes. Dynamic deployments must include the adjacent hashed libraries. Test the packaged application on its target platform.

The [native module developer guide](https://github.com/ByteTheDev/Rendrix/blob/main/docs/NATIVE_MODULES.md) documents the ABI, manifest, permissions, generated bindings, lifecycle and packaging. The repository's `examples/native/app` demonstrates multiple modules and a scripted run.
