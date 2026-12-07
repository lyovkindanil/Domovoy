//! Страничная память: собственные таблицы страниц ядра и адресные
//! пространства приложений.
//!
//! Ядро видит всю физическую память по адресам, равным физическим
//! («тождественное отображение»), и только из кольца 0. Каждое приложение
//! получает свою корневую таблицу: в ней есть отображение ядра (недоступное
//! приложению) и собственные страницы приложения.

use crate::memory::{FrameAllocator, FRAME_SIZE};

const PRESENT: u64 = 1 << 0;
const WRITABLE: u64 = 1 << 1;
const USER: u64 = 1 << 2;
const HUGE: u64 = 1 << 7;
const ADDRESS_MASK: u64 = 0x000F_FFFF_FFFF_F000;

const GIB: u64 = 1 << 30;
const HUGE_PAGE: u64 = 2 << 20;

/// Начало области приложений: второй элемент корневой таблицы (512 ГиБ).
pub const USER_BASE: u64 = 0x0000_0080_0000_0000;

fn table(address: u64) -> *mut [u64; 512] {
    address as *mut [u64; 512]
}

unsafe fn new_table(frames: &mut FrameAllocator) -> Option<u64> {
    let frame = frames.allocate()?;
    core::ptr::write_bytes(frame as *mut u8, 0, FRAME_SIZE as usize);
    Some(frame)
}

/// Построить адресное пространство ядра: вся физическая память до
/// `physical_limit` (но не меньше 4 ГиБ, чтобы захватить устройства)
/// отображается страницами по 2 МиБ. Возвращает адрес корневой таблицы
/// и число отображённых гибибайт.
///
/// # Safety
/// Выделитель должен выдавать свободные кадры, доступные по своим адресам.
pub unsafe fn build_kernel_space(frames: &mut FrameAllocator, physical_limit: u64) -> Option<(u64, u64)> {
    let gibibytes = physical_limit.max(4 * GIB).div_ceil(GIB).min(512);
    let pml4 = new_table(frames)?;
    let pdpt = new_table(frames)?;
    (*table(pml4))[0] = pdpt | PRESENT | WRITABLE;
    for gib in 0..gibibytes {
        let directory = new_table(frames)?;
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
pub unsafe fn new_user_space(frames: &mut FrameAllocator, kernel_pml4: u64) -> Option<u64> {
    let pml4 = new_table(frames)?;
    (*table(pml4))[0] = (*table(kernel_pml4))[0];
    Some(pml4)
}

/// Отобразить один кадр в область приложения.
///
/// # Safety
/// `pml4` создан `new_user_space`; `virtual_address` лежит в области приложений.
pub unsafe fn map_user_page(
    frames: &mut FrameAllocator,
    pml4: u64,
    virtual_address: u64,
    frame: u64,
    writable: bool,
) -> Option<()> {
    let mut current = pml4;
    for level in (1..4).rev() {
        let index = ((virtual_address >> (12 + 9 * level)) & 0x1FF) as usize;
        let entry = (*table(current))[index];
        current = if entry & PRESENT != 0 {
            entry & ADDRESS_MASK
        } else {
            let next = new_table(frames)?;
            (*table(current))[index] = next | PRESENT | WRITABLE | USER;
            next
        };
    }
    let index = ((virtual_address >> 12) & 0x1FF) as usize;
    let flags = PRESENT | USER | if writable { WRITABLE } else { 0 };
    (*table(current))[index] = frame | flags;
    Some(())
}
