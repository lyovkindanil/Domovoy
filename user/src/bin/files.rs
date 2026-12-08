//! files — файловая служба с шифрованием.
//!
//! Хранит файлы на шифрованном томе (см. библиотеку `domovoy-volume`):
//! драйвер диска и сам диск видят только шифртекст. Клиентов двое —
//! оболочка и служба ИИ (она хранит здесь свой журнал). Запросы приходят в
//! один канал, клиента выдаёт метка его права; имя файла и данные лежат в
//! общей с клиентом памяти, ответ уходит в его собственный канал.
//!
//! Пароль тома пока задан в коде — до появления экрана входа.
#![no_std]
#![no_main]

use domovoy_user::*;
use domovoy_volume::{Blocks, Error, Volume, DEVELOPMENT_PASSWORD, NAME, SECTOR};

const DISK: u64 = 0;
const DISK_BUFFER: u64 = 1;
/// Канал запросов и по два права на клиента: общая память и канал ответов.
const INBOX: u64 = 2;
const CLIENT_RIGHTS: u64 = 3;

/// Диск, до которого служба добирается через его драйвер.
struct Disk {
    shared: &'static mut [u8; SECTOR],
}

impl Disk {
    fn transfer(&mut self, sector: u64, write: bool) -> bool {
        const WRITE: u64 = 1 << 63;
        send(DISK, sector | if write { WRITE } else { 0 }) && receive(DISK) == Some(0)
    }
}

impl Blocks for Disk {
    fn read(&mut self, sector: u64, data: &mut [u8; SECTOR]) -> bool {
        let done = self.transfer(sector, false);
        data.copy_from_slice(self.shared);
        done
    }

    fn write(&mut self, sector: u64, data: &[u8; SECTOR]) -> bool {
        self.shared.copy_from_slice(data);
        self.transfer(sector, true)
    }
}

/// Случайные байты от процессора (инструкция RDRAND), если она есть.
fn random() -> Option<[u8; 16]> {
    if core::arch::x86_64::__cpuid(1).ecx & 1 << 30 == 0 {
        return None;
    }
    let mut bytes = [0u8; 16];
    for chunk in bytes.chunks_mut(8) {
        let value: u64;
        let ok: u8;
        unsafe { core::arch::asm!("rdrand {v}", "setc {ok}", v = out(reg) value, ok = out(reg_byte) ok) };
        if ok == 0 {
            return None;
        }
        chunk.copy_from_slice(&value.to_le_bytes());
    }
    Some(bytes)
}

/// Имя файла из начала общей памяти: до первого нулевого байта.
fn name_in(shared: &[u8]) -> &[u8] {
    let length = shared[..NAME].iter().position(|&byte| byte == 0).unwrap_or(NAME);
    &shared[..length]
}

#[no_mangle]
pub fn main() -> u64 {
    let Some(disk_buffer) = memory_map(DISK_BUFFER) else { return 1 };
    let disk = Disk { shared: unsafe { &mut *(disk_buffer as *mut [u8; SECTOR]) } };
    let mut volume = match Volume::open(disk, DEVELOPMENT_PASSWORD, random) {
        Ok((volume, true)) => {
            say!("empty disk: new volume created, encrypted with AES-256-XTS");
            volume
        }
        Ok((volume, false)) => {
            say!("volume unlocked with the password");
            volume
        }
        Err(error) => {
            say!("cannot open the volume: {}", match error {
                Error::Device => "disk error",
                Error::NoRandomness => "no hardware random numbers",
                Error::WrongPassword => "wrong password",
                Error::Damaged => "volume is damaged",
            });
            return 1;
        }
    };

    // Проверка при запуске. Счётчик загрузок хранится в файле и переживает перезапуск.
    let mut counter = [0u8; 8];
    let boots = match volume.read_file(b"boots", &mut counter) {
        Some(8) => u64::from_le_bytes(counter) + 1,
        _ => 1,
    };
    if !volume.write_file(b"boots", &boots.to_le_bytes()) {
        return 1;
    }
    say!("file boots: this is boot {} of this volume", boots);

    // Файл длиннее одного сектора: записываем и читаем обратно.
    const NOTE: &[u8] = b"DOMOVOY SECRET NOTE: this text must never appear on the disk unencrypted. ";
    let mut note = [0u8; 900];
    for (index, byte) in note.iter_mut().enumerate() {
        *byte = NOTE[index % NOTE.len()];
    }
    let mut copy = [0u8; 900];
    let kept = volume.read_file(b"note.txt", &mut copy) == Some(900) && copy == note;
    if !kept && !(volume.write_file(b"note.txt", &note) && volume.read_file(b"note.txt", &mut copy) == Some(900) && copy == note) {
        return 1;
    }
    say!("file note.txt: 900 bytes {} through encryption", if kept { "read back" } else { "written and read back" });

    // Обслуживание клиента. В общей памяти: имя файла, с 64-го байта — данные.
    let mut clients: [Option<&'static mut [u8]>; 2] = [None, None];
    for (index, client) in clients.iter_mut().enumerate() {
        let memory = CLIENT_RIGHTS + index as u64 * 2;
        if let (Some(start), Some(pages)) = (memory_map(memory), memory_size(memory)) {
            *client = Some(unsafe { core::slice::from_raw_parts_mut(start, pages as usize * 4096) });
        }
    }
    while let Some(message) = receive_message(INBOX) {
        let request = message.word;
        if let Some(right) = message.right {
            drop_right(right);
        }
        let index = (message.badge as usize).wrapping_sub(1);
        let Some(shared) = clients.get_mut(index).and_then(|client| client.as_mut()) else { continue };
        let argument = (request & files::ARGUMENT) as usize;
        let (head, data) = shared.split_at_mut(files::DATA);
        let reply = match request >> 56 {
            files::READ => volume.read_file(name_in(head), data).map(|size| size as u64),
            files::WRITE if argument <= data.len() => volume.write_file(name_in(head), &data[..argument]).then_some(0),
            files::ENTRY => match volume.file_at(argument) {
                Some((name, size)) => {
                    head[..NAME].copy_from_slice(&name);
                    Some(size as u64)
                }
                None if argument < domovoy_volume::FILES => Some(files::EMPTY),
                None => None,
            },
            _ => None,
        };
        post(CLIENT_RIGHTS + index as u64 * 2 + 1, reply.unwrap_or(files::FAILED));
    }
    0
}
