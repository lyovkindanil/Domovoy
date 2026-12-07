//! Шифрованный том Domovoy OS.
//!
//! Эта библиотека знает, как том устроен на диске, и умеет читать и писать
//! файлы. Ею пользуются и файловая служба внутри системы, и программа на
//! машине разработчика, которая кладёт файлы в образ диска при сборке.
//!
//! Всё, кроме заголовка тома, зашифровано AES-256-XTS. Ключ выводится из
//! пароля (PBKDF2-HMAC-SHA256) и нигде не хранится. Криптография взята из
//! проверенных открытых библиотек RustCrypto.
//!
//! Это первая версия формата: один каталог, до 64 файлов, файл записывается
//! целиком, место перезаписанных файлов не возвращается.
#![no_std]

use aes::cipher::KeyInit;
use aes::Aes256;
use sha2::{Digest, Sha256};
use xts_mode::{get_tweak_default, Xts128};

pub const SECTOR: usize = 512;
/// Наибольшая длина имени файла.
pub const NAME: usize = 48;
/// Сколько файлов помещается в каталог.
pub const FILES: usize = (TABLE_SECTORS as usize) * (SECTOR / ENTRY);

/// Временный пароль тома, пока в системе нет экрана входа.
pub const DEVELOPMENT_PASSWORD: &[u8] = b"domovoy development volume";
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

/// Устройство, которое хранит секторы: диск или файл с его образом.
pub trait Blocks {
    fn read(&mut self, sector: u64, data: &mut [u8; SECTOR]) -> bool;
    fn write(&mut self, sector: u64, data: &[u8; SECTOR]) -> bool;
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Error {
    /// Устройство не выполнило чтение или запись.
    Device,
    /// Диск пуст, а случайных чисел для создания тома нет.
    NoRandomness,
    WrongPassword,
    /// Том повреждён.
    Damaged,
}

pub struct Volume<B: Blocks> {
    blocks: B,
    cipher: Xts128<Aes256>,
    next_free: u64,
}

/// Вывести ключ тома из пароля и «соли» и проверочное значение для него.
fn derive_key(password: &[u8], salt: &[u8]) -> ([u8; 64], [u8; 32]) {
    let mut key = [0u8; 64];
    pbkdf2::pbkdf2_hmac::<Sha256>(password, salt, KEY_ROUNDS, &mut key);
    let check = Sha256::new().chain_update(b"domovoy volume check").chain_update(key).finalize();
    (key, check.into())
}

impl<B: Blocks> Volume<B> {
    /// Открыть том или создать новый, если диск пуст. `salt` вызывается
    /// только при создании и должен вернуть 16 случайных байт. Второе
    /// значение результата — был ли том создан сейчас.
    pub fn open(
        mut blocks: B,
        password: &[u8],
        salt: impl FnOnce() -> Option<[u8; 16]>,
    ) -> Result<(Self, bool), Error> {
        let mut header = [0u8; SECTOR];
        if !blocks.read(0, &mut header) {
            return Err(Error::Device);
        }
        let fresh = &header[..8] != VOLUME_MAGIC;
        if fresh {
            // Заголовок тома не секретен: «соль» нужна, чтобы вывести ключ из
            // пароля, а проверочное значение — чтобы заметить неверный пароль.
            header.fill(0);
            header[..8].copy_from_slice(VOLUME_MAGIC);
            header[8..12].copy_from_slice(&KEY_ROUNDS.to_le_bytes());
            header[16..32].copy_from_slice(&salt().ok_or(Error::NoRandomness)?);
        }
        let (key, check) = derive_key(password, &header[16..32]);
        let (Ok(first), Ok(second)) = (Aes256::new_from_slice(&key[..32]), Aes256::new_from_slice(&key[32..])) else {
            return Err(Error::Damaged);
        };
        let mut volume = Volume { blocks, cipher: Xts128::new(first, second), next_free: DATA_START };

        if fresh {
            header[32..64].copy_from_slice(&check);
            let empty = [0u8; SECTOR];
            let prepared = (TABLE_START..DATA_START).all(|sector| volume.write(sector, &empty))
                && volume.save_superblock()
                && volume.blocks.write(0, &header);
            return if prepared { Ok((volume, true)) } else { Err(Error::Device) };
        }
        if header[32..64] != check {
            return Err(Error::WrongPassword);
        }
        let mut block = [0u8; SECTOR];
        if !volume.read(SUPERBLOCK, &mut block) {
            return Err(Error::Device);
        }
        if &block[..8] != SUPERBLOCK_MAGIC {
            return Err(Error::Damaged);
        }
        volume.next_free = u64::from_le_bytes(block[8..16].try_into().map_err(|_| Error::Damaged)?);
        Ok((volume, false))
    }

