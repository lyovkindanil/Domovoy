//! Состояние ядра: задачи, планировщик, права, обмен сообщениями,
//! ИИ-шина и системные вызовы.
//!
//! Код ядра никогда не прерывается (прерывания в нём запрещены), а входит в
//! него только один процессор за раз: вход охраняет общая блокировка
//! (см. `interrupts::lock_kernel`). Поэтому всё состояние лежит в одной
//! структуре. Приложения при этом выполняются на всех процессорах сразу.

use crate::arch;
use crate::console;
use crate::gdt::{self, MAX_CPUS};
use crate::interrupts::{self, TrapFrame, DEVICE_LINES};
use crate::loader;
use crate::log::Log;
use crate::memory::{frames, phys_to_virt, FRAME_SIZE};
use crate::paging::{self, USER_BASE};
use alloc::collections::VecDeque;
use alloc::string::String;
use alloc::vec::Vec;
use core::fmt::Write;
use core::mem::size_of;

/// Стек приложения: четыре страницы на 1 ГиБ выше начала его области.
const USER_STACK_ADDRESS: u64 = USER_BASE + (1 << 30);
const USER_STACK_PAGES: u64 = 32;
const KERNEL_STACK_FRAMES: u64 = 4;

const MAX_TASKS: usize = 64;
const MAX_RIGHTS: usize = 128;
const MAX_ENDPOINTS: usize = 256;
const MAX_LOG_LENGTH: u64 = 160;

const SYSCALL_LOG: u64 = 0;
const SYSCALL_SEND: u64 = 1;
const SYSCALL_RECEIVE: u64 = 2;
const SYSCALL_EXIT: u64 = 3;
const SYSCALL_ENDPOINT_CREATE: u64 = 4;
const SYSCALL_DERIVE: u64 = 5;
const SYSCALL_CLOSE: u64 = 6;
const SYSCALL_SPAWN: u64 = 7;
const SYSCALL_EVENTS: u64 = 8;
const SYSCALL_HINT: u64 = 9;
const SYSCALL_DEVICE_PORTS: u64 = 10;
const SYSCALL_DEVICE_INTERRUPT: u64 = 11;
const SYSCALL_PORT_READ: u64 = 12;
const SYSCALL_PORT_WRITE: u64 = 13;
const SYSCALL_INTERRUPT_WAIT: u64 = 14;
const SYSCALL_DEVICE_MEMORY: u64 = 15;
const SYSCALL_MEMORY_ALLOCATE: u64 = 16;

/// Память для обмена с устройством видна драйверу по адресу
/// `DEVICE_MEMORY_BASE + физический адрес`.
const DEVICE_MEMORY_BASE: u64 = USER_BASE + (64 << 30);
const MAX_DEVICE_MEMORY_PAGES: u64 = 64;
const SYSCALL_MEMORY_CREATE: u64 = 17;
const SYSCALL_MEMORY_MAP: u64 = 18;
const SYSCALL_SPAWN_IMAGE: u64 = 19;
const MAX_NAME_LENGTH: u64 = 16;
const MAX_PASSED_RIGHTS: u64 = 16;
const SYSCALL_INTERRUPT_BIND: u64 = 20;
const SYSCALL_SEND_RIGHT: u64 = 27;
const SYSCALL_POST: u64 = 28;
const SYSCALL_MEMORY_SIZE: u64 = 29;
const SYSCALL_RIGHT_DROP: u64 = 30;
const SYSCALL_RIGHT_CHECK: u64 = 31;
const SYSCALL_POWER_OFF: u64 = 32;
const SYSCALL_MEMORY_UNMAP: u64 = 33;
const SYSCALL_MEMORY_INFO: u64 = 34;
const SYSCALL_EVENTS_BIND: u64 = 35;
const SYSCALL_TASK_NAME: u64 = 36;
const SYSCALL_HINTS_ALLOW: u64 = 37;
const SYSCALL_GUEST_SPAWN: u64 = 38;
const SYSCALL_GUEST_STATE: u64 = 39;
const SYSCALL_GUEST_COPY: u64 = 40;
const SYSCALL_GUEST_RESUME: u64 = 41;
const SYSCALL_GUEST_MAP: u64 = 42;
const SYSCALL_GUEST_THREAD_AREA: u64 = 43;
/// Регистр процессора с адресом локальной памяти потока (база FS).
const MSR_FS_BASE: u32 = 0xC000_0100;
/// Сообщения ядра надзирателю гостевых задач. Как и уведомления, они больше
/// `NOTE`, поэтому программы подделать их не могут.
const GUEST_WORD: u64 = NOTE | 1 << 31;
const GUEST_STARTED: u64 = 1;
const GUEST_CALL: u64 = 2;
const GUEST_GONE: u64 = 3;
/// Где надзиратель может выдать гостю память и сколько её всего, в страницах.
const GUEST_MEMORY_BASE: u64 = USER_BASE + (2 << 30);
const GUEST_MEMORY_END: u64 = USER_BASE + (32 << 30);
const MAX_GUEST_PAGES: u64 = 16384;
/// Сколько байтов памяти гостя надзиратель читает или пишет за один вызов.
const MAX_GUEST_COPY: u64 = 65536;
/// Сколько сообщений, отправленных без ожидания, может лежать в канале.
const POST_QUEUE_LENGTH: usize = 64;
const SYSCALL_INTERRUPT_DONE: u64 = 21;
const SYSCALL_TIMER: u64 = 22;
const SYSCALL_TIME: u64 = 23;

/// Уведомления ядра приходят в канал как числа с этим старшим признаком;
/// программы такие числа отправлять не могут, поэтому подделать их нельзя.
const NOTE: u64 = 0xFFFF_FFFF_0000_0000;
const NOTE_INTERRUPT: u64 = 1;
const NOTE_TIMER: u64 = 2;
/// Сколько тиков таймера служба ИИ может не читать события, прежде чем
/// сторож сочтёт её зависшей, и сколько раз он её перезапустит.
const AI_PATIENCE_TICKS: u64 = 300;
const MAX_AI_RESTARTS: u64 = 8;
const NOTE_LOG: u64 = 4;
/// В ИИ-шине появились события (для службы ИИ).
const NOTE_AI: u64 = 8;
const SYSCALL_SCREEN_TAKE: u64 = 24;
const SYSCALL_LOG_BIND: u64 = 25;
const SYSCALL_LOG_READ: u64 = 26;

/// Экран виден службе экрана с этого адреса.
const SCREEN_BASE: u64 = USER_BASE + (128 << 30);

/// Экран, который прошивка оставила ядру.
#[derive(Clone, Copy)]
pub struct Screen {
    pub physical: u64,
    pub width: u64,
    pub height: u64,
    /// Число точек в одной строке памяти (может быть больше ширины).
    pub stride: u64,
    pub bgr: bool,
}

/// Общая память видна программе по адресу `SHARED_MEMORY_BASE + номер * шаг`.
const SHARED_MEMORY_BASE: u64 = USER_BASE + (32 << 30);
const SHARED_MEMORY_STEP: u64 = 1 << 24;
const MAX_SHARED_PAGES: u64 = 2048;
const MAX_SHARED_MEMORIES: usize = 256;

/// Значение «ошибка» в RAX: -1. Оно же — «нет права» в аргументах.
const DENIED: u64 = u64::MAX;

pub const RIGHT_SEND: u8 = 1;
pub const RIGHT_RECEIVE: u8 = 2;
pub const RIGHT_MANAGE: u8 = 4;

const EVENT_TASK_STARTED: u64 = 1;
const EVENT_TASK_EXITED: u64 = 2;
const EVENT_TASK_KILLED: u64 = 3;
const EVENT_ACCESS_DENIED: u64 = 4;
const EVENT_ENDPOINT_CLOSED: u64 = 5;

/// Сколько событий ядро хранит для службы ИИ. Если она не успевает их
/// читать, новые события отбрасываются: ядро никогда её не ждёт.
const EVENT_QUEUE_LENGTH: usize = 4;
/// Самый долгий приоритет, который ядро согласно выдать по подсказке, в тиках.
const MAX_BOOST_TICKS: u64 = 100;

/// Программы, встроенные в образ ядра, пока нет диска и файловой системы.
/// Порядок совпадает с номерами в `user/src/lib.rs`.
macro_rules! program {
    ($name:literal) => {
        ($name, include_bytes!(concat!("../../user/target/x86_64-unknown-none/release/", $name)).as_slice())
    };
}
static PROGRAMS: [(&str, &[u8]); 18] = [
    program!("init"),
    program!("advisor"),
    program!("ping"),
    program!("pong"),
    program!("rogue"),
    program!("injector"),
    program!("pci"),
    program!("keyboard"),
    program!("disk"),
    program!("files"),
    program!("shell"),
    program!("net"),
    program!("screen"),
    program!("clock"),
    program!("terminal"),
    program!("ai"),
    program!("connector"),
    program!("linux"),
];
pub const PROGRAM_INIT: usize = 0;

/// На что указывает право.
#[derive(Clone, Copy, PartialEq)]
enum Object {
    /// Канал. Поколение отличает канал от другого, созданного позже на том же месте.
    Endpoint { index: usize, generation: u32 },
    /// ИИ-шина: события ядра и подсказки ему.
    AiBus,
    /// Все устройства машины: из этого права выделяются права на отдельные
    /// порты и линии прерываний. Ядро выдаёт его только init.
    Devices,
    /// Диапазон портов ввода-вывода, включая оба конца.
    IoPorts { first: u16, last: u16 },
    /// Линия прерывания устройства.
    Interrupt { line: u8 },
    /// Возможность получать память с известным физическим адресом: в неё
    /// устройство читает и пишет само, минуя процессор.
    DeviceMemory,
    /// Участок памяти, который могут видеть несколько программ сразу:
    /// так они передают друг другу данные, не копируя их через ядро.
    Memory { index: usize },
    /// Возможность запускать программы из файлов.
    Launcher,
    /// Экран машины: право службы экрана.
    Screen,
    /// Возможность выключить компьютер.
    Power,
    /// Журнал системы: право читать его и узнавать о новых строках.
    Log,
}

/// Право: объект и разрешённые действия с ним.
#[derive(Clone, Copy)]
pub struct Right {
    object: Object,
    allowed: u8,
    /// Метка права на канал: получатель видит её у каждого сообщения и по
    /// ней узнаёт, от кого оно. Ноль — метки нет.
    badge: u32,
}

