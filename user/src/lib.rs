//! Общая библиотека программ Domovoy: системные вызовы и точка входа.
//!
//! Программа получает от ядра только «права» — номера в своей таблице прав.
//! Право указывает на объект ядра (канал или ИИ-шину) и говорит, что с ним
//! можно делать. Без права обратиться к объекту нельзя вообще.

#![no_std]

use core::arch::asm;
use core::fmt::{self, Write};

/// «Нет права»: пустое место в списке прав при запуске программы.
pub const NONE: u64 = u64::MAX;

/// Что разрешает право на канал.
pub mod draw;
pub mod icon;
pub mod text;
pub mod ui;

pub mod rights {
    pub const SEND: u64 = 1;
    pub const RECEIVE: u64 = 2;
    /// Закрыть канал, отозвав тем самым все выданные на него права.
    pub const MANAGE: u64 = 4;
}

/// Номера программ во встроенном образе системы.
pub mod program {
    pub const ADVISOR: u64 = 1;
    pub const PING: u64 = 2;
    pub const PONG: u64 = 3;
    pub const ROGUE: u64 = 4;
    pub const INJECTOR: u64 = 5;
    pub const PCI: u64 = 6;
    pub const KEYBOARD: u64 = 7;
    pub const DISK: u64 = 8;
    pub const FILES: u64 = 9;
    pub const SHELL: u64 = 10;
    pub const NET: u64 = 11;
    pub const SCREEN: u64 = 12;
    pub const CLOCK: u64 = 13;
    pub const TERMINAL: u64 = 14;
    pub const AI: u64 = 15;
    pub const CONNECTOR: u64 = 16;
    pub const LINUX: u64 = 17;
}

/// Виды событий, которые ядро публикует в ИИ-шину.
pub mod event {
    pub const TASK_STARTED: u64 = 1;
    pub const TASK_EXITED: u64 = 2;
    pub const TASK_KILLED: u64 = 3;
    pub const ACCESS_DENIED: u64 = 4;
    pub const ENDPOINT_CLOSED: u64 = 5;
}

const SYS_LOG: u64 = 0;
const SYS_SEND: u64 = 1;
const SYS_RECEIVE: u64 = 2;
const SYS_EXIT: u64 = 3;
const SYS_ENDPOINT_CREATE: u64 = 4;
const SYS_DERIVE: u64 = 5;
const SYS_CLOSE: u64 = 6;
const SYS_SPAWN: u64 = 7;
const SYS_EVENTS: u64 = 8;
const SYS_HINT: u64 = 9;
const SYS_DEVICE_PORTS: u64 = 10;
const SYS_DEVICE_INTERRUPT: u64 = 11;
const SYS_PORT_READ: u64 = 12;
const SYS_PORT_WRITE: u64 = 13;
const SYS_INTERRUPT_WAIT: u64 = 14;
const SYS_DEVICE_MEMORY: u64 = 15;
const SYS_MEMORY_ALLOCATE: u64 = 16;
const SYS_MEMORY_CREATE: u64 = 17;
const SYS_MEMORY_MAP: u64 = 18;
const SYS_SPAWN_IMAGE: u64 = 19;
const SYS_INTERRUPT_BIND: u64 = 20;
const SYS_INTERRUPT_DONE: u64 = 21;
const SYS_TIMER: u64 = 22;
const SYS_TIME: u64 = 23;
const SYS_SCREEN_TAKE: u64 = 24;
const SYS_LOG_BIND: u64 = 25;
const SYS_LOG_READ: u64 = 26;
const SYS_SEND_RIGHT: u64 = 27;
const SYS_POST: u64 = 28;
const SYS_MEMORY_SIZE: u64 = 29;
const SYS_RIGHT_DROP: u64 = 30;
const SYS_RIGHT_CHECK: u64 = 31;
const SYS_POWER_OFF: u64 = 32;
const SYS_MEMORY_UNMAP: u64 = 33;
const SYS_MEMORY_INFO: u64 = 34;
const SYS_EVENTS_BIND: u64 = 35;
const SYS_TASK_NAME: u64 = 36;
const SYS_HINTS_ALLOW: u64 = 37;
const SYS_GUEST_SPAWN: u64 = 38;
const SYS_GUEST_STATE: u64 = 39;
const SYS_GUEST_COPY: u64 = 40;
const SYS_GUEST_RESUME: u64 = 41;
const SYS_GUEST_MAP: u64 = 42;
const SYS_GUEST_THREAD_AREA: u64 = 43;

/// Память для обмена с устройством видна по адресу `DEVICE_MEMORY_BASE + физический адрес`.
pub const DEVICE_MEMORY_BASE: u64 = 0x90_0000_0000;

/// Системный вызов: номер в RAX, аргументы в RDI, RSI, RDX, R10.
/// Возвращает (RAX, RDX): код результата и значение.
#[inline(always)]
fn syscall(number: u64, a: u64, b: u64, c: u64, d: u64) -> (u64, u64) {
    syscall6(number, a, b, c, d, NONE, NONE)
}

/// То же с двумя дополнительными аргументами в R8 и R9.
#[inline(always)]
fn syscall6(number: u64, a: u64, b: u64, c: u64, d: u64, e: u64, f: u64) -> (u64, u64) {
    let status: u64;
    let value: u64;
    unsafe {
        asm!(
            "syscall",
            inlateout("rax") number => status,
            in("rdi") a,
            in("rsi") b,
            inlateout("rdx") c => value,
            in("r10") d,
            inlateout("r8") e => _,
            inlateout("r9") f => _,
            lateout("rcx") _,
            lateout("r11") _,
            options(nostack),
        );
    }
    (status, value)
}

fn value(result: (u64, u64)) -> Option<u64> {
    if result.0 == 0 {
        Some(result.1)
    } else {
        None
    }
}

/// Сообщение из канала: слово, переданное с ним право и метка отправителя.
pub struct Message {
    pub word: u64,
    /// Номер права, которое пришло вместе с сообщением.
    pub right: Option<u64>,
    /// Метка права, по которому сообщение отправлено; ноль — без метки.
    pub badge: u64,
}

/// Дождаться сообщения из канала вместе с правом и меткой отправителя.
pub fn receive_message(right: u64) -> Option<Message> {
    let (status, word, passed, badge): (u64, u64, u64, u64);
    unsafe {
        asm!(
            "syscall",
            inlateout("rax") SYS_RECEIVE => status,
            in("rdi") right,
            lateout("rdx") word,
            lateout("r8") passed,
            lateout("r9") badge,
            lateout("rcx") _,
            lateout("r11") _,
            options(nostack),
        );
    }
    (status == 0).then_some(Message { word, right: (passed != NONE).then_some(passed), badge })
}

/// Отправить слово в канал вместе с копией одного из своих прав.
pub fn send_right(right: u64, word: u64, passed: u64) -> bool {
    syscall(SYS_SEND_RIGHT, right, word, passed, 0).0 == 0
}

/// Отправить слово в канал, не дожидаясь получателя. Отказ, если очередь
/// канала полна.
pub fn post(right: u64, word: u64) -> bool {
    syscall(SYS_POST, right, word, NONE, 0).0 == 0
}

/// То же вместе с копией одного из своих прав.
pub fn post_right(right: u64, word: u64, passed: u64) -> bool {
    syscall(SYS_POST, right, word, passed, 0).0 == 0
}

