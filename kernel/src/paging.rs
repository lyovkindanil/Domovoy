//! Страничная память: собственные таблицы страниц ядра и адресные
//! пространства приложений.
//!
//! Действует правило «либо запись, либо исполнение»: ни одна страница, ни в
//! ядре, ни в приложении, не бывает одновременно записываемой и исполняемой.
//!
//! Адреса поделены пополам. Верхняя половина принадлежит ядру и одинакова во
//! всех адресных пространствах: в ней лежит образ ядра и видна вся физическая
//! память. Нижняя половина у каждого приложения своя. Приложению верхняя
//! половина недоступна.

use crate::memory::{frames, phys_to_virt, DIRECT_MAP_BASE, FRAME_SIZE};

const PRESENT: u64 = 1 << 0;
const WRITABLE: u64 = 1 << 1;
const USER: u64 = 1 << 2;
const HUGE: u64 = 1 << 7;
/// Наша пометка в записи страницы: кадр принадлежит приложению целиком и
/// возвращается системе вместе с ним (в отличие от общей памяти и устройств).
const OWNED: u64 = 1 << 9;
/// Запрет исполнения кода со страницы.
const NO_EXECUTE: u64 = 1 << 63;
const ADDRESS_MASK: u64 = 0x000F_FFFF_FFFF_F000;

const GIB: u64 = 1 << 30;
const HUGE_PAGE: u64 = 2 << 20;

/// Начало области приложений: второй элемент корневой таблицы (512 ГиБ).
pub const USER_BASE: u64 = 0x0000_0080_0000_0000;
/// Конец области приложений: один элемент корневой таблицы, 512 ГиБ.
pub const USER_END: u64 = 0x0000_0100_0000_0000;

/// Сюда отображается образ самого ядра (последние 2 ГиБ адресов).
pub const KERNEL_IMAGE_BASE: u64 = 0xFFFF_FFFF_8000_0000;

/// Таблица страниц по её физическому адресу.
fn table(physical: u64) -> *mut [u64; 512] {
    phys_to_virt(physical) as *mut [u64; 512]
}

fn index(address: u64, level: u64) -> usize {
    ((address >> (12 + 9 * level)) & 0x1FF) as usize
}

/// Только что построенное адресное пространство ядра.
pub struct KernelSpace {
    /// Физический адрес корневой таблицы.
    pub pml4: u64,
    /// Сколько гибибайт физической памяти видно ядру.
    pub gibibytes: u64,
    /// Временное отображение нижней половины, нужное только на время переезда.
    transient: u64,
}

/// Построить адресное пространство ядра. Вся физическая память до
/// `physical_limit` (но не меньше 4 ГиБ, чтобы захватить устройства) видна
/// в верхней половине адресов с `DIRECT_MAP_BASE` как данные: писать можно,
/// исполнять нельзя.
///
/// Пока ядро ещё выполняется по нижним адресам, куда его положила прошивка,
/// та же память временно видна и там; после переезда это отображение
/// убирает `drop_transient_map`.
///
/// # Safety
/// Общий выделитель кадров уже установлен.
pub unsafe fn build_kernel_space(physical_limit: u64) -> Option<KernelSpace> {
    let gibibytes = physical_limit.max(4 * GIB).div_ceil(GIB).min(512);
    let pml4 = frames().allocate_zeroed()?;
    let direct = frames().allocate_zeroed()?;
    let transient = frames().allocate_zeroed()?;
    (*table(pml4))[index(DIRECT_MAP_BASE, 3)] = direct | PRESENT | WRITABLE;
    (*table(pml4))[0] = transient | PRESENT | WRITABLE;
    for gib in 0..gibibytes {
        let directory = frames().allocate_zeroed()?;
        let transient_directory = frames().allocate_zeroed()?;
        (*table(direct))[gib as usize] = directory | PRESENT | WRITABLE;
        (*table(transient))[gib as usize] = transient_directory | PRESENT | WRITABLE;
        for slot in 0..512u64 {
            let address = gib * GIB + slot * HUGE_PAGE;
            (*table(directory))[slot as usize] = address | PRESENT | WRITABLE | HUGE | NO_EXECUTE;
            (*table(transient_directory))[slot as usize] = address | PRESENT | WRITABLE | HUGE;
        }
    }
    Some(KernelSpace { pml4, gibibytes, transient })
}

