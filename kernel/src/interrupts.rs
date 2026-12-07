//! Прерывания и исключения: таблица IDT, общая точка входа, таймер.
//!
//! Любое событие — тик таймера, ошибка в программе или системный вызов —
//! приходит в ядро одинаково: заглушка на ассемблере сохраняет все регистры
//! прерванного кода в «кадр прерывания» на стеке ядра и вызывает
//! `domovoy_interrupt_dispatch`. Та возвращает указатель на кадр, с которого
//! нужно продолжить работу. Если вернуть кадр другой задачи, получается
//! переключение задач.

use crate::arch::{self, outb};
use crate::gdt;
use crate::state::kernel;
use core::arch::global_asm;
use core::fmt::Write;
use core::mem::size_of;
use core::sync::atomic::{AtomicBool, Ordering};

pub const VECTOR_BREAKPOINT: u64 = 3;
pub const VECTOR_PAGE_FAULT: u64 = 14;
pub const VECTOR_TIMER: u64 = 32;
const VECTOR_SPURIOUS: u64 = 39;
const VECTOR_APIC_SPURIOUS: u64 = 255;
/// Не настоящий вектор: так заглушка `syscall` помечает свой кадр.
pub const VECTOR_SYSCALL: u64 = 0x80;

/// Частота системного таймера, тиков в секунду.
pub const TIMER_HZ: u32 = 100;

/// Сохранённое состояние прерванного кода. Порядок полей совпадает с порядком,
/// в котором заглушка кладёт регистры на стек.
#[repr(C, align(16))]
pub struct TrapFrame {
    /// Состояние FPU и SSE в формате FXSAVE.
    pub fx: [u8; 512],
    pub r15: u64,
    pub r14: u64,
    pub r13: u64,
    pub r12: u64,
    pub r11: u64,
    pub r10: u64,
    pub r9: u64,
    pub r8: u64,
    pub rbp: u64,
    pub rdi: u64,
    pub rsi: u64,
    pub rdx: u64,
    pub rcx: u64,
    pub rbx: u64,
    pub rax: u64,
    pub vector: u64,
    pub error_code: u64,
    // Эту часть кладёт сам процессор.
    pub rip: u64,
    pub cs: u64,
    pub rflags: u64,
    pub rsp: u64,
    pub ss: u64,
}

impl TrapFrame {
    /// Пришло ли прерывание из кода приложения (кольцо 3).
    pub fn from_user(&self) -> bool {
        self.cs & 3 == 3
    }
}

global_asm!(
    r#"
// 256 одинаковых по размеру заглушек, по одной на каждый вектор.
// Для исключений без кода ошибки кладём ноль, чтобы кадр всегда был одной формы.
.global domovoy_isr_stubs
.balign 16
domovoy_isr_stubs:
.set domovoy_vector, 0
.rept 256
    .balign 16
    .if (domovoy_vector == 8) || ((domovoy_vector >= 10) && (domovoy_vector <= 14)) || (domovoy_vector == 17) || (domovoy_vector == 21) || (domovoy_vector == 29) || (domovoy_vector == 30)
    .else
    push 0
    .endif
    push domovoy_vector
    jmp domovoy_isr_common
    .set domovoy_vector, domovoy_vector + 1
.endr

.balign 16
domovoy_isr_common:
    push rax
    push rbx
    push rcx
    push rdx
    push rsi
    push rdi
    push rbp
    push r8
    push r9
    push r10
    push r11
    push r12
    push r13
    push r14
    push r15
    sub rsp, 512
    fxsave64 [rsp]
    cld
    mov rdi, rsp
    call domovoy_interrupt_dispatch
    // Продолжаем с кадра, который выбрало ядро (возможно, другой задачи).
    mov rsp, rax
    // Блокировку ядра отпускаем только здесь, уже уйдя со стека прежней
    // задачи: с этого момента её может продолжить другой процессор.
    mov byte ptr [rip + domovoy_kernel_lock], 0
    fxrstor64 [rsp]
    add rsp, 512
    pop r15
    pop r14
    pop r13
    pop r12
    pop r11
    pop r10
    pop r9
    pop r8
    pop rbp
    pop rdi
    pop rsi
    pop rdx
    pop rcx
    pop rbx
    pop rax
    add rsp, 16
    iretq

// Вход по инструкции `syscall`. Процессор не переключает стек и ничего на него
// не кладёт: адрес возврата лежит в RCX, флаги в R11. Заглушка сама переходит
// на стек ядра и собирает такой же кадр, как при прерывании, после чего
// системный вызов идёт по общему пути.
.global domovoy_syscall_entry
.balign 16
domovoy_syscall_entry:
    swapgs                                  // GS указывает на область процессора
    mov gs:[8], rsp
    mov rsp, gs:[0]
    push 0x1b                               // SS приложения
    push qword ptr gs:[8]                   // RSP приложения
    swapgs                                  // возвращаем GS приложения
    push r11                                // RFLAGS
    push 0x23                               // CS приложения
    push rcx                                // RIP
    push 0                                  // код ошибки
    push 0x80                               // «вектор» системного вызова
    jmp domovoy_isr_common
"#
);

