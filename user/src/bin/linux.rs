//! linux — служба совместимости с Linux.
//!
//! Программа Linux запускается в Domovoy без изменений, гостевой задачей.
//! Её системные вызовы написаны для другого ядра, и ядро Domovoy их не
//! исполняет: оно останавливает гостя и сообщает этой службе. Служба читает,
//! что гость просит, делает это средствами Domovoy и продолжает гостя с
//! ответом — таким, какой дал бы Linux.
//!
//! Служба — обычная программа без особых прав: у неё есть только канал, в
//! который ядро пишет о её гостях. Гость не получает прав вовсе; всё, что
//! он может, — просить службу. Ошибка в службе не задевает ядро.
//!
//! Пока служба знает немногое: вывод текста, завершение, память (brk и
//! анонимный mmap), локальную память потока, имя системы, время и
//! случайные числа — этого хватает программе на стандартной библиотеке C
//! (glibc), собранной статически. Файлов у гостя ещё нет: на попытку
//! открыть файл служба отвечает, что такого файла нет. На неизвестный
//! вызов она отвечает так же, как Linux.
#![no_std]
#![no_main]

use domovoy_user::*;

/// Канал, в который ядро пишет о гостях.
const INBOX: u64 = 0;

const GUESTS: usize = 16;
/// Куча гостя (brk) и область его отображений (mmap).
const HEAP_SPAN: u64 = 1 << 30;
const MAPS_BASE: u64 = guest::MEMORY_BASE + (4 << 30);
const PAGE: u64 = 4096;
/// Сколько раз сообщаем о неизвестных вызовах одного гостя.
const UNKNOWN_SHOWN: u32 = 4;

// Ошибки Linux: вызов возвращает их со знаком минус.
const ENOENT: u64 = 2;
const EBADF: u64 = 9;
const ENOMEM: u64 = 12;
const EFAULT: u64 = 14;
const EINVAL: u64 = 22;
const ENOTTY: u64 = 25;
const ESPIPE: u64 = 29;
const ENOSYS: u64 = 38;

/// Случайное число от процессора (инструкция RDRAND), если она есть.
fn random() -> Option<u64> {
    if core::arch::x86_64::__cpuid(1).ecx & 1 << 30 == 0 {
        return None;
    }
    let value: u64;
    let ok: u8;
    unsafe { core::arch::asm!("rdrand {v}", "setc {ok}", v = out(reg) value, ok = out(reg_byte) ok) };
    (ok != 0).then_some(value)
}

fn error(code: u64) -> u64 {
    code.wrapping_neg()
}

struct Guest {
    task: u64,
    name: [u8; 16],
    /// Куча: её начало у каждого гостя своё, конец двигает brk.
    heap_start: u64,
    heap_end: u64,
    /// Где появится следующее отображение.
    maps_next: u64,
    /// Строка, которую гость сейчас выводит.
    line: [u8; 88],
    length: usize,
    unknown: u32,
}

impl Guest {
    fn name(&self) -> &str {
        let length = self.name.iter().position(|&byte| byte == 0).unwrap_or(self.name.len());
        core::str::from_utf8(&self.name[..length]).unwrap_or("?")
    }

    /// Вывести накопленную строку в журнал системы.
    fn flush(&mut self) {
        if self.length > 0 {
            let mut end = self.length;
            // Строка могла оборваться посреди знака: не показываем его обрывок.
            while end > 0 && core::str::from_utf8(&self.line[..end]).is_err() {
                end -= 1;
            }
            say!("{}: {}", self.name(), core::str::from_utf8(&self.line[..end]).unwrap_or(""));
            self.length = 0;
        }
    }

    /// Текст, который гость пишет в свой вывод, идёт в журнал построчно.
    fn print(&mut self, text: &[u8]) {
        for &byte in text {
            if byte == b'\n' {
                self.flush();
                continue;
            }
            if self.length == self.line.len() {
                self.flush();
            }
            self.line[self.length] = byte;
            self.length += 1;
        }
    }

    /// Вывести кусок памяти гостя; возвращает, сколько байтов выведено.
    fn output(&mut self, address: u64, length: u64) -> Option<u64> {
        let mut chunk = [0u8; 256];
        let length = length.min(4096);
        let mut done = 0;
        while done < length {
            let count = (length - done).min(chunk.len() as u64) as usize;
            if !guest::read(INBOX, self.task, address + done, &mut chunk[..count]) {
                return None;
            }
            self.print(&chunk[..count]);
            done += count as u64;
        }
        Some(length)
    }

