//! Таблица сегментов (GDT) и сегмент состояния задачи (TSS).
//!
//! В 64-битном режиме сегменты почти ничего не значат, но без них нельзя
//! различить код ядра (кольцо 0) и код приложений (кольцо 3), а TSS говорит
//! процессору, на какой стек переходить, когда приложение прерывается.

use core::arch::global_asm;
use core::mem::size_of;

pub const KERNEL_CODE: u16 = 0x08;
pub const KERNEL_DATA: u16 = 0x10;
/// Селекторы приложений; младшие два бита — запрошенный уровень привилегий 3.
pub const USER_DATA: u16 = 0x18 | 3;
pub const USER_CODE: u16 = 0x20 | 3;
const TSS_SELECTOR: u16 = 0x28;

#[repr(C, packed)]
struct Tss {
    reserved0: u32,
    /// Стек ядра, на который процессор переходит при прерывании из кольца 3.
    rsp0: u64,
    rsp1: u64,
    rsp2: u64,
    reserved1: u64,
    /// Запасные стеки для особо опасных исключений; первый — для двойной ошибки.
    ist: [u64; 7],
    reserved2: u64,
    reserved3: u16,
    io_map_base: u16,
}

#[repr(C, packed)]
struct Pointer {
    limit: u16,
    base: u64,
}

/// Сколько процессоров ядро готово обслуживать.
pub const MAX_CPUS: usize = 8;

const EMPTY_TSS: Tss = Tss {
    reserved0: 0,
    rsp0: 0,
    rsp1: 0,
    rsp2: 0,
    reserved1: 0,
    ist: [0; 7],
    reserved2: 0,
    reserved3: 0,
    io_map_base: size_of::<Tss>() as u16,
};

const INITIAL_GDT: [u64; 7] = [
    0,
    0x00AF_9A00_0000_FFFF, // код ядра, 64 бита
    0x00CF_9200_0000_FFFF, // данные ядра
    0x00CF_F200_0000_FFFF, // данные приложений
    0x00AF_FA00_0000_FFFF, // код приложений, 64 бита
    0,                     // TSS, младшая половина (заполняется в init)
    0,                     // TSS, старшая половина
];

/// Личная область процессора, на которую указывает регистр GS на входе
/// в системный вызов. Порядок полей известен ассемблерной заглушке.
#[repr(C)]
#[derive(Clone, Copy)]
struct CpuArea {
    /// Стек ядра задачи, которая сейчас выполняется на этом процессоре.
    kernel_rsp: u64,
    /// Временное место для RSP приложения.
    user_rsp: u64,
}

// У каждого процессора свои TSS и GDT: в TSS записан его текущий стек ядра.
static mut TSS: [Tss; MAX_CPUS] = [EMPTY_TSS; MAX_CPUS];
static mut GDT: [[u64; 7]; MAX_CPUS] = [INITIAL_GDT; MAX_CPUS];
static mut CPU_AREAS: [CpuArea; MAX_CPUS] = [CpuArea { kernel_rsp: 0, user_rsp: 0 }; MAX_CPUS];

global_asm!(
    r#"
.global domovoy_load_gdt
domovoy_load_gdt:
    lgdt [rdi]
    // Регистр CS нельзя записать напрямую: кладём новый селектор и адрес
    // возврата на стек и выполняем дальний возврат.
    push 0x08
    lea rax, [rip + domovoy_gdt_loaded]
    push rax
    .byte 0x48, 0xcb            // retfq
domovoy_gdt_loaded:
    mov ax, 0x10
    mov ds, ax
    mov es, ax
    mov ss, ax
    xor eax, eax
    mov fs, ax
    mov gs, ax
    mov ax, 0x28
    ltr ax
    ret
"#
);

extern "sysv64" {
    fn domovoy_load_gdt(pointer: *const Pointer);
}

/// Установить GDT и TSS процессора с номером `cpu`.
///
/// # Safety
/// Вызывается один раз на каждом процессоре, с запрещёнными прерываниями.
pub unsafe fn init(cpu: usize, double_fault_stack_top: u64) {
    const MSR_KERNEL_GS_BASE: u32 = 0xC000_0102;
    let tss = &raw mut (*(&raw mut TSS))[cpu];
    (*tss).ist[0] = double_fault_stack_top;

    let base = tss as u64;
    let limit = (size_of::<Tss>() - 1) as u64;
    let gdt = &raw mut (*(&raw mut GDT))[cpu];
    (*gdt)[5] = limit
        | ((base & 0xFF_FFFF) << 16)
        | (0x89 << 40) // присутствует, тип «свободный 64-битный TSS»
        | (((base >> 24) & 0xFF) << 56);
    (*gdt)[6] = base >> 32;

    let pointer = Pointer { limit: (size_of::<[u64; 7]>() - 1) as u16, base: gdt as u64 };
    let _ = (KERNEL_DATA, TSS_SELECTOR);
    domovoy_load_gdt(&pointer);
    // Заглушка системного вызова находит область процессора через swapgs.
    crate::arch::write_msr(MSR_KERNEL_GS_BASE, &raw const (*(&raw const CPU_AREAS))[cpu] as u64);
}

/// Задать стек ядра для следующего входа из кольца 3 на процессоре `cpu`:
/// и для прерываний (через TSS), и для `syscall` (через область процессора).
pub fn set_kernel_stack(cpu: usize, top: u64) {
    unsafe {
        (*(&raw mut TSS))[cpu].rsp0 = top;
        (*(&raw mut CPU_AREAS))[cpu].kernel_rsp = top;
    }
}