extern "C" {
    static domovoy_isr_stubs: u8;
    static domovoy_syscall_entry: u8;
}

/// Блокировка ядра. Ядро не рассчитано на одновременную работу на нескольких
/// процессорах, поэтому в него входит только один процессор за раз; остальные
/// в это время выполняют приложения или ждут. Захватывается на входе в
/// обработчик, отпускается ассемблерной заглушкой на выходе.
#[no_mangle]
#[allow(non_upper_case_globals)]
static domovoy_kernel_lock: AtomicBool = AtomicBool::new(false);

/// Войти в ядро: дождаться, пока из него выйдут другие процессоры.
/// Прерывания должны быть запрещены.
pub fn lock_kernel() {
    while domovoy_kernel_lock.compare_exchange_weak(false, true, Ordering::Acquire, Ordering::Relaxed).is_err() {
        core::hint::spin_loop();
    }
}

/// Выйти из ядра (для кода, вошедшего через `lock_kernel`).
pub fn unlock_kernel() {
    domovoy_kernel_lock.store(false, Ordering::Release);
}

/// Номера APIC известных процессоров: индекс — номер процессора в ядре.
static mut CPU_APIC_IDS: [u32; gdt::MAX_CPUS] = [u32::MAX; gdt::MAX_CPUS];

/// Номер APIC процессора, на котором выполняется этот код.
pub fn apic_id() -> u32 {
    apic_read(APIC_ID) >> 24
}

/// Запомнить, что процессор с таким номером APIC — это процессор `cpu`.
pub fn register_cpu(cpu: usize, apic_id: u32) {
    unsafe { (*(&raw mut CPU_APIC_IDS))[cpu] = apic_id };
}

/// Номер процессора, на котором выполняется этот код.
pub fn current_cpu() -> usize {
    let id = apic_id();
    unsafe { (*(&raw const CPU_APIC_IDS)).iter().position(|&known| known == id).unwrap_or(0) }
}

const MSR_EFER: u32 = 0xC000_0080;
const MSR_STAR: u32 = 0xC000_0081;
const MSR_LSTAR: u32 = 0xC000_0082;
const MSR_SFMASK: u32 = 0xC000_0084;

/// Включить инструкцию `syscall` и указать её точку входа.
pub unsafe fn init_syscall() {
    arch::write_msr(MSR_EFER, arch::read_msr(MSR_EFER) | 1);
    // Селекторы ядра для входа; возвращаемся всегда через iretq, поэтому
    // поле для sysret не используется.
    arch::write_msr(MSR_STAR, (gdt::KERNEL_CODE as u64) << 32);
    arch::write_msr(MSR_LSTAR, (&raw const domovoy_syscall_entry) as u64);
    // На входе сбрасываем флаги прерываний, трассировки и направления.
    arch::write_msr(MSR_SFMASK, 0x700);
}

#[repr(C)]
#[derive(Clone, Copy)]
struct IdtEntry {
    offset_low: u16,
    selector: u16,
    ist: u8,
    attributes: u8,
    offset_middle: u16,
    offset_high: u32,
    reserved: u32,
}

#[repr(C, packed)]
struct Pointer {
    limit: u16,
    base: u64,
}

static mut IDT: [IdtEntry; 256] = [IdtEntry {
    offset_low: 0,
    selector: 0,
    ist: 0,
    attributes: 0,
    offset_middle: 0,
    offset_high: 0,
    reserved: 0,
}; 256];

/// Установить IDT и настроить системный таймер.
///
/// # Safety
/// Вызывается один раз при загрузке, после `gdt::init`, с запрещёнными прерываниями.
pub unsafe fn init() {
    let stubs = (&raw const domovoy_isr_stubs) as u64;
    let idt = &raw mut IDT;
    for vector in 0..256u64 {
        let handler = stubs + vector * 16;
        (*idt)[vector as usize] = IdtEntry {
            offset_low: handler as u16,
            selector: gdt::KERNEL_CODE,
            // Двойная ошибка обрабатывается на запасном стеке: обычный мог быть испорчен.
            ist: if vector == 8 { 1 } else { 0 },
            // Шлюз прерывания, доступный только кольцу 0: приложение не может
            // вызвать обработчик командой `int`.
            attributes: 0x8E,
            offset_middle: (handler >> 16) as u16,
            offset_high: (handler >> 32) as u32,
            reserved: 0,
        };
    }
    load_idt();
    init_timer();
    init_syscall();
}

