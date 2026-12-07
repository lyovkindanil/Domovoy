//! Ядро Domovoy OS.
//!
//! На этом этапе ядро собирается как приложение UEFI: прошивка загружает его,
//! ядро забирает у неё кадровый буфер и карту памяти, завершает загрузочные
//! службы и дальше работает само, без прошивки и без чужого кода.

#![no_std]
#![no_main]

extern crate alloc;

mod acpi;
mod arch;
mod console;
mod font;
mod gdt;
mod heap;
mod interrupts;
mod loader;
mod log;
mod memory;
mod paging;
mod serial;
mod smp;
mod state;
mod uefi;

use console::Console;
use core::fmt::Write;
use log::Log;
use memory::FrameAllocator;
use serial::Serial;
use state::kernel;

extern "C" {
    /// Начало образа ядра в памяти; символ создаёт компоновщик.
    static __ImageBase: u8;
}

#[global_allocator]
static HEAP: heap::KernelHeap = heap::KernelHeap;

const VERSION: &str = env!("CARGO_PKG_VERSION");

/// Точка входа: сюда прошивка UEFI передаёт управление.
#[no_mangle]
pub extern "efiapi" fn efi_main(image: uefi::Handle, system_table: *mut uefi::SystemTable) -> uefi::Status {
    serial::init();
    let _ = writeln!(Serial, "domovoy: kernel {} started by UEFI firmware", VERSION);

    let boot_info = match unsafe { uefi::exit_to_kernel(image, system_table) } {
        Ok(info) => info,
        Err(status) => {
            let _ = writeln!(Serial, "domovoy: boot failed, UEFI status {:#x}", status);
            return status;
        }
    };

    // С этого момента прошивка больше не участвует в работе системы.
    arch::disable_interrupts();
    kernel_main(boot_info)
}

