//! Таблицы ACPI: по ним ядро узнаёт, сколько в машине процессоров.
//!
//! Прошивка описывает оборудование набором таблиц. Нам пока нужна одна —
//! MADT, список контроллеров прерываний, в котором перечислены процессоры.

use crate::gdt::MAX_CPUS;
use crate::memory::phys_to_virt;

/// Процессоры, найденные в таблицах.
pub struct Processors {
    /// Номера APIC процессоров, которые ядро может запустить.
    pub apic_ids: [u32; MAX_CPUS],
    pub count: usize,
    /// Сколько процессоров описано всего (может быть больше `MAX_CPUS`).
    pub described: usize,
    /// Физический адрес контроллера прерываний устройств (IOAPIC) или 0.
    pub io_apic: u64,
    /// Исключения из правила «линия N приходит на вход N контроллера».
    pub overrides: [LineOverride; 16],
    pub override_count: usize,
}

/// Линия прерывания, подключённая к контроллеру не по умолчанию.
#[derive(Clone, Copy)]
pub struct LineOverride {
    pub line: u8,
    pub input: u32,
    /// Полярность и способ срабатывания, как в таблице ACPI.
    pub flags: u16,
}

unsafe fn read<T: Copy>(address: u64) -> T {
    (phys_to_virt(address) as *const T).read_unaligned()
}

unsafe fn signature(address: u64, expected: &[u8]) -> bool {
    core::slice::from_raw_parts(phys_to_virt(address) as *const u8, expected.len()) == expected
}

/// Найти таблицу с заданной подписью через корневой указатель ACPI.
unsafe fn find_table(rsdp: u64, name: &[u8; 4]) -> Option<u64> {
    if rsdp == 0 || !signature(rsdp, b"RSD PTR ") {
        return None;
    }
    let revision: u8 = read(rsdp + 15);
    let extended: u64 = if revision >= 2 { read(rsdp + 24) } else { 0 };
    // В новой корневой таблице адреса 64-битные, в старой — 32-битные.
    let (root, entry_size) = if extended != 0 { (extended, 8) } else { (read::<u32>(rsdp + 16) as u64, 4) };
    let length = read::<u32>(root + 4) as u64;
    let mut entry = root + 36;
    while entry + entry_size <= root + length {
        let table = if entry_size == 8 { read::<u64>(entry) } else { read::<u32>(entry) as u64 };
        if table != 0 && signature(table, name) {
            return Some(table);
        }
        entry += entry_size;
    }
    None
}

/// Перечислить процессоры машины.
///
/// # Safety
/// `rsdp` — адрес корневого указателя ACPI, полученный от прошивки, или 0.
pub unsafe fn find_processors(rsdp: u64) -> Option<Processors> {
    const LOCAL_APIC: u8 = 0;
    const IO_APIC: u8 = 1;
    const SOURCE_OVERRIDE: u8 = 2;
    const ENABLED: u32 = 1;
    let madt = find_table(rsdp, b"APIC")?;
    let end = madt + read::<u32>(madt + 4) as u64;
    let mut processors = Processors {
        apic_ids: [0; MAX_CPUS],
        count: 0,
        described: 0,
        io_apic: 0,
        overrides: [LineOverride { line: 0, input: 0, flags: 0 }; 16],
        override_count: 0,
    };
    let mut record = madt + 44;
    while record + 2 <= end {
        let (kind, length): (u8, u8) = (read(record), read(record + 1));
        if length < 2 {
            break;
        }
        if kind == LOCAL_APIC && length >= 8 && read::<u32>(record + 4) & ENABLED != 0 {
            processors.described += 1;
            if processors.count < MAX_CPUS {
                processors.apic_ids[processors.count] = read::<u8>(record + 3) as u32;
                processors.count += 1;
            }
        }
        if kind == IO_APIC && length >= 12 && processors.io_apic == 0 && read::<u32>(record + 8) == 0 {
            processors.io_apic = read::<u32>(record + 4) as u64;
        }
        if kind == SOURCE_OVERRIDE && length >= 10 && processors.override_count < processors.overrides.len() {
            processors.overrides[processors.override_count] =
                LineOverride { line: read(record + 3), input: read(record + 4), flags: read(record + 8) };
            processors.override_count += 1;
        }
        record += length as u64;
    }
    Some(processors)
}
