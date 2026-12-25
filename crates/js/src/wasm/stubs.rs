//! The few pieces that have to be written for each processor by hand: the way
//! into machine code, the way out in the middle of it, and the place where
//! functions wait that were never called yet.
//!
//! The machine code of modules uses its own convention for calls, in which
//! nobody keeps registers for the caller. The way in keeps them all, so the
//! way out can forget every call in between: none of them is written in Rust.

use super::run::{Ctx, Store};
use std::arch::naked_asm;

/// Goes into a module. Returns 0, or 1 if it was left with [`exit`].
///
/// # Safety
/// All must come from the same instance, with room for all values.
#[cfg(target_arch = "x86_64")]
#[unsafe(naked)]
pub unsafe extern "sysv64" fn enter(
    entry: *const u8,
    code: *const u8,
    ctx: *mut Ctx,
    values: *mut u64,
    store: *mut Store,
) -> u32 {
    naked_asm!(
        "push rbx",
        "push rbp",
        "push r12",
        "push r13",
        "push r14",
        "push r15",
        "sub rsp, 8",
        "mov [r8], rsp",
        "mov rax, rdi",
        "mov rdi, rsi",
        "mov rsi, rdx",
        "mov rdx, rcx",
        "call rax",
        "xor eax, eax",
        "add rsp, 8",
        "pop r15",
        "pop r14",
        "pop r13",
        "pop r12",
        "pop rbp",
        "pop rbx",
        "ret",
    )
}

/// Leaves everything that has been called since [`enter`].
///
/// # Safety
/// Only machine code of a module may call it.
#[cfg(target_arch = "x86_64")]
#[unsafe(naked)]
pub unsafe extern "sysv64" fn exit(store: *mut Store, why: u32) {
    naked_asm!(
        "mov [rdi + 8], esi",
        "mov rsp, [rdi]",
        "mov eax, 1",
        "add rsp, 8",
        "pop r15",
        "pop r14",
        "pop r13",
        "pop r12",
        "pop rbp",
        "pop rbx",
        "ret",
    )
}

/// Where a function begins that has no code yet. Its number is in `r11`, and
/// the highest bit says that a place for results is the first argument.
#[cfg(target_arch = "x86_64")]
#[unsafe(naked)]
pub unsafe extern "sysv64" fn first_call() {
    naked_asm!(
        "push rbp",
        "mov rbp, rsp",
        "push rdi",
        "push rsi",
        "push rdx",
        "push rcx",
        "push r8",
        "push r9",
        "sub rsp, 128",
        "movups [rsp], xmm0",
        "movups [rsp + 16], xmm1",
        "movups [rsp + 32], xmm2",
        "movups [rsp + 48], xmm3",
        "movups [rsp + 64], xmm4",
        "movups [rsp + 80], xmm5",
        "movups [rsp + 96], xmm6",
        "movups [rsp + 112], xmm7",
        "test r11d, r11d",
        "cmovs rdi, rsi",
        "mov esi, r11d",
        "and esi, 0x7FFFFFFF",
        "call {lazy}",
        "mov r11, rax",
        "movups xmm0, [rsp]",
        "movups xmm1, [rsp + 16]",
        "movups xmm2, [rsp + 32]",
        "movups xmm3, [rsp + 48]",
        "movups xmm4, [rsp + 64]",
        "movups xmm5, [rsp + 80]",
        "movups xmm6, [rsp + 96]",
        "movups xmm7, [rsp + 112]",
        "add rsp, 128",
        "pop r9",
        "pop r8",
        "pop rcx",
        "pop rdx",
        "pop rsi",
        "pop rdi",
        "pop rbp",
        "jmp r11",
        lazy = sym super::run::lazy,
    )
}

/// The beginnings of all functions, before they have code. `wide` says for
/// each whether its results need a place in memory.
#[cfg(target_arch = "x86_64")]
pub fn beginnings(wide: impl ExactSizeIterator<Item = bool>) -> Vec<u8> {
    let target = first_call as *const () as u64;
    let mut out = vec![0x49, 0xBA];
    out.extend(target.to_le_bytes());
    out.extend([0x41, 0xFF, 0xE2]); // jmp r10
    out.resize(HEAD, 0x90);
    for (i, wide) in wide.enumerate() {
        let n = i as u32 | u32::from(wide) << 31;
        out.extend([0x41, 0xBB]); // mov r11d, …
        out.extend(n.to_le_bytes());
        out.push(0xE9); // jmp …
        let next = out.len() as i64 + 4;
        out.extend((-next as i32).to_le_bytes());
        out.push(0x90);
    }
    out
}