    /// Записать в память гостя ответ на вызов.
    fn give(&self, address: u64, data: &[u8]) -> u64 {
        if guest::write(INBOX, self.task, address, data) {
            0
        } else {
            error(EFAULT)
        }
    }

    /// Разобрать один вызов. `None` — гость завершён, продолжать его не надо.
    fn serve(&mut self, call: &guest::Call) -> Option<u64> {
        let [first, second, third, fourth, ..] = call.arguments;
        let standard = first <= 2;
        Some(match call.number {
            // read: читать гостю пока неоткуда; ввод пуст.
            0 if first == 0 => 0,
            // write: вывод и вывод ошибок идут в журнал системы.
            1 if first == 1 || first == 2 => self.output(second, third).unwrap_or(error(EFAULT)),
            // writev: то же, но текст лежит несколькими кусками.
            20 if first == 1 || first == 2 => {
                let mut total = 0;
                for index in 0..third.min(16) {
                    let mut piece = [0u8; 16];
                    if !guest::read(INBOX, self.task, second + index * 16, &mut piece) {
                        return Some(error(EFAULT));
                    }
                    let (address, length) = piece.split_at(8);
                    let (address, length) = (u64::from_le_bytes(address.try_into().ok()?), u64::from_le_bytes(length.try_into().ok()?));
                    match self.output(address, length) {
                        Some(done) => total += done,
                        None => return Some(error(EFAULT)),
                    }
                }
                total
            }
            0 | 1 | 20 => error(EBADF),
            // close: стандартные ввод и вывод закрываются без последствий.
            3 if standard => 0,
            // fstat: ввод и вывод гостя — терминал, по которому идёт текст.
            5 if standard => {
                let mut about = [0u8; 144];
                about[16..24].copy_from_slice(&1u64.to_le_bytes()); // число имён
                about[24..28].copy_from_slice(&0o020620u32.to_le_bytes()); // символьное устройство
                about[56..64].copy_from_slice(&1024u64.to_le_bytes()); // удобный размер записи
                self.give(second, &about)
            }
            3 | 5 => error(EBADF),
            // lseek: по терминалу не перемещаются.
            8 => error(ESPIPE),
            // ioctl: настройки терминала (TCGETS); библиотека так узнаёт,
            // что вывод идёт человеку, и отдаёт его построчно.
            16 if standard && second == 0x5401 => self.give(third, &[0u8; 36]),
            16 => error(ENOTTY),
            // Файлов у гостя пока нет: open, stat, access, openat, newfstatat, readlinkat.
            2 | 4 | 6 | 21 | 257 | 262 | 267 => error(ENOENT),
            // Сигналы и советы о памяти пока принимаются без действия:
            // rt_sigaction, rt_sigprocmask, madvise, sigaltstack, set_robust_list.
            13 | 14 | 28 | 131 | 273 => 0,
            // mremap: расширить отображение на месте нельзя, библиотека справится сама.
            25 => error(ENOMEM),
            // getuid, getgid, geteuid, getegid: один обычный пользователь.
            102 | 104 | 107 | 108 => 1000,
            // arch_prctl: гость сообщает, где его локальная память потока.
            158 if first == 0x1002 => {
                if guest::thread_area(INBOX, self.task, second) {
                    0
                } else {
                    error(EINVAL)
                }
            }
            158 => error(EINVAL),
            // gettid, set_tid_address: поток у гостя один, его номер — номер задачи.
            186 | 218 => self.task,
            // time: секунды с запуска системы.
            201 => time() / 100,
            // prlimit64: пределы гостя; спрашивают обычно о размере стека.
            302 => {
                let mut limits = [0xFFu8; 16];
                limits[..8].copy_from_slice(&(96u64 << 10).to_le_bytes());
                match (third, fourth) {
                    (0, 0) => 0,
                    (0, old) => self.give(old, &limits),
                    _ => error(EINVAL),
                }
            }
            // getrandom: случайные байты от процессора.
            318 => {
                let length = second.min(256);
                let mut bytes = [0u8; 256];
                for chunk in bytes[..length as usize].chunks_mut(8) {
                    let Some(value) = random() else { return Some(error(ENOSYS)) };
                    chunk.copy_from_slice(&value.to_le_bytes()[..chunk.len()]);
                }
                match self.give(first, &bytes[..length as usize]) {
                    0 => length,
                    failed => failed,
                }
            }
            // rseq: необязательное ускорение, библиотека обходится без него.
            334 => error(ENOSYS),
            // mmap: только новая чистая память, не файл и не заданный адрес.
            9 => {
                const FIXED: u64 = 0x10;
                const ANONYMOUS: u64 = 0x20;
                let pages = second.div_ceil(PAGE);
                if fourth & ANONYMOUS == 0 || fourth & FIXED != 0 || pages == 0 {
                    return Some(error(EINVAL));
                }
                let address = self.maps_next;
                if address + pages * PAGE > guest::MEMORY_END || !guest::map(INBOX, self.task, address, pages) {
                    return Some(error(ENOMEM));
                }
                self.maps_next += pages * PAGE;
                address
            }
            // mprotect, munmap: память остаётся у гостя как есть.
            10 | 11 => 0,
            // brk: сдвинуть конец кучи; на отказ Linux отвечает прежним концом.
            12 => {
                if first > self.heap_end && first <= self.heap_start + HEAP_SPAN {
                    let mapped = self.heap_end.div_ceil(PAGE) * PAGE;
                    let pages = (first.div_ceil(PAGE) * PAGE - mapped) / PAGE;
                    if pages == 0 || guest::map(INBOX, self.task, mapped, pages) {
                        self.heap_end = first;
                    }
                } else if first >= self.heap_start && first <= self.heap_end {
                    self.heap_end = first;
                }
                self.heap_end
            }
            // getpid: номер задачи Domovoy.
            39 => self.task,
            // uname: гость спрашивает, что за система.
            63 => {
                let mut names = [0u8; 65 * 6];
                for (index, text) in ["Linux", "domovoy", "6.1.0-domovoy", "Domovoy", "x86_64", ""].iter().enumerate() {
                    names[index * 65..index * 65 + text.len()].copy_from_slice(text.as_bytes());
                }
                if guest::write(INBOX, self.task, first, &names) {
                    0
                } else {
                    error(EFAULT)
                }
            }
            // clock_gettime: время с запуска системы, секунды и наносекунды.
            228 => {
                let ticks = time();
                let mut moment = [0u8; 16];
                moment[..8].copy_from_slice(&(ticks / 100).to_le_bytes());
                moment[8..].copy_from_slice(&(ticks % 100 * 10_000_000).to_le_bytes());
                if guest::write(INBOX, self.task, second, &moment) {
                    0
                } else {
                    error(EFAULT)
                }
            }
            // exit, exit_group: гость закончил.
            60 | 231 => {
                self.flush();
                guest::end(INBOX, self.task, first & 0xFF);
                return None;
            }
            number => {
                if self.unknown < UNKNOWN_SHOWN {
                    self.unknown += 1;
                    say!("{}: Linux call {} is not supported yet", self.name(), number);
                }
                error(ENOSYS)
            }
        })
    }
}

