//! Состояние ядра: задачи, планировщик, обмен сообщениями и системные вызовы.
//!
//! Ядро работает на одном процессоре и никогда не прерывается само
//! (прерывания запрещены, пока выполняется код ядра), поэтому всё состояние
//! лежит в одной структуре без блокировок.

use crate::arch;
use crate::console;
use crate::gdt;
use crate::interrupts::TrapFrame;
use crate::log::Log;
use crate::memory::{FrameAllocator, FRAME_SIZE};
use crate::paging::{self, USER_BASE};
use core::fmt::Write;
use core::mem::size_of;

pub const MAX_TASKS: usize = 8;
pub const MAX_ENDPOINTS: usize = 16;

/// Адрес кода приложения и вершина его стека в его адресном пространстве.
const USER_CODE_ADDRESS: u64 = USER_BASE;
const USER_STACK_ADDRESS: u64 = USER_BASE + 0x10_0000;
const KERNEL_STACK_FRAMES: u64 = 4;

const SYSCALL_LOG: u64 = 0;
const SYSCALL_SEND: u64 = 1;
const SYSCALL_RECEIVE: u64 = 2;
const SYSCALL_EXIT: u64 = 3;

/// Значение «ошибка» в RAX: -1.
const DENIED: u64 = u64::MAX;

#[derive(Clone, Copy, PartialEq)]
enum TaskState {
    Empty,
    Ready,
    Running,
    /// Ждёт, пока кто-нибудь примет сообщение из канала.
    Sending(usize),
    /// Ждёт сообщения из канала.
    Receiving(usize),
    Dead,
}

#[derive(Clone, Copy)]
struct Task {
    state: TaskState,
    name: &'static str,
    /// Сохранённые регистры задачи, пока она не выполняется.
    frame: *mut TrapFrame,
    kernel_stack_top: u64,
    /// Корневая таблица страниц адресного пространства задачи.
    address_space: u64,
    /// Права: в какие каналы задача может писать и из каких читать (по биту на канал).
    send_rights: u16,
    receive_rights: u16,
    /// Сообщение, которое задача отправляет, пока ждёт получателя.
    outgoing: u64,
}

const EMPTY_TASK: Task = Task {
    state: TaskState::Empty,
    name: "",
    frame: core::ptr::null_mut(),
    kernel_stack_top: 0,
    address_space: 0,
    send_rights: 0,
    receive_rights: 0,
    outgoing: 0,
};

/// Номер задачи простоя: это сам загрузочный поток ядра.
const IDLE: usize = 0;

pub struct Kernel {
    pub log: Log,
    pub frames: FrameAllocator,
    pub kernel_address_space: u64,
    tasks: [Task; MAX_TASKS],
    current: usize,
    pub ticks: u64,
    pub preemptions: u64,
    pub messages_delivered: u64,
    pub sends_denied: u64,
    pub tasks_killed: u64,
    pub clean_exits: u64,
    pub failed_exits: u64,
    pub breakpoints: u64,
    pub unexpected_interrupts: u64,
    /// Все задачи завершились или ждут: самопроверку можно подводить.
    pub settled: bool,
}

static mut KERNEL: Option<Kernel> = None;

/// Создать состояние ядра. Вызывается один раз при загрузке.
pub fn init(log: Log, frames: FrameAllocator) {
    let mut tasks = [EMPTY_TASK; MAX_TASKS];
    tasks[IDLE] = Task { state: TaskState::Running, name: "idle", address_space: arch::read_cr3(), ..EMPTY_TASK };
    let kernel = Kernel {
        log,
        frames,
        kernel_address_space: arch::read_cr3(),
        tasks,
        current: IDLE,
        ticks: 0,
        preemptions: 0,
        messages_delivered: 0,
        sends_denied: 0,
        tasks_killed: 0,
        clean_exits: 0,
        failed_exits: 0,
        breakpoints: 0,
        unexpected_interrupts: 0,
        settled: false,
    };
    unsafe { *(&raw mut KERNEL) = Some(kernel) };
}

/// Доступ к состоянию ядра. Ссылку нельзя удерживать через точку, где может
/// сработать прерывание: обработчик получает собственную ссылку.
pub fn kernel() -> &'static mut Kernel {
    unsafe { (*(&raw mut KERNEL)).as_mut().expect("kernel state is not initialised") }
}

