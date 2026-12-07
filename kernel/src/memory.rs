//! Физическая память: разбор карты памяти UEFI и простейший выделитель кадров.

use core::sync::atomic::{AtomicU64, Ordering};

pub const FRAME_SIZE: u64 = 4096;

/// С этого адреса в верхней половине ядро видит всю физическую память подряд:
/// физический адрес X доступен как `DIRECT_MAP_BASE + X`.
pub const DIRECT_MAP_BASE: u64 = 0xFFFF_8000_0000_0000;

/// Текущий сдвиг между физическими адресами и адресами, по которым ядро
/// к ним обращается. Ноль в самом начале загрузки, пока действуют таблицы
/// страниц прошивки, и `DIRECT_MAP_BASE` после переезда в верхнюю половину.
static PHYSICAL_OFFSET: AtomicU64 = AtomicU64::new(0);

/// Адрес, по которому ядро может обратиться к физической памяти.
#[inline]
pub fn phys_to_virt(physical: u64) -> u64 {
    physical + PHYSICAL_OFFSET.load(Ordering::Relaxed)
}

/// Физический адрес памяти, к которой ядро обращалось по `address`.
#[inline]
pub fn virt_to_phys(address: u64) -> u64 {
    address - PHYSICAL_OFFSET.load(Ordering::Relaxed)
}

/// Перейти на обращение к физической памяти через верхнюю половину адресов.
/// `image_shift` — на сколько при этом сдвинулся сам образ ядра: карта памяти
/// лежит внутри образа, и её адрес сдвигается вместе с ним.
pub fn enter_direct_map(image_shift: u64) {
    frames().map.rebase(image_shift);
    PHYSICAL_OFFSET.store(DIRECT_MAP_BASE, Ordering::Relaxed);
}

/// Тип области «обычная свободная память» в карте UEFI.
const CONVENTIONAL_MEMORY: u32 = 7;
/// Типы областей, за которыми стоит оперативная память: код и данные
/// загрузчика и прошивки, свободная память, таблицы ACPI.
const RAM_KINDS_FIRST: u32 = 1;
const RAM_KINDS_LAST: u32 = 7;
const ACPI_RECLAIMABLE: u32 = 9;
const ACPI_NVS: u32 = 10;

/// Память ниже 1 МиБ не трогаем: там живут таблицы прошивки и старые устройства.
const LOW_MEMORY_LIMIT: u64 = 0x10_0000;

/// Запись карты памяти UEFI.
#[repr(C)]
pub struct MemoryDescriptor {
    pub kind: u32,
    pub physical_start: u64,
    pub virtual_start: u64,
    pub number_of_pages: u64,
    pub attribute: u64,
}

/// Карта памяти, полученная от прошивки. Размер одной записи задаёт прошивка,
/// и он может быть больше размера `MemoryDescriptor`.
#[derive(Clone, Copy)]
pub struct MemoryMap {
    base: *const u8,
    size: usize,
    descriptor_size: usize,
}

impl MemoryMap {
    pub fn new(base: *const u8, size: usize, descriptor_size: usize) -> Self {
        MemoryMap { base, size, descriptor_size }
    }

    /// Учесть, что буфер с картой теперь виден по другому адресу.
    pub fn rebase(&mut self, shift: u64) {
        self.base = self.base.wrapping_byte_add(shift as usize);
    }

    pub fn len(&self) -> usize {
        if self.descriptor_size == 0 {
            0
        } else {
            self.size / self.descriptor_size
        }
    }

    fn get(&self, index: usize) -> Option<&MemoryDescriptor> {
        if index >= self.len() {
            return None;
        }
        // Буфер выровнен по 8 байтам, записи лежат подряд с шагом descriptor_size.
        Some(unsafe { &*(self.base.add(index * self.descriptor_size) as *const MemoryDescriptor) })
    }

    /// Свободные области выше 1 МиБ в виде (начало, конец).
    fn usable_region(&self, index: usize) -> Option<(u64, u64)> {
        let descriptor = self.get(index)?;
        if descriptor.kind != CONVENTIONAL_MEMORY {
            return None;
        }
        let start = descriptor.physical_start.max(LOW_MEMORY_LIMIT);
        let end = descriptor.physical_start + descriptor.number_of_pages * FRAME_SIZE;
        if start < end {
            Some((start, end))
        } else {
            None
        }
    }

    /// Свободна ли страница по этому адресу (в том числе в первом мегабайте,
    /// который выделитель кадров не трогает).
    pub fn page_is_free(&self, address: u64) -> bool {
        const BOOT_SERVICES_CODE: u32 = 3;
        const BOOT_SERVICES_DATA: u32 = 4;
        (0..self.len()).filter_map(|index| self.get(index)).any(|descriptor| {
            let end = descriptor.physical_start + descriptor.number_of_pages * FRAME_SIZE;
            matches!(descriptor.kind, BOOT_SERVICES_CODE | BOOT_SERVICES_DATA | CONVENTIONAL_MEMORY)
                && descriptor.physical_start <= address
                && address + FRAME_SIZE <= end
        })
    }

