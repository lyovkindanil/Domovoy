//! Запуск остальных процессоров машины.
//!
//! Прошивка передаёт ядру управление на одном процессоре; остальные спят.
//! Каждый из них просыпается по команде в самом простом, 16-битном режиме,
//! поэтому ему нужна короткая программа-«трамплин» в первом мегабайте памяти:
//! она переводит процессор в 64-битный режим с таблицами страниц ядра и
//! передаёт управление обычному коду на Rust.

use crate::acpi::Processors;
use crate::arch;
use crate::gdt;
use crate::interrupts;
use crate::memory::{frames, phys_to_virt, FRAME_SIZE};
use crate::paging;
use crate::state::kernel;
use core::arch::global_asm;
use core::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};

/// Адрес, по которому лежит трамплин. Он зашит в сам трамплин.
const TRAMPOLINE: u64 = 0x8000;
const STACK_FRAMES: u64 = 4;

global_asm!(
    r#"
.global domovoy_ap_start
.global domovoy_ap_data
.global domovoy_ap_end
.balign 16
domovoy_ap_start:
.code16
    cli
    cld
    xorw %ax, %ax
    movw %ax, %ds
    lgdtl (0x8000 + domovoy_ap_gdt_pointer - domovoy_ap_start)
    movl %cr0, %eax
    orl $1, %eax
    movl %eax, %cr0                     # защищённый режим
    ljmpl $0x08, $(0x8000 + domovoy_ap_32 - domovoy_ap_start)
.code32
domovoy_ap_32:
    movw $0x10, %ax
    movw %ax, %ds
    movw %ax, %es
    movw %ax, %ss
    movl (0x8000 + domovoy_ap_data - domovoy_ap_start + 4), %eax
    movl %eax, %cr4
    movl (0x8000 + domovoy_ap_data - domovoy_ap_start + 8), %eax
    movl %eax, %cr3                     # таблицы страниц ядра
    movl $0xC0000080, %ecx
    movl (0x8000 + domovoy_ap_data - domovoy_ap_start + 16), %eax
    movl (0x8000 + domovoy_ap_data - domovoy_ap_start + 20), %edx
    wrmsr                               # 64-битный режим и запрет исполнения данных
    movl (0x8000 + domovoy_ap_data - domovoy_ap_start), %eax
    movl %eax, %cr0                     # страничная память включена
    ljmpl $0x18, $(0x8000 + domovoy_ap_64 - domovoy_ap_start)
.code64
domovoy_ap_64:
    movq (domovoy_ap_data + 24)(%rip), %rsp
    movq (domovoy_ap_data + 32)(%rip), %rax
    xorl %ebp, %ebp
    callq *%rax
domovoy_ap_halt:
    hlt
    jmp domovoy_ap_halt

.balign 8
domovoy_ap_gdt:
    .quad 0
    .quad 0x00CF9B000000FFFF            # код, 32 бита
    .quad 0x00CF93000000FFFF            # данные
    .quad 0x00AF9B000000FFFF            # код, 64 бита
domovoy_ap_gdt_pointer:
    .word 31
    .long 0x8000 + domovoy_ap_gdt - domovoy_ap_start
.balign 8
domovoy_ap_data:
    .long 0                             # +0  CR0
    .long 0                             # +4  CR4
    .long 0                             # +8  CR3
    .long 0
    .quad 0                             # +16 EFER
    .quad 0                             # +24 стек
    .quad 0                             # +32 точка входа
domovoy_ap_end:
"#,
    options(att_syntax)
);

extern "C" {
    static domovoy_ap_start: u8;
    static domovoy_ap_data: u8;
    static domovoy_ap_end: u8;
}

/// Данные, которые первый процессор оставляет трамплину.
#[repr(C)]
struct TrampolineData {
    cr0: u32,
    cr4: u32,
    cr3: u32,
    reserved: u32,
    efer: u64,
    stack: u64,
    entry: u64,
}

/// Номер и запасной стек процессора, который запускается прямо сейчас.
static STARTING_CPU: AtomicUsize = AtomicUsize::new(0);
static STARTING_EMERGENCY_STACK: AtomicU64 = AtomicU64::new(0);
/// Корневая таблица страниц ядра.
static KERNEL_SPACE: AtomicU64 = AtomicU64::new(0);
/// Сколько дополнительных процессоров дошли до кода ядра.
static ONLINE: AtomicUsize = AtomicUsize::new(0);
/// Разрешение дополнительным процессорам принимать прерывания и брать задачи.
static RELEASED: AtomicBool = AtomicBool::new(false);

