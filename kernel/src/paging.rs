//! Страничная память: собственные таблицы страниц ядра и адресные
//! пространства приложений.
//!
//! Ядро видит всю физическую память по адресам, равным физическим
//! («тождественное отображение»), и только из кольца 0. Каждое приложение
//! получает свою корневую таблицу: в ней есть отображение ядра (недоступное
//! приложению) и собственные страницы приложения.

use crate::memory::{frames, FRAME_SIZE};

const PRESENT: u64 = 1 << 0;
const WRITABLE: u64 = 1 << 1;
const USER: u64 = 1 << 2;
const HUGE: u64 = 1 << 7;
const ADDRESS_MASK: u64 = 0x000F_FFFF_FFFF_F000;

const GIB: u64 = 1 << 30;
const HUGE_PAGE: u64 = 2 << 20;

/// Начало области приложений: второй элемент корневой таблицы (512 ГиБ).
pub const USER_BASE: u64 = 0x0000_0080_0000_0000;
/// Конец области приложений: один элемент корневой таблицы, 512 ГиБ.
pub const USER_END: u64 = 0x0000_0100_0000_0000;

fn table(address: u64) -> *mut [u64; 512] {
    address as *mut [u64; 512]
}

/// Построить адресное пространство ядра: вся физическая память до
/// `physical_limit` (но не меньше 4 ГиБ, чтобы захватить устройства)
/// отображается страницами по 2 МиБ. Возвращает адрес корневой таблицы
/// и число отображённых гибибайт.
///
/// # Safety
/// Общий выделитель кадров уже установлен.
pub unsafe fn build_kernel_space(physical_limit: u64) -> Option<(u64, u64)> {
    let gibibytes = physical_limit.max(4 * GIB).div_ceil(GIB).min(512);
    let pml4 = frames().allocate_zeroed()?;
    let pdpt = frames().allocate_zeroed()?;
    (*table(pml4))[0] = pdpt | PRESENT | WRITABLE;
    for gib in 0..gibibytes {
        let directory = frames().allocate_zeroed()?;
        (*table(pdpt))[gib as usize] = directory | PRESENT | WRITABLE;
        for index in 0..512u64 {
            let address = gib * GIB + index * HUGE_PAGE;
            (*table(directory))[index as usize] = address | PRESENT | WRITABLE | HUGE;
        }
    }
    Some((pml4, gibibytes))
}

/// Создать адресное пространство приложения: отображение ядра общее,
/// область приложения пока пуста.
///
/// # Safety
/// `kernel_pml4` — корневая таблица, построенная `build_kernel_space`.
pub unsafe fn new_user_space(kernel_pml4: u64) -> Option<u64> {
    let pml4 = frames().allocate_zeroed()?;
    (*table(pml4))[0] = (*table(kernel_pml4))[0];
    Some(pml4)
}

/// Найти запись о странице приложения. `create` — достраивать ли недостающие таблицы.
unsafe fn user_entry(pml4: u64, virtual_address: u64, create: bool) -> Option<*mut u64> {
    if !(USER_BASE..USER_END).contains(&virtual_address) {
        return None;
    }
    let mut current = pml4;
    for level in (1..4).rev() {
        let index = ((virtual_address >> (12 + 9 * level)) & 0x1FF) as usize;
        let entry = (*table(current))[index];
        current = if entry & PRESENT != 0 {
            entry & ADDRESS_MASK
        } else if create {
            let next = frames().allocate_zeroed()?;
            (*table(current))[index] = next | PRESENT | WRITABLE | USER;
            next
        } else {
            return None;
        };
    }
    let index = ((virtual_address >> 12) & 0x1FF) as usize;
    Some(&raw mut (*table(current))[index])
}

/// Убедиться, что страница приложения отображена, и вернуть её кадр.
/// Новая страница заполнена нулями. Право записи только добавляется.
///
/// # Safety
/// `pml4` создан `new_user_space`.
pub unsafe fn ensure_user_page(pml4: u64, virtual_address: u64, writable: bool) -> Option<u64> {
    let entry = user_entry(pml4, virtual_address, true)?;
    if *entry & PRESENT == 0 {
        *entry = frames().allocate_zeroed()? | PRESENT | USER;
    }
    if writable {
        *entry |= WRITABLE;
    }
    Some(*entry & ADDRESS_MASK)
}

/// Кадр, в который отображена страница приложения, если она отображена.
///
/// # Safety
/// `pml4` создан `new_user_space`.
pub unsafe fn user_frame(pml4: u64, virtual_address: u64) -> Option<u64> {
    let entry = user_entry(pml4, virtual_address, false)?;
    if *entry & PRESENT != 0 {
        Some(*entry & ADDRESS_MASK)
    } else {
        None
    }
}

/// Скопировать данные в память приложения. Страницы должны быть уже отображены.
///
/// # Safety
/// `pml4` создан `new_user_space`.
pub unsafe fn copy_to_user(pml4: u64, virtual_address: u64, bytes: &[u8]) -> Option<()> {
    let mut done = 0usize;
    while done < bytes.len() {
        let address = virtual_address + done as u64;
        let offset = (address % FRAME_SIZE) as usize;
        let count = (FRAME_SIZE as usize - offset).min(bytes.len() - done);
        let frame = user_frame(pml4, address)?;
        core::ptr::copy_nonoverlapping(bytes.as_ptr().add(done), (frame as usize + offset) as *mut u8, count);
        done += count;
    }
    Some(())
}

/// Прочитать 8 байт из памяти приложения.
///
/// # Safety
/// `pml4` создан `new_user_space`.
pub unsafe fn read_user_u64(pml4: u64, virtual_address: u64) -> Option<u64> {
    let mut bytes = [0u8; 8];
    for (index, byte) in bytes.iter_mut().enumerate() {
        let address = virtual_address + index as u64;
        let frame = user_frame(pml4, address)?;
        *byte = ((frame + address % FRAME_SIZE) as *const u8).read();
    }
    Some(u64::from_le_bytes(bytes))
}

/// Принадлежит ли приложению весь диапазон адресов: ядро проверяет это перед
/// тем, как читать по указателю, полученному от приложения.
///
/// # Safety
/// `pml4` создан `new_user_space`.
pub unsafe fn user_range_mapped(pml4: u64, virtual_address: u64, length: u64) -> bool {
    let Some(end) = virtual_address.checked_add(length) else { return false };
    let mut page = virtual_address & !(FRAME_SIZE - 1);
    while page < end {
        if user_frame(pml4, page).is_none() {
            return false;
        }
        page += FRAME_SIZE;
    }
    true
}