/// Bytes before the first beginning, and of each of them.
pub const HEAD: usize = 16;
pub const EACH: usize = 12;

#[cfg(target_arch = "aarch64")]
#[unsafe(naked)]
pub unsafe extern "C" fn enter(
    entry: *const u8,
    code: *const u8,
    ctx: *mut Ctx,
    values: *mut u64,
    store: *mut Store,
) -> u32 {
    naked_asm!(
        "stp x29, x30, [sp, #-160]!",
        "stp x19, x20, [sp, #16]",
        "stp x21, x22, [sp, #32]",
        "stp x23, x24, [sp, #48]",
        "stp x25, x26, [sp, #64]",
        "stp x27, x28, [sp, #80]",
        "stp d8, d9, [sp, #96]",
        "stp d10, d11, [sp, #112]",
        "stp d12, d13, [sp, #128]",
        "stp d14, d15, [sp, #144]",
        "mov x9, sp",
        "str x9, [x4]",
        "mov x9, x0",
        "mov x0, x1",
        "mov x1, x2",
        "mov x2, x3",
        "blr x9",
        "mov w0, #0",
        "ldp x19, x20, [sp, #16]",
        "ldp x21, x22, [sp, #32]",
        "ldp x23, x24, [sp, #48]",
        "ldp x25, x26, [sp, #64]",
        "ldp x27, x28, [sp, #80]",
        "ldp d8, d9, [sp, #96]",
        "ldp d10, d11, [sp, #112]",
        "ldp d12, d13, [sp, #128]",
        "ldp d14, d15, [sp, #144]",
        "ldp x29, x30, [sp], #160",
        "ret",
    )
}

#[cfg(target_arch = "aarch64")]
#[unsafe(naked)]
pub unsafe extern "C" fn exit(store: *mut Store, why: u32) {
    naked_asm!(
        "str w1, [x0, #8]",
        "ldr x9, [x0]",
        "mov sp, x9",
        "mov w0, #1",
        "ldp x19, x20, [sp, #16]",
        "ldp x21, x22, [sp, #32]",
        "ldp x23, x24, [sp, #48]",
        "ldp x25, x26, [sp, #64]",
        "ldp x27, x28, [sp, #80]",
        "ldp d8, d9, [sp, #96]",
        "ldp d10, d11, [sp, #112]",
        "ldp d12, d13, [sp, #128]",
        "ldp d14, d15, [sp, #144]",
        "ldp x29, x30, [sp], #160",
        "ret",
    )
}

/// Arguments begin at `x2`; the number of the function is in `x17`.
#[cfg(target_arch = "aarch64")]
#[unsafe(naked)]
pub unsafe extern "C" fn first_call() {
    naked_asm!(
        "stp x29, x30, [sp, #-208]!",
        "stp x0, x2, [sp, #16]",
        "stp x3, x4, [sp, #32]",
        "stp x5, x6, [sp, #48]",
        "stp x7, x8, [sp, #64]",
        "stp q0, q1, [sp, #80]",
        "stp q2, q3, [sp, #112]",
        "stp q4, q5, [sp, #144]",
        "stp q6, q7, [sp, #176]",
        "mov x0, x2",
        "mov w1, w17",
        "bl {lazy}",
        "mov x16, x0",
        "ldp x0, x2, [sp, #16]",
        "ldp x3, x4, [sp, #32]",
        "ldp x5, x6, [sp, #48]",
        "ldp x7, x8, [sp, #64]",
        "ldp q0, q1, [sp, #80]",
        "ldp q2, q3, [sp, #112]",
        "ldp q4, q5, [sp, #144]",
        "ldp q6, q7, [sp, #176]",
        "ldp x29, x30, [sp], #208",
        "br x16",
        lazy = sym super::run::lazy,
    )
}

#[cfg(target_arch = "aarch64")]
pub fn beginnings(wide: impl ExactSizeIterator<Item = bool>) -> Vec<u8> {
    let target = first_call as *const () as u64;
    let mut out = Vec::new();
    out.extend(0x5800_0050_u32.to_le_bytes()); // ldr x16, +8
    out.extend(0xD61F_0200_u32.to_le_bytes()); // br x16
    out.extend(target.to_le_bytes());
    for (i, _) in wide.enumerate() {
        let n = i as u32;
        out.extend((0x5280_0011 | (n & 0xFFFF) << 5).to_le_bytes()); // mov w17, …
        out.extend((0x72A0_0011 | (n >> 16) << 5).to_le_bytes()); // movk w17, …
        let back = -((out.len() / 4) as i32);
        out.extend((0x1400_0000 | back as u32 & 0x03FF_FFFF).to_le_bytes()); // b …
    }
    out
}