/// Первый код на Rust, который выполняет дополнительный процессор.
extern "sysv64" fn secondary_entry() -> ! {
    let cpu = STARTING_CPU.load(Ordering::Acquire);
    unsafe {
        // Таблицы трамплина больше не нужны: переходим на общие таблицы ядра.
        arch::write_cr3(KERNEL_SPACE.load(Ordering::Acquire));
        gdt::init(cpu, STARTING_EMERGENCY_STACK.load(Ordering::Acquire));
        interrupts::load_idt();
        interrupts::init_secondary();
    }
    ONLINE.fetch_add(1, Ordering::Release);
    // Ждём, пока первый процессор закончит загрузку: до этого он работает
    // с состоянием ядра без блокировки.
    while !RELEASED.load(Ordering::Acquire) {
        core::hint::spin_loop();
    }
    arch::enable_interrupts();
    loop {
        arch::wait_for_interrupt(); // задачи приходят по тику таймера
    }
}

/// Разрешить запущенным процессорам брать задачи.
pub fn release() {
    RELEASED.store(true, Ordering::Release);
}

/// Запустить остальные процессоры. Возвращает число работающих процессоров,
/// считая первый. Если что-то не получается, система остаётся на тех, что есть.
///
/// # Safety
/// Вызывается один раз первым процессором после `interrupts::init`, с
/// запрещёнными прерываниями и до запуска первой программы.
pub unsafe fn start_processors(processors: &Processors, low_page_free: bool) -> usize {
    const COMMAND_INIT: u32 = 0x4500;
    const COMMAND_START: u32 = 0x4600;
    let pml4 = kernel().kernel_address_space;
    let start = &raw const domovoy_ap_start as u64;
    let length = &raw const domovoy_ap_end as u64 - start;
    if !low_page_free || length > FRAME_SIZE {
        return 1;
    }
    // Процессор просыпается по нижним адресам, где у ядра ничего нет, поэтому
    // для запуска есть отдельные таблицы: ядро плюс одна страница трамплина,
    // которую можно исполнять, но нельзя менять. Трамплин грузит их адрес
    // в 32-битном режиме, так что он должен лежать ниже 4 ГиБ.
    let Some(trampoline_space) = paging::trampoline_space(pml4, TRAMPOLINE) else { return 1 };
    if trampoline_space > u32::MAX as u64 {
        return 1;
    }
    KERNEL_SPACE.store(pml4, Ordering::Release);
    // Сам первый процессор пишет в трамплин через общую карту памяти.
    core::ptr::copy_nonoverlapping(start as *const u8, phys_to_virt(TRAMPOLINE) as *mut u8, length as usize);
    let data = phys_to_virt(TRAMPOLINE + (&raw const domovoy_ap_data as u64 - start)) as *mut TrampolineData;
    let this_processor = interrupts::apic_id();

    for &apic_id in processors.apic_ids[..processors.count].iter().filter(|&&id| id != this_processor) {
        let (Some(stack), Some(emergency_stack)) =
            (frames().allocate_contiguous(STACK_FRAMES), frames().allocate_contiguous(STACK_FRAMES))
        else {
            break;
        };
        let Some(cpu) = kernel().add_processor() else { break };
        data.write(TrampolineData {
            cr0: arch::read_cr0() as u32,
            cr4: arch::read_cr4() as u32,
            cr3: trampoline_space as u32,
            reserved: 0,
            efer: arch::read_msr(0xC000_0080) & !(1 << 10), // без бита «режим уже активен»
            stack: phys_to_virt(stack) + STACK_FRAMES * FRAME_SIZE,
            entry: secondary_entry as *const () as u64,
        });

        STARTING_CPU.store(cpu, Ordering::Release);
        STARTING_EMERGENCY_STACK.store(phys_to_virt(emergency_stack) + STACK_FRAMES * FRAME_SIZE, Ordering::Release);
        interrupts::register_cpu(cpu, apic_id);
        let online_before = ONLINE.load(Ordering::Acquire);

        // Стандартная последовательность: сброс, пауза, две команды «старт».
        interrupts::send_processor_command(apic_id, COMMAND_INIT);
        interrupts::pit_wait(10_000);
        for _ in 0..2 {
            interrupts::send_processor_command(apic_id, COMMAND_START | (TRAMPOLINE >> 12) as u32);
            interrupts::pit_wait(1_000);
        }
        let mut waited = 0;
        while ONLINE.load(Ordering::Acquire) == online_before && waited < 50 {
            interrupts::pit_wait(10_000);
            waited += 1;
        }
        if ONLINE.load(Ordering::Acquire) == online_before {
            // Процессор не ответил: забываем о нём и больше не пробуем.
            interrupts::register_cpu(cpu, u32::MAX);
            kernel().remove_last_processor();
            break;
        }
    }
    kernel().cpus
}