/// Убрать временное отображение нижней половины. После этого ядро живёт
/// только в верхней половине адресов, а нижняя целиком достаётся приложениям.
///
/// # Safety
/// Ядро уже выполняется по верхним адресам и на стеке в верхней половине.
pub unsafe fn drop_transient_map(space: &KernelSpace) {
    (*table(space.pml4))[0] = 0;
    for gib in 0..512 {
        let entry = (*table(space.transient))[gib];
        if entry & PRESENT != 0 {
            frames().free(entry & ADDRESS_MASK);
        }
    }
    frames().free(space.transient);
    crate::arch::flush_address_translation();
}

/// Сколько страниц образа ядра получили какую защиту.
pub struct ImageProtection {
    pub code_pages: u64,
    pub read_only_pages: u64,
    pub data_pages: u64,
}

/// Найти запись о странице ядра размером 4 КиБ. Большая страница на пути
/// разбивается на мелкие; недостающие таблицы достраиваются, если `create`.
unsafe fn kernel_entry(pml4: u64, address: u64, create: bool) -> Option<*mut u64> {
    let mut current = pml4;
    for level in (1..4).rev() {
        let slot = &raw mut (*table(current))[index(address, level)];
        if *slot & PRESENT == 0 {
            if !create {
                return None;
            }
            *slot = frames().allocate_zeroed()? | PRESENT | WRITABLE;
        } else if *slot & HUGE != 0 {
            let start = *slot & ADDRESS_MASK & !(HUGE_PAGE - 1);
            let flags = *slot & (PRESENT | WRITABLE | NO_EXECUTE);
            let small = frames().allocate_zeroed()?;
            for page in 0..512u64 {
                (*table(small))[page as usize] = (start + page * FRAME_SIZE) | flags;
            }
            *slot = small | PRESENT | WRITABLE;
        }
        current = *slot & ADDRESS_MASK;
    }
    Some(&raw mut (*table(current))[index(address, 0)])
}

unsafe fn read_u16(address: u64) -> u16 {
    (address as *const u16).read_unaligned()
}

unsafe fn read_u32(address: u64) -> u32 {
    (address as *const u32).read_unaligned()
}