impl Kernel {
    pub fn save_current_frame(&mut self, frame: *mut TrapFrame) {
        self.tasks[self.current].frame = frame;
    }

    pub fn current_frame(&self) -> *mut TrapFrame {
        self.tasks[self.current].frame
    }

    /// Перейти на собственные таблицы страниц ядра.
    pub fn adopt_address_space(&mut self, pml4: u64) {
        self.kernel_address_space = pml4;
        self.tasks[IDLE].address_space = pml4;
        unsafe { arch::write_cr3(pml4) };
    }

    /// Создать задачу кольца 3 в отдельном адресном пространстве.
    pub fn spawn_user(
        &mut self,
        name: &'static str,
        program: &[u8],
        send_rights: u16,
        receive_rights: u16,
    ) -> Option<usize> {
        if program.len() > FRAME_SIZE as usize {
            return None;
        }
        let slot = (1..MAX_TASKS).find(|&index| self.tasks[index].state == TaskState::Empty)?;
        unsafe {
            let address_space = paging::new_user_space(&mut self.frames, self.kernel_address_space)?;

            let code = self.frames.allocate()?;
            core::ptr::write_bytes(code as *mut u8, 0, FRAME_SIZE as usize);
            core::ptr::copy_nonoverlapping(program.as_ptr(), code as *mut u8, program.len());
            paging::map_user_page(&mut self.frames, address_space, USER_CODE_ADDRESS, code, false)?;

            let stack = self.frames.allocate()?;
            core::ptr::write_bytes(stack as *mut u8, 0, FRAME_SIZE as usize);
            paging::map_user_page(&mut self.frames, address_space, USER_STACK_ADDRESS, stack, true)?;

            // У каждой задачи свой стек ядра: на нём лежит её кадр прерывания.
            let kernel_stack = self.frames.allocate_contiguous(KERNEL_STACK_FRAMES)?;
            let kernel_stack_top = kernel_stack + KERNEL_STACK_FRAMES * FRAME_SIZE;

            // Готовим кадр так, будто задачу прервали перед её первой командой.
            let frame = (kernel_stack_top - size_of::<TrapFrame>() as u64) as *mut TrapFrame;
            core::ptr::write_bytes(frame as *mut u8, 0, size_of::<TrapFrame>());
            let trap = &mut *frame;
            trap.fx[0..2].copy_from_slice(&0x037Fu16.to_le_bytes()); // режим FPU по умолчанию
            trap.fx[24..28].copy_from_slice(&0x1F80u32.to_le_bytes()); // режим SSE по умолчанию
            trap.rip = USER_CODE_ADDRESS;
            trap.cs = gdt::USER_CODE as u64;
            trap.rflags = 0x202; // прерывания разрешены
            trap.rsp = USER_STACK_ADDRESS + FRAME_SIZE;
            trap.ss = gdt::USER_DATA as u64;

            self.tasks[slot] = Task {
                state: TaskState::Ready,
                name,
                frame,
                kernel_stack_top,
                address_space,
                send_rights,
                receive_rights,
                outgoing: 0,
            };
        }
        Some(slot)
    }

    /// Выбрать следующую задачу по кругу и переключиться на неё.
    fn schedule(&mut self) {
        let mut next = IDLE;
        for offset in 1..=MAX_TASKS {
            let index = (self.current + offset) % MAX_TASKS;
            if index != IDLE && self.tasks[index].state == TaskState::Ready {
                next = index;
                break;
            }
        }
        if self.tasks[self.current].state == TaskState::Running {
            if next == IDLE || next == self.current {
                return; // больше некому работать, текущая задача продолжает
            }
            self.tasks[self.current].state = TaskState::Ready;
        }
        self.current = next;
        let task = &mut self.tasks[next];
        task.state = TaskState::Running;
        gdt::set_kernel_stack(task.kernel_stack_top);
        if arch::read_cr3() != task.address_space {
            unsafe { arch::write_cr3(task.address_space) };
        }
        self.check_settled();
    }

    pub fn on_timer_tick(&mut self) {
        self.ticks += 1;
        let before = self.current;
        self.schedule();
        if before != IDLE && self.current != before {
            self.preemptions += 1;
        }
    }