/// Загрузить общую таблицу прерываний на текущем процессоре.
///
/// # Safety
/// Таблица уже заполнена вызовом `init`.
pub unsafe fn load_idt() {
    let pointer = Pointer { limit: (size_of::<[IdtEntry; 256]>() - 1) as u16, base: (&raw const IDT) as u64 };
    core::arch::asm!("lidt [{}]", in(reg) &pointer, options(readonly, nostack, preserves_flags));
}

/// Регистры локального контроллера прерываний (APIC) процессора.
const APIC_ID: u64 = 0x20;
const APIC_EOI: u64 = 0xB0;
const APIC_COMMAND_LOW: u64 = 0x300;
const APIC_COMMAND_HIGH: u64 = 0x310;
const APIC_SPURIOUS: u64 = 0xF0;
const APIC_TIMER: u64 = 0x320;
const APIC_TIMER_INITIAL: u64 = 0x380;
const APIC_TIMER_CURRENT: u64 = 0x390;
const APIC_TIMER_DIVIDE: u64 = 0x3E0;
const APIC_TIMER_MASKED: u32 = 1 << 16;
const APIC_TIMER_PERIODIC: u32 = 1 << 17;

/// Адрес регистров APIC и измеренная частота его таймера.
static mut APIC_BASE: u64 = 0;
static mut APIC_TIMER_HZ: u64 = 0;
/// Сколько отсчётов таймера APIC приходится на один тик планировщика.
static mut APIC_TIMER_PERIOD: u32 = 0;

fn apic_write(register: u64, value: u32) {
    unsafe { ((*(&raw const APIC_BASE) + register) as *mut u32).write_volatile(value) }
}

fn apic_read(register: u64) -> u32 {
    unsafe { ((*(&raw const APIC_BASE) + register) as *const u32).read_volatile() }
}

/// Измеренная частота таймера APIC, в мегагерцах.
pub fn timer_clock_mhz() -> u64 {
    unsafe { *(&raw const APIC_TIMER_HZ) / 1_000_000 }
}

/// Настроить системный таймер на `TIMER_HZ` тиков в секунду.
///
/// Тики даёт таймер локального APIC: он есть у каждого процессора, и на нём
/// же будет работать планировщик на нескольких процессорах. Его частота
/// заранее неизвестна, поэтому один раз измеряем её по старому таймеру PIT,
/// частота которого задана стандартом. Старый контроллер прерываний (PIC)
/// после этого не используется.
unsafe fn init_timer() {
    const APIC_BASE_MSR: u32 = 0x1B;
    const APIC_ENABLED: u64 = 1 << 11;
    const X2APIC_MODE: u64 = 1 << 10;
    let base = arch::read_msr(APIC_BASE_MSR);
    if base & X2APIC_MODE != 0 {
        return; // регистры доступны иначе; частота останется нулевой, загрузка остановится
    }
    arch::write_msr(APIC_BASE_MSR, base | APIC_ENABLED);
    *(&raw mut APIC_BASE) = crate::memory::phys_to_virt(base & 0x000F_FFFF_FFFF_F000);

    // Линии PIC по умолчанию занимают векторы исключений процессора: переносим
    // их на 32..47 и закрываем все, чтобы случайный сигнал не выглядел ошибкой.
    outb(0x20, 0x11);
    outb(0xA0, 0x11);
    outb(0x21, 32);
    outb(0xA1, 40);
    outb(0x21, 4);
    outb(0xA1, 2);
    outb(0x21, 1);
    outb(0xA1, 1);
    outb(0x21, 0xFF);
    outb(0xA1, 0xFF);

    register_cpu(0, apic_id());
    apic_write(APIC_SPURIOUS, 0x100 | VECTOR_APIC_SPURIOUS as u32); // включаем APIC
    apic_write(APIC_TIMER, APIC_TIMER_MASKED);
    apic_write(APIC_TIMER_DIVIDE, 0x3); // делитель 16

    // PIT отсчитывает 10 мс, а мы смотрим, сколько за это время насчитал таймер APIC.
    const SAMPLE_HZ: u64 = 100;
    apic_write(APIC_TIMER_INITIAL, u32::MAX);
    pit_wait(1_000_000 / SAMPLE_HZ as u32);
    let counted = u32::MAX - apic_read(APIC_TIMER_CURRENT);
    apic_write(APIC_TIMER_INITIAL, 0);
    if counted == 0 {
        return;
    }
    *(&raw mut APIC_TIMER_HZ) = counted as u64 * 16 * SAMPLE_HZ;
    *(&raw mut APIC_TIMER_PERIOD) = ((counted as u64 * SAMPLE_HZ / TIMER_HZ as u64) as u32).max(1);
    start_timer();
}