#[no_mangle]
pub fn main() -> u64 {
    let mut guests: [Option<Guest>; GUESTS] = [const { None }; GUESTS];
    say!("ready, Linux programs run as guests without kernel rights");
    loop {
        let Some(word) = receive(INBOX) else { return 1 };
        let Some((kind, task)) = guest::message(word) else { continue };
        let slot = guests.iter().position(|guest| guest.as_ref().is_some_and(|guest| guest.task == task));
        match (kind, slot) {
            (guest::STARTED, _) => {
                // Прежний гость с этим номером, если был, давно завершён.
                let place = slot.or_else(|| guests.iter().position(|guest| guest.is_none()));
                let Some(place) = place else {
                    say!("too many Linux programs at once, task {} will wait forever", task);
                    continue;
                };
                let heap_start = guest::MEMORY_BASE;
                guests[place] =
                    Some(Guest { task, name: [0; 16], heap_start, heap_end: heap_start, maps_next: MAPS_BASE, line: [0; 88], length: 0, unknown: 0 });
            }
            (guest::CALL, Some(slot)) => {
                let Some(call) = guest::state(INBOX, task) else { continue };
                let Some(guest) = guests[slot].as_mut() else { continue };
                if guest.name[0] == 0 {
                    guest.name = call.name;
                    say!("{} is a Linux program, serving its calls", guest.name());
                }
                match guest.serve(&call) {
                    Some(answer) => {
                        guest::resume(INBOX, task, answer);
                    }
                    None => guests[slot] = None,
                }
            }
            (guest::GONE, Some(slot)) => {
                if let Some(guest) = guests[slot].as_mut() {
                    guest.flush();
                    say!("{} was stopped by the system", guest.name());
                }
                guests[slot] = None;
            }
            _ => {}
        }
    }
}