impl Right {
    /// Слушать шину — RECEIVE, давать подсказки — SEND, разрешать и
    /// запрещать подсказки — MANAGE. init раздаёт эти части разным программам.
    pub const AI_BUS: Right = Right { object: Object::AiBus, allowed: RIGHT_SEND | RIGHT_RECEIVE | RIGHT_MANAGE, badge: 0 };
    pub const LOG: Right = Right { object: Object::Log, allowed: RIGHT_RECEIVE, badge: 0 };
    pub const POWER: Right = Right { object: Object::Power, allowed: RIGHT_SEND, badge: 0 };
    pub const SCREEN: Right = Right { object: Object::Screen, allowed: RIGHT_SEND | RIGHT_RECEIVE, badge: 0 };
    pub const LAUNCHER: Right = Right { object: Object::Launcher, allowed: RIGHT_SEND, badge: 0 };
    pub const DEVICES: Right = Right { object: Object::Devices, allowed: RIGHT_MANAGE, badge: 0 };
}

struct Endpoint {
    alive: bool,
    generation: u32,
    /// Уведомления ядра, которые ещё никто не забрал (биты `NOTE_*`).
    notes: u64,
    /// Тик, на котором в канал придёт уведомление таймера; 0 — таймер не заведён.
    timer_at: u64,
    /// Сообщения, отправленные без ожидания получателя.
    queue: VecDeque<(u64, u32, Option<Right>)>,
}

#[derive(Clone, Copy, PartialEq)]
enum TaskState {
    Ready,
    Running,
    /// Ждёт, пока кто-нибудь примет сообщение из канала.
    Sending(usize),
    /// Ждёт сообщения из канала.
    Receiving(usize),
    /// Ждёт события из ИИ-шины.
    AwaitingEvent,
    /// Драйвер ждёт прерывания от своего устройства.
    AwaitingInterrupt(usize),
    /// Гостевая задача сделала системный вызов и ждёт, пока надзиратель
    /// его разберёт и продолжит её.
    Trapped,
    /// Завершилась; её память ещё не возвращена системе.
    Dead,
    /// Место в списке задач свободно.
    Free,
}

struct Task {
    state: TaskState,
    name: String,
    /// Сохранённые регистры задачи, пока она не выполняется.
    frame: *mut TrapFrame,
    kernel_stack_top: u64,
    /// Корневая таблица страниц адресного пространства задачи.
    address_space: u64,
    /// Таблица прав задачи; номер права — индекс в ней.
    rights: Vec<Option<Right>>,
    /// Может ли задача запускать программы. Пока это умеет только init.
    may_spawn: bool,
    /// Сообщение, которое задача отправляет, пока ждёт получателя.
    outgoing: u64,
    /// Право, которое задача передаёт вместе с этим сообщением.
    outgoing_right: Option<Right>,
    /// Метка права, по которому отправлено это сообщение.
    outgoing_badge: u32,
    /// До какого тика задача идёт вне очереди (по подсказке ИИ).
    boosted_until: u64,
    /// Участки общей памяти, отображённые в адресное пространство задачи.
    mapped: Vec<usize>,
    /// Гостевая задача — программа чужой системы (Linux). Её системные
    /// вызовы ядро не исполняет, а отдаёт надзирателю: в этот канал
    /// (номер и поколение). Прав у гостя нет.
    guest: Option<(usize, u32)>,
    /// Сколько страниц памяти надзиратель выдал гостю.
    guest_pages: u64,
    /// Адрес локальной памяти потока: программы Linux держат его в базе
    /// регистра FS. У программ Domovoy он нулевой.
    thread_area: u64,
}

/// Участок общей памяти.
struct Shared {
    /// Его кадры; они не обязаны идти в памяти подряд.
    frames: Vec<u64>,
    /// В скольких адресных пространствах он отображён.
    maps: usize,
}

/// Почему обращение по номеру права отклонено.
enum Refusal {
    /// Права нет или в нём нет нужного разрешения.
    NoRight,
    /// Право было, но канал закрыт: право отозвано.
    Revoked,
}


pub struct Kernel {
    pub log: Log,
    pub kernel_address_space: u64,
    tasks: Vec<Task>,
    endpoints: Vec<Endpoint>,
    /// Участки общей памяти; освободившиеся места используются заново.
    shared_memories: Vec<Option<Shared>>,
    /// Стеки ядра завершённых задач: их получают новые задачи.
    free_stacks: Vec<u64>,
    events: VecDeque<u64>,
    /// Какая задача выполняется на каждом процессоре.
    current: [usize; MAX_CPUS],
    /// Процессор, который сейчас находится в ядре (ядро занимает один за раз).
    pub cpu: usize,
    /// Число работающих процессоров. Первые `cpus` задач — их задачи простоя.
    pub cpus: usize,
    /// Сколько раз каждый процессор брался за задачу.
    pub runs_on_cpu: [u64; MAX_CPUS],
    pub ticks: u64,
    pub preemptions: u64,
    pub messages_delivered: u64,
    pub rights_denied: u64,
    pub revoked_uses: u64,
    pub endpoints_closed: u64,
    pub tasks_killed: u64,
    pub clean_exits: u64,
    pub failed_exits: u64,
    pub events_published: u64,
    pub events_dropped: u64,
    pub hints_accepted: u64,
    pub hints_rejected: u64,
    /// Пользователь разрешил ИИ давать подсказки; сколько подсказок
    /// отклонено, пока они были запрещены.
    hints_allowed: bool,
    hints_refused: u64,
    pub boosted_picks: u64,
    /// Прерывания устройств, пришедшие, пока драйвер был занят.
    pending_interrupts: [u64; DEVICE_LINES],
    /// Какие линии уже отданы драйверам: у линии один владелец.
    claimed_lines: [bool; DEVICE_LINES],
    /// В какой канал слать уведомление о прерывании линии (номер и поколение канала).
    line_endpoints: [Option<(usize, u32)>; DEVICE_LINES],
    /// Экран; `None`, если его нет.
    pub screen: Option<Screen>,
    /// Как выключить компьютер: порт и значение из таблиц ACPI.
    pub power_off: Option<(u16, u16)>,
    /// Канал, в который приходит уведомление о новых строках журнала, и
    /// отправлено ли уже уведомление о непрочитанных.
    log_endpoint: Option<(usize, u32)>,
    /// Канал службы ИИ: туда ядро сообщает, что в шине есть события.
    events_endpoint: Option<(usize, u32)>,
    /// Задача службы ИИ, за которой следит сторож, и тик, с которого в шине
    /// лежат события, а служба их не забирает (0 — таких нет).
    ai_service: Option<usize>,
    events_unread_since: u64,
    ai_restarts: u64,
    log_announced: bool,
    pub port_accesses: u64,
    pub device_interrupts: u64,
    pub breakpoints: u64,
    pub unexpected_interrupts: u64,
    /// Все задачи завершились или ждут: самопроверку можно подводить.
    pub settled: bool,
}

static mut KERNEL: Option<Kernel> = None;