/// Действует ли ещё право. Право на канал перестаёт действовать, когда
/// канал закрыт или из него больше некому читать.
pub fn right_alive(right: u64) -> bool {
    syscall(SYS_RIGHT_CHECK, right, 0, 0, 0).0 == 0
}

/// Новое право на тот же канал с меткой: получатель увидит её у каждого
/// сообщения, отправленного по этому праву. Метку нельзя снять или сменить.
pub fn derive_badged(right: u64, allowed: u64, badge: u64) -> Option<u64> {
    value(syscall(SYS_DERIVE, right, allowed, badge, 0))
}

/// Отказаться от права: его номер освобождается.
pub fn drop_right(right: u64) -> bool {
    syscall(SYS_RIGHT_DROP, right, 0, 0, 0).0 == 0
}

/// Выключить компьютер. Возвращается, только если это не удалось.
pub fn power_off(power: u64) -> bool {
    syscall(SYS_POWER_OFF, power, 0, 0, 0).0 == 0
}

/// Убрать участок общей памяти из своей области. Обращаться к его адресу
/// после этого нельзя.
pub fn memory_unmap(memory: u64) -> bool {
    syscall(SYS_MEMORY_UNMAP, memory, 0, 0, 0).0 == 0
}

/// Сколько памяти занято во всей системе, в килобайтах.
pub fn memory_in_use() -> u64 {
    syscall(SYS_MEMORY_INFO, 0, 0, 0, 0).1 * 4
}

/// Сколько страниц в участке общей памяти.
pub fn memory_size(memory: u64) -> Option<u64> {
    value(syscall(SYS_MEMORY_SIZE, memory, 0, 0, 0))
}

/// Записать строку в журнал системы.
pub fn log(text: &str) {
    syscall(SYS_LOG, text.as_ptr() as u64, text.len() as u64, 0, 0);
}

/// Отправить число в канал. Ждёт, пока получатель его заберёт.
pub fn send(right: u64, word: u64) -> bool {
    syscall(SYS_SEND, right, word, 0, 0).0 == 0
}

/// Получить число из канала. Ждёт, пока кто-нибудь его отправит.
pub fn receive(right: u64) -> Option<u64> {
    value(syscall(SYS_RECEIVE, right, 0, 0, 0))
}

pub fn exit(code: u64) -> ! {
    syscall(SYS_EXIT, code, 0, 0, 0);
    loop {}
}

/// Создать канал. Возвращает право со всеми разрешениями.
pub fn endpoint_create() -> Option<u64> {
    value(syscall(SYS_ENDPOINT_CREATE, 0, 0, 0, 0))
}

/// Сделать из права новое, с меньшим набором разрешений.
pub fn derive(right: u64, allowed: u64) -> Option<u64> {
    value(syscall(SYS_DERIVE, right, allowed, 0, 0))
}

/// Закрыть канал: все права на него, у кого бы они ни были, перестают действовать.
pub fn close(right: u64) -> bool {
    syscall(SYS_CLOSE, right, 0, 0, 0).0 == 0
}

/// Запустить программу и передать ей права: они станут её правами 0, 1, 2...
/// `NONE` в списке оставляет соответствующий номер пустым.
pub fn spawn_all(program: u64, rights: &[u64]) -> Option<u64> {
    value(syscall(SYS_SPAWN, program, rights.as_ptr() as u64, rights.len() as u64, 0))
}

/// Запустить программу и передать ей до трёх прав.
pub fn spawn(program: u64, rights: [u64; 3]) -> Option<u64> {
    spawn_all(program, &rights)
}

/// Запустить программу и передать ей до пяти прав.
pub fn spawn_with(program: u64, rights: [u64; 5]) -> Option<u64> {
    spawn_all(program, &rights)
}

/// Дождаться следующего события из ИИ-шины. Возвращает (вид события, номер задачи).
pub fn next_event(bus: u64) -> Option<(u64, u64)> {
    value(syscall(SYS_EVENTS, bus, 0, 0, 0)).map(|word| (word >> 32, word & 0xFFFF_FFFF))
}

/// Забрать событие из ИИ-шины, если оно есть, не дожидаясь нового.
pub fn poll_event(bus: u64) -> Option<(u64, u64)> {
    value(syscall(SYS_EVENTS, bus, 1, 0, 0)).map(|word| (word >> 32, word & 0xFFFF_FFFF))
}

/// Попросить ядро сообщать о событиях ИИ-шины в канал: там появится
/// уведомление `note::AI`.
pub fn events_bind(bus: u64, endpoint: u64) -> bool {
    syscall(SYS_EVENTS_BIND, bus, endpoint, 0, 0).0 == 0
}

/// Два права для `spawn_image`: программа получит их под номерами 0 и 1.
/// Разрешить или запретить ядру принимать подсказки ИИ. Нужно право
/// управлять ИИ-шиной.
pub fn hints_allow(bus: u64, allow: bool) -> bool {
    syscall(SYS_HINTS_ALLOW, bus, allow as u64, 0, 0).0 == 0
}

/// Имя задачи по её номеру: до 16 байтов, остальное — нули. Доступно
/// слушателю ИИ-шины; нужно для журнала действий ИИ.
pub fn task_name(bus: u64, task: u64) -> Option<[u8; 16]> {
    let mut name = [0u8; 16];
    for part in 0..2 {
        let bytes = value(syscall(SYS_TASK_NAME, bus, task, part * 8, 0))?;
        name[part as usize * 8..][..8].copy_from_slice(&bytes.to_le_bytes());
    }
    Some(name)
}

/// Гостевые задачи — программы другой системы (Linux), запущенные без
/// изменений. Их системные вызовы ядро не исполняет, а передаёт
/// надзирателю: сообщениями в его канал. Надзиратель читает, что гость
/// просит, делает это сам и продолжает гостя с ответом.
pub mod guest {
    use super::*;

    /// Сообщение ядра о госте: вид и номер задачи. Программы такие числа
    /// отправлять не могут.
    pub const WORD: u64 = note::BASE | 1 << 31;
    pub const STARTED: u64 = 1;
    pub const CALL: u64 = 2;
    pub const GONE: u64 = 3;
    /// С этого адреса надзиратель может выдавать гостю память.
    pub const MEMORY_BASE: u64 = 0x80_8000_0000;
    pub const MEMORY_END: u64 = 0x88_0000_0000;

    /// Разобрать сообщение ядра: вид и номер гостевой задачи.
    pub fn message(word: u64) -> Option<(u64, u64)> {
        (word & WORD == WORD).then_some((word >> 16 & 0xFF, word & 0xFFFF))
    }

    /// Вызов гостя: номер и аргументы, как их передаёт Linux, и имя гостя.
    pub struct Call {
        pub number: u64,
        pub arguments: [u64; 6],
        pub name: [u8; 16],
    }

    /// Запустить программу Linux из общей памяти. Нужны право запускать
    /// программы и право отправлять в канал надзирателя.
    pub fn spawn(launcher: u64, memory: u64, length: u64, name: &str, supervisor: u64) -> Option<u64> {
        value(syscall6(SYS_GUEST_SPAWN, launcher, memory, length, name.as_ptr() as u64, name.len() as u64, supervisor))
    }