    /// Аварийно завершить текущую задачу. Остальная система продолжает работу.
    pub fn kill_current(&mut self, reason: &str, address: u64) {
        let name = self.tasks[self.current].name;
        let _ = writeln!(self.log, "[kernel] task '{}' killed: {} at {:#x}", name, reason, address);
        self.tasks[self.current].state = TaskState::Dead;
        self.tasks_killed += 1;
        self.schedule();
    }

    pub fn on_syscall(&mut self, trap: &mut TrapFrame) {
        match trap.rax {
            SYSCALL_LOG => self.syscall_log(trap),
            SYSCALL_SEND => self.syscall_send(trap),
            SYSCALL_RECEIVE => self.syscall_receive(trap),
            SYSCALL_EXIT => {
                if trap.rdi == 0 {
                    self.clean_exits += 1;
                } else {
                    self.failed_exits += 1;
                }
                let name = self.tasks[self.current].name;
                let _ = writeln!(self.log, "[kernel] task '{}' exited with code {}", name, trap.rdi);
                self.tasks[self.current].state = TaskState::Dead;
                self.schedule();
            }
            _ => trap.rax = DENIED,
        }
    }

    fn syscall_log(&mut self, trap: &mut TrapFrame) {
        let (address, length) = (trap.rdi, trap.rsi);
        // Строка должна целиком лежать в странице кода приложения:
        // ядро не читает по адресам, которые приложению не принадлежат.
        let valid = length <= 96
            && address >= USER_CODE_ADDRESS
            && address + length <= USER_CODE_ADDRESS + FRAME_SIZE;
        if !valid {
            trap.rax = DENIED;
            return;
        }
        let bytes = unsafe { core::slice::from_raw_parts(address as *const u8, length as usize) };
        let text = core::str::from_utf8(bytes).unwrap_or("?");
        let name = self.tasks[self.current].name;
        self.log.style(2, console::MUTED);
        let _ = writeln!(self.log, "  [{}] {} {}", name, text, trap.rdx as i64);
        self.log.style(2, console::TEXT);
        trap.rax = 0;
    }

    fn syscall_send(&mut self, trap: &mut TrapFrame) {
        let endpoint = trap.rdi as usize;
        if endpoint >= MAX_ENDPOINTS || self.tasks[self.current].send_rights & (1 << endpoint) == 0 {
            self.sends_denied += 1;
            trap.rax = DENIED;
            return;
        }
        let receiver = (1..MAX_TASKS).find(|&index| self.tasks[index].state == TaskState::Receiving(endpoint));
        match receiver {
            Some(index) => {
                // Получатель уже ждёт: кладём сообщение прямо в его сохранённые регистры.
                let waiting = unsafe { &mut *self.tasks[index].frame };
                waiting.rax = 0;
                waiting.rsi = trap.rsi;
                self.tasks[index].state = TaskState::Ready;
                self.messages_delivered += 1;
                trap.rax = 0;
            }
            None => {
                self.tasks[self.current].outgoing = trap.rsi;
                self.tasks[self.current].state = TaskState::Sending(endpoint);
                self.schedule();
            }
        }
    }

    fn syscall_receive(&mut self, trap: &mut TrapFrame) {
        let endpoint = trap.rdi as usize;
        if endpoint >= MAX_ENDPOINTS || self.tasks[self.current].receive_rights & (1 << endpoint) == 0 {
            trap.rax = DENIED;
            return;
        }
        let sender = (1..MAX_TASKS).find(|&index| self.tasks[index].state == TaskState::Sending(endpoint));
        match sender {
            Some(index) => {
                trap.rax = 0;
                trap.rsi = self.tasks[index].outgoing;
                let waiting = unsafe { &mut *self.tasks[index].frame };
                waiting.rax = 0;
                self.tasks[index].state = TaskState::Ready;
                self.messages_delivered += 1;
            }
            None => {
                self.tasks[self.current].state = TaskState::Receiving(endpoint);
                self.schedule();
            }
        }
    }

    /// Отметить момент, когда работать больше некому: все задачи завершились или ждут.
    fn check_settled(&mut self) {
        if self.current != IDLE {
            return;
        }
        let busy = (1..MAX_TASKS)
            .any(|index| matches!(self.tasks[index].state, TaskState::Ready | TaskState::Running));
        if !busy {
            self.settled = true;
        }
    }
}
