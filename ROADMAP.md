# Gale roadmap

LLVM is the default backend on macOS and Linux. **Gust** is Gale's own backend. Today it targets Apple silicon macOS. Both produce native executables.

## 1. Bring Gust to every platform Gale supports

Extend Gust to Linux, Intel Macs and **native Windows**, including x86-64 and ARM64. Windows means building and running `.exe` files without WSL. A port needs more than CPU instructions: it needs a working runtime, linker, installer and tests on the target OS.

## 2. Beat LLVM on every benchmark

Make Gust-generated programs faster than LLVM-generated programs on **each** [benchmark](bench/), not just at the median. Compare release builds on the same hardware, with the same inputs, outputs and safety checks. Publish individual results, including losses. Track compilation time separately.

## 3. Self-host the compiler

Write the compiler in Gale. Start with the existing Rust compiler, use it to build the Gale implementation, then have that compiler rebuild itself and pass the same test suite. Keep LLVM available as a backend.