/// Отобразить образ ядра в верхнюю половину адресов, с `KERNEL_IMAGE_BASE`,
/// с защитой по его собственным секциям: код исполняется, но не изменяется;
/// константы только читаются; данные не исполняются. Код и константы
/// закрываются от записи и в общей карте физической памяти.
///
/// # Safety
/// `image` — адрес, по которому прошивка загрузила ядро (файл формата PE);
/// обращение к физической памяти ещё идёт по её собственным адресам.
pub unsafe fn map_kernel_image(pml4: u64, image: u64) -> Option<ImageProtection> {
    const SECTION_EXECUTE: u32 = 0x2000_0000;
    const SECTION_WRITE: u32 = 0x8000_0000;
    let pe = image + read_u32(image + 0x3C) as u64;
    if read_u32(pe) != 0x0000_4550 {
        return None;
    }
    let section_count = read_u16(pe + 6) as u64;
    let sections = pe + 24 + read_u16(pe + 20) as u64;
    let headers_size = read_u32(pe + 24 + 60) as u64;

    let mut protection = ImageProtection { code_pages: 0, read_only_pages: 0, data_pages: 0 };
    let mut place = |offset: u64, executable: bool, writable: bool| -> Option<()> {
        let (flags, counter) = if executable {
            (PRESENT, &mut protection.code_pages)
        } else if writable {
            (PRESENT | WRITABLE | NO_EXECUTE, &mut protection.data_pages)
        } else {
            (PRESENT | NO_EXECUTE, &mut protection.read_only_pages)
        };
        *kernel_entry(pml4, KERNEL_IMAGE_BASE + offset, true)? = (image + offset) | flags;
        if !writable {
            // Второй вид на ту же память не должен давать обходной путь для записи.
            *kernel_entry(pml4, DIRECT_MAP_BASE + image + offset, false)? = (image + offset) | PRESENT | NO_EXECUTE;
        }
        *counter += 1;
        Some(())
    };

    // Заголовки файла: только чтение.
    let mut offset = 0;
    while offset < headers_size {
        place(offset, false, false)?;
        offset += FRAME_SIZE;
    }
    for number in 0..section_count {
        let header = sections + number * 40;
        let size = read_u32(header + 8) as u64;
        let start = read_u32(header + 12) as u64;
        let traits = read_u32(header + 36);
        let (executable, writable) = (traits & SECTION_EXECUTE != 0, traits & SECTION_WRITE != 0);
        if start % FRAME_SIZE != 0 || (executable && writable) {
            return None;
        }
        let mut offset = start;
        while offset < start + size {
            place(offset, executable, writable)?;
            offset += FRAME_SIZE;
        }
    }
    Some(protection)
}

/// Исправить в образе ядра все записанные в нём адреса: ядро переезжает на
/// `shift` байт выше. Список мест, где лежат такие адреса, компоновщик
/// кладёт в сам файл (таблица перемещений PE).
///
/// # Safety
/// `image` — нынешний адрес образа, и он доступен для записи.
pub unsafe fn relocate_kernel_image(image: u64, shift: u64) -> Option<u64> {
    const PE32_PLUS: u16 = 0x20B;
    const RELOCATION_DIRECTORY: u64 = 5;
    const SKIP: u16 = 0;
    const ADDRESS_64: u16 = 10;
    let optional = image + read_u32(image + 0x3C) as u64 + 24;
    if read_u16(optional) != PE32_PLUS {
        return None;
    }
    let directory = optional + 112 + RELOCATION_DIRECTORY * 8;
    let mut block = image + read_u32(directory) as u64;
    let end = block + read_u32(directory + 4) as u64;
    let mut fixed = 0;
    while block + 8 <= end {
        let page = image + read_u32(block) as u64;
        let size = read_u32(block + 4) as u64;
        if size < 8 {
            break;
        }
        let mut record = block + 8;
        while record + 2 <= block + size {
            let value = read_u16(record);
            match value >> 12 {
                SKIP => {}
                ADDRESS_64 => {
                    let place = (page + (value & 0xFFF) as u64) as *mut u64;
                    place.write_unaligned(place.read_unaligned().wrapping_add(shift));
                    fixed += 1;
                }
                _ => return None,
            }
            record += 2;
        }
        block += size;
    }
    Some(fixed)
}

/// Таблицы страниц для запуска дополнительного процессора: всё ядро плюс
/// одна страница в нижней половине, с которой процессор начинает работу.
///
/// # Safety
/// `kernel_pml4` построен `build_kernel_space`.
pub unsafe fn trampoline_space(kernel_pml4: u64, page: u64) -> Option<u64> {
    let pml4 = frames().allocate_zeroed()?;
    for slot in 256..512 {
        (*table(pml4))[slot] = (*table(kernel_pml4))[slot];
    }
    *kernel_entry(pml4, page, true)? = page | PRESENT; // исполнять можно, писать нельзя
    Some(pml4)
}

