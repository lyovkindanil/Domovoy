//! files — файловая служба с шифрованием.
//!
//! Всё, что служба пишет на диск, кроме заголовка тома, зашифровано
//! AES-256-XTS: драйвер диска и сам диск видят только шифртекст. Ключ
//! выводится из пароля (PBKDF2-HMAC-SHA256) и нигде не хранится.
//! Криптография взята из проверенных открытых библиотек RustCrypto.
//!
//! Это первая версия: один каталог, до 64 файлов, файл записывается целиком,
//! место перезаписанных файлов не возвращается. Пароль пока задан в коде —
//! до появления экрана входа; обслуживать другие программы служба начнёт
//! следующим шагом, пока она проверяет себя при запуске.
#![no_std]
#![no_main]

use aes::cipher::KeyInit;
use aes::Aes256;
use domovoy_user::*;
use sha2::{Digest, Sha256};
use xts_mode::{get_tweak_default, Xts128};

const REQUESTS: u64 = 0;
const REPLIES: u64 = 1;
const BUFFER: u64 = 2;

const SECTOR: usize = 512;
const WRITE: u64 = 1 << 63;

/// Временный пароль тома, пока нет экрана входа.
const DEVELOPMENT_PASSWORD: &[u8] = b"domovoy development volume";
/// Число проходов при выводе ключа. Значение для разработки: в виртуальной
/// машине без аппаратного ускорения больше — слишком долго.
const KEY_ROUNDS: u32 = 10_000;

const VOLUME_MAGIC: &[u8; 8] = b"DOMOVOL1";
const SUPERBLOCK_MAGIC: &[u8; 8] = b"DOMOFS01";
const SUPERBLOCK: u64 = 1;
const TABLE_START: u64 = 2;
const TABLE_SECTORS: u64 = 8;
const DATA_START: u64 = TABLE_START + TABLE_SECTORS;
const ENTRY: usize = 64;
const NAME: usize = 48;

struct Volume {
    shared: &'static mut [u8; SECTOR],
    cipher: Xts128<Aes256>,
    next_free: u64,
}

/// Прочитать или записать сектор диска как есть, без шифрования.
fn raw(shared: &mut [u8; SECTOR], sector: u64, data: &mut [u8; SECTOR], write: bool) -> bool {
    if write {
        shared.copy_from_slice(data);
    }
    if !send(REQUESTS, sector | if write { WRITE } else { 0 }) || receive(REPLIES) != Some(0) {
        return false;
    }
    if !write {
        data.copy_from_slice(shared);
    }
    true
}

/// Случайные байты от процессора (инструкция RDRAND), если она есть.
fn random(bytes: &mut [u8]) -> bool {
    let supported = core::arch::x86_64::__cpuid(1).ecx & 1 << 30 != 0;
    if !supported {
        return false;
    }
    for chunk in bytes.chunks_mut(8) {
        let value: u64;
        let ok: u8;
        unsafe { core::arch::asm!("rdrand {v}", "setc {ok}", v = out(reg) value, ok = out(reg_byte) ok) };
        if ok == 0 {
            return false;
        }
        chunk.copy_from_slice(&value.to_le_bytes()[..chunk.len()]);
    }
    true
}

impl Volume {
    fn read(&mut self, sector: u64, data: &mut [u8; SECTOR]) -> bool {
        if !raw(self.shared, sector, data, false) {
            return false;
        }
        self.cipher.decrypt_sector(data, get_tweak_default(sector as u128));
        true
    }

    fn write(&mut self, sector: u64, data: &[u8; SECTOR]) -> bool {
        let mut sealed = *data;
        self.cipher.encrypt_sector(&mut sealed, get_tweak_default(sector as u128));
        raw(self.shared, sector, &mut sealed, true)
    }

    fn save_superblock(&mut self) -> bool {
        let mut block = [0u8; SECTOR];
        block[..8].copy_from_slice(SUPERBLOCK_MAGIC);
        block[8..16].copy_from_slice(&self.next_free.to_le_bytes());
        self.write(SUPERBLOCK, &block)
    }

    /// Найти запись о файле: (сектор таблицы, место в нём, первый сектор данных, длина).
    /// Для нового файла возвращается свободная запись с нулевой длиной.
    fn find(&mut self, name: &str, table: &mut [u8; SECTOR]) -> Option<(u64, usize, u64, usize)> {
        let mut free = None;
        for sector in TABLE_START..TABLE_START + TABLE_SECTORS {
            if !self.read(sector, table) {
                return None;
            }
            for slot in (0..SECTOR).step_by(ENTRY) {
                let entry = &table[slot..slot + ENTRY];
                let used = entry[0] != 0;
                let length = entry.iter().take(NAME).position(|&byte| byte == 0).unwrap_or(NAME);
                if used && &entry[..length] == name.as_bytes() {
                    let start = u64::from_le_bytes(entry[48..56].try_into().ok()?);
                    let size = u64::from_le_bytes(entry[56..64].try_into().ok()?) as usize;
                    return Some((sector, slot, start, size));
                }
                if !used && free.is_none() {
                    free = Some((sector, slot));
                }
            }
        }
        let (sector, slot) = free?;
        self.read(sector, table).then_some((sector, slot, 0, 0))
    }