/// Создать состояние ядра. Вызывается один раз при загрузке.
pub fn init(log: Log) {
    let idle = Task {
        state: TaskState::Running,
        name: String::from("idle"),
        frame: core::ptr::null_mut(),
        kernel_stack_top: 0,
        address_space: arch::read_cr3(),
        rights: Vec::new(),
        may_spawn: false,
        outgoing: 0,
        outgoing_right: None,
            outgoing_badge: 0,
        boosted_until: 0,
        mapped: Vec::new(),
        guest: None,
        guest_pages: 0,
        thread_area: 0,
    };
    let mut tasks = Vec::new();
    tasks.push(idle);
    let kernel = Kernel {
        log,
        kernel_address_space: arch::read_cr3(),
        tasks,
        endpoints: Vec::new(),
        shared_memories: Vec::new(),
        free_stacks: Vec::new(),
        events: VecDeque::new(),
        current: [0; MAX_CPUS],
        cpu: 0,
        cpus: 1,
        runs_on_cpu: [0; MAX_CPUS],
        ticks: 0,
        preemptions: 0,
        messages_delivered: 0,
        rights_denied: 0,
        revoked_uses: 0,
        endpoints_closed: 0,
        tasks_killed: 0,
        clean_exits: 0,
        failed_exits: 0,
        events_published: 0,
        events_dropped: 0,
        hints_accepted: 0,
        hints_rejected: 0,
        hints_allowed: true,
        hints_refused: 0,
        boosted_picks: 0,
        pending_interrupts: [0; DEVICE_LINES],
        claimed_lines: [false; DEVICE_LINES],
        line_endpoints: [None; DEVICE_LINES],
        screen: None,
        power_off: None,
        log_endpoint: None,
        events_endpoint: None,
        ai_service: None,
        events_unread_since: 0,
        ai_restarts: 0,
        log_announced: false,
        port_accesses: 0,
        device_interrupts: 0,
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

/// Завершили ли задачи работу. Флаг меняет обработчик прерывания, пока
/// загрузочный поток спит, поэтому читаем его в обход оптимизатора.
pub fn settled() -> bool {
    unsafe { core::ptr::read_volatile(&raw const kernel().settled) }
}

impl Kernel {
    pub fn save_current_frame(&mut self, frame: *mut TrapFrame) {
        self.tasks[self.current[self.cpu]].frame = frame;
    }

    pub fn current_frame(&self) -> *mut TrapFrame {
        self.tasks[self.current[self.cpu]].frame
    }

    /// Учесть ещё один процессор: завести для него задачу простоя.
    /// Возвращает номер процессора. Вызывается до запуска первой программы.
    pub fn add_processor(&mut self) -> Option<usize> {
        if self.cpus >= MAX_CPUS || self.tasks.len() != self.cpus {
            return None;
        }
        self.tasks.push(Task {
            state: TaskState::Running,
            name: String::from("idle"),
            frame: core::ptr::null_mut(),
            kernel_stack_top: 0,
            address_space: self.kernel_address_space,
            rights: Vec::new(),
            may_spawn: false,
            outgoing: 0,
            outgoing_right: None,
            outgoing_badge: 0,
            boosted_until: 0,
            mapped: Vec::new(),
            guest: None,
            guest_pages: 0,
            thread_area: 0,
        });
        self.current[self.cpus] = self.cpus;
        self.cpus += 1;
        Some(self.cpus - 1)
    }

    /// Убрать процессор, который не удалось запустить.
    pub fn remove_last_processor(&mut self) {
        if self.cpus > 1 && self.tasks.len() == self.cpus {
            self.tasks.pop();
            self.cpus -= 1;
        }
    }

    /// Загрузить программу из встроенного образа и создать для неё задачу
    /// кольца 3 в отдельном адресном пространстве.
    pub fn spawn(&mut self, program: usize, rights: Vec<Option<Right>>, may_spawn: bool) -> Option<usize> {
        let &(name, image) = PROGRAMS.get(program)?;
        self.spawn_image(String::from(name), image, rights, may_spawn, None)
    }

    /// Создать задачу кольца 3 из образа программы (файла ELF).
    /// Гостевая задача (`guest` — канал её надзирателя) стартует так, как
    /// программу запускает Linux: на стеке лежат число аргументов, имя
    /// программы и сведения о системе.
    fn spawn_image(&mut self, name: String, image: &[u8], rights: Vec<Option<Right>>, may_spawn: bool, guest: Option<(usize, u32)>) -> Option<usize> {
        // Место в списке задач: освободившееся или новое.
        let slot = self.tasks.iter().position(|task| task.state == TaskState::Free);
        if slot.is_none() && self.tasks.len() >= MAX_TASKS {
            return None;
        }
        let address_space = unsafe { paging::new_user_space(self.kernel_address_space)? };
        let loaded = unsafe {
            loader::load(address_space, image, guest.is_none()).filter(|_| {
                (0..USER_STACK_PAGES).all(|page| {
                    paging::ensure_user_page(address_space, USER_STACK_ADDRESS + page * FRAME_SIZE, true, false).is_some()
                })
            })
        };
        let stack_top = USER_STACK_ADDRESS + USER_STACK_PAGES * FRAME_SIZE;
        // Обычная программа стартует как после команды call: стек выровнен
        // на 16 байт минус адрес возврата.
        let mut stack_pointer = stack_top - 8;
        let loaded = loaded.filter(|loaded| {
            if guest.is_none() {
                return true;
            }
            // Стек программы Linux: число аргументов, их адреса, пустое
            // окружение и вспомогательный список — пары «что, значение»:
            // где заголовки программы, размер страницы, точка входа, 16
            // случайных байтов, имя. Сами строки лежат выше.
            let (name_at, random_at) = (stack_top - 32, stack_top - 64);
            let mut random = [0u8; 16];
            for (index, byte) in random.iter_mut().enumerate() {
                let mixed = (crate::arch::read_tsc() ^ self.ticks.rotate_left(17)).wrapping_mul(0x9E37_79B9_7F4A_7C15);
                *byte = (mixed >> (8 * (index % 8))) as u8 ^ (mixed >> 56) as u8;
            }
            let words = [
                1, name_at, 0, 0,
                3, loaded.headers,
                4, loaded.header_size,
                5, loaded.header_count,
                6, FRAME_SIZE,
                9, loaded.entry,
                23, 0,
                25, random_at,
                31, name_at,
                0, 0,
            ];
            let mut vector = [0u8; 176];
            for (place, word) in vector.chunks_exact_mut(8).zip(words) {
                place.copy_from_slice(&word.to_le_bytes());
            }
            stack_pointer = random_at - vector.len() as u64;
            unsafe {
                paging::copy_to_user(address_space, name_at, name.as_bytes()).is_some()
                    && paging::copy_to_user(address_space, random_at, &random).is_some()
                    && paging::copy_to_user(address_space, stack_pointer, &vector).is_some()
            }
        });
        // У каждой задачи свой стек ядра: на нём лежит её кадр прерывания.
        let stack = self.free_stacks.pop().or_else(|| {
            let stack = phys_to_virt(frames().allocate_contiguous(KERNEL_STACK_FRAMES)?);
            Some(stack + KERNEL_STACK_FRAMES * FRAME_SIZE)
        });
        let (Some(entry), Some(kernel_stack_top)) = (loaded.map(|loaded| loaded.entry), stack) else {
            // Не получилось: возвращаем всё, что успели занять.
            unsafe { paging::free_user_space(address_space) };
            self.free_stacks.extend(stack);
            return None;
        };
        let frame = unsafe {
            // Готовим кадр так, будто задачу прервали перед её первой командой.
            let frame = (kernel_stack_top - size_of::<TrapFrame>() as u64) as *mut TrapFrame;
            core::ptr::write_bytes(frame as *mut u8, 0, size_of::<TrapFrame>());
            let trap = &mut *frame;
            trap.fx[0..2].copy_from_slice(&0x037Fu16.to_le_bytes()); // режим FPU по умолчанию
            trap.fx[24..28].copy_from_slice(&0x1F80u32.to_le_bytes()); // режим SSE по умолчанию
            trap.rip = entry;
            trap.cs = gdt::USER_CODE as u64;
            trap.rflags = 0x202; // прерывания разрешены
            trap.rsp = stack_pointer;
            trap.ss = gdt::USER_DATA as u64;
            frame
        };
        let task = Task {
            state: TaskState::Ready,
            name,
            frame,
            kernel_stack_top,
            address_space,
            rights,
            may_spawn,
            outgoing: 0,
            outgoing_right: None,
            outgoing_badge: 0,
            boosted_until: 0,
            mapped: Vec::new(),
            guest,
            guest_pages: 0,
            thread_area: 0,
        };
        let id = match slot {
            Some(slot) => {
                self.tasks[slot] = task;
                slot
            }
            None => {
                self.tasks.push(task);
                self.tasks.len() - 1
            }
        };
        self.publish(EVENT_TASK_STARTED, id);
        Some(id)
    }

    /// Вернуть системе память завершённых задач. Задача, которая завершилась
    /// на каком-то процессоре, к этому моменту уже не занимает ни его, ни
    /// свой стек ядра: процессор сменил задачу и вышел из ядра.
    fn reap(&mut self) {
        for index in self.cpus..self.tasks.len() {
            if self.tasks[index].state != TaskState::Dead || self.current[..self.cpus].contains(&index) {
                continue;
            }
            unsafe { paging::free_user_space(self.tasks[index].address_space) };
            self.free_stacks.push(self.tasks[index].kernel_stack_top);
            for memory in core::mem::take(&mut self.tasks[index].mapped) {
                if let Some(shared) = self.shared_memories[memory].as_mut() {
                    shared.maps -= 1;
                }
                self.free_memory_if_unused(memory);
            }
            self.tasks[index].state = TaskState::Free;
        }
    }

    /// Освободить участок общей памяти, если на него не осталось прав и он
    /// нигде не отображён.
    fn free_memory_if_unused(&mut self, index: usize) {
        let wanted = |right: &Right| right.object == Object::Memory { index };
        let held = self.tasks.iter().any(|task| {
            task.rights.iter().flatten().any(wanted) || task.outgoing_right.as_ref().is_some_and(wanted)
        });
        let queued = self.endpoints.iter().any(|endpoint| endpoint.queue.iter().any(|entry| entry.2.as_ref().is_some_and(wanted)));
        if held || queued || self.shared_memories[index].as_ref().is_none_or(|shared| shared.maps > 0) {
            return;
        }
        for frame in self.shared_memories[index].take().map(|shared| shared.frames).unwrap_or_default() {
            frames().free(frame);
        }
    }

    /// Выбрать следующую задачу и переключиться на неё. Задачи с действующей
    /// подсказкой о приоритете идут первыми, остальные — по кругу.
    fn schedule(&mut self) {
        let count = self.tasks.len();
        let ready = |kernel: &Kernel, boosted: bool| {
            (1..=count).map(|offset| (kernel.current[kernel.cpu] + offset) % count).find(|&index| {
                let task = &kernel.tasks[index];
                index >= kernel.cpus && task.state == TaskState::Ready && (!boosted || task.boosted_until > kernel.ticks)
            })
        };
        let favoured = ready(self, true);
        let next = favoured.or_else(|| ready(self, false)).unwrap_or(self.cpu);
        if self.tasks[self.current[self.cpu]].state == TaskState::Running {
            if next == self.cpu || next == self.current[self.cpu] {
                return; // больше некому работать, текущая задача продолжает
            }
            self.tasks[self.current[self.cpu]].state = TaskState::Ready;
        }
        if favoured.is_some() {
            self.boosted_picks += 1;
        }
        self.current[self.cpu] = next;
        let task = &mut self.tasks[next];
        task.state = TaskState::Running;
        gdt::set_kernel_stack(self.cpu, task.kernel_stack_top);
        if arch::read_cr3() != task.address_space {
            unsafe { arch::write_cr3(task.address_space) };
        }
        // У каждой задачи своя локальная память потока.
        unsafe { arch::write_msr(MSR_FS_BASE, task.thread_area) };
        if next >= self.cpus {
            self.runs_on_cpu[self.cpu] += 1;
        }
    }

    pub fn on_timer_tick(&mut self) {
        if self.cpu == 0 {
            self.reap();
            self.ticks += 1; // время считает первый процессор
            for index in 0..self.endpoints.len() {
                let endpoint = &mut self.endpoints[index];
                if endpoint.alive && endpoint.timer_at != 0 && endpoint.timer_at <= self.ticks {
                    endpoint.timer_at = 0;
                    self.post_note(index, NOTE_TIMER);
                }
            }
        }
        self.watch_ai();
        let before = self.current[self.cpu];
        self.schedule();
        if before >= self.cpus && self.current[self.cpu] != before {
            self.preemptions += 1;
        }
        let busy = |task: &Task| matches!(task.state, TaskState::Ready | TaskState::Running);
        self.settled = !self.tasks.iter().skip(self.cpus).any(busy);
    }

    /// Аварийно завершить текущую задачу. Остальная система продолжает работу.
    pub fn kill_current(&mut self, reason: &str, address: u64) {
        let name = &self.tasks[self.current[self.cpu]].name;
        let _ = writeln!(self.log, "[kernel] task '{}' killed: {} at {:#x}", name, reason, address);
        self.tasks[self.current[self.cpu]].state = TaskState::Dead;
        self.release_rights(self.current[self.cpu]);
        self.tasks_killed += 1;
        self.publish(EVENT_TASK_KILLED, self.current[self.cpu]);
        if let Some(supervisor) = self.tasks[self.current[self.cpu]].guest {
            self.post_guest(supervisor, GUEST_GONE, self.current[self.cpu]);
        }
        self.schedule();
    }

    /// Опубликовать событие в ИИ-шину. Никогда не блокирует ядро: если
    /// служба ИИ не читает события, лишние просто отбрасываются.
    fn publish(&mut self, kind: u64, task: usize) {
        let word = kind << 32 | task as u64;
        self.events_published += 1;
        if let Some(listener) = self.tasks.iter_mut().find(|task| task.state == TaskState::AwaitingEvent) {
            let waiting = unsafe { &mut *listener.frame };
            waiting.rax = 0;
            waiting.rdx = word;
            listener.state = TaskState::Ready;
        } else if self.events.len() < EVENT_QUEUE_LENGTH {
            self.events.push_back(word);
        } else {
            self.events_dropped += 1;
        }
        // Служба ИИ узнаёт о событиях в своём канале, вместе с вопросами
        // программ. Ядро только оставляет отметку и идёт дальше.
        if let Some((endpoint, generation)) = self.events_endpoint {
            if self.endpoints[endpoint].alive && self.endpoints[endpoint].generation == generation {
                self.post_note(endpoint, NOTE_AI);
                if self.events_unread_since == 0 && !self.events.is_empty() {
                    self.events_unread_since = self.ticks.max(1);
                }
            } else {
                self.events_endpoint = None;
            }
        }
    }

    /// Служба ИИ просит сообщать о событиях шины в её канал.
    fn syscall_events_bind(&mut self, trap: &mut TrapFrame) {
        let allowed = matches!(self.right(trap.rdi, RIGHT_RECEIVE), Ok(Object::AiBus));
        let endpoint = match self.right(trap.rsi, RIGHT_RECEIVE) {
            Ok(Object::Endpoint { index, generation }) if allowed => Some((index, generation)),
            _ => None,
        };
        if endpoint.is_some() {
            self.events_endpoint = endpoint;
            self.ai_service = Some(self.current[self.cpu]);
            self.events_unread_since = 0;
            // События, накопившиеся до этого, служба тоже должна увидеть.
            if let (Some((index, _)), false) = (endpoint, self.events.is_empty()) {
                self.events_unread_since = self.ticks.max(1);
                self.post_note(index, NOTE_AI);
            }
        }
        Self::finish(trap, endpoint.map(|_| 0));
    }

    /// Имя задачи для журнала службы ИИ: восемь байтов имени, начиная с
    /// `rdx`. Нужно право слушать ИИ-шину: о задачах знает только её слушатель.
    fn syscall_task_name(&mut self, trap: &mut TrapFrame) {
        let allowed = matches!(self.right(trap.rdi, RIGHT_RECEIVE), Ok(Object::AiBus));
        let name = self.tasks.get(trap.rsi as usize).filter(|task| allowed && task.state != TaskState::Free).map(|task| {
            let mut bytes = [0u8; 8];
            for (slot, byte) in bytes.iter_mut().zip(task.name.bytes().skip(trap.rdx as usize)) {
                *slot = byte;
            }
            u64::from_le_bytes(bytes)
        });
        Self::finish(trap, name);
    }

    /// Сторож службы ИИ. Если в шине давно лежат события, а служба их не
    /// забирает, она зависла: ядро завершает её и запускает заново с теми же
    /// правами. Остальная система всё это время работает как обычно.
    fn watch_ai(&mut self) {
        let Some(service) = self.ai_service else { return };
        if matches!(self.tasks[service].state, TaskState::Dead | TaskState::Free) {
            // Служба завершилась сама: её права уже отозваны.
            let _ = writeln!(self.log, "[kernel] ai service is gone, the system runs without it");
            (self.ai_service, self.events_endpoint, self.events_unread_since) = (None, None, 0);
            return;
        }
        let stuck = self.events_unread_since != 0 && self.ticks - self.events_unread_since > AI_PATIENCE_TICKS;
        // Задачу, которая прямо сейчас идёт на другом процессоре, завершит
        // его собственный тик таймера.
        let elsewhere = (0..self.cpus).any(|cpu| cpu != self.cpu && self.current[cpu] == service);
        if !stuck || elsewhere {
            return;
        }
        (self.ai_service, self.events_unread_since) = (None, 0);
        let program = PROGRAMS.iter().position(|(name, _)| *name == self.tasks[service].name);
        let rights = self.tasks[service].rights.clone();
        // Новая служба получает права раньше, чем их теряет старая: иначе
        // канал службы закрылся бы вместе с последним правом читать из него.
        let restarted = match program {
            Some(program) if self.ai_restarts < MAX_AI_RESTARTS => self.spawn(program, rights, false).is_some(),
            _ => false,
        };
        self.ai_restarts += 1;
        let outcome = if restarted { "restarted" } else { "left stopped" };
        let _ = writeln!(self.log, "[kernel] ai service stopped answering, {}", outcome);
        self.tasks[service].state = TaskState::Dead;
        self.release_rights(service);
        self.publish(EVENT_TASK_KILLED, service);
    }

    /// Найти право текущей задачи по номеру и проверить разрешение.
    fn right(&mut self, number: u64, needed: u8) -> Result<Object, Refusal> {
        let right = self.tasks[self.current[self.cpu]].rights.get(number as usize).copied().flatten();
        let refusal = match right {
            Some(right) if right.allowed & needed == needed => match right.object {
                Object::Endpoint { index, generation } => {
                    let endpoint = &self.endpoints[index];
                    if endpoint.alive && endpoint.generation == generation {
                        return Ok(right.object);
                    }
                    Refusal::Revoked
                }
                _ => return Ok(right.object),
            },
            _ => Refusal::NoRight,
        };
        match refusal {
            Refusal::NoRight => {
                self.rights_denied += 1;
                self.publish(EVENT_ACCESS_DENIED, self.current[self.cpu]);
            }
            Refusal::Revoked => self.revoked_uses += 1,
        }
        Err(refusal)
    }

    /// То же, но только для каналов: возвращает номер канала.
    fn endpoint(&mut self, number: u64, needed: u8) -> Option<usize> {
        match self.right(number, needed) {
            Ok(Object::Endpoint { index, .. }) => Some(index),
            Ok(_) => {
                self.rights_denied += 1;
                None
            }
            Err(_) => None,
        }
    }

    /// Положить право в таблицу текущей задачи; возвращает его номер.
    fn add_right(&mut self, right: Right) -> Option<u64> {
        self.add_right_to(self.current[self.cpu], right)
    }

    /// Положить право в таблицу задачи; возвращает его номер.
    fn add_right_to(&mut self, task: usize, right: Right) -> Option<u64> {
        let rights = &mut self.tasks[task].rights;
        if let Some(free) = rights.iter().position(|slot| slot.is_none()) {
            rights[free] = Some(right);
            return Some(free as u64);
        }
        if rights.len() >= MAX_RIGHTS {
            return None;
        }
        rights.push(Some(right));
        Some(rights.len() as u64 - 1)
    }

    pub fn on_syscall(&mut self, trap: &mut TrapFrame) {
        // Вызовы гостевой задачи ядро не исполняет: они написаны для другой
        // системы. Задача замирает, а разбирает вызов её надзиратель.
        let me = self.current[self.cpu];
        if let Some(supervisor) = self.tasks[me].guest {
            if !self.endpoints[supervisor.0].alive || self.endpoints[supervisor.0].generation != supervisor.1 {
                self.kill_current("its supervisor is gone", trap.rip);
                return;
            }
            self.tasks[me].state = TaskState::Trapped;
            self.post_guest(supervisor, GUEST_CALL, me);
            self.schedule();
            return;
        }
        match trap.rax {
            SYSCALL_LOG => self.syscall_log(trap),
            SYSCALL_SEND | SYSCALL_SEND_RIGHT => self.syscall_send(trap),
            SYSCALL_POST => self.syscall_post(trap),
            SYSCALL_MEMORY_UNMAP => self.syscall_memory_unmap(trap),
            SYSCALL_MEMORY_INFO => {
                // Сколько памяти занято, в кадрах по 4 КиБ.
                trap.rax = 0;
                trap.rdx = frames().allocated_frames();
            }
            SYSCALL_POWER_OFF => {
                // Выключить компьютер. Если получилось, вызов не возвращается.
                let allowed = matches!(self.right(trap.rdi, RIGHT_SEND), Ok(Object::Power));
                if let (true, Some((port, value))) = (allowed, self.power_off) {
                    let name = &self.tasks[self.current[self.cpu]].name;
                    let _ = writeln!(self.log, "[kernel] power off requested by '{}'", name);
                    crate::arch::port_write(port, 2, value as u32);
                    // Питание отключается не мгновенно: даём машине время.
                    for _ in 0..100 {
                        interrupts::pit_wait(10_000);
                    }
                }
                trap.rax = DENIED;
            }
            SYSCALL_MEMORY_SIZE => {
                // Сколько страниц в участке общей памяти: получатель чужой
                // памяти проверяет это, прежде чем ей пользоваться.
                let pages = match self.right(trap.rdi, RIGHT_RECEIVE) {
                    Ok(Object::Memory { index }) => self.shared_memories[index].as_ref().map(|shared| shared.frames.len() as u64),
                    _ => None,
                };
                Self::finish(trap, pages);
            }
            SYSCALL_RIGHT_DROP => {
                // Отказаться от права: его место в таблице освобождается.
                let rights = &mut self.tasks[self.current[self.cpu]].rights;
                let dropped = rights.get_mut(trap.rdi as usize).and_then(|slot| slot.take());
                trap.rax = if dropped.is_some() { 0 } else { DENIED };
                if let Some(right) = dropped {
                    self.right_gone(right);
                }
            }
            SYSCALL_RIGHT_CHECK => {
                // Действует ли ещё право: канал, на который оно указывает,
                // мог быть закрыт. Так служба узнаёт, что клиента больше нет.
                let right = self.tasks[self.current[self.cpu]].rights.get(trap.rdi as usize).copied().flatten();
                let alive = right.is_some_and(|right| match right.object {
                    Object::Endpoint { index, generation } => {
                        self.endpoints[index].alive && self.endpoints[index].generation == generation
                    }
                    _ => true,
                });
                trap.rax = if alive { 0 } else { DENIED };
            }
            SYSCALL_RECEIVE => self.syscall_receive(trap),
            SYSCALL_EXIT => self.syscall_exit(trap),
            SYSCALL_ENDPOINT_CREATE => self.syscall_endpoint_create(trap),
            SYSCALL_DERIVE => self.syscall_derive(trap),
            SYSCALL_CLOSE => self.syscall_close(trap),
            SYSCALL_SPAWN => self.syscall_spawn(trap),
            SYSCALL_EVENTS => self.syscall_events(trap),
            SYSCALL_HINT => self.syscall_hint(trap),
            SYSCALL_DEVICE_PORTS => self.syscall_device_ports(trap),
            SYSCALL_DEVICE_INTERRUPT => self.syscall_device_interrupt(trap),
            SYSCALL_PORT_READ | SYSCALL_PORT_WRITE => self.syscall_port(trap),
            SYSCALL_INTERRUPT_WAIT => self.syscall_interrupt_wait(trap),
            SYSCALL_DEVICE_MEMORY => self.syscall_device_memory(trap),
            SYSCALL_MEMORY_ALLOCATE => self.syscall_memory_allocate(trap),
            SYSCALL_MEMORY_CREATE => self.syscall_memory_create(trap),
            SYSCALL_MEMORY_MAP => self.syscall_memory_map(trap),
            SYSCALL_SPAWN_IMAGE => self.syscall_spawn_image(trap),
            SYSCALL_INTERRUPT_BIND => self.syscall_interrupt_bind(trap),
            SYSCALL_INTERRUPT_DONE => self.syscall_interrupt_done(trap),
            SYSCALL_TIMER => self.syscall_timer(trap),
            SYSCALL_SCREEN_TAKE => self.syscall_screen_take(trap),
            SYSCALL_LOG_BIND => self.syscall_log_bind(trap),
            SYSCALL_EVENTS_BIND => self.syscall_events_bind(trap),
            SYSCALL_TASK_NAME => self.syscall_task_name(trap),
            SYSCALL_HINTS_ALLOW => self.syscall_hints_allow(trap),
            SYSCALL_GUEST_SPAWN => self.syscall_guest_spawn(trap),
            SYSCALL_GUEST_STATE => self.syscall_guest_state(trap),
            SYSCALL_GUEST_COPY => self.syscall_guest_copy(trap),
            SYSCALL_GUEST_RESUME => self.syscall_guest_resume(trap),
            SYSCALL_GUEST_MAP => self.syscall_guest_map(trap),
            SYSCALL_GUEST_THREAD_AREA => {
                // Гость сообщил, где его локальная память потока: процессор
                // будет знать этот адрес, пока гость выполняется.
                match self.guest(trap.rdi, trap.rsi).filter(|_| trap.rdx < paging::USER_END) {
                    Some(guest) => {
                        self.tasks[guest].thread_area = trap.rdx;
                        trap.rax = 0;
                    }
                    None => trap.rax = DENIED,
                }
            }
            SYSCALL_LOG_READ => self.syscall_log_read(trap),
            SYSCALL_TIME => {
                trap.rax = 0;
                trap.rdx = self.ticks;
            }
            _ => trap.rax = DENIED,
        }
    }

    fn syscall_log(&mut self, trap: &mut TrapFrame) {
        let (address, length) = (trap.rdi, trap.rsi);
        // Ядро читает по указателю приложения, только убедившись, что весь
        // диапазон действительно принадлежит этому приложению.
        let space = self.tasks[self.current[self.cpu]].address_space;
        if length > MAX_LOG_LENGTH || !unsafe { paging::user_range_mapped(space, address, length) } {
            trap.rax = DENIED;
            return;
        }
        let bytes = unsafe { core::slice::from_raw_parts(address as *const u8, length as usize) };
        let text = core::str::from_utf8(bytes).unwrap_or("?");
        let name = &self.tasks[self.current[self.cpu]].name;
        self.log.style(2, console::MUTED);
        let _ = writeln!(self.log, "  [{}] {}", name, text);
        self.log.style(2, console::TEXT);
        trap.rax = 0;
    }

    /// Метка права текущей задачи с этим номером.
    fn badge(&self, number: u64) -> u32 {
        let right = self.tasks[self.current[self.cpu]].rights.get(number as usize).copied().flatten();
        right.map_or(0, |right| right.badge)
    }

    /// Отдать сообщение задаче, которая ждёт его в канале. Вместе со словом
    /// может прийти право: оно попадает в таблицу получателя, а его номер — в R8.
    fn deliver(&mut self, receiver: usize, word: u64, right: Option<Right>, badge: u32) {
        let number = right.and_then(|right| self.add_right_to(receiver, right));
        let waiting = unsafe { &mut *self.tasks[receiver].frame };
        waiting.rax = 0;
        waiting.rdx = word;
        waiting.r8 = number.unwrap_or(DENIED);
        waiting.r9 = badge as u64;
        self.tasks[receiver].state = TaskState::Ready;
        self.messages_delivered += 1;
    }

    /// Отправить слово в канал и ждать, пока его примут. Вариант с правом
    /// передаёт получателю ещё и копию одного из прав отправителя.
    fn syscall_send(&mut self, trap: &mut TrapFrame) {
        let Some(endpoint) = self.endpoint(trap.rdi, RIGHT_SEND) else {
            trap.rax = DENIED;
            return;
        };
        let me = self.current[self.cpu];
        let badge = self.badge(trap.rdi);
        let mut right = None;
        if trap.rax == SYSCALL_SEND_RIGHT {
            right = self.tasks[me].rights.get(trap.rdx as usize).copied().flatten();
            if right.is_none() {
                self.rights_denied += 1;
                trap.rax = DENIED;
                return;
            }
        }
        if trap.rsi >= NOTE {
            trap.rax = DENIED; // так выглядят только уведомления ядра
            return;
        }
        match self.tasks.iter().position(|task| task.state == TaskState::Receiving(endpoint)) {
            Some(receiver) => {
                // Получатель уже ждёт: кладём сообщение прямо в его сохранённые регистры.
                self.deliver(receiver, trap.rsi, right, badge);
                trap.rax = 0;
            }
            None => {
                self.tasks[me].outgoing = trap.rsi;
                self.tasks[me].outgoing_right = right;
                self.tasks[me].outgoing_badge = badge;
                self.tasks[me].state = TaskState::Sending(endpoint);
                self.schedule();
            }
        }
    }

    /// Отправить слово в канал, не дожидаясь получателя: оно ляжет в очередь
    /// канала. Так служба пишет клиентам и не зависит от того, заняты ли они.
    /// Если очередь полна, отправитель получает отказ.
    fn syscall_post(&mut self, trap: &mut TrapFrame) {
        let Some(endpoint) = self.endpoint(trap.rdi, RIGHT_SEND) else {
            trap.rax = DENIED;
            return;
        };
        if trap.rsi >= NOTE {
            trap.rax = DENIED;
            return;
        }
        // Вместе со словом можно передать право (его номер в RDX).
        let right = self.tasks[self.current[self.cpu]].rights.get(trap.rdx as usize).copied().flatten();
        if trap.rdx != DENIED && right.is_none() {
            self.rights_denied += 1;
            trap.rax = DENIED;
            return;
        }
        let badge = self.badge(trap.rdi);
        trap.rax = 0;
        match self.tasks.iter().position(|task| task.state == TaskState::Receiving(endpoint)) {
            Some(receiver) => self.deliver(receiver, trap.rsi, right, badge),
            None if self.endpoints[endpoint].queue.len() < POST_QUEUE_LENGTH => {
                self.endpoints[endpoint].queue.push_back((trap.rsi, badge, right))
            }
            None => trap.rax = DENIED,
        }
    }

    fn syscall_receive(&mut self, trap: &mut TrapFrame) {
        let Some(endpoint) = self.endpoint(trap.rdi, RIGHT_RECEIVE) else {
            trap.rax = DENIED;
            return;
        };
        trap.r8 = DENIED;
        trap.r9 = 0;
        // Уведомления ядра (прерывание устройства, таймер) идут вне очереди.
        if self.endpoints[endpoint].notes != 0 {
            trap.rax = 0;
            trap.rdx = NOTE | self.endpoints[endpoint].notes;
            self.endpoints[endpoint].notes = 0;
            return;
        }
        if let Some((word, badge, right)) = self.endpoints[endpoint].queue.pop_front() {
            trap.rax = 0;
            trap.rdx = word;
            trap.r8 = right.and_then(|right| self.add_right(right)).unwrap_or(DENIED);
            trap.r9 = badge as u64;
            return;
        }
        let sender = self.tasks.iter().position(|task| task.state == TaskState::Sending(endpoint));
        match sender {
            Some(index) => {
                trap.rax = 0;
                trap.rdx = self.tasks[index].outgoing;
                trap.r9 = self.tasks[index].outgoing_badge as u64;
                if let Some(right) = self.tasks[index].outgoing_right.take() {
                    trap.r8 = self.add_right(right).unwrap_or(DENIED);
                }
                let waiting = unsafe { &mut *self.tasks[index].frame };
                waiting.rax = 0;
                self.tasks[index].state = TaskState::Ready;
                self.messages_delivered += 1;
            }
            None => {
                self.tasks[self.current[self.cpu]].state = TaskState::Receiving(endpoint);
                self.schedule();
            }
        }
    }

    fn syscall_exit(&mut self, trap: &mut TrapFrame) {
        if trap.rdi == 0 {
            self.clean_exits += 1;
        } else {
            self.failed_exits += 1;
        }
        let name = &self.tasks[self.current[self.cpu]].name;
        let _ = writeln!(self.log, "[kernel] task '{}' exited with code {}", name, trap.rdi);
        self.tasks[self.current[self.cpu]].state = TaskState::Dead;
        self.release_rights(self.current[self.cpu]);
        self.publish(EVENT_TASK_EXITED, self.current[self.cpu]);
        self.schedule();
    }

    fn syscall_endpoint_create(&mut self, trap: &mut TrapFrame) {
        let index = match self.endpoints.iter().position(|endpoint| !endpoint.alive) {
            Some(index) => index,
            None if self.endpoints.len() < MAX_ENDPOINTS => {
                self.endpoints.push(Endpoint { alive: false, generation: 0, notes: 0, timer_at: 0, queue: VecDeque::new() });
                self.endpoints.len() - 1
            }
            None => {
                trap.rax = DENIED;
                return;
            }
        };
        let object = Object::Endpoint { index, generation: self.endpoints[index].generation };
        let right = Right { object, allowed: RIGHT_SEND | RIGHT_RECEIVE | RIGHT_MANAGE, badge: 0 };
        match self.add_right(right) {
            Some(number) => {
                self.endpoints[index].alive = true;
                trap.rax = 0;
                trap.rdx = number;
            }
            None => trap.rax = DENIED,
        }
    }

    /// Новое право на тот же объект с подмножеством разрешений исходного.
    fn syscall_derive(&mut self, trap: &mut TrapFrame) {
        let allowed = trap.rsi as u8;
        let source = self.tasks[self.current[self.cpu]].rights.get(trap.rdi as usize).copied().flatten();
        // Метку можно поставить один раз: право с меткой передаёт её дальше как есть.
        let badge = match source {
            Some(source) if source.badge != 0 => source.badge,
            _ => trap.rdx as u32,
        };
        let derived = match self.right(trap.rdi, allowed) {
            Ok(object) if trap.rsi < 8 && allowed != 0 => self.add_right(Right { object, allowed, badge }),
            _ => None,
        };
        match derived {
            Some(number) => {
                trap.rax = 0;
                trap.rdx = number;
            }
            None => trap.rax = DENIED,
        }
    }

    /// Закрыть канал. Все права на него перестают действовать, а задачи,
    /// ждавшие на нём, получают отказ.
    fn syscall_close(&mut self, trap: &mut TrapFrame) {
        let Some(index) = self.endpoint(trap.rdi, RIGHT_MANAGE) else {
            trap.rax = DENIED;
            return;
        };
        self.endpoints_closed += 1;
        self.revoked_uses += self.close_endpoint(index);
        self.publish(EVENT_ENDPOINT_CLOSED, self.current[self.cpu]);
        trap.rax = 0;
    }

    /// Закрыть канал: права на него перестают действовать, ждавшие на нём
    /// задачи получают отказ. Возвращает число таких задач.
    fn close_endpoint(&mut self, index: usize) -> u64 {
        self.endpoints[index].alive = false;
        self.endpoints[index].generation += 1;
        self.endpoints[index].notes = 0;
        self.endpoints[index].timer_at = 0;
        let queued: Vec<Right> = self.endpoints[index].queue.drain(..).filter_map(|entry| entry.2).collect();
        let mut refused = 0;
        for task in self.tasks.iter_mut() {
            if task.state == TaskState::Sending(index) || task.state == TaskState::Receiving(index) {
                unsafe { (*task.frame).rax = DENIED };
                task.state = TaskState::Ready;
                refused += 1;
            }
        }
        for right in queued {
            self.right_gone(right);
        }
        // Гости, ждавшие этого надзирателя, уже никого не дождутся.
        for task in 0..self.tasks.len() {
            if self.tasks[task].state == TaskState::Trapped && self.tasks[task].guest.is_some_and(|(endpoint, _)| endpoint == index) {
                let _ = writeln!(self.log, "[kernel] task '{}' ended: its supervisor is gone", self.tasks[task].name);
                self.tasks[task].state = TaskState::Dead;
                self.tasks_killed += 1;
            }
        }
        refused
    }

    /// Задача завершилась: её права исчезают вместе с ней.
    fn release_rights(&mut self, task: usize) {
        self.tasks[task].outgoing_right = None;
        for right in core::mem::take(&mut self.tasks[task].rights).into_iter().flatten() {
            self.right_gone(right);
        }
    }

    /// Права больше нет. Общая память без прав и отображений освобождается.
    /// Если это было последнее право читать из канала, канал закрывается: писать в него уже некому, и те, кто держит право
    /// на отправку, узнают об этом по отказу.
    fn right_gone(&mut self, gone: Right) {
        if let Object::Memory { index } = gone.object {
            self.free_memory_if_unused(index);
        }
        let Object::Endpoint { index, generation } = gone.object else { return };
        let endpoint = &self.endpoints[index];
        if gone.allowed & RIGHT_RECEIVE == 0 || !endpoint.alive || endpoint.generation != generation {
            return;
        }
        let reads = |right: &Right| right.object == gone.object && right.allowed & RIGHT_RECEIVE != 0;
        let held = self.tasks.iter().any(|task| {
            task.rights.iter().flatten().any(reads) || task.outgoing_right.as_ref().is_some_and(reads)
        });
        let queued = self.endpoints.iter().any(|endpoint| endpoint.queue.iter().any(|entry| entry.2.as_ref().is_some_and(reads)));
        if !held && !queued {
            self.close_endpoint(index);
        }
    }

    fn syscall_spawn(&mut self, trap: &mut TrapFrame) {
        if !self.tasks[self.current[self.cpu]].may_spawn {
            self.rights_denied += 1;
            trap.rax = DENIED;
            return;
        }
        // Номера передаваемых прав лежат списком в памяти программы; права
        // копируются в таблицу новой задачи под номерами 0, 1, 2...
        let (list, count) = (trap.rsi, trap.rdx);
        let space = self.tasks[self.current[self.cpu]].address_space;
        if count > MAX_PASSED_RIGHTS || !unsafe { paging::user_range_mapped(space, list, count * 8) } {
            trap.rax = DENIED;
            return;
        }
        let mut rights = Vec::new();
        for index in 0..count {
            let number = unsafe { ((list + index * 8) as *const u64).read_unaligned() };
            let right = self.tasks[self.current[self.cpu]].rights.get(number as usize).copied().flatten();
            if number != DENIED && right.is_none() {
                trap.rax = DENIED;
                return;
            }
            rights.push(right);
        }
        match self.spawn(trap.rdi as usize, rights, false) {
            Some(id) if trap.rdi as usize != PROGRAM_INIT => {
                trap.rax = 0;
                trap.rdx = id as u64;
            }
            _ => trap.rax = DENIED,
        }
    }

    fn syscall_events(&mut self, trap: &mut TrapFrame) {
        if !matches!(self.right(trap.rdi, RIGHT_RECEIVE), Ok(Object::AiBus)) {
            trap.rax = DENIED;
            return;
        }
        if self.ai_service == Some(self.current[self.cpu]) {
            // Служба читает шину — значит, жива. Отсчёт сторожа начинается
            // заново, если после этого чтения события ещё остались.
            self.events_unread_since = if self.events.len() > 1 { self.ticks.max(1) } else { 0 };
        }
        match self.events.pop_front() {
            Some(word) => {
                trap.rax = 0;
                trap.rdx = word;
            }
            // Служба может спросить, не дожидаясь: тогда событий просто нет.
            None if trap.rsi == 1 => trap.rax = 1,
            None => {
                self.tasks[self.current[self.cpu]].state = TaskState::AwaitingEvent;
                self.schedule();
            }
        }
    }

    /// Подсказка от службы ИИ: дать задаче приоритет на время. Ядро проверяет
    /// её как любой другой запрос и отклоняет всё, что выходит за рамки.
    fn syscall_hint(&mut self, trap: &mut TrapFrame) {
        if !matches!(self.right(trap.rdi, RIGHT_SEND), Ok(Object::AiBus)) {
            trap.rax = DENIED;
            return;
        }
        if !self.hints_allowed {
            // Пользователь запретил подсказки: ядро их не принимает, что бы
            // ни делала служба ИИ.
            self.hints_refused += 1;
            trap.rax = DENIED;
            return;
        }
        let (target, ticks) = (trap.rsi as usize, trap.rdx);
        let acceptable = target >= self.cpus
            && ticks <= MAX_BOOST_TICKS
            && self.tasks.get(target).is_some_and(|task| task.state != TaskState::Dead && task.state != TaskState::Free);
        if acceptable {
            self.tasks[target].boosted_until = self.ticks + ticks;
            self.hints_accepted += 1;
            trap.rax = 0;
        } else {
            self.hints_rejected += 1;
            trap.rax = DENIED;
        }
    }

    /// Разрешить или запретить подсказки ИИ. Нужно право управлять шиной:
    /// оно у оболочки, которая хранит настройки пользователя, а не у службы ИИ.
    fn syscall_hints_allow(&mut self, trap: &mut TrapFrame) {
        if !matches!(self.right(trap.rdi, RIGHT_MANAGE), Ok(Object::AiBus)) {
            trap.rax = DENIED;
            return;
        }
        let allow = trap.rsi != 0;
        if allow != self.hints_allowed {
            self.hints_allowed = allow;
            let _ = if allow {
                writeln!(self.log, "[kernel] ai hints are allowed again, {} refused while they were off", self.hints_refused)
            } else {
                writeln!(self.log, "[kernel] ai hints are off: the kernel refuses them")
            };
            self.announce_log();
        }
        trap.rax = 0;
    }

    fn finish(trap: &mut TrapFrame, result: Option<u64>) {
        match result {
            Some(value) => {
                trap.rax = 0;
                trap.rdx = value;
            }
            None => trap.rax = DENIED,
        }
    }

    /// Выделить из права на все устройства право на диапазон портов.
    fn syscall_device_ports(&mut self, trap: &mut TrapFrame) {
        let (first, count) = (trap.rsi, trap.rdx);
        let granted = matches!(self.right(trap.rdi, RIGHT_MANAGE), Ok(Object::Devices))
            && count > 0
            && first.checked_add(count).is_some_and(|end| end <= 0x1_0000);
        let right = Right {
            object: Object::IoPorts { first: first as u16, last: (first + count - 1) as u16 },
            allowed: RIGHT_SEND | RIGHT_RECEIVE,
            badge: 0,
        };
        Self::finish(trap, if granted { self.add_right(right) } else { None });
    }

    /// Выделить право на линию прерывания. У линии может быть один владелец.
    fn syscall_device_interrupt(&mut self, trap: &mut TrapFrame) {
        let line = trap.rsi as usize;
        let granted = matches!(self.right(trap.rdi, RIGHT_MANAGE), Ok(Object::Devices))
            && trap.rsi < DEVICE_LINES as u64
            && !self.claimed_lines[line]
            && interrupts::open_device_line(line);
        let mut number = None;
        if granted {
            number = self.add_right(Right { object: Object::Interrupt { line: line as u8 }, allowed: RIGHT_RECEIVE, badge: 0 });
            self.claimed_lines[line] = number.is_some();
        }
        Self::finish(trap, number);
    }

    /// Чтение или запись порта ввода-вывода от имени драйвера. Драйвер не
    /// обращается к оборудованию сам: ядро проверяет, что порт входит в
    /// выданный ему диапазон.
    fn syscall_port(&mut self, trap: &mut TrapFrame) {
        let writing = trap.rax == SYSCALL_PORT_WRITE;
        // Номер порта отсчитывается от начала выданного диапазона: драйверу
        // незачем знать, где в машине оказалось его устройство.
        let (offset, width) = (trap.rsi, trap.rdx);
        let needed = if writing { RIGHT_SEND } else { RIGHT_RECEIVE };
        let Ok(Object::IoPorts { first, last }) = self.right(trap.rdi, needed) else {
            trap.rax = DENIED;
            return;
        };
        let port = (first as u64).saturating_add(offset);
        let inside = matches!(width, 1 | 2 | 4) && port.saturating_add(width - 1) <= last as u64;
        if !inside {
            self.rights_denied += 1;
            self.publish(EVENT_ACCESS_DENIED, self.current[self.cpu]);
            trap.rax = DENIED;
            return;
        }
        self.port_accesses += 1;
        trap.rax = 0;
        if writing {
            arch::port_write(port as u16, width, trap.r10 as u32);
        } else {
            trap.rdx = arch::port_read(port as u16, width) as u64;
        }
    }

    /// Выделить из права на все устройства право получать память для обмена
    /// с устройством.
    fn syscall_device_memory(&mut self, trap: &mut TrapFrame) {
        let granted = matches!(self.right(trap.rdi, RIGHT_MANAGE), Ok(Object::Devices));
        let right = Right { object: Object::DeviceMemory, allowed: RIGHT_SEND | RIGHT_RECEIVE, badge: 0 };
        Self::finish(trap, if granted { self.add_right(right) } else { None });
    }

    /// Дать драйверу несколько страниц памяти, идущих подряд, и сообщить их
    /// физический адрес: его драйвер передаёт устройству.
    fn syscall_memory_allocate(&mut self, trap: &mut TrapFrame) {
        let pages = trap.rsi;
        let allowed = matches!(self.right(trap.rdi, RIGHT_RECEIVE), Ok(Object::DeviceMemory))
            && (1..=MAX_DEVICE_MEMORY_PAGES).contains(&pages);
        let space = self.tasks[self.current[self.cpu]].address_space;
        let physical = if allowed { frames().allocate_contiguous(pages) } else { None };
        let mapped = physical.and_then(|physical| unsafe {
            core::ptr::write_bytes(phys_to_virt(physical) as *mut u8, 0, (pages * FRAME_SIZE) as usize);
            for page in 0..pages {
                let frame = physical + page * FRAME_SIZE;
                paging::map_user_frame(space, DEVICE_MEMORY_BASE + frame, frame)?;
            }
            Some(physical)
        });
        Self::finish(trap, mapped);
    }

    /// Создать участок общей памяти. Право на него можно передать другим
    /// программам при запуске; каждая отображает участок к себе сама.
    fn syscall_memory_create(&mut self, trap: &mut TrapFrame) {
        let pages = trap.rdi;
        let free = self.shared_memories.iter().position(|shared| shared.is_none());
        let room = free.is_some() || self.shared_memories.len() < MAX_SHARED_MEMORIES;
        let mut number = None;
        if (1..=MAX_SHARED_PAGES).contains(&pages) && room {
            // Кадры берутся по одному: так в дело идёт и возвращённая память.
            let mut taken = Vec::new();
            while (taken.len() as u64) < pages {
                match frames().allocate_zeroed() {
                    Some(frame) => taken.push(frame),
                    None => break,
                }
            }
            if taken.len() as u64 == pages {
                let shared = Some(Shared { frames: taken, maps: 0 });
                let index = match free {
                    Some(index) => {
                        self.shared_memories[index] = shared;
                        index
                    }
                    None => {
                        self.shared_memories.push(shared);
                        self.shared_memories.len() - 1
                    }
                };
                number = self.add_right(Right { object: Object::Memory { index }, allowed: RIGHT_SEND | RIGHT_RECEIVE, badge: 0 });
                if number.is_none() {
                    self.free_memory_if_unused(index);
                }
            } else {
                taken.into_iter().for_each(|frame| frames().free(frame));
            }
        }
        Self::finish(trap, number);
    }

    /// Отобразить участок общей памяти в свою область. Возвращает его адрес.
    fn syscall_memory_map(&mut self, trap: &mut TrapFrame) {
        let Ok(Object::Memory { index }) = self.right(trap.rdi, RIGHT_RECEIVE) else {
            trap.rax = DENIED;
            return;
        };
        let me = self.current[self.cpu];
        let space = self.tasks[me].address_space;
        let address = SHARED_MEMORY_BASE + index as u64 * SHARED_MEMORY_STEP;
        let Some(shared) = self.shared_memories[index].as_mut() else {
            trap.rax = DENIED;
            return;
        };
        let mapped = shared.frames.iter().enumerate().all(|(page, &frame)| unsafe {
            let place = address + page as u64 * FRAME_SIZE;
            paging::user_frame(space, place) == Some(frame) || paging::map_user_frame(space, place, frame).is_some()
        });
        if mapped && !self.tasks[me].mapped.contains(&index) {
            shared.maps += 1;
            self.tasks[me].mapped.push(index);
        }
        Self::finish(trap, mapped.then_some(address));
    }

    /// Убрать участок общей памяти из своей области. Когда участок нигде не
    /// отображён и прав на него не осталось, его память возвращается системе.
    fn syscall_memory_unmap(&mut self, trap: &mut TrapFrame) {
        let me = self.current[self.cpu];
        let place = match self.right(trap.rdi, RIGHT_RECEIVE) {
            Ok(Object::Memory { index }) => self.tasks[me].mapped.iter().position(|&mapped| mapped == index).map(|place| (index, place)),
            _ => None,
        };
        let Some((index, place)) = place else {
            trap.rax = DENIED;
            return;
        };
        self.tasks[me].mapped.swap_remove(place);
        let space = self.tasks[me].address_space;
        if let Some(shared) = self.shared_memories[index].as_mut() {
            shared.maps -= 1;
            let address = SHARED_MEMORY_BASE + index as u64 * SHARED_MEMORY_STEP;
            for page in 0..shared.frames.len() as u64 {
                unsafe { paging::unmap_user_page(space, address + page * FRAME_SIZE) };
            }
        }
        trap.rax = 0;
    }

    /// Запустить программу, образ которой лежит в общей памяти (обычно его
    /// туда положила файловая служба). Нужно право на запуск программ.
    fn syscall_spawn_image(&mut self, trap: &mut TrapFrame) {
        let (length, name_address, name_length, passed) = (trap.rdx, trap.r10, trap.r8, trap.r9);
        let launcher = matches!(self.right(trap.rdi, RIGHT_SEND), Ok(Object::Launcher));
        let memory = match self.right(trap.rsi, RIGHT_RECEIVE) {
            Ok(Object::Memory { index }) if launcher => self.shared_memories[index].as_ref().map(|shared| shared.frames.clone()),
            _ => None,
        };
        let me = self.current[self.cpu];
        let space = self.tasks[me].address_space;
        // Передать можно одно или два права: номер первого в младшей половине
        // числа, номер второго, увеличенный на единицу, — в старшей.
        let (first, second) = if passed == DENIED { (DENIED, 0) } else { (passed & 0xFFFF_FFFF, passed >> 32) };
        let right = self.tasks[me].rights.get(first as usize).copied().flatten();
        let extra = second.checked_sub(1).map(|number| self.tasks[me].rights.get(number as usize).copied().flatten());
        let started = memory.and_then(|memory| {
            let pages = memory.len() as u64;
            let name_ok = (1..=MAX_NAME_LENGTH).contains(&name_length)
                && unsafe { paging::user_range_mapped(space, name_address, name_length) };
            if !name_ok || length > pages * FRAME_SIZE || (passed != DENIED && right.is_none()) || matches!(extra, Some(None)) {
                return None;
            }
            let name = unsafe { core::slice::from_raw_parts(name_address as *const u8, name_length as usize) };
            if !name.iter().all(|byte| byte.is_ascii_alphanumeric() || *byte == b'-') {
                return None;
            }
            let name = String::from(core::str::from_utf8(name).ok()?);
            // Копия образа: пока ядро его разбирает, программа не должна его менять.
            let mut image = Vec::with_capacity(length as usize);
            for frame in memory {
                let rest = (length as usize - image.len()).min(FRAME_SIZE as usize);
                image.extend_from_slice(unsafe { core::slice::from_raw_parts(phys_to_virt(frame) as *const u8, rest) });
            }
            let rights = match extra {
                Some(extra) => alloc::vec![right, extra],
                None => alloc::vec![right],
            };
            self.spawn_image(name, &image, rights, false, None)
        });
        Self::finish(trap, started.map(|id| id as u64));
    }

    /// Положить в канал надзирателя сообщение ядра о его госте.
    fn post_guest(&mut self, supervisor: (usize, u32), kind: u64, task: usize) {
        let (index, generation) = supervisor;
        if !self.endpoints[index].alive || self.endpoints[index].generation != generation {
            return;
        }
        let word = GUEST_WORD | kind << 16 | task as u64;
        match self.tasks.iter().position(|task| task.state == TaskState::Receiving(index)) {
            Some(receiver) => self.deliver(receiver, word, None, 0),
            None => self.endpoints[index].queue.push_back((word, 0, None)),
        }
    }

    /// Запустить программу другой системы гостевой задачей. Образ — в общей
    /// памяти, как у `spawn_image`; в R9 — право отправлять в канал
    /// надзирателя. Прав гость не получает никаких: всё, что он может, —
    /// просить надзирателя.
    fn syscall_guest_spawn(&mut self, trap: &mut TrapFrame) {
        let (length, name_address, name_length) = (trap.rdx, trap.r10, trap.r8);
        let launcher = matches!(self.right(trap.rdi, RIGHT_SEND), Ok(Object::Launcher));
        let supervisor = match self.right(trap.r9, RIGHT_SEND) {
            Ok(Object::Endpoint { index, generation }) if launcher => Some((index, generation)),
            _ => None,
        };
        let memory = match self.right(trap.rsi, RIGHT_RECEIVE) {
            Ok(Object::Memory { index }) => self.shared_memories[index].as_ref().map(|shared| shared.frames.clone()),
            _ => None,
        };
        let space = self.tasks[self.current[self.cpu]].address_space;
        let started = supervisor.zip(memory).and_then(|(supervisor, memory)| {
            let name_ok = (1..=MAX_NAME_LENGTH).contains(&name_length)
                && unsafe { paging::user_range_mapped(space, name_address, name_length) };
            if !name_ok || length > memory.len() as u64 * FRAME_SIZE {
                return None;
            }
            let name = unsafe { core::slice::from_raw_parts(name_address as *const u8, name_length as usize) };
            if !name.iter().all(|byte| byte.is_ascii_alphanumeric() || *byte == b'-') {
                return None;
            }
            let name = String::from(core::str::from_utf8(name).ok()?);
            let mut image = Vec::with_capacity(length as usize);
            for frame in memory {
                let rest = (length as usize - image.len()).min(FRAME_SIZE as usize);
                image.extend_from_slice(unsafe { core::slice::from_raw_parts(phys_to_virt(frame) as *const u8, rest) });
            }
            let id = self.spawn_image(name, &image, Vec::new(), false, Some(supervisor))?;
            self.post_guest(supervisor, GUEST_STARTED, id);
            Some(id)
        });
        Self::finish(trap, started.map(|id| id as u64));
    }

    /// Гость, которым распоряжается вызывающий: у того есть право читать
    /// канал надзирателя, а гость ждёт разбора своего вызова.
    fn guest(&mut self, right: u64, task: u64) -> Option<usize> {
        let Ok(Object::Endpoint { index, generation }) = self.right(right, RIGHT_RECEIVE) else { return None };
        let task = task as usize;
        let waiting = task >= self.cpus
            && task < self.tasks.len()
            && self.tasks[task].state == TaskState::Trapped
            && self.tasks[task].guest == Some((index, generation));
        waiting.then_some(task)
    }

    /// Что гость просит: номер вызова и шесть его аргументов, как их
    /// передаёт Linux, и имя гостя — девять чисел в память надзирателя.
    fn syscall_guest_state(&mut self, trap: &mut TrapFrame) {
        let space = self.tasks[self.current[self.cpu]].address_space;
        let guest = self.guest(trap.rdi, trap.rsi).filter(|_| unsafe { paging::user_range_writable(space, trap.rdx, 72) });
        let Some(guest) = guest else {
            trap.rax = DENIED;
            return;
        };
        let frame = unsafe { &*self.tasks[guest].frame };
        let mut name = [0u8; 16];
        let bytes = self.tasks[guest].name.as_bytes();
        name[..bytes.len().min(16)].copy_from_slice(&bytes[..bytes.len().min(16)]);
        let (first, second) = name.split_at(8);
        let words = [
            frame.rax,
            frame.rdi,
            frame.rsi,
            frame.rdx,
            frame.r10,
            frame.r8,
            frame.r9,
            u64::from_le_bytes(first.try_into().unwrap_or([0; 8])),
            u64::from_le_bytes(second.try_into().unwrap_or([0; 8])),
        ];
        for (index, word) in words.into_iter().enumerate() {
            unsafe { ((trap.rdx + index as u64 * 8) as *mut u64).write_unaligned(word) };
        }
        trap.rax = 0;
    }

    /// Прочитать память гостя (R9 = 0) или записать в неё (R9 = 1). Гостю
    /// доступно только то, что и так его: чужой памяти вызов не касается.
    fn syscall_guest_copy(&mut self, trap: &mut TrapFrame) {
        let (address, local, length, write) = (trap.rdx, trap.r10, trap.r8, trap.r9 == 1);
        let space = self.tasks[self.current[self.cpu]].address_space;
        let Some(guest) = self.guest(trap.rdi, trap.rsi).filter(|_| length <= MAX_GUEST_COPY && trap.r9 <= 1) else {
            trap.rax = DENIED;
            return;
        };
        let guest_space = self.tasks[guest].address_space;
        let allowed = unsafe {
            if write {
                paging::user_range_mapped(space, local, length) && paging::user_range_writable(guest_space, address, length)
            } else {
                paging::user_range_writable(space, local, length) && paging::user_range_mapped(guest_space, address, length)
            }
        };
        if !allowed {
            trap.rax = DENIED;
            return;
        }
        let mut done = 0;
        while done < length {
            let offset = (address + done) % FRAME_SIZE;
            let count = (FRAME_SIZE - offset).min(length - done);
            let Some(frame) = (unsafe { paging::user_frame(guest_space, address + done) }) else { break };
            let (theirs, ours) = ((phys_to_virt(frame) + offset) as *mut u8, (local + done) as *mut u8);
            unsafe {
                if write {
                    core::ptr::copy_nonoverlapping(ours, theirs, count as usize);
                } else {
                    core::ptr::copy_nonoverlapping(theirs, ours, count as usize);
                }
            }
            done += count;
        }
        trap.rax = if done == length { 0 } else { DENIED };
    }

    /// Продолжить гостя с ответом на его вызов (R10 = 0) или завершить его
    /// с кодом (R10 = 1).
    fn syscall_guest_resume(&mut self, trap: &mut TrapFrame) {
        let Some(guest) = self.guest(trap.rdi, trap.rsi).filter(|_| trap.r10 <= 1) else {
            trap.rax = DENIED;
            return;
        };
        if trap.r10 == 0 {
            unsafe { (*self.tasks[guest].frame).rax = trap.rdx };
            self.tasks[guest].state = TaskState::Ready;
        } else {
            if trap.rdx == 0 {
                self.clean_exits += 1;
            } else {
                self.failed_exits += 1;
            }
            let _ = writeln!(self.log, "[kernel] task '{}' exited with code {}", self.tasks[guest].name, trap.rdx);
            self.tasks[guest].state = TaskState::Dead;
            self.release_rights(guest);
            self.publish(EVENT_TASK_EXITED, guest);
        }
        trap.rax = 0;
    }

    /// Выдать гостю память: R10 страниц с адреса RDX, заполненных нулями,
    /// для чтения и записи. Только в отведённой области и не больше предела.
    fn syscall_guest_map(&mut self, trap: &mut TrapFrame) {
        let (address, pages) = (trap.rdx, trap.r10);
        let Some(guest) = self.guest(trap.rdi, trap.rsi) else {
            trap.rax = DENIED;
            return;
        };
        let fits = address % FRAME_SIZE == 0
            && address >= GUEST_MEMORY_BASE
            && pages <= MAX_GUEST_PAGES - self.tasks[guest].guest_pages
            && address.checked_add(pages * FRAME_SIZE).is_some_and(|end| end <= GUEST_MEMORY_END);
        if !fits {
            trap.rax = DENIED;
            return;
        }
        let space = self.tasks[guest].address_space;
        self.tasks[guest].guest_pages += pages;
        let mapped = (0..pages).all(|page| unsafe { paging::ensure_user_page(space, address + page * FRAME_SIZE, true, false).is_some() });
        trap.rax = if mapped { 0 } else { DENIED };
    }

    /// Дождаться прерывания от устройства. Возвращает, сколько их пришло.
    fn syscall_interrupt_wait(&mut self, trap: &mut TrapFrame) {
        let Ok(Object::Interrupt { line }) = self.right(trap.rdi, RIGHT_RECEIVE) else {
            trap.rax = DENIED;
            return;
        };
        let line = line as usize;
        interrupts::resume_device_line(line);
        if self.pending_interrupts[line] > 0 {
            trap.rax = 0;
            trap.rdx = self.pending_interrupts[line];
            self.pending_interrupts[line] = 0;
        } else {
            self.tasks[self.current[self.cpu]].state = TaskState::AwaitingInterrupt(line);
            self.schedule();
        }
    }

    /// Отдать экран службе экрана: он отображается в её память, а ядро с
    /// этого момента на экране не рисует (журнал идёт службе и в порт).
    /// По указателю записываются ширина, высота, длина строки и порядок цветов.
    fn syscall_screen_take(&mut self, trap: &mut TrapFrame) {
        let space = self.tasks[self.current[self.cpu]].address_space;
        let allowed = matches!(self.right(trap.rdi, RIGHT_SEND), Ok(Object::Screen))
            && unsafe { paging::user_range_writable(space, trap.rsi, 32) };
        let taken = self.screen.filter(|_| allowed).and_then(|screen| unsafe {
            let bytes = screen.stride * screen.height * 4;
            for offset in (0..bytes).step_by(FRAME_SIZE as usize) {
                let frame = (screen.physical & !(FRAME_SIZE - 1)) + offset;
                if paging::user_frame(space, SCREEN_BASE + offset) != Some(frame) {
                    paging::map_user_frame(space, SCREEN_BASE + offset, frame)?;
                }
            }
            let info = [screen.width, screen.height, screen.stride, screen.bgr as u64];
            (trap.rsi as *mut [u64; 4]).write_unaligned(info);
            Some(SCREEN_BASE + screen.physical % FRAME_SIZE)
        });
        if taken.is_some() {
            self.log.console = None;
        }
        Self::finish(trap, taken);
    }

    /// Сообщать в канал о новых строках журнала.
    fn syscall_log_bind(&mut self, trap: &mut TrapFrame) {
        let allowed = matches!(self.right(trap.rdi, RIGHT_RECEIVE), Ok(Object::Log));
        let endpoint = match self.right(trap.rsi, RIGHT_RECEIVE) {
            Ok(Object::Endpoint { index, generation }) if allowed => Some((index, generation)),
            _ => None,
        };
        if endpoint.is_some() {
            self.log_endpoint = endpoint;
            self.log_announced = false;
        }
        Self::finish(trap, endpoint.map(|_| 0));
    }

    /// Забрать накопившийся журнал. Возвращает число записанных байт.
    fn syscall_log_read(&mut self, trap: &mut TrapFrame) {
        let (buffer, capacity) = (trap.rsi, trap.rdx.min(4096));
        let space = self.tasks[self.current[self.cpu]].address_space;
        let allowed = matches!(self.right(trap.rdi, RIGHT_RECEIVE), Ok(Object::Log))
            && unsafe { paging::user_range_writable(space, buffer, capacity) };
        if !allowed {
            trap.rax = DENIED;
            return;
        }
        let count = (capacity as usize).min(self.log.tap.len());
        for (index, byte) in self.log.tap.drain(..count).enumerate() {
            unsafe { (buffer as *mut u8).add(index).write(byte) };
        }
        self.log_announced = !self.log.tap.is_empty();
        trap.rax = 0;
        trap.rdx = count as u64;
    }

    /// Если в журнале появилось новое, сообщить об этом службе экрана.
    /// Вызывается на выходе из ядра.
    pub fn announce_log(&mut self) {
        if self.log_announced || self.log.tap.is_empty() {
            return;
        }
        if let Some((endpoint, generation)) = self.log_endpoint {
            if self.endpoints[endpoint].alive && self.endpoints[endpoint].generation == generation {
                self.log_announced = true;
                self.post_note(endpoint, NOTE_LOG);
            }
        }
    }

    /// Положить в канал уведомление ядра: получатель, если ждёт, просыпается.
    fn post_note(&mut self, endpoint: usize, note: u64) {
        match self.tasks.iter_mut().find(|task| task.state == TaskState::Receiving(endpoint)) {
            Some(receiver) => {
                let waiting = unsafe { &mut *receiver.frame };
                waiting.rax = 0;
                waiting.rdx = NOTE | note;
                waiting.r8 = DENIED;
                waiting.r9 = 0;
                receiver.state = TaskState::Ready;
            }
            None => self.endpoints[endpoint].notes |= note,
        }
    }

    /// Направить прерывания линии в канал: служба получает их там же, где
    /// запросы клиентов, и ей не нужно ждать в двух местах сразу.
    fn syscall_interrupt_bind(&mut self, trap: &mut TrapFrame) {
        let line = match self.right(trap.rdi, RIGHT_RECEIVE) {
            Ok(Object::Interrupt { line }) => Some(line as usize),
            _ => None,
        };
        let endpoint = match self.right(trap.rsi, RIGHT_RECEIVE) {
            Ok(Object::Endpoint { index, generation }) => Some((index, generation)),
            _ => None,
        };
        let bound = line.zip(endpoint).map(|(line, endpoint)| {
            self.line_endpoints[line] = Some(endpoint);
            interrupts::resume_device_line(line);
            0
        });
        Self::finish(trap, bound);
    }

    /// Драйвер закончил обслуживать устройство: линию можно открыть снова.
    fn syscall_interrupt_done(&mut self, trap: &mut TrapFrame) {
        let Ok(Object::Interrupt { line }) = self.right(trap.rdi, RIGHT_RECEIVE) else {
            trap.rax = DENIED;
            return;
        };
        interrupts::resume_device_line(line as usize);
        trap.rax = 0;
    }

    /// Завести таймер: через `ticks` тиков в канал придёт уведомление.
    /// У канала один таймер; новый вызов заменяет прежний, ноль отменяет.
    fn syscall_timer(&mut self, trap: &mut TrapFrame) {
        let Some(endpoint) = self.endpoint(trap.rdi, RIGHT_RECEIVE) else {
            trap.rax = DENIED;
            return;
        };
        self.endpoints[endpoint].timer_at = if trap.rsi == 0 { 0 } else { self.ticks + trap.rsi.min(1 << 32) };
        trap.rax = 0;
    }

    /// Устройство подало сигнал: будим его драйвер или запоминаем сигнал.
    pub fn on_device_interrupt(&mut self, line: usize) {
        self.device_interrupts += 1;
        // Линия, срабатывающая по уровню, закрыта, пока драйвер не обслужит устройство.
        interrupts::pause_device_line(line);
        if let Some((endpoint, generation)) = self.line_endpoints[line] {
            if self.endpoints[endpoint].alive && self.endpoints[endpoint].generation == generation {
                self.post_note(endpoint, NOTE_INTERRUPT);
                self.schedule();
            }
            return;
        }
        match self.tasks.iter_mut().find(|task| task.state == TaskState::AwaitingInterrupt(line)) {
            Some(driver) => {
                let waiting = unsafe { &mut *driver.frame };
                waiting.rax = 0;
                waiting.rdx = 1;
                driver.state = TaskState::Ready;
                self.schedule(); // драйвер получает процессор сразу
            }
            None => self.pending_interrupts[line] += 1,
        }
    }
}