/// Создать адресное пространство приложения: отображение ядра общее,
/// область приложения пока пуста.
///
/// # Safety
/// `kernel_pml4` — корневая таблица, построенная `build_kernel_space`.
pub unsafe fn new_user_space(kernel_pml4: u64) -> Option<u64> {
    let pml4 = frames().allocate_zeroed()?;
    // Верхняя половина — ядро, она общая для всех; нижняя у каждого своя.
    for slot in 256..512 {
        (*table(pml4))[slot] = (*table(kernel_pml4))[slot];
    }
    Some(pml4)
}

/// Найти запись о странице приложения. `create` — достраивать ли недостающие таблицы.
unsafe fn user_entry(pml4: u64, virtual_address: u64, create: bool) -> Option<*mut u64> {
    if !(USER_BASE..USER_END).contains(&virtual_address) {
        return None;
    }
    let mut current = pml4;
    for level in (1..4).rev() {
        let index = index(virtual_address, level);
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
        *entry = frames().allocate_zeroed()? | PRESENT | USER | NO_EXECUTE | OWNED;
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

/// Отобразить в приложение заданный кадр физической памяти: для записи,
/// без права исполнения. Занятую страницу не трогает.
///
/// # Safety
/// `pml4` создан `new_user_space`; кадр принадлежит этому приложению.
pub unsafe fn map_user_frame(pml4: u64, virtual_address: u64, frame: u64) -> Option<()> {
    let entry = user_entry(pml4, virtual_address, true)?;
    if *entry & PRESENT != 0 {
        return None;
    }
    *entry = frame | PRESENT | WRITABLE | USER | NO_EXECUTE;
    Some(())
}

/// Убрать страницу из адресного пространства приложения. Кадр остаётся у
/// того, кто его выдал.
///
/// # Safety
/// `pml4` создан `new_user_space` и сейчас действует на этом процессоре.
pub unsafe fn unmap_user_page(pml4: u64, virtual_address: u64) {
    if let Some(entry) = user_entry(pml4, virtual_address, false) {
        *entry = 0;
        crate::arch::flush_page(virtual_address);
    }
}

/// Вернуть системе адресное пространство завершённого приложения: его
/// собственные страницы и все таблицы нижней половины.
///
/// # Safety
/// `pml4` создан `new_user_space` и больше не действует ни на одном процессоре.
pub unsafe fn free_user_space(pml4: u64) {
    // Обходим три уровня таблиц; на последнем лежат записи страниц.
    unsafe fn free_level(physical: u64, level: u64) {
        for &entry in (*table(physical)).iter() {
            if entry & PRESENT == 0 || entry & HUGE != 0 {
                continue;
            }
            if level > 0 {
                free_level(entry & ADDRESS_MASK, level - 1);
            } else if entry & OWNED != 0 {
                frames().free(entry & ADDRESS_MASK);
            }
        }
        frames().free(physical);
    }
    for slot in 0..256 {
        let entry = (*table(pml4))[slot];
        if entry & PRESENT != 0 {
            free_level(entry & ADDRESS_MASK, 2);
        }
    }
    frames().free(pml4);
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
        core::ptr::copy_nonoverlapping(bytes.as_ptr().add(done), (phys_to_virt(frame) as usize + offset) as *mut u8, count);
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
        *byte = ((phys_to_virt(frame) + address % FRAME_SIZE) as *const u8).read();
    }
    Some(u64::from_le_bytes(bytes))
}

/// Может ли приложение писать во весь диапазон адресов: ядро проверяет это
/// перед тем, как записать результат по указателю, полученному от приложения.
///
/// # Safety
/// `pml4` создан `new_user_space`.
pub unsafe fn user_range_writable(pml4: u64, virtual_address: u64, length: u64) -> bool {
    let Some(end) = virtual_address.checked_add(length) else { return false };
    let mut page = virtual_address & !(FRAME_SIZE - 1);
    while page < end {
        match user_entry(pml4, page, false) {
            Some(entry) if *entry & PRESENT != 0 && *entry & WRITABLE != 0 => {}
            _ => return false,
        }
        page += FRAME_SIZE;
    }
    true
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
