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

static mut TSS: Tss = Tss {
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

static mut GDT: [u64; 7] = [
    0,
    0x00AF_9A00_0000_FFFF, // код ядра, 64 бита
    0x00CF_9200_0000_FFFF, // данные ядра
    0x00CF_F200_0000_FFFF, // данные приложений
    0x00AF_FA00_0000_FFFF, // код приложений, 64 бита
    0,                     // TSS, младшая половина (заполняется в init)
    0,                     // TSS, старшая половина
];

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

/// Установить собственные GDT и TSS.
///
/// # Safety
/// Вызывается один раз при загрузке, с запрещёнными прерываниями.
pub unsafe fn init(double_fault_stack_top: u64) {
    let tss = &raw mut TSS;
    (*tss).ist[0] = double_fault_stack_top;

    let base = tss as u64;
    let limit = (size_of::<Tss>() - 1) as u64;
    let gdt = &raw mut GDT;
    (*gdt)[5] = limit
        | ((base & 0xFF_FFFF) << 16)
        | (0x89 << 40) // присутствует, тип «свободный 64-битный TSS»
        | (((base >> 24) & 0xFF) << 56);
    (*gdt)[6] = base >> 32;

    let pointer = Pointer { limit: (size_of::<[u64; 7]>() - 1) as u16, base: gdt as u64 };
    let _ = (KERNEL_DATA, TSS_SELECTOR);
    domovoy_load_gdt(&pointer);
}

/// Стек ядра текущей задачи для входа через инструкцию `syscall`:
/// процессор в этом случае стек не переключает, это делает заглушка.
#[no_mangle]
#[allow(non_upper_case_globals)]
static mut domovoy_kernel_rsp: u64 = 0;

/// Задать стек ядра для следующего входа из кольца 3: и для прерываний, и для `syscall`.
pub fn set_kernel_stack(top: u64) {
    unsafe {
        (*(&raw mut TSS)).rsp0 = top;
        *(&raw mut domovoy_kernel_rsp) = top;
    }
}
