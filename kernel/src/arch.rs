//! Низкоуровневые операции x86_64: порты ввода-вывода, остановка процессора.

use core::arch::asm;

/// Записать байт в порт ввода-вывода.
#[inline]
pub fn outb(port: u16, value: u8) {
    unsafe {
        asm!("out dx, al", in("dx") port, in("al") value, options(nomem, nostack, preserves_flags));
    }
}

/// Прочитать байт из порта ввода-вывода.
#[inline]
pub fn inb(port: u16) -> u8 {
    let value: u8;
    unsafe {
        asm!("in al, dx", in("dx") port, out("al") value, options(nomem, nostack, preserves_flags));
    }
    value
}

/// Запретить аппаратные прерывания.
#[inline]
pub fn disable_interrupts() {
    unsafe { asm!("cli", options(nomem, nostack)) };
}

/// Остановить процессор навсегда.
pub fn halt_forever() -> ! {
    loop {
        unsafe { asm!("hlt", options(nomem, nostack)) };
    }
}

/// Завершить эмулятор QEMU через устройство isa-debug-exit (порт 0xF4).
/// Код завершения QEMU будет равен `(code << 1) | 1`.
#[cfg(feature = "qemu-exit")]
pub fn qemu_exit(code: u8) {
    outb(0xF4, code);
}

/// Разрешить аппаратные прерывания.
#[inline]
pub fn enable_interrupts() {
    unsafe { asm!("sti", options(nomem, nostack)) };
}

/// Усыпить процессор до следующего прерывания.
#[inline]
pub fn wait_for_interrupt() {
    // Без пометки nomem: пока процессор спит, обработчик прерывания меняет
    // память, и компилятор обязан перечитать её после пробуждения.
    unsafe { asm!("hlt", options(nostack)) };
}

/// Адрес, обращение к которому вызвало последнюю ошибку страницы.
#[inline]
pub fn read_cr2() -> u64 {
    let value: u64;
    unsafe { asm!("mov {}, cr2", out(reg) value, options(nomem, nostack, preserves_flags)) };
    value
}

/// Физический адрес корневой таблицы страниц текущего адресного пространства.
#[inline]
pub fn read_cr3() -> u64 {
    let value: u64;
    unsafe { asm!("mov {}, cr3", out(reg) value, options(nomem, nostack, preserves_flags)) };
    value
}

/// Переключить адресное пространство.
///
/// # Safety
/// `pml4` должен указывать на корректную корневую таблицу, в которой отображено ядро.
#[inline]
pub unsafe fn write_cr3(pml4: u64) {
    asm!("mov cr3, {}", in(reg) pml4, options(nostack, preserves_flags));
}

/// Записать модельно-зависимый регистр процессора.
///
/// # Safety
/// Значение должно быть допустимым для этого регистра.
#[inline]
pub unsafe fn write_msr(register: u32, value: u64) {
    asm!("wrmsr", in("ecx") register, in("eax") value as u32, in("edx") (value >> 32) as u32, options(nomem, nostack, preserves_flags));
}

/// Прочитать модельно-зависимый регистр процессора.
#[inline]
pub fn read_msr(register: u32) -> u64 {
    let (low, high): (u32, u32);
    unsafe { asm!("rdmsr", in("ecx") register, out("eax") low, out("edx") high, options(nomem, nostack, preserves_flags)) };
    (high as u64) << 32 | low as u64
}

/// Включить защиту памяти процессора: запрет исполнения страниц с пометкой
/// «не исполнять» (EFER.NXE) и запрет ядру писать в страницы только для
/// чтения (CR0.WP).
///
/// # Safety
/// Вызывать до загрузки таблиц страниц, в которых есть пометка «не исполнять».
pub unsafe fn enable_memory_protection() {
    const EFER: u32 = 0xC000_0080;
    write_msr(EFER, read_msr(EFER) | 1 << 11);
    core::arch::asm!(
        "mov {tmp}, cr0",
        "or {tmp}, 0x10000",
        "mov cr0, {tmp}",
        tmp = out(reg) _,
        options(nomem, nostack)
    );
}

pub fn read_cr0() -> u64 {
    let value: u64;
    unsafe { asm!("mov {}, cr0", out(reg) value, options(nomem, nostack, preserves_flags)) };
    value
}

pub fn read_cr4() -> u64 {
    let value: u64;
    unsafe { asm!("mov {}, cr4", out(reg) value, options(nomem, nostack, preserves_flags)) };
    value
}

/// Заставить процессор забыть запомненные переводы адресов после того, как
/// изменились права страниц ядра.
pub fn flush_address_translation() {
    unsafe { write_cr3(read_cr3()) };
}

/// Заставить процессор забыть перевод одного адреса: страницу убрали.
pub fn flush_page(address: u64) {
    unsafe { asm!("invlpg [{}]", in(reg) address, options(nostack, preserves_flags)) };
}

/// Прочитать из порта ввода-вывода значение шириной 1, 2 или 4 байта.
pub fn port_read(port: u16, width: u64) -> u32 {
    let value: u32;
    unsafe {
        match width {
            1 => asm!("in al, dx", "movzx eax, al", in("dx") port, out("eax") value, options(nomem, nostack)),
            2 => asm!("in ax, dx", "movzx eax, ax", in("dx") port, out("eax") value, options(nomem, nostack)),
            _ => asm!("in eax, dx", in("dx") port, out("eax") value, options(nomem, nostack)),
        }
    }
    value
}

/// Записать в порт ввода-вывода значение шириной 1, 2 или 4 байта.
pub fn port_write(port: u16, width: u64, value: u32) {
    unsafe {
        match width {
            1 => asm!("out dx, al", in("dx") port, in("eax") value, options(nomem, nostack)),
            2 => asm!("out dx, ax", in("dx") port, in("eax") value, options(nomem, nostack)),
            _ => asm!("out dx, eax", in("dx") port, in("eax") value, options(nomem, nostack)),
        }
    }
}

/// Счётчик тактов процессора: меняется непредсказуемо быстро.
pub fn read_tsc() -> u64 {
    unsafe { core::arch::x86_64::_rdtsc() }
}