    /// Что гость просит.
    pub fn state(inbox: u64, task: u64) -> Option<Call> {
        let mut words = [0u64; 9];
        if syscall(SYS_GUEST_STATE, inbox, task, words.as_mut_ptr() as u64, 0).0 != 0 {
            return None;
        }
        let mut call = Call { number: words[0], arguments: [0; 6], name: [0; 16] };
        call.arguments.copy_from_slice(&words[1..7]);
        call.name[..8].copy_from_slice(&words[7].to_le_bytes());
        call.name[8..].copy_from_slice(&words[8].to_le_bytes());
        Some(call)
    }

    /// Прочитать память гостя.
    pub fn read(inbox: u64, task: u64, address: u64, buffer: &mut [u8]) -> bool {
        syscall6(SYS_GUEST_COPY, inbox, task, address, buffer.as_mut_ptr() as u64, buffer.len() as u64, 0).0 == 0
    }

    /// Записать в память гостя.
    pub fn write(inbox: u64, task: u64, address: u64, data: &[u8]) -> bool {
        syscall6(SYS_GUEST_COPY, inbox, task, address, data.as_ptr() as u64, data.len() as u64, 1).0 == 0
    }

    /// Продолжить гостя: его вызов вернёт `value`.
    pub fn resume(inbox: u64, task: u64, value: u64) -> bool {
        syscall(SYS_GUEST_RESUME, inbox, task, value, 0).0 == 0
    }

    /// Завершить гостя с кодом.
    pub fn end(inbox: u64, task: u64, code: u64) -> bool {
        syscall(SYS_GUEST_RESUME, inbox, task, code, 1).0 == 0
    }

    /// Запомнить адрес локальной памяти потока гостя (база регистра FS).
    pub fn thread_area(inbox: u64, task: u64, address: u64) -> bool {
        syscall(SYS_GUEST_THREAD_AREA, inbox, task, address, 0).0 == 0
    }

    /// Выдать гостю `pages` страниц памяти с адреса `address`.
    pub fn map(inbox: u64, task: u64, address: u64, pages: u64) -> bool {
        syscall(SYS_GUEST_MAP, inbox, task, address, pages).0 == 0
    }
}

pub fn two_rights(first: u64, second: u64) -> u64 {
    first | (second + 1) << 32
}

/// Как программы просят `connector` — программу, которая говорит с моделью
/// ИИ по защищённому соединению. Данные лежат в общей с ним памяти; просьба
/// отправляется без ожидания, с правом писать в канал для ответа.
pub mod model {
    /// Просьба к программе, которая говорит с моделью по сети. Вид просьбы в
    /// битах 62–63, длина доверенных сертификатов в битах 48–61, порт в
    /// битах 32–47, адрес узла в младших 32 битах. Остальное лежит в общей
    /// памяти: имя узла, ключ доступа и вопрос кончаются нулём, доверенные
    /// сертификаты идут подряд один за другим.
    pub const BUFFER_PAGES: u64 = 4;
    pub const BUFFER_BYTES: usize = BUFFER_PAGES as usize * 4096;
    pub const NAME_AT: usize = 0;
    pub const NAME_BYTES: usize = 64;
    pub const KEY_AT: usize = 64;
    pub const KEY_BYTES: usize = 192;
    pub const QUESTION_AT: usize = 256;
    pub const QUESTION_BYTES: usize = 1792;
    pub const ROOTS_AT: usize = 2048;
    pub const ROOTS_BYTES: usize = BUFFER_BYTES - ROOTS_AT;
    /// Проверить защищённое соединение с узлом: открыть его, запросить
    /// страницу и вернуть первую строку ответа.
    pub const CHECK: u64 = 1;
    /// Задать модели вопрос и вернуть её ответ.
    pub const ASK: u64 = 2;
    /// Запомнить узел, доверенные сертификаты и ключ для вопросов, которые
    /// приходят от службы ИИ. Адрес 0 — узнать его по имени узла.
    pub const CONFIGURE: u64 = 3;
    /// Вопрос от службы ИИ: вид 0, вместе со словом идёт право на память
    /// `ai::mail`, отвечать надо в неё же.
    pub const MAIL: u64 = 0;
    /// Узел модели Claude и её название в запросах.
    pub const HOST: &str = "api.anthropic.com";
    pub const PORT: u16 = 443;
    pub const NAME: &str = "claude-opus-5-5";
    /// Ответ: получилось, длина текста (он в начале общей памяти) в
    /// младших битах; или не получилось: шаг в младших 8 битах и длина
    /// пояснения узла, если оно есть, в битах 8–23.
    pub const DONE: u64 = 1 << 50;
    pub const FAILED: u64 = 1 << 51;
    pub const STEP_CONNECT: u64 = 1;
    pub const STEP_HANDSHAKE: u64 = 2;
    pub const STEP_EXCHANGE: u64 = 3;
    /// Узел ответил отказом: неверный ключ, превышен лимит и так далее.
    pub const STEP_REFUSED: u64 = 4;
    /// Включён режим «только локально»: в сеть ничего не ушло.
    pub const STEP_LOCAL: u64 = 5;
    /// В просьбе `CONFIGURE` на этом месте общей памяти лежит режим:
    /// 1 — «только локально», вопросы в сеть не отправлять.
    pub const MODE_AT: usize = QUESTION_AT;
    pub const LOCAL_TEXT: &str = "Local-only mode is on: nothing is sent over the network. Turn it off in Settings to ask Claude.";

    pub fn request(kind: u64, roots: usize, port: u16, address: u64) -> u64 {
        kind << 62 | (roots as u64) << 48 | (port as u64) << 32 | address
    }
}

/// Разбор и запись JSON в том объёме, который нужен для разговора с моделью:
/// найти поле, пройти по списку, прочитать строку.
pub mod json {
    fn space(bytes: &[u8], mut at: usize) -> usize {
        while bytes.get(at).is_some_and(|byte| byte.is_ascii_whitespace()) {
            at += 1;
        }
        at
    }

    /// Где кончается строка, которая начинается с кавычки в `at`.
    fn string_end(bytes: &[u8], mut at: usize) -> Option<usize> {
        at += 1;
        loop {
            match *bytes.get(at)? {
                b'"' => return Some(at + 1),
                b'\\' => at += 2,
                _ => at += 1,
            }
        }
    }

    /// Где кончается значение, которое начинается в `at`.
    fn value_end(bytes: &[u8], mut at: usize) -> Option<usize> {
        match *bytes.get(at)? {
            b'"' => string_end(bytes, at),
            b'{' | b'[' => {
                let mut depth = 0usize;
                loop {
                    match *bytes.get(at)? {
                        b'"' => {
                            at = string_end(bytes, at)?;
                            continue;
                        }
                        b'{' | b'[' => depth += 1,
                        b'}' | b']' => {
                            depth -= 1;
                            if depth == 0 {
                                return Some(at + 1);
                            }
                        }
                        _ => {}
                    }
                    at += 1;
                }
            }
            _ => {
                while bytes.get(at).is_some_and(|&byte| !matches!(byte, b',' | b'}' | b']') && !byte.is_ascii_whitespace()) {
                    at += 1;
                }
                Some(at)
            }
        }
    }