    fn read(&mut self, sector: u64, data: &mut [u8; SECTOR]) -> bool {
        if !self.blocks.read(sector, data) {
            return false;
        }
        self.cipher.decrypt_sector(data, get_tweak_default(sector as u128));
        true
    }

    fn write(&mut self, sector: u64, data: &[u8; SECTOR]) -> bool {
        let mut sealed = *data;
        self.cipher.encrypt_sector(&mut sealed, get_tweak_default(sector as u128));
        self.blocks.write(sector, &sealed)
    }

    fn save_superblock(&mut self) -> bool {
        let mut block = [0u8; SECTOR];
        block[..8].copy_from_slice(SUPERBLOCK_MAGIC);
        block[8..16].copy_from_slice(&self.next_free.to_le_bytes());
        self.write(SUPERBLOCK, &block)
    }

    /// Найти запись о файле: (сектор таблицы, место в нём, первый сектор данных, длина).
    /// Для нового файла возвращается свободная запись с нулевой длиной.
    fn find(&mut self, name: &[u8], table: &mut [u8; SECTOR]) -> Option<(u64, usize, u64, usize)> {
        let mut free = None;
        for sector in TABLE_START..TABLE_START + TABLE_SECTORS {
            if !self.read(sector, table) {
                return None;
            }
            for slot in (0..SECTOR).step_by(ENTRY) {
                let entry = &table[slot..slot + ENTRY];
                let used = entry[0] != 0;
                let length = entry.iter().take(NAME).position(|&byte| byte == 0).unwrap_or(NAME);
                if used && &entry[..length] == name {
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
    pub fn write_file(&mut self, name: &[u8], content: &[u8]) -> bool {
        if name.is_empty() || name.len() > NAME || name.contains(&0) {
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
        entry[..name.len()].copy_from_slice(name);
        entry[48..56].copy_from_slice(&start.to_le_bytes());
        entry[56..64].copy_from_slice(&(content.len() as u64).to_le_bytes());
        // Сначала запись о файле, потом счётчик занятого места.
        self.write(table_sector, &table) && self.save_superblock()
    }

    /// Прочитать файл в буфер. Возвращает его длину; `None`, если файла нет
    /// или он не помещается.
    pub fn read_file(&mut self, name: &[u8], content: &mut [u8]) -> Option<usize> {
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

    /// Запись каталога с номером `index`: имя (дополненное нулями) и размер
    /// файла. `None`, если запись свободна или номер за пределами каталога.
    pub fn file_at(&mut self, index: usize) -> Option<([u8; NAME], usize)> {
        if index >= FILES {
            return None;
        }
        let mut table = [0u8; SECTOR];
        if !self.read(TABLE_START + (index / (SECTOR / ENTRY)) as u64, &mut table) {
            return None;
        }
        let slot = index % (SECTOR / ENTRY) * ENTRY;
        let entry = &table[slot..slot + ENTRY];
        if entry[0] == 0 {
            return None;
        }
        let size = u64::from_le_bytes(entry[56..64].try_into().ok()?) as usize;
        Some((entry[..NAME].try_into().ok()?, size))
    }
}
