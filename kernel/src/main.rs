//! Ядро Domovoy OS.
//!
//! На этом этапе ядро собирается как приложение UEFI: прошивка загружает его,
//! ядро забирает у неё кадровый буфер и карту памяти, завершает загрузочные
//! службы и дальше работает само, без прошивки и без чужого кода.

#![no_std]
#![no_main]

mod arch;
mod console;
mod font;
mod gdt;
mod interrupts;
mod log;
mod memory;
mod paging;
mod serial;
mod state;
mod uefi;
mod user;

use console::Console;
use core::fmt::Write;
use log::Log;
use memory::FrameAllocator;
use serial::Serial;
use state::kernel;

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
        fail(log);
    }

    // Дальше состояние ядра общее для загрузочного кода и обработчиков прерываний.
    state::init(log, frames);

    // Запасной стек для двойной ошибки, собственные сегменты и таблица прерываний.
    let Some(emergency_stack) = kernel().frames.allocate_contiguous(4) else { fail_global() };
    unsafe {
        gdt::init(emergency_stack + 4 * memory::FRAME_SIZE);
    }

    let physical_limit = boot_info.memory_map.physical_limit().max(framebuffer_end);
    let Some((pml4, gibibytes)) = (unsafe { paging::build_kernel_space(&mut kernel().frames, physical_limit) })
    else {
        fail_global()
    };
    kernel().adopt_address_space(pml4);
    let _ = writeln!(kernel().log, "[ok] paging: own page tables, {} GiB mapped for the kernel only", gibibytes);

    unsafe {
        interrupts::init();
        core::arch::asm!("int3"); // проверяем, что исключения доходят до обработчика
    }
    if kernel().breakpoints != 1 {
        fail_global();
    }
    let _ = writeln!(kernel().log, "[ok] interrupts: own GDT and IDT, breakpoint handled, timer at {} Hz", interrupts::TIMER_HZ);

    // Три задачи кольца 3. Права на каналы выданы только тем, кому они нужны.
    let requests = 1u16 << user::ENDPOINT_REQUESTS;
    let replies = 1u16 << user::ENDPOINT_REPLIES;
    let spawned = kernel().spawn_user("ping", user::ping(), requests, replies).is_some()
        && kernel().spawn_user("pong", user::pong(), replies, requests).is_some()
        && kernel().spawn_user("rogue", user::rogue(), 0, 0).is_some();
    if !spawned {
        fail_global();
    }
    let _ = writeln!(kernel().log, "[ok] tasks: ping, pong and rogue started in ring 3, each in its own address space");

    // Загрузочный поток становится задачей простоя: спит, пока не придёт прерывание.
    arch::enable_interrupts();
    while !kernel().settled {
        arch::wait_for_interrupt();
    }
    arch::disable_interrupts();
    report();
    arch::enable_interrupts();
    loop {
        arch::wait_for_interrupt();
    }
}

/// Подвести итог самопроверки.
fn report() {
    let kernel = kernel();
    let checks = [
        (kernel.messages_delivered == 6 && kernel.clean_exits == 1 && kernel.failed_exits == 0, "ipc"),
        (kernel.sends_denied == 1, "rights"),
        (kernel.tasks_killed == 1, "isolation"),
        (kernel.preemptions > 0, "scheduler"),
    ];
    let mark = |passed: bool| if passed { "ok" } else { "!!" };
    let log = &mut kernel.log;
    let _ = writeln!(log, "[{}] ipc: {} messages delivered between tasks", mark(checks[0].0), kernel.messages_delivered);
    let _ = writeln!(log, "[{}] rights: {} send without a right denied", mark(checks[1].0), kernel.sends_denied);
    let _ = writeln!(log, "[{}] isolation: {} faulting task killed, kernel unaffected", mark(checks[2].0), kernel.tasks_killed);
    let _ = writeln!(
        log,
        "[{}] scheduler: {} timer ticks, {} forced task switches",
        mark(checks[3].0),
        kernel.ticks,
        kernel.preemptions
    );
    if kernel.unexpected_interrupts > 0 {
        let _ = writeln!(log, "[--] {} unexpected interrupts ignored", kernel.unexpected_interrupts);
    }

    let healthy = checks.iter().all(|check| check.0);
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
fn fail(mut log: Log) -> ! {
    log.style(2, console::ACCENT);
    let _ = writeln!(log, "domovoy: boot failed");
    #[cfg(feature = "qemu-exit")]
    arch::qemu_exit(0x11);
    arch::halt_forever()
}

/// Остановить загрузку, когда журнал уже принадлежит состоянию ядра.
fn fail_global() -> ! {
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