    /// Значение поля `key` в объекте.
    pub fn field<'a>(object: &'a [u8], key: &str) -> Option<&'a [u8]> {
        let mut at = space(object, 0);
        if *object.get(at)? != b'{' {
            return None;
        }
        at += 1;
        loop {
            at = space(object, at);
            if *object.get(at)? != b'"' {
                return None;
            }
            let name_end = string_end(object, at)?;
            let name = &object[at + 1..name_end - 1];
            at = space(object, name_end);
            if *object.get(at)? != b':' {
                return None;
            }
            at = space(object, at + 1);
            let end = value_end(object, at)?;
            if name == key.as_bytes() {
                return Some(&object[at..end]);
            }
            at = space(object, end);
            if *object.get(at)? != b',' {
                return None;
            }
            at += 1;
        }
    }

    /// Значения списка по порядку.
    pub struct Items<'a> {
        bytes: &'a [u8],
        at: usize,
    }

    pub fn items(array: &[u8]) -> Items<'_> {
        let at = space(array, 0);
        Items { bytes: array, at: if array.get(at) == Some(&b'[') { at + 1 } else { array.len() } }
    }

    impl<'a> Iterator for Items<'a> {
        type Item = &'a [u8];

        fn next(&mut self) -> Option<&'a [u8]> {
            let start = space(self.bytes, self.at);
            if matches!(self.bytes.get(start), None | Some(b']')) {
                return None;
            }
            let end = value_end(self.bytes, start)?;
            let after = space(self.bytes, end);
            self.at = if self.bytes.get(after) == Some(&b',') { after + 1 } else { after };
            Some(&self.bytes[start..end])
        }
    }

    fn hex4(bytes: &[u8], at: usize) -> Option<u32> {
        core::str::from_utf8(bytes.get(at..at + 4)?).ok().and_then(|digits| u32::from_str_radix(digits, 16).ok())
    }

    /// Прочитать строку (значение в кавычках), отдавая её байты в `push`.
    pub fn text(string: &[u8], mut push: impl FnMut(u8)) -> bool {
        if string.len() < 2 || string[0] != b'"' {
            return false;
        }
        let bytes = &string[1..string.len() - 1];
        let mut at = 0;
        while at < bytes.len() {
            if bytes[at] != b'\\' {
                push(bytes[at]);
                at += 1;
                continue;
            }
            let Some(&escape) = bytes.get(at + 1) else { return false };
            at += 2;
            match escape {
                b'n' => push(b'\n'),
                b't' => push(b'\t'),
                b'r' => push(b'\r'),
                b'b' => push(8),
                b'f' => push(12),
                b'u' => {
                    let Some(mut code) = hex4(bytes, at) else { return false };
                    at += 4;
                    // Знаки за пределами основной плоскости записаны парой.
                    if (0xD800..0xDC00).contains(&code) && bytes.get(at..at + 2) == Some(b"\\u") {
                        if let Some(low) = hex4(bytes, at + 2).filter(|low| (0xDC00..0xE000).contains(low)) {
                            code = 0x10000 + ((code - 0xD800) << 10) + (low - 0xDC00);
                            at += 6;
                        }
                    }
                    let mut encoded = [0u8; 4];
                    for &byte in char::from_u32(code).unwrap_or('\u{FFFD}').encode_utf8(&mut encoded).as_bytes() {
                        push(byte);
                    }
                }
                other => push(other),
            }
        }
        true
    }

    /// Записать текст как строку JSON, в кавычках.
    pub fn quote(text: &str, out: &mut impl core::fmt::Write) -> core::fmt::Result {
        out.write_char('"')?;
        for symbol in text.chars() {
            match symbol {
                '"' => out.write_str("\\\"")?,
                '\\' => out.write_str("\\\\")?,
                '\n' => out.write_str("\\n")?,
                symbol if (symbol as u32) < 0x20 => write!(out, "\\u{:04x}", symbol as u32)?,
                symbol => out.write_char(symbol)?,
            }
        }
        out.write_char('"')
    }
}

/// Как программы спрашивают службу Domovoy AI, чем она занята. Вопрос
/// отправляется без ожидания, с правом писать в канал для ответа.
pub mod ai {
    /// Вопрос: сколько событий служба увидела и что сделала.
    pub const QUERY: u64 = 1;
    /// Проверка сторожа: служба перестаёт отвечать, как зависшая модель, и
    /// ядро должно её перезапустить.
    pub const STALL: u64 = 2;
    /// Признак ответа. Вид числа в битах 48–49, само число в битах 0–39.
    pub const REPLY: u64 = 1 << 50;
    pub const COUNT: u64 = (1 << 40) - 1;
    pub const EVENTS: u64 = 1;
    pub const HINTS: u64 = 2;
    pub const ALERTS: u64 = 3;
    /// Вид 0 — запись журнала действий службы, от старых к новым: номер
    /// задачи в битах 0–15, вид события ядра в битах 16–19, бит 20 — служба
    /// дала подсказку, секунды с запуска системы в битах 21–39.
    pub const ENTRY: u64 = 0;
    /// Сколько последних записей журнала служба присылает в ответе.
    pub const SHOWN: usize = 6;
    /// Часть имени программы к предыдущей записи журнала: признак в бите
    /// 47, номер части (0–2) в битах 44–45, пять байтов имени в битах 0–39.
    pub const NAME_PART: u64 = 1 << 47;
    /// Метки прав, по которым службе пишут файловая служба (ответы на её
    /// запросы) и драйвер часов (секунды с 2000 года).
    pub const BADGE_FILES: u64 = 7;
    pub const BADGE_CLOCK: u64 = 8;
    /// Файл журнала прозрачности на зашифрованном диске.
    pub const JOURNAL_FILE: &str = "ai.log";
    /// Оболочка сообщает службе, что ей разрешено (биты `setting::AI_*` в
    /// младших битах слова). Принимается только по праву с меткой оболочки.
    pub const PERMISSIONS: u64 = 1 << 40;
    pub const BADGE_SHELL: u64 = 9;
    /// Слово ответа с разрешениями службы: признак в бите 46.
    pub const MODE: u64 = 1 << 46;
    /// Виды записей журнала: разрешения изменились (новые — на месте номера
    /// задачи) и вопрос не отправлен, потому что сеть службе запрещена.
    pub const PERMITTED: u64 = 14;
    pub const BLOCKED: u64 = 13;
    /// Вид записи журнала «модели задан вопрос» (у событий ядра виды меньше).
    pub const ASKED: u64 = 15;
    /// Вопрос модели. Вместе со словом программа передаёт право на память
    /// `mail`: в ней лежит вопрос, туда же придёт ответ.
    pub const ASK: u64 = 3;

    /// Память для вопроса и ответа. Первый байт — состояние, длина текста —
    /// в байтах 4–7, сам текст — с места `TEXT_AT`.
    pub mod mail {
        pub const PAGES: u64 = 4;
        pub const BYTES: usize = PAGES as usize * 4096;
        pub const TEXT_AT: usize = 16;
        pub const ASKED: u8 = 1;
        pub const ANSWERED: u8 = 2;
        pub const FAILED: u8 = 3;
        /// Знак между репликами разговора в тексте вопроса: вопрос, ответ,
        /// вопрос… Последняя реплика — новый вопрос.
        pub const TURN: char = '\u{1e}';