fn kernel_main(boot_info: uefi::BootInfo) -> ! {
    let mut log = Log { console: boot_info.framebuffer.map(Console::new) };
    if let Some(console) = log.console.as_mut() {
        console.clear(console::BACKGROUND);
    }

    log.style(8, console::ACCENT);
    let _ = writeln!(log, "Domovoy");
    log.style(2, console::MUTED);
    let _ = writeln!(log, "kernel {} / x86_64 / UEFI", VERSION);
    log.skip(24);

    log.style(2, console::TEXT);
    let _ = writeln!(log, "[ok] firmware boot services exited, kernel owns the machine");

    match boot_info.framebuffer {
        Some(fb) => {
            let _ = writeln!(log, "[ok] framebuffer {}x{} at {:#x}", fb.width, fb.height, fb.base as usize);
        }
        None => {
            let _ = writeln!(log, "[--] no framebuffer, serial console only");
        }
    }

    let summary = boot_info.memory_map.summary();
    let _ = writeln!(
        log,
        "[ok] memory map: {} entries, {} MiB usable in {} regions, largest {} MiB",
        boot_info.memory_map.len(),
        summary.usable_bytes / (1024 * 1024),
        summary.usable_regions,
        summary.largest_region_bytes / (1024 * 1024),
    );

    // Проверяем выделитель кадров: берём несколько кадров и убеждаемся,
    // что в полученную память действительно можно писать.
    let mut frames = FrameAllocator::new(boot_info.memory_map);
    let mut first = 0u64;
    let mut healthy = true;
    for index in 0..16u64 {
        match frames.allocate() {
            Some(address) => {
                if index == 0 {
                    first = address;
                }
                let cell = address as *mut u64;
                let pattern = 0xD0D0_0000_0000_0000 | index;
                unsafe {
                    cell.write_volatile(pattern);
                    healthy &= cell.read_volatile() == pattern;
                }
            }
            None => healthy = false,
        }
    }
    if healthy {
        let _ = writeln!(
            log,
            "[ok] frame allocator: {} frames allocated and verified, first at {:#x}",
            frames.allocated_frames(),
            first
        );
    } else {
        let _ = writeln!(log, "[!!] frame allocator self-test failed");
    }
    let framebuffer_end = boot_info
        .framebuffer
        .map(|fb| fb.base as u64 + (fb.stride * fb.height * 4) as u64)
        .unwrap_or(0);

    if !healthy {
        fail_early(log);
    }

    // Выделитель кадров и журнал становятся общими для всего ядра.
    memory::install(frames);
    log.pin_header();
    state::init(log);

    // Запасной стек для двойной ошибки, собственные сегменты и таблица прерываний.
    let Some(emergency_stack) = memory::frames().allocate_contiguous(4) else { fail() };
    unsafe {
        gdt::init(0, emergency_stack + 4 * memory::FRAME_SIZE);
    }

    let physical_limit = boot_info.memory_map.physical_limit().max(framebuffer_end);
    let Some((pml4, gibibytes)) = (unsafe { paging::build_kernel_space(physical_limit) }) else { fail() };
    let image_base = &raw const __ImageBase as u64;
    let Some(protection) = (unsafe { paging::protect_kernel_image(pml4, image_base) }) else { fail() };
    unsafe { arch::enable_memory_protection() };
    kernel().adopt_address_space(pml4);
    let _ = writeln!(kernel().log, "[ok] paging: own page tables, {} GiB mapped for the kernel only", gibibytes);
    let _ = writeln!(
        kernel().log,
        "[ok] memory protection: kernel has {} code pages (no write), {} read-only, {} data (no execute)",
        protection.code_pages,
        protection.read_only_pages,
        protection.data_pages
    );

    unsafe {
        interrupts::init();
        core::arch::asm!("int3"); // проверяем, что исключения доходят до обработчика
    }
    if kernel().breakpoints != 1 || interrupts::timer_clock_mhz() == 0 {
        fail();
    }
    let _ = writeln!(kernel().log, "[ok] interrupts: own GDT and IDT, breakpoint handled");
    let _ = writeln!(
        kernel().log,
        "[ok] timer: local APIC, clock measured at {} MHz, ticking at {} Hz",
        interrupts::timer_clock_mhz(),
        interrupts::TIMER_HZ
    );

    if !heap_self_test() {
        fail();
    }

    // Будим остальные процессоры. Задачи они начнут брать позже, по разрешению.
    let trampoline_free = boot_info.memory_map.page_is_free(0x8000);
    match unsafe { acpi::find_processors(boot_info.acpi_rsdp) } {
        Some(processors) => {
            let online = unsafe { smp::start_processors(&processors, trampoline_free) };
            let _ = writeln!(
                kernel().log,
                "[{}] processors: {} found in ACPI tables, {} online",
                if online == processors.count { "ok" } else { "--" },
                processors.described,
                online
            );
        }
        None => {
            let _ = writeln!(kernel().log, "[--] processors: no ACPI tables, staying on one");
        }
    }

    // Ядро запускает единственную программу — init — и отдаёт ей ИИ-шину.
    // Всё остальное init запускает сам и сам раздаёт права.
    let rights = alloc::vec![Some(state::Right::AI_BUS)];
    if kernel().spawn(state::PROGRAM_INIT, rights, true).is_none() {
        fail();
    }
    let _ = writeln!(kernel().log, "[ok] loader: init loaded from its ELF image and started in ring 3");

    // Загрузочный поток становится задачей простоя: спит, пока не придёт прерывание.
    // С этого момента в состояние ядра входят только через блокировку.
    smp::release();
    arch::enable_interrupts();
    while !state::settled() {
        arch::wait_for_interrupt();
    }
    arch::disable_interrupts();
    interrupts::lock_kernel();
    report();
    interrupts::unlock_kernel();
    arch::enable_interrupts();
    loop {
        arch::wait_for_interrupt();
    }
}

/// Проверить кучу: память выделяется, освобождается и используется повторно.
fn heap_self_test() -> bool {
    use alloc::boxed::Box;
    use alloc::vec::Vec;

    let frames_before = memory::frames().allocated_frames();
    let first = Box::new(0xD0D0u64);
    let first_address = &*first as *const u64 as usize;
    drop(first);
    let second = Box::new(0xBEEFu64);
    let reused = &*second as *const u64 as usize == first_address && *second == 0xBEEF;

    let mut numbers = Vec::new();
    for value in 0..10_000u64 {
        numbers.push(value);
    }
    let sum_ok = numbers.iter().sum::<u64>() == 49_995_000;
    let peak = memory::frames().allocated_frames();
    drop(numbers);
    let returned = memory::frames().allocated_frames() < peak;

    let healthy = reused && sum_ok && returned;
    let _ = writeln!(
        kernel().log,
        "[{}] heap: blocks reused, {} frames used at peak, {} given back",
        if healthy { "ok" } else { "!!" },
        peak - frames_before,
        peak - memory::frames().allocated_frames()
    );
    healthy
}

