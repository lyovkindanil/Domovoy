//! Страничная память: собственные таблицы страниц ядра и адресные
//! пространства приложений.
//!
//! Действует правило «либо запись, либо исполнение»: ни одна страница, ни в
//! ядре, ни в приложении, не бывает одновременно записываемой и исполняемой.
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
/// Запрет исполнения кода со страницы.
const NO_EXECUTE: u64 = 1 << 63;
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
/// отображается страницами по 2 МиБ как данные: писать можно, исполнять
/// нельзя. Возвращает адрес корневой таблицы и число отображённых гибибайт.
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
            (*table(directory))[index as usize] = address | PRESENT | WRITABLE | HUGE | NO_EXECUTE;
        }
    }
    Some((pml4, gibibytes))
}

/// Сколько страниц образа ядра получили какую защиту.
pub struct ImageProtection {
    pub code_pages: u64,
    pub read_only_pages: u64,
    pub data_pages: u64,
}

/// Найти запись о странице ядра размером 4 КиБ, разбив при необходимости
/// большую страницу на мелкие.
unsafe fn kernel_entry(pml4: u64, address: u64) -> Option<*mut u64> {
    let pdpt = (*table(pml4))[0] & ADDRESS_MASK;
    let directory_entry = (*table(pdpt))[(address >> 30) as usize & 0x1FF];
    if directory_entry & PRESENT == 0 {
        return None;
    }
    let slot = &raw mut (*table(directory_entry & ADDRESS_MASK))[(address >> 21) as usize & 0x1FF];
    if *slot & HUGE != 0 {
        let start = *slot & ADDRESS_MASK & !(HUGE_PAGE - 1);
        let small = frames().allocate_zeroed()?;
        for index in 0..512u64 {
            (*table(small))[index as usize] = (start + index * FRAME_SIZE) | PRESENT | WRITABLE | NO_EXECUTE;
        }
        *slot = small | PRESENT | WRITABLE;
    }
    Some(&raw mut (*table(*slot & ADDRESS_MASK))[(address >> 12) as usize & 0x1FF])
}

/// Выставить защиту образа ядра по его собственным секциям: код исполняется,
/// но не изменяется; константы только читаются; данные не исполняются.
///
/// # Safety
/// `pml4` построен `build_kernel_space`, `image_base` — адрес, по которому
/// прошивка загрузила ядро (файл формата PE).
pub unsafe fn protect_kernel_image(pml4: u64, image_base: u64) -> Option<ImageProtection> {
    const SECTION_EXECUTE: u32 = 0x2000_0000;
    const SECTION_WRITE: u32 = 0x8000_0000;
    let read_u16 = |address: u64| (address as *const u16).read_unaligned();
    let read_u32 = |address: u64| (address as *const u32).read_unaligned();

    let pe = image_base + read_u32(image_base + 0x3C) as u64;
    if read_u32(pe) != 0x0000_4550 {
        return None;
    }
    let section_count = read_u16(pe + 6) as u64;
    let sections = pe + 24 + read_u16(pe + 20) as u64;
    let headers_size = read_u32(pe + 24 + 60) as u64;

    // Заголовки файла: только чтение.
    let mut protection = ImageProtection { code_pages: 0, read_only_pages: 0, data_pages: 0 };
    let mut page = image_base;
    while page < image_base + headers_size {
        *kernel_entry(pml4, page)? = page | PRESENT | NO_EXECUTE;
        protection.read_only_pages += 1;
        page += FRAME_SIZE;
    }
    for index in 0..section_count {
        let header = sections + index * 40;
        let size = read_u32(header + 8) as u64;
        let start = image_base + read_u32(header + 12) as u64;
        let traits = read_u32(header + 36);
        let (executable, writable) = (traits & SECTION_EXECUTE != 0, traits & SECTION_WRITE != 0);
        if start % FRAME_SIZE != 0 || (executable && writable) {
            return None;
        }
        let mut page = start;
        while page < start + size {
            let (flags, counter) = if executable {
                (PRESENT, &mut protection.code_pages)
            } else if writable {
                (PRESENT | WRITABLE | NO_EXECUTE, &mut protection.data_pages)
            } else {
                (PRESENT | NO_EXECUTE, &mut protection.read_only_pages)
            };
            *kernel_entry(pml4, page)? = page | flags;
            *counter += 1;
            page += FRAME_SIZE;
        }
    }
    Some(protection)
}

/// Сменить защиту одной страницы ядра: либо запись, либо исполнение.
///
/// # Safety
/// `pml4` построен `build_kernel_space`. После вызова нужно сбросить
/// запомненные процессором переводы адресов.
pub unsafe fn set_kernel_page(pml4: u64, address: u64, writable: bool, executable: bool) -> Option<()> {
    if writable && executable {
        return None;
    }
    let mut flags = PRESENT;
    if writable {
        flags |= WRITABLE;
    }
    if !executable {
        flags |= NO_EXECUTE;
    }
    *kernel_entry(pml4, address)? = (address & ADDRESS_MASK) | flags;
    Some(())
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
/// Новая страница заполнена нулями. Страница бывает либо записываемой, либо
/// исполняемой: запрос на то и другое сразу отклоняется.
///
/// # Safety
/// `pml4` создан `new_user_space`.
pub unsafe fn ensure_user_page(pml4: u64, virtual_address: u64, writable: bool, executable: bool) -> Option<u64> {
    let entry = user_entry(pml4, virtual_address, true)?;
    if *entry & PRESENT == 0 {
        *entry = frames().allocate_zeroed()? | PRESENT | USER | NO_EXECUTE;
    }
    if writable {
        *entry |= WRITABLE;
    }
    if executable {
        *entry &= !NO_EXECUTE;
    }
    if *entry & WRITABLE != 0 && *entry & NO_EXECUTE == 0 {
        return None;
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