        /// Положить текст и выставить состояние (состояние — последним).
        pub fn put(memory: &mut [u8], state: u8, text: &[u8]) {
            let mut length = text.len().min(memory.len() - TEXT_AT);
            while length < text.len() && length > 0 && text[length] & 0xC0 == 0x80 {
                length -= 1;
            }
            memory[TEXT_AT..TEXT_AT + length].copy_from_slice(&text[..length]);
            memory[4..8].copy_from_slice(&(length as u32).to_le_bytes());
            memory[0] = state;
        }

        /// Состояние и текст.
        pub fn get(memory: &[u8]) -> (u8, &[u8]) {
            let length = u32::from_le_bytes([memory[4], memory[5], memory[6], memory[7]]) as usize;
            (memory[0], &memory[TEXT_AT..TEXT_AT + length.min(memory.len() - TEXT_AT)])
        }
    }
}

/// Подсказать ядру: дать задаче приоритет на указанное число тиков таймера.
/// Ядро вправе отклонить подсказку.
pub fn hint_boost(bus: u64, task: u64, ticks: u64) -> bool {
    syscall(SYS_HINT, bus, task, ticks, 0).0 == 0
}

/// Выделить из права на все устройства право на `count` портов начиная с `first`.
pub fn device_ports(devices: u64, first: u64, count: u64) -> Option<u64> {
    value(syscall(SYS_DEVICE_PORTS, devices, first, count, 0))
}

/// Выделить из права на все устройства право на линию прерывания.
pub fn device_interrupt(devices: u64, line: u64) -> Option<u64> {
    value(syscall(SYS_DEVICE_INTERRUPT, devices, line, 0, 0))
}

/// Прочитать порт ввода-вывода шириной 1, 2 или 4 байта. Номер порта
/// отсчитывается от начала выданного диапазона.
pub fn port_read(ports: u64, port: u64, width: u64) -> Option<u64> {
    value(syscall(SYS_PORT_READ, ports, port, width, 0))
}

/// Записать в порт ввода-вывода значение шириной 1, 2 или 4 байта.
pub fn port_write(ports: u64, port: u64, width: u64, data: u64) -> bool {
    syscall(SYS_PORT_WRITE, ports, port, width, data).0 == 0
}

/// Дождаться прерывания от устройства. Возвращает, сколько их накопилось.
pub fn interrupt_wait(interrupt: u64) -> Option<u64> {
    value(syscall(SYS_INTERRUPT_WAIT, interrupt, 0, 0, 0))
}

/// Выделить из права на все устройства право получать память для обмена с устройством.
pub fn device_memory(devices: u64) -> Option<u64> {
    value(syscall(SYS_DEVICE_MEMORY, devices, 0, 0, 0))
}

/// Получить `pages` страниц памяти подряд, заполненных нулями. Возвращает их
/// физический адрес; программе они видны по `DEVICE_MEMORY_BASE + адрес`.
pub fn memory_allocate(memory: u64, pages: u64) -> Option<u64> {
    value(syscall(SYS_MEMORY_ALLOCATE, memory, pages, 0, 0))
}

/// Создать участок общей памяти из `pages` страниц. Право на него можно
/// передать другим программам при запуске.
pub fn memory_create(pages: u64) -> Option<u64> {
    value(syscall(SYS_MEMORY_CREATE, pages, 0, 0, 0))
}

/// Отобразить участок общей памяти к себе. Возвращает его адрес.
pub fn memory_map(memory: u64) -> Option<*mut u8> {
    value(syscall(SYS_MEMORY_MAP, memory, 0, 0, 0)).map(|address| address as *mut u8)
}

/// Запустить программу, образ которой (файл ELF длиной `length`) лежит
/// в начале участка общей памяти. Нужно право на запуск программ.
/// Новой программе можно передать одно право (оно станет её правом 0).
pub fn spawn_image(launcher: u64, memory: u64, length: u64, name: &str, right: u64) -> Option<u64> {
    value(syscall6(SYS_SPAWN_IMAGE, launcher, memory, length, name.as_ptr() as u64, name.len() as u64, right))
}

/// Уведомление ядра, пришедшее в канал вместо сообщения: биты `INTERRUPT`
/// и `TIMER`. Программы такие числа отправлять не могут.
pub mod note {
    pub const BASE: u64 = 0xFFFF_FFFF_0000_0000;
    pub const INTERRUPT: u64 = 1;
    pub const TIMER: u64 = 2;
    /// В журнале системы появились новые строки (для службы экрана).
    pub const LOG: u64 = 4;
    /// В ИИ-шине появились события (для службы ИИ).
    pub const AI: u64 = 8;
}

/// Как программы разговаривают со службой экрана. Всё идёт словами в её
/// канал: вид сообщения — признак в старших битах. Служба отвечает и
/// сообщает о событиях в канал программы, не дожидаясь её.
pub mod screen {
    use crate::draw::Surface;
    use crate::*;

    /// Метка права драйвера клавиатуры и мыши: нажатия и движения служба
    /// экрана принимает только от него.
    pub const BADGE_INPUT: u64 = 1;
    /// Метка права обычных программ: по нему можно только попросить окно.
    pub const BADGE_CLIENT: u64 = 2;
    /// Метка права системных программ (терминал): их окна нельзя закрыть.
    pub const BADGE_SYSTEM: u64 = 4;
    /// Метка права драйвера часов: от него приходит текущее время.
    pub const BADGE_CLOCK: u64 = 3;
    /// С этого числа начинаются метки окон. Вместе с номером окна программа
    /// получает право с такой меткой и дальше говорит о своём окне по нему:
    /// выдать себя за хозяина чужого окна она не может.
    pub const BADGE_WINDOWS: u64 = 256;
    /// Метка права на настройки. По нему можно попросить окно, которому
    /// разрешено менять настройки системы, и задать настройки напрямую
    /// (так оболочка возвращает сохранённые при запуске).
    pub const BADGE_SETTINGS: u64 = 5;

    /// От драйвера. Движение мыши: смещение по горизонтали в битах 0–15, по
    /// вертикали в битах 16–31 (оба со знаком, вниз — плюс), кнопки в 32–34.
    /// Слова без признаков от драйвера — набранные символы.
    pub const POINTER: u64 = 1 << 40;
    /// Клавиши без своего знака приходят служебными кодами.
    pub mod key {
        pub const UP: char = '\u{11}';
        pub const DOWN: char = '\u{12}';
        pub const PAGE_UP: char = '\u{13}';
        pub const PAGE_DOWN: char = '\u{14}';
    }
    /// Драйвер клавиатуры сообщает, что раскладка сменилась: 0 — латинская,
    /// 1 — русская. Набранный символ приходит своим кодом в Юникоде.
    pub const LAYOUT: u64 = 1 << 39;
    pub const SYMBOL: u64 = (1 << 21) - 1;
    /// Программа перерисовала своё окно. Отправляется по праву окна. Если
    /// изменилась только полоса строк, её начало в битах 0–15 и высота в
    /// битах 16–31; нулевая высота означает всё окно.
    pub const DAMAGE: u64 = 1 << 41;
    /// Программа просит окно. С сообщением приходит право писать в канал
    /// программы: туда придёт право окна и затем события окна.
    pub const OPEN: u64 = 1 << 42;
    /// Программа отдаёт память окна: с сообщением приходит право на неё.
    /// Отправляется по праву окна. Ширина в битах 0–15, высота в 16–31.
    /// Сразу за точками в памяти лежит заголовок окна.
    pub const SURFACE: u64 = 1 << 43;
    pub const TITLE_LENGTH: usize = 32;
    /// От драйвера часов: текущее время, секунды с начала 2000 года в
    /// младших 32 битах.
    pub const TIME: u64 = 1 << 44;
    /// Программа меняет настройку системы. Отправляется по праву окна,
    /// открытого по праву на настройки, или по самому этому праву. Какая
    /// настройка — в битах 16–23 (см. `setting`), значение в битах 0–15.
    pub const SETTING: u64 = 1 << 45;
    /// Программа сама закрывает своё окно. Отправляется по праву окна.
    pub const CLOSE: u64 = 1 << 46;

