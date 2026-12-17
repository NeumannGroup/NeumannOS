# XunilOS
XunilOS is an OS made from scratch in Rust.
The repo is based on the limine-rust-template.

## Disclaimer
**There is no ISO**, since the kernel does not support the iso9660 FS. Currently **only works in VMs**, even on x86_64. To boot it, the simplest way is to use `build_and_run.sh`, which builds the .img file needed and runs it with the appropriate command, if you have QEMU, Rust and other utilities installed. (or you can make a VM yourself and **put the .img file as a raw disk**) This is tested and does work. On real hardware, atleast with a Framework 16, it crashes with an XHCI BOT error, unable to read the init ELF from USB.

# Features

## Kernel
- x86_64 IDT, GDT, interrupts, kernel heap, PS2 mouse/keyboard, paging, syscalls and usermode.
- aarch64 kernel heap, paging, interrupts, syscalls, usermode
- PS2 keyboard/mouse on x86_64, virtio-input on aarch64
- VFS with mounts
- PCI support on x86_64
- AHCI/NVMe/USB Mass Storage support on x86_64
- virtio-block support on aarch64
- ext2 read/write support
- GPT read support
- Round-Robin scheduler
- ELF64 ET_EXEC and ET_DYN loading, verifying and running support
- IPC with granular permissions (read, write, manage)
- basic (and insecure) SHM support
- Limine bootloader
- Framebuffer and serial support
- Timing support based on IRQ
- Per-process address space, kernel & user stack
- Copy to and from userspace

## Apps
- doomgeneric: Doom ported to XunilOS. Isn't as easy, as i am using Rust and had to write my own libc stub.
- badapple: Grayscale Bad Apple by using numbers to represent shades of gray. Pretty easy, but this is the only place where I also used Python.
- shell: simplest "shell" possible
- helloworld: just prints helloworld to serial

## Init
- Desktop-like experience
- Window Management (close and minimize)
- Start menu to open applications
- BMP background
- Mouse support with a BMP image
- Dock where you can see currently open applications which can be minimized or unminimized

## Libxunil (libc stub)
- Basic functions of C (printf, strlen, etc)
- File I\O, IPC, time
- Input reading from Window Management
- SHM
- User Heap
- Window management
- IPC support
- XunilOS-native Syscalls (Linux compat comes later)
- Primitives, Framebuffer and font rendering

## Mirrors

[![Forgejo](https://img.shields.io/badge/Forgejo-git.csd4ni3l.hu-1e90ff)](https://git.csd4ni3l.hu/XunilGroup/XunilOS)
[![GitHub](https://img.shields.io/badge/GitHub-github.com-181717)](https://github.com/XunilGroup/XunilOS)
[![Codeberg](https://img.shields.io/badge/Codeberg-codeberg.org-2185D0)](https://codeberg.org/XunilGroup/XunilOS)
