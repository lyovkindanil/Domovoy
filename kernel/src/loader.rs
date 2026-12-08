//! Загрузчик программ: разбирает файл формата ELF и раскладывает его
//! в адресном пространстве новой задачи.
//!
//! Программы собраны как позиционно-независимые, поэтому загрузчик сам
//! выбирает адрес размещения и исправляет в программе ссылки, которые от
//! него зависят.

use crate::memory::FRAME_SIZE;
use crate::paging::{self, USER_BASE};

const PT_LOAD: u32 = 1;
const PT_DYNAMIC: u32 = 2;
const PF_EXECUTE: u32 = 1;
const PF_WRITE: u32 = 2;
const ET_DYN: u16 = 3;
const DT_RELA: u64 = 7;
const DT_RELASZ: u64 = 8;
const R_X86_64_RELATIVE: u32 = 8;

/// Программа не может занимать больше 1 ГиБ адресов.
const IMAGE_LIMIT: u64 = 1 << 30;

fn bytes<const N: usize>(image: &[u8], offset: usize) -> Option<[u8; N]> {
    image.get(offset..offset.checked_add(N)?)?.try_into().ok()
}

fn u16_at(image: &[u8], offset: usize) -> Option<u16> {
    bytes(image, offset).map(u16::from_le_bytes)
}

fn u32_at(image: &[u8], offset: usize) -> Option<u32> {
    bytes(image, offset).map(u32::from_le_bytes)
}

fn u64_at(image: &[u8], offset: usize) -> Option<u64> {
    bytes(image, offset).map(u64::from_le_bytes)
}

/// Что загрузчик узнал о программе: точка входа и где в её памяти лежит
/// таблица заголовков (программы Linux читают её при старте).
pub struct Loaded {
    pub entry: u64,
    pub headers: u64,
    pub header_size: u64,
    pub header_count: u64,
}

/// Загрузить программу в адресное пространство. Любая несообразность в
/// файле — отказ: файл считается недоверенным. Ссылки, зависящие от адреса,
/// загрузчик исправляет сам, если `relocate`; программы Linux делают это
/// сами при старте, и им он только раскладывает файл по памяти.
///
/// # Safety
/// `address_space` создан `paging::new_user_space`.
pub unsafe fn load(address_space: u64, image: &[u8], relocate: bool) -> Option<Loaded> {
    let is_elf64 = image.get(0..4)? == b"\x7FELF" && *image.get(4)? == 2 && *image.get(5)? == 1;
    if !is_elf64 || u16_at(image, 16)? != ET_DYN || u16_at(image, 18)? != 62 {
        return None;
    }
    let entry = u64_at(image, 24)?;
    let header_offset = u64_at(image, 32)? as usize;
    let header_size = u16_at(image, 54)? as usize;
    let header_count = u16_at(image, 56)? as usize;
    if header_size < 56 || entry >= IMAGE_LIMIT {
        return None;
    }

    let mut dynamic = None;
    for index in 0..header_count {
        let header = header_offset.checked_add(index.checked_mul(header_size)?)?;
        let kind = u32_at(image, header)?;
        let flags = u32_at(image, header + 4)?;
        let file_offset = u64_at(image, header + 8)? as usize;
        let address = u64_at(image, header + 16)?;
        let file_size = u64_at(image, header + 32)? as usize;
        let memory_size = u64_at(image, header + 40)?;
        match kind {
            PT_LOAD => {
                let end = address.checked_add(memory_size)?;
                if end > IMAGE_LIMIT || file_size as u64 > memory_size {
                    return None;
                }
                let data = image.get(file_offset..file_offset.checked_add(file_size)?)?;
                let mut page = address & !(FRAME_SIZE - 1);
                while page < end {
                    paging::ensure_user_page(address_space, USER_BASE + page, flags & PF_WRITE != 0, flags & PF_EXECUTE != 0)?;
                    page += FRAME_SIZE;
                }
                paging::copy_to_user(address_space, USER_BASE + address, data)?;
            }
            PT_DYNAMIC => dynamic = Some((file_offset, file_size)),
            _ => {}
        }
    }

    // Исправляем ссылки, зависящие от адреса размещения.
    if let Some((offset, size)) = dynamic.filter(|_| relocate) {
        let (mut table, mut table_size) = (None, 0u64);
        for item in (0..size / 16).map(|index| offset + index * 16) {
            match u64_at(image, item)? {
                DT_RELA => table = Some(u64_at(image, item + 8)?),
                DT_RELASZ => table_size = u64_at(image, item + 8)?,
                _ => {}
            }
        }
        if let Some(table) = table {
            if table.checked_add(table_size)? > IMAGE_LIMIT {
                return None;
            }
            for record in (0..table_size / 24).map(|index| USER_BASE + table + index * 24) {
                let target = paging::read_user_u64(address_space, record)?;
                let info = paging::read_user_u64(address_space, record + 8)?;
                let addend = paging::read_user_u64(address_space, record + 16)?;
                if info as u32 != R_X86_64_RELATIVE || target >= IMAGE_LIMIT {
                    return None;
                }
                let value = USER_BASE.wrapping_add(addend);
                paging::copy_to_user(address_space, USER_BASE + target, &value.to_le_bytes())?;
            }
        }
    }

    Some(Loaded {
        entry: USER_BASE + entry,
        headers: USER_BASE + header_offset as u64,
        header_size: header_size as u64,
        header_count: header_count as u64,
    })
}