    /// Настройки, которые хранит служба экрана.
    pub mod setting {
        /// Часовой пояс: сдвиг от UTC в четвертях часа, считая от `ZONE_MIN`.
        pub const ZONE: u64 = 1;
        /// Время показывается в 12-часовом виде (1) или в 24-часовом (0).
        pub const HALF_DAY: u64 = 2;
        /// Что разрешено Domovoy AI: набор битов `AI_*`. Всё, что не
        /// разрешено, служба ИИ не делает, а запросы в сеть не уходят.
        pub const AI: u64 = 3;
        /// Задавать вопросы модели по сети. Без этого — режим «только локально».
        pub const AI_NETWORK: u64 = 1;
        /// Давать ядру подсказки о приоритете программ.
        pub const AI_HINTS: u64 = 2;
        pub const AI_ALL: u64 = AI_NETWORK | AI_HINTS;
        /// Границы часового пояса в четвертях часа: от UTC-12 до UTC+14.
        pub const ZONE_MIN: i32 = -48;
        pub const ZONE_MAX: i32 = 56;
    }

    /// Что служба экрана пишет оболочке вместе с набранными символами:
    /// просьба запустить программу из меню «Пуск». Номер программы в
    /// списке `PROGRAMS` — в младших битах.
    pub const LAUNCH: u64 = 1 << 32;
    /// Ещё одна просьба оболочке: сохранить настройки на диск. Часовой пояс
    /// (как в `setting::ZONE`) в битах 0–7, 12-часовой вид — бит 8,
    /// разрешения Domovoy AI — биты 9–10.
    pub const SAVE: u64 = 1 << 33;
    /// Программы с диска, которые можно запустить из меню «Пуск».
    pub const PROGRAMS: [&str; 3] = ["about", "settings", "assistant"];

    /// Что служба экрана пишет в канал программы.
    pub mod event {
        /// Окно заведено; с сообщением приходит право окна. Ширина экрана
        /// в битах 0–15, высота в битах 16–31. Настройки времени: часовой
        /// пояс (как в `setting::ZONE`) в битах 32–38, 12-часовой вид — бит 39.
        pub const OPENED: u64 = 1 << 40;
        /// Окно завести нельзя: их слишком много.
        pub const REFUSED: u64 = 1 << 41;
        /// В активном окне нажата клавиша; символ в младших битах.
        pub const KEY: u64 = 1 << 42;
        /// Пользователь закрыл окно. Оно уже убрано с экрана.
        pub const CLOSED: u64 = 1 << 43;
        /// Щелчок мышью внутри окна: место в битах 0–15 и 16–31.
        pub const CLICK: u64 = 1 << 44;
        /// Служба просит изменить размер окна (его разворачивают или
        /// возвращают): ширина в битах 0–15, высота в битах 16–31. Программа
        /// либо отвечает `Window::resize`, либо оставляет окно как есть.
        pub const RESIZE: u64 = 1 << 45;
    }

    /// Окно программы на экране.
    pub struct Window {
        /// Содержимое окна: программа рисует здесь.
        pub surface: Surface,
        /// Канал, в который приходят события окна (и можно завести таймер).
        pub events: u64,
        /// Право окна: по нему программа говорит со службой экрана о нём.
        link: u64,
        /// Право на память окна и заголовок: нужны, чтобы сменить размер.
        memory: u64,
        title: [u8; TITLE_LENGTH],
    }

    /// Завести память окна нужного размера с заголовком в конце и отдать её
    /// службе экрана. Возвращает право на память и её адрес.
    fn surface(link: u64, title: &[u8; TITLE_LENGTH], width: usize, height: usize) -> Option<(u64, *mut u8)> {
        let bytes = width * height * 4;
        let memory = memory_create(((bytes + TITLE_LENGTH + 4095) / 4096) as u64)?;
        let pixels = memory_map(memory)?;
        unsafe { core::ptr::copy_nonoverlapping(title.as_ptr(), pixels.add(bytes), TITLE_LENGTH) };
        send_right(link, SURFACE | (height as u64) << 16 | width as u64, memory).then_some((memory, pixels))
    }

    /// Окно, которое служба экрана согласилась завести, но у которого ещё
    /// нет размера и содержимого.
    pub struct Request {
        pub events: u64,
        link: u64,
        /// Размер экрана: по нему программа может выбрать размер окна.
        pub screen_width: usize,
        pub screen_height: usize,
        /// Настройки времени на момент открытия окна: часовой пояс в
        /// четвертях часа от UTC и 12-часовой вид.
        pub zone: i32,
        pub half_day: bool,
        /// Что разрешено Domovoy AI (биты `setting::AI_*`).
        pub ai: u64,
    }

    impl Request {
        /// Попросить у службы экрана окно.
        pub fn new(screen: u64) -> Option<Request> {
            let events = endpoint_create()?;
            let reply_to = derive(events, rights::SEND)?;
            let asked = send_right(screen, OPEN, reply_to);
            drop_right(reply_to);
            let reply = if asked { receive_message(events)? } else { return None };
            let link = reply.right.filter(|_| reply.word & event::OPENED != 0)?;
            let (screen_width, screen_height) = ((reply.word & 0xFFFF) as usize, (reply.word >> 16 & 0xFFFF) as usize);
            let zone = (reply.word >> 32 & 0x7F) as i32 + setting::ZONE_MIN;
            Some(Request { events, link, screen_width, screen_height, zone, half_day: reply.word >> 39 & 1 != 0, ai: reply.word >> 48 & setting::AI_ALL })
        }

        /// Задать заголовок и размер окна и показать его.
        pub fn create(self, title: &str, width: usize, height: usize) -> Option<Window> {
            let mut name = [0; TITLE_LENGTH];
            let length = title.len().min(TITLE_LENGTH - 1);
            name[..length].copy_from_slice(&title.as_bytes()[..length]);
            let (memory, pixels) = surface(self.link, &name, width, height)?;
            let surface = Surface::new(pixels as *mut u32, width, height);
            Some(Window { surface, events: self.events, link: self.link, memory, title: name })
        }
    }

    impl Window {
        /// Попросить у службы экрана окно с таким заголовком и размером.
        pub fn open(screen: u64, title: &str, width: usize, height: usize) -> Option<Window> {
            Request::new(screen)?.create(title, width, height)
        }

        /// Сообщить, что содержимое окна изменилось и его пора показать.
        pub fn show(&self) -> bool {
            send(self.link, DAMAGE)
        }