    /// Верхняя граница оперативной памяти. Области устройств не учитываются:
    /// они могут лежать очень высоко, и отображать всё до них незачем.
    pub fn physical_limit(&self) -> u64 {
        let mut limit = 0;
        for index in 0..self.len() {
            if let Some(descriptor) = self.get(index) {
                if !matches!(descriptor.kind, RAM_KINDS_FIRST..=RAM_KINDS_LAST | ACPI_RECLAIMABLE | ACPI_NVS) {
                    continue;
                }
                limit = limit.max(descriptor.physical_start + descriptor.number_of_pages * FRAME_SIZE);
            }
        }
        limit
    }

    pub fn summary(&self) -> MemorySummary {
        let mut summary = MemorySummary { usable_bytes: 0, usable_regions: 0, largest_region_bytes: 0 };
        for index in 0..self.len() {
            if let Some((start, end)) = self.usable_region(index) {
                let bytes = end - start;
                summary.usable_bytes += bytes;
                summary.usable_regions += 1;
                summary.largest_region_bytes = summary.largest_region_bytes.max(bytes);
            }
        }
        summary
    }
}

pub struct MemorySummary {
    pub usable_bytes: u64,
    pub usable_regions: usize,
    pub largest_region_bytes: u64,
}

/// Выделитель физических кадров: выдаёт свободные кадры по порядку и не умеет
/// их возвращать. Этого хватает, чтобы построить таблицы страниц и кучу ядра;
/// полноценный выделитель придёт ему на смену.
pub struct FrameAllocator {
    map: MemoryMap,
    region: usize,
    next: u64,
    allocated: u64,
    /// Список возвращённых кадров: в начале каждого лежит адрес следующего.
    free_head: u64,
}

static mut FRAMES: Option<FrameAllocator> = None;

/// Сделать выделитель общим для всего ядра. Вызывается один раз при загрузке.
pub fn install(allocator: FrameAllocator) {
    unsafe { *(&raw mut FRAMES) = Some(allocator) };
}

/// Общий выделитель кадров. Используется только с запрещёнными прерываниями.
pub fn frames() -> &'static mut FrameAllocator {
    unsafe { (*(&raw mut FRAMES)).as_mut().expect("frame allocator is not installed") }
}

impl FrameAllocator {
    pub fn new(map: MemoryMap) -> Self {
        FrameAllocator { map, region: 0, next: 0, allocated: 0, free_head: 0 }
    }

    /// Выдать физический адрес свободного кадра размером 4 КиБ.
    pub fn allocate(&mut self) -> Option<u64> {
        if self.free_head != 0 {
            let frame = self.free_head;
            self.free_head = unsafe { (phys_to_virt(frame) as *const u64).read() };
            self.allocated += 1;
            return Some(frame);
        }
        while self.region < self.map.len() {
            if let Some((start, end)) = self.map.usable_region(self.region) {
                let candidate = self.next.max(start);
                if candidate + FRAME_SIZE <= end {
                    self.next = candidate + FRAME_SIZE;
                    self.allocated += 1;
                    return Some(candidate);
                }
            }
            self.region += 1;
            self.next = 0;
        }
        None
    }

    /// Выдать несколько кадров, идущих в памяти подряд (например, под стек).
    pub fn allocate_contiguous(&mut self, count: u64) -> Option<u64> {
        while self.region < self.map.len() {
            if let Some((start, end)) = self.map.usable_region(self.region) {
                let candidate = self.next.max(start);
                if candidate + count * FRAME_SIZE <= end {
                    self.next = candidate + count * FRAME_SIZE;
                    self.allocated += count;
                    return Some(candidate);
                }
            }
            self.region += 1;
            self.next = 0;
        }
        None
    }

    /// Вернуть кадр, полученный от этого выделителя.
    pub fn free(&mut self, frame: u64) {
        unsafe { (phys_to_virt(frame) as *mut u64).write(self.free_head) };
        self.free_head = frame;
        self.allocated -= 1;
    }

    /// Выдать кадр, заполненный нулями.
    pub fn allocate_zeroed(&mut self) -> Option<u64> {
        let frame = self.allocate()?;
        unsafe { core::ptr::write_bytes(phys_to_virt(frame) as *mut u8, 0, FRAME_SIZE as usize) };
        Some(frame)
    }

    pub fn allocated_frames(&self) -> u64 {
        self.allocated
    }
}