/// Запустить тики планировщика на текущем процессоре.
unsafe fn start_timer() {
    apic_write(APIC_TIMER_DIVIDE, 0x3);
    apic_write(APIC_TIMER, VECTOR_TIMER as u32 | APIC_TIMER_PERIODIC);
    apic_write(APIC_TIMER_INITIAL, *(&raw const APIC_TIMER_PERIOD));
}

/// Включить APIC и таймер на дополнительном процессоре. Частота уже измерена
/// на первом: у процессоров одной машины она одинакова.
///
/// # Safety
/// Вызывается на новом процессоре после `load_idt`, с запрещёнными прерываниями.
pub unsafe fn init_secondary() {
    const APIC_BASE_MSR: u32 = 0x1B;
    arch::write_msr(APIC_BASE_MSR, arch::read_msr(APIC_BASE_MSR) | 1 << 11);
    apic_write(APIC_SPURIOUS, 0x100 | VECTOR_APIC_SPURIOUS as u32);
    start_timer();
    init_syscall();
}

/// Подождать заданное число микросекунд (до 50 000) по второму каналу PIT.
pub fn pit_wait(microseconds: u32) {
    const PIT_HZ: u64 = 1_193_182;
    let count = (PIT_HZ * microseconds as u64 / 1_000_000).clamp(1, 0xFFFF) as u16;
    outb(0x61, (arch::inb(0x61) & 0xFC) | 1); // счёт разрешён, динамик выключен
    outb(0x43, 0xB0); // канал 2, однократный отсчёт
    outb(0x42, count as u8);
    outb(0x42, (count >> 8) as u8);
    while arch::inb(0x61) & 0x20 == 0 {
        core::hint::spin_loop();
    }
}

/// Послать другому процессору служебную команду через APIC.
pub fn send_processor_command(apic_id: u32, command: u32) {
    apic_write(APIC_COMMAND_HIGH, apic_id << 24);
    apic_write(APIC_COMMAND_LOW, command);
    while apic_read(APIC_COMMAND_LOW) & (1 << 12) != 0 {
        core::hint::spin_loop();
    }
}

/// Сколько линий прерываний устройств обслуживает ядро.
pub const DEVICE_LINES: usize = 24;
/// Линия N приходит процессору как вектор `VECTOR_DEVICE_BASE + N`.
const VECTOR_DEVICE_BASE: u64 = 48;

/// Контроллер прерываний устройств (IOAPIC) и исключения в его подключении.
static mut IO_APIC_BASE: u64 = 0;
static mut LINE_OVERRIDES: [crate::acpi::LineOverride; 16] =
    [crate::acpi::LineOverride { line: 0, input: 0, flags: 0 }; 16];
static mut LINE_OVERRIDE_COUNT: usize = 0;

unsafe fn io_apic_write(register: u32, value: u32) {
    let base = *(&raw const IO_APIC_BASE);
    (base as *mut u32).write_volatile(register);
    ((base + 0x10) as *mut u32).write_volatile(value);
}

/// Подготовить доставку прерываний устройств: все линии пока закрыты,
/// каждая открывается, когда её получает драйвер.
///
/// # Safety
/// Вызывается один раз при загрузке, после `init`.
pub unsafe fn init_device_interrupts(machine: &crate::acpi::Processors) -> bool {
    if machine.io_apic == 0 {
        return false;
    }
    *(&raw mut IO_APIC_BASE) = crate::memory::phys_to_virt(machine.io_apic);
    *(&raw mut LINE_OVERRIDES) = machine.overrides;
    *(&raw mut LINE_OVERRIDE_COUNT) = machine.override_count;
    for input in 0..DEVICE_LINES as u32 {
        io_apic_write(0x10 + input * 2, 1 << 16); // закрыта
        io_apic_write(0x11 + input * 2, 0);
    }
    true
}