        /// Сменить настройку системы (см. `setting`).
        pub fn set(&self, key: u64, value: u64) -> bool {
            send(self.link, SETTING | key << 16 | value & 0xFFFF)
        }

        /// Закрыть окно. Память окна возвращается системе.
        pub fn close(self) {
            send(self.link, CLOSE);
            memory_unmap(self.memory);
            drop_right(self.memory);
        }

        /// Сменить размер окна: заводится новая память, старая возвращается
        /// системе. Содержимое нужно нарисовать заново.
        pub fn resize(&mut self, width: usize, height: usize) -> bool {
            let Some((memory, pixels)) = surface(self.link, &self.title, width, height) else { return false };
            memory_unmap(self.memory);
            drop_right(self.memory);
            self.memory = memory;
            self.surface = Surface::new(pixels as *mut u32, width, height);
            true
        }

        /// То же, если изменилась только полоса строк окна.
        pub fn show_rows(&self, top: i32, height: i32) -> bool {
            send(self.link, DAMAGE | (height.clamp(0, 0xFFFF) as u64) << 16 | top.clamp(0, 0xFFFF) as u64)
        }
    }
}

/// Экран, отданный службе экрана.
pub struct ScreenMemory {
    pub pixels: *mut u32,
    pub width: usize,
    pub height: usize,
    /// Число точек в одной строке памяти (может быть больше ширины).
    pub stride: usize,
    /// Порядок цветов в точке: синий, зелёный, красный (иначе наоборот).
    pub bgr: bool,
}

/// Забрать экран у ядра. С этого момента на нём рисует только эта программа.
pub fn screen_take(screen: u64) -> Option<ScreenMemory> {
    let mut info = [0u64; 4];
    let pixels = value(syscall(SYS_SCREEN_TAKE, screen, info.as_mut_ptr() as u64, 0, 0))? as *mut u32;
    Some(ScreenMemory {
        pixels,
        width: info[0] as usize,
        height: info[1] as usize,
        stride: info[2] as usize,
        bgr: info[3] != 0,
    })
}

/// Получать в канал уведомления о новых строках журнала системы.
pub fn log_bind(log: u64, endpoint: u64) -> bool {
    syscall(SYS_LOG_BIND, log, endpoint, 0, 0).0 == 0
}

/// Забрать накопившийся журнал системы. Возвращает число прочитанных байт.
pub fn log_read(log: u64, buffer: &mut [u8]) -> usize {
    value(syscall(SYS_LOG_READ, log, buffer.as_mut_ptr() as u64, buffer.len() as u64, 0)).unwrap_or(0) as usize
}

/// Направить прерывания устройства в канал: они будут приходить туда уведомлениями.
pub fn interrupt_bind(interrupt: u64, endpoint: u64) -> bool {
    syscall(SYS_INTERRUPT_BIND, interrupt, endpoint, 0, 0).0 == 0
}

/// Сообщить, что устройство обслужено и его прерывания можно принимать снова.
pub fn interrupt_done(interrupt: u64) -> bool {
    syscall(SYS_INTERRUPT_DONE, interrupt, 0, 0, 0).0 == 0
}

/// Завести таймер канала: через `ticks` тиков (по 10 мс) в него придёт уведомление.
pub fn timer(endpoint: u64, ticks: u64) -> bool {
    syscall(SYS_TIMER, endpoint, ticks, 0, 0).0 == 0
}

/// Время с загрузки системы в тиках по 10 мс.
pub fn time() -> u64 {
    syscall(SYS_TIME, 0, 0, 0, 0).1
}

/// Как клиент разговаривает с сетевой службой: запросы уходят в один
/// канал, ответы приходят из другого.
pub mod net {
    /// Проверить связь с узлом; адрес IPv4 в младших 32 битах. Ответ —
    /// время отклика в тиках или `FAILED`.
    pub const PING: u64 = 1;
    /// Отправить датаграмму UDP и дождаться ответной. Данные лежат в общей
    /// памяти клиента и службы; их длина в битах 48–55, порт в битах 32–47,
    /// адрес в младших 32 битах. Ответ — длина пришедших данных (они в той
    /// же памяти) или `FAILED`.
    pub const UDP: u64 = 2;
    /// Открыть соединение TCP: порт в битах 32–47, адрес в младших 32
    /// битах. У клиента одно соединение. Ответ — 0 или `FAILED`.
    pub const CONNECT: u64 = 3;
    /// Отправить по соединению данные из общей памяти; длина в младших
    /// битах. Ответ приходит, когда узел всё подтвердил.
    pub const SEND: u64 = 4;
    /// Принять данные: не больше, чем указано в младших битах. Ответ —
    /// их длина (данные в общей памяти), 0, если узел закрыл соединение,
    /// или `FAILED`, если оно оборвалось либо узел долго молчит.
    pub const RECEIVE: u64 = 5;
    /// Закрыть соединение.
    pub const CLOSE: u64 = 6;
    /// Размер общей памяти клиента и службы в байтах.
    pub const BUFFER_BYTES: usize = 4096;
    pub const FAILED: u64 = 0xFFFF_FFFF;

    /// Клиент сетевой службы: право просить её, канал с её ответами и
    /// общая с ней память для данных.
    pub struct Client {
        requests: u64,
        replies: u64,
        shared: &'static mut [u8],
    }

    impl Client {
        pub fn new(requests: u64, replies: u64, memory: u64) -> Option<Client> {
            let shared = crate::memory_map(memory)?;
            Some(Client { requests, replies, shared: unsafe { core::slice::from_raw_parts_mut(shared, BUFFER_BYTES) } })
        }

        fn ask(&mut self, word: u64) -> Option<u64> {
            if !crate::send(self.requests, word) {
                return None;
            }
            crate::receive(self.replies).filter(|&reply| reply != FAILED)
        }

        /// Проверить связь с узлом. Возвращает время отклика в тиках.
        pub fn ping(&mut self, address: u64) -> Option<u64> {
            self.ask(PING << 56 | address)
        }

        /// Отправить датаграмму UDP и дождаться ответной.
        pub fn datagram(&mut self, address: u64, port: u16, data: &[u8]) -> Option<&[u8]> {
            let length = data.len().min(255);
            self.shared[..length].copy_from_slice(&data[..length]);
            let received = self.ask(UDP << 56 | (length as u64) << 48 | (port as u64) << 32 | address)?;
            Some(&self.shared[..(received as usize).min(BUFFER_BYTES)])
        }

        /// Открыть соединение TCP с узлом.
        pub fn connect(&mut self, address: u64, port: u16) -> bool {
            self.ask(CONNECT << 56 | (port as u64) << 32 | address).is_some()
        }

        /// Отправить данные по соединению и дождаться, пока узел их получит.
        pub fn send(&mut self, data: &[u8]) -> bool {
            data.chunks(BUFFER_BYTES).all(|chunk| {
                self.shared[..chunk.len()].copy_from_slice(chunk);
                self.ask(SEND << 56 | chunk.len() as u64).is_some()
            })
        }

        /// Принять данные, не больше `limit` байт. Пустой ответ значит, что
        /// узел закрыл соединение; `None` — что оно оборвалось.
        pub fn receive(&mut self, limit: usize) -> Option<&[u8]> {
            let received = self.ask(RECEIVE << 56 | limit.min(BUFFER_BYTES) as u64)?;
            Some(&self.shared[..(received as usize).min(BUFFER_BYTES)])
        }

