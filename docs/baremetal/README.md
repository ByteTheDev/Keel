# Experimental x86_64 freestanding builds

From the repository root, use an x86_64 ELF toolchain with a GNU-compatible linker.

    KEEL_CC=x86_64-elf-gcc keel build --freestanding examples/baremetal/hello.kl -o hello.elf

Keel includes the adjacent hello.c and embeds compiler/rt/kernel.ld in the compiler.
The script places text at 0x100000. A loader must map the ELF segments, zero BSS,
enter long mode, set up a System V ABI stack and call the ELF entry kernel_main
with port I/O privileges. This example assumes an initialized 16550-compatible
COM1 at 0x3F8 with the divisor latch disabled. It writes `hello` and spins.
There is no bootloader in the output.

Use a parameterless Keel kernel_main with no return value. User functions cannot
declare +io, +fs, +net, +db, +time or +alloc. Use +unsafe and a reason for C calls.
Stick to scalar operations. Implicit allocation and other runtime-dependent
operations may still generate references that fail to compile or link.