/// Открыть линию прерывания устройства и направить её на первый процессор.
pub fn open_device_line(line: usize) -> bool {
    unsafe {
        if *(&raw const IO_APIC_BASE) == 0 || line >= DEVICE_LINES {
            return false;
        }
        let table: &[crate::acpi::LineOverride; 16] = &*(&raw const LINE_OVERRIDES);
        let overrides = &table[..*(&raw const LINE_OVERRIDE_COUNT)];
        let (input, flags) = overrides
            .iter()
            .find(|entry| entry.line as usize == line)
            .map_or((line as u32, 0), |entry| (entry.input, entry.flags));
        if input >= DEVICE_LINES as u32 {
            return false;
        }
        let mut low = (VECTOR_DEVICE_BASE + line as u64) as u32;
        if flags & 0x3 == 0x3 {
            low |= 1 << 13; // активный уровень — низкий
        }
        if (flags >> 2) & 0x3 == 0x3 {
            low |= 1 << 15; // срабатывание по уровню
        }
        io_apic_write(0x11 + input * 2, (*(&raw const CPU_APIC_IDS))[0] << 24);
        io_apic_write(0x10 + input * 2, low);
        (*(&raw mut OPEN_LINES))[line] = Some((input, low));
    }
    true
}

/// Как открыта каждая линия: вход контроллера и его настройка.
static mut OPEN_LINES: [Option<(u32, u32)>; DEVICE_LINES] = [None; DEVICE_LINES];
const LEVEL_TRIGGERED: u32 = 1 << 15;
const MASKED: u32 = 1 << 16;

/// Закрыть линию, срабатывающую по уровню, пока драйвер обслуживает
/// устройство: иначе она срабатывала бы снова и снова.
pub fn pause_device_line(line: usize) {
    unsafe {
        if let Some((input, low)) = (*(&raw const OPEN_LINES))[line] {
            if low & LEVEL_TRIGGERED != 0 {
                io_apic_write(0x10 + input * 2, low | MASKED);
            }
        }
    }
}

/// Снова открыть линию, закрытую `pause_device_line`.
pub fn resume_device_line(line: usize) {
    unsafe {
        if let Some((input, low)) = (*(&raw const OPEN_LINES))[line] {
            if low & LEVEL_TRIGGERED != 0 {
                io_apic_write(0x10 + input * 2, low);
            }
        }
    }
}

fn exception_name(vector: u64) -> &'static str {
    match vector {
        0 => "division error",
        6 => "invalid opcode",
        8 => "double fault",
        13 => "general protection fault",
        14 => "page fault",
        _ => "cpu exception",
    }
}

/// Общая точка входа всех прерываний. Вызывается из ассемблерной заглушки.
#[no_mangle]
extern "sysv64" fn domovoy_interrupt_dispatch(frame: *mut TrapFrame) -> *mut TrapFrame {
    lock_kernel();
    let kernel = kernel();
    kernel.cpu = current_cpu();
    kernel.save_current_frame(frame);
    let trap = unsafe { &mut *frame };

    match trap.vector {
        VECTOR_TIMER => {
            apic_write(APIC_EOI, 0); // сообщаем контроллеру, что прерывание обработано
            kernel.on_timer_tick();
        }
        VECTOR_SYSCALL if trap.from_user() => kernel.on_syscall(trap),
        VECTOR_SPURIOUS | VECTOR_APIC_SPURIOUS => {}
        VECTOR_BREAKPOINT if !trap.from_user() => kernel.breakpoints += 1,
        vector if vector < 32 && trap.from_user() => {
            // Ошибка в приложении — проблема только этого приложения.
            let address = if vector == VECTOR_PAGE_FAULT { arch::read_cr2() } else { trap.rip };
            // Бит 4 кода ошибки: процессор отказался исполнять данные как код.
            let reason = if vector == VECTOR_PAGE_FAULT && trap.error_code & 0x10 != 0 {
                "tried to run data as code"
            } else {
                exception_name(vector)
            };
            kernel.kill_current(reason, address);
        }
        vector if vector < 32 => {
            // Ошибка в самом ядре: продолжать нельзя.
            let _ = writeln!(
                kernel.log,
                "domovoy: KERNEL FAULT: {} (vector {}, error {:#x}) at {:#x}, cr2 {:#x}",
                exception_name(vector),
                vector,
                trap.error_code,
                trap.rip,
                arch::read_cr2()
            );
            #[cfg(feature = "qemu-exit")]
            arch::qemu_exit(0x11);
            arch::halt_forever();
        }
        vector if (VECTOR_DEVICE_BASE..VECTOR_DEVICE_BASE + DEVICE_LINES as u64).contains(&vector) => {
            apic_write(APIC_EOI, 0);
            kernel.on_device_interrupt((vector - VECTOR_DEVICE_BASE) as usize);
        }
        _ => {
            kernel.unexpected_interrupts += 1;
        }
    }

    kernel.announce_log();
    kernel.current_frame()
}