        pub fn close(&mut self) {
            self.ask(CLOSE << 56);
        }
    }

    /// Имена узлов: как спросить у сервера имён адрес и разобрать ответ.
    /// Сам вопрос уходит датаграммой UDP на порт 53.
    pub mod dns {
        /// Сервер имён по умолчанию (его даёт виртуальная сеть QEMU) и порт.
        pub const SERVER: u64 = 10 << 24 | 2 << 8 | 3;
        pub const PORT: u16 = 53;

        /// Собрать вопрос «какой адрес IPv4 у этого имени». Возвращает длину.
        pub fn question(name: &str, id: u16, out: &mut [u8]) -> Option<usize> {
            if name.is_empty() || name.len() + 18 > out.len() {
                return None;
            }
            out[..12].copy_from_slice(&[(id >> 8) as u8, id as u8, 1, 0, 0, 1, 0, 0, 0, 0, 0, 0]);
            let mut at = 12;
            for label in name.split('.') {
                if label.is_empty() || label.len() > 63 {
                    return None;
                }
                out[at] = label.len() as u8;
                out[at + 1..at + 1 + label.len()].copy_from_slice(label.as_bytes());
                at += 1 + label.len();
            }
            // Конец имени, затем вид записи (адрес IPv4) и класс (интернет).
            out[at..at + 5].copy_from_slice(&[0, 0, 1, 0, 1]);
            Some(at + 5)
        }

        /// Пропустить имя в ответе: метки до нуля или ссылка на прежнее имя.
        fn skip_name(reply: &[u8], mut at: usize) -> Option<usize> {
            loop {
                let length = *reply.get(at)? as usize;
                if length >= 0xC0 {
                    return Some(at + 2);
                }
                at += 1 + length;
                if length == 0 {
                    return Some(at);
                }
            }
        }

        /// Достать из ответа первый адрес IPv4.
        pub fn answer(reply: &[u8], id: u16) -> Option<[u8; 4]> {
            let number = |at: usize| Some(u16::from_be_bytes([*reply.get(at)?, *reply.get(at + 1)?]));
            // Это ответ на наш вопрос, и сервер не сообщил об ошибке.
            if number(0)? != id || reply[2] & 0x80 == 0 || reply[3] & 0x0F != 0 {
                return None;
            }
            let mut at = 12;
            for _ in 0..number(4)? {
                at = skip_name(reply, at)? + 4;
            }
            for _ in 0..number(6)? {
                at = skip_name(reply, at)?;
                let (kind, length) = (number(at)?, number(at + 8)? as usize);
                at += 10;
                if kind == 1 && length == 4 {
                    return reply.get(at..at + 4)?.try_into().ok();
                }
                at += length;
            }
            None
        }
    }
}

/// Как клиент разговаривает с файловой службой. Запрос — одно число:
/// действие в старшем байте и аргумент; имя файла лежит в начале общей
/// памяти, данные — с байта `DATA`.
pub mod files {
    /// Размер общей памяти клиента и службы, в страницах и байтах.
    pub const BUFFER_PAGES: u64 = 256;
    pub const BUFFER_BYTES: usize = BUFFER_PAGES as usize * 4096;
    pub const DATA: usize = 64;
    pub const ARGUMENT: u64 = (1 << 56) - 1;
    /// Прочитать файл. Ответ — его длина.
    pub const READ: u64 = 1;
    /// Записать файл; аргумент — длина данных. Ответ — 0.
    pub const WRITE: u64 = 2;
    /// Запись каталога с номером из аргумента. Ответ — размер файла (имя
    /// кладётся в общую память) или `EMPTY`, если запись свободна.
    pub const ENTRY: u64 = 3;
    pub const EMPTY: u64 = (1 << 62) + 1;
    pub const FAILED: u64 = 1 << 62;
    /// Клиенты службы различаются меткой права, по которому пришёл запрос:
    /// оболочка и служба ИИ (она хранит на диске свой журнал). У каждого
    /// своя общая память и свой канал для ответов.
    pub const BADGE_SHELL: u64 = 1;
    pub const BADGE_AI: u64 = 2;
    /// Общая память службы ИИ с файловой службой: журнал невелик.
    pub const JOURNAL_PAGES: u64 = 2;
    pub const JOURNAL_BYTES: usize = JOURNAL_PAGES as usize * 4096;
}

/// Строка фиксированного размера для форматирования без кучи.
pub struct Line {
    bytes: [u8; 120],
    length: usize,
}

impl Line {
    pub const fn new() -> Self {
        Line { bytes: [0; 120], length: 0 }
    }

    pub fn as_str(&self) -> &str {
        core::str::from_utf8(&self.bytes[..self.length]).unwrap_or("?")
    }
}

impl Write for Line {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        let room = self.bytes.len() - self.length;
        let count = s.len().min(room);
        self.bytes[self.length..self.length + count].copy_from_slice(&s.as_bytes()[..count]);
        self.length += count;
        Ok(())
    }
}

/// Записать в журнал отформатированную строку.
#[macro_export]
macro_rules! say {
    ($($argument:tt)*) => {{
        let mut line = $crate::Line::new();
        let _ = core::fmt::Write::write_fmt(&mut line, format_args!($($argument)*));
        $crate::log(line.as_str());
    }};
}

extern "Rust" {
    /// Определяется в каждой программе; возвращает код завершения.
    fn main() -> u64;
}

/// Точка входа: сюда ядро передаёт управление после загрузки программы.
#[no_mangle]
pub unsafe extern "C" fn _start() -> ! {
    exit(main())
}

#[panic_handler]
fn panic(_info: &core::panic::PanicInfo) -> ! {
    log("panicked");
    exit(101)
}

/// Память по запросу. Нужна немногим программам, поэтому область под неё
/// берётся у ядра только при первом обращении; остальные не тратят ничего.
mod heap {
    use core::alloc::{GlobalAlloc, Layout};
    use core::cell::UnsafeCell;
    use linked_list_allocator::Heap;

    /// Сколько памяти программа может занять по запросу: 2 МиБ.
    const PAGES: u64 = 512;

    struct Store(UnsafeCell<Option<Heap>>);

    // У программы один поток исполнения, поэтому делить нечего.
    unsafe impl Sync for Store {}

    unsafe impl GlobalAlloc for Store {
        unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
            let heap = &mut *self.0.get();
            if heap.is_none() {
                let Some(start) = crate::memory_create(PAGES).and_then(crate::memory_map) else {
                    return core::ptr::null_mut();
                };
                *heap = Some(Heap::new(start, PAGES as usize * 4096));
            }
            match heap.as_mut().and_then(|heap| heap.allocate_first_fit(layout).ok()) {
                Some(memory) => memory.as_ptr(),
                None => core::ptr::null_mut(),
            }
        }

        unsafe fn dealloc(&self, memory: *mut u8, layout: Layout) {
            if let (Some(heap), Some(memory)) = ((*self.0.get()).as_mut(), core::ptr::NonNull::new(memory)) {
                heap.deallocate(memory, layout);
            }
        }
    }

    #[global_allocator]
    static STORE: Store = Store(UnsafeCell::new(None));
}