/// Подвести итог самопроверки.
fn report() {
    let kernel = kernel();
    let checks = [
        kernel.messages_delivered == 7 && kernel.clean_exits == 3 && kernel.failed_exits == 0,
        kernel.rights_denied == 2,
        kernel.endpoints_closed == 3 && kernel.revoked_uses > 0,
        kernel.tasks_killed == 2,
        // Отбирать процессор приходится, только если задач больше, чем процессоров.
        kernel.preemptions > 0 || kernel.cpus > 2,
        kernel.cpus == 1 || kernel.runs_on_cpu[..kernel.cpus].iter().filter(|&&runs| runs > 0).count() > 1,
        kernel.hints_accepted == 4 && kernel.hints_rejected == 1 && kernel.events_dropped > 0,
    ];
    let mark = |passed: bool| if passed { "ok" } else { "!!" };
    let log = &mut kernel.log;
    let _ = writeln!(
        log,
        "[{}] ipc: {} messages delivered, {} tasks exited cleanly",
        mark(checks[0]),
        kernel.messages_delivered,
        kernel.clean_exits
    );
    let _ = writeln!(log, "[{}] rights: {} uses without a right denied", mark(checks[1]), kernel.rights_denied);
    let _ = writeln!(
        log,
        "[{}] revocation: {} endpoints closed, {} waiting or later uses refused",
        mark(checks[2]),
        kernel.endpoints_closed,
        kernel.revoked_uses
    );
    let _ = writeln!(log, "[{}] isolation: {} faulting tasks killed, kernel unaffected", mark(checks[3]), kernel.tasks_killed);
    let _ = writeln!(
        log,
        "[{}] scheduler: {} timer ticks, {} forced task switches",
        mark(checks[4]),
        kernel.ticks,
        kernel.preemptions
    );
    let _ = writeln!(
        log,
        "[{}] ai bus: {} hints accepted, {} rejected, advisor went silent, {} of {} events dropped",
        mark(checks[5]),
        kernel.hints_accepted,
        kernel.hints_rejected,
        kernel.events_dropped,
        kernel.events_published
    );
    let _ = write!(log, "[{}] processors: tasks were started", mark(checks[6]));
    for (cpu, runs) in kernel.runs_on_cpu[..kernel.cpus].iter().enumerate() {
        let _ = write!(log, "{} {} times on cpu {}", if cpu == 0 { "" } else { "," }, runs, cpu);
    }
    let _ = writeln!(log);
    if kernel.unexpected_interrupts > 0 {
        let _ = writeln!(log, "[--] {} unexpected interrupts ignored", kernel.unexpected_interrupts);
    }

    let healthy = checks.iter().all(|&passed| passed);
    log.skip(24);
    if healthy {
        log.style(2, console::OK);
        let _ = writeln!(log, "domovoy: boot ok");
    } else {
        log.style(2, console::ACCENT);
        let _ = writeln!(log, "domovoy: boot failed");
    }
    log.style(2, console::TEXT);

    #[cfg(feature = "qemu-exit")]
    arch::qemu_exit(if healthy { 0x10 } else { 0x11 });
}

/// Остановить загрузку до появления общего состояния ядра.
fn fail_early(mut log: Log) -> ! {
    log.style(2, console::ACCENT);
    let _ = writeln!(log, "domovoy: boot failed");
    #[cfg(feature = "qemu-exit")]
    arch::qemu_exit(0x11);
    arch::halt_forever()
}

/// Остановить загрузку, когда журнал уже принадлежит состоянию ядра.
fn fail() -> ! {
    arch::disable_interrupts();
    let log = &mut kernel().log;
    log.style(2, console::ACCENT);
    let _ = writeln!(log, "domovoy: boot failed");
    #[cfg(feature = "qemu-exit")]
    arch::qemu_exit(0x11);
    arch::halt_forever()
}

#[panic_handler]
fn panic(info: &core::panic::PanicInfo) -> ! {
    let _ = writeln!(Serial, "domovoy: KERNEL PANIC: {}", info);
    #[cfg(feature = "qemu-exit")]
    arch::qemu_exit(0x11);
    arch::halt_forever()
}