    /// Записать файл целиком, заменив прежнее содержимое.
    fn write_file(&mut self, name: &str, content: &[u8]) -> bool {
        if name.is_empty() || name.len() > NAME {
            return false;
        }
        let mut table = [0u8; SECTOR];
        let Some((table_sector, slot, _, _)) = self.find(name, &mut table) else { return false };
        let start = self.next_free;
        for (index, chunk) in content.chunks(SECTOR).enumerate() {
            let mut block = [0u8; SECTOR];
            block[..chunk.len()].copy_from_slice(chunk);
            if !self.write(start + index as u64, &block) {
                return false;
            }
        }
        self.next_free += content.len().div_ceil(SECTOR) as u64;
        let entry = &mut table[slot..slot + ENTRY];
        entry.fill(0);
        entry[..name.len()].copy_from_slice(name.as_bytes());
        entry[48..56].copy_from_slice(&start.to_le_bytes());
        entry[56..64].copy_from_slice(&(content.len() as u64).to_le_bytes());
        // Сначала запись о файле, потом счётчик занятого места.
        self.write(table_sector, &table) && self.save_superblock()
    }

    /// Прочитать файл в буфер. Возвращает его длину; `None`, если файла нет.
    fn read_file(&mut self, name: &str, content: &mut [u8]) -> Option<usize> {
        let mut table = [0u8; SECTOR];
        let (_, _, start, size) = self.find(name, &mut table)?;
        if start == 0 || size > content.len() {
            return None;
        }
        for (index, chunk) in content[..size].chunks_mut(SECTOR).enumerate() {
            let mut block = [0u8; SECTOR];
            if !self.read(start + index as u64, &mut block) {
                return None;
            }
            chunk.copy_from_slice(&block[..chunk.len()]);
        }
        Some(size)
    }
}

/// Вывести ключ тома из пароля и «соли» и проверочное значение для него.
fn derive_key(salt: &[u8]) -> ([u8; 64], [u8; 32]) {
    let mut key = [0u8; 64];
    pbkdf2::pbkdf2_hmac::<Sha256>(DEVELOPMENT_PASSWORD, salt, KEY_ROUNDS, &mut key);
    let check = Sha256::new().chain_update(b"domovoy volume check").chain_update(key).finalize();
    (key, check.into())
}

/// Открыть том или создать новый, если диск пуст.
fn open(shared: &'static mut [u8; SECTOR]) -> Option<Volume> {
    let mut header = [0u8; SECTOR];
    if !raw(shared, 0, &mut header, false) {
        return None;
    }
    let fresh = &header[..8] != VOLUME_MAGIC;
    if fresh {
        // Заголовок тома не секретен: «соль» и число проходов нужны, чтобы
        // вывести ключ из пароля, а проверочное значение — чтобы заметить
        // неверный пароль.
        header.fill(0);
        header[..8].copy_from_slice(VOLUME_MAGIC);
        header[8..12].copy_from_slice(&KEY_ROUNDS.to_le_bytes());
        if !random(&mut header[16..32]) {
            say!("no hardware random numbers, cannot create a volume");
            return None;
        }
    }
    let (key, check) = derive_key(&header[16..32]);
    let cipher = Xts128::new(Aes256::new_from_slice(&key[..32]).ok()?, Aes256::new_from_slice(&key[32..]).ok()?);
    let mut volume = Volume { shared, cipher, next_free: DATA_START };

    if fresh {
        header[32..64].copy_from_slice(&check);
        let empty = [0u8; SECTOR];
        let prepared = (TABLE_START..DATA_START).all(|sector| volume.write(sector, &empty))
            && volume.save_superblock()
            && raw(volume.shared, 0, &mut header, true);
        if !prepared {
            return None;
        }
        say!("empty disk: new volume created, encrypted with AES-256-XTS");
    } else {
        if header[32..64] != check {
            say!("wrong password for this volume");
            return None;
        }
        let mut block = [0u8; SECTOR];
        if !volume.read(SUPERBLOCK, &mut block) || &block[..8] != SUPERBLOCK_MAGIC {
            return None;
        }
        volume.next_free = u64::from_le_bytes(block[8..16].try_into().ok()?);
        say!("volume unlocked with the password");
    }
    Some(volume)
}

#[no_mangle]
pub fn main() -> u64 {
    let Some(shared) = memory_map(BUFFER) else { return 1 };
    let Some(mut volume) = open(unsafe { &mut *(shared as *mut [u8; SECTOR]) }) else { return 1 };

    // Проверка. Счётчик загрузок хранится в файле и переживает перезапуск.
    let mut counter = [0u8; 8];
    let boots = match volume.read_file("boots", &mut counter) {
        Some(8) => u64::from_le_bytes(counter) + 1,
        _ => 1,
    };
    if !volume.write_file("boots", &boots.to_le_bytes()) {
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
    if !volume.write_file("note.txt", &note) || volume.read_file("note.txt", &mut copy) != Some(900) || copy != note {
        return 1;
    }
    say!("file note.txt: 900 bytes written and read back through encryption");
    0
}
