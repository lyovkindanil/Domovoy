//! Минимальные привязки к UEFI — ровно то, что нужно ядру при загрузке:
//! найти кадровый буфер, получить карту памяти и забрать управление у прошивки.
//!
//! Структуры повторяют раскладку из спецификации UEFI 2.x для x86_64.
//! Поля, которые ядру не нужны, объявлены как `usize`, чтобы сохранить смещения.

use crate::console::FramebufferInfo;
use crate::memory::MemoryMap;
use core::ffi::c_void;
use core::ptr;

pub type Handle = *mut c_void;
pub type Status = usize;

const SUCCESS: Status = 0;
const ERROR_BIT: Status = 1 << 63;
pub const LOAD_ERROR: Status = ERROR_BIT | 1;

#[repr(C)]
struct TableHeader {
    signature: u64,
    revision: u32,
    header_size: u32,
    crc32: u32,
    reserved: u32,
}

#[repr(C)]
pub struct SystemTable {
    header: TableHeader,
    firmware_vendor: *const u16,
    firmware_revision: u32,
    console_in_handle: Handle,
    console_in: usize,
    console_out_handle: Handle,
    console_out: usize,
    standard_error_handle: Handle,
    standard_error: usize,
    runtime_services: usize,
    boot_services: *const BootServices,
    number_of_table_entries: usize,
    configuration_table: usize,
}

#[repr(C)]
struct BootServices {
    header: TableHeader,
    _tpl: [usize; 2],
    _pages: [usize; 2],
    get_memory_map: unsafe extern "efiapi" fn(
        map_size: *mut usize,
        map: *mut u8,
        map_key: *mut usize,
        descriptor_size: *mut usize,
        descriptor_version: *mut u32,
    ) -> Status,
    _pool: [usize; 2],
    _events: [usize; 6],
    _protocol_interfaces: [usize; 3],
    _handle_protocol: usize,
    _reserved: usize,
    _register_protocol_notify: usize,
    _locate_handle: usize,
    _locate_device_path: usize,
    _install_configuration_table: usize,
    _images: [usize; 4],
    exit_boot_services: unsafe extern "efiapi" fn(image: Handle, map_key: usize) -> Status,
    _get_next_monotonic_count: usize,
    _stall: usize,
    _set_watchdog_timer: usize,
    _controllers: [usize; 2],
    _open_close_protocol: [usize; 3],
    _protocols_per_handle: usize,
    _locate_handle_buffer: usize,
    locate_protocol: unsafe extern "efiapi" fn(
        protocol: *const Guid,
        registration: *mut c_void,
        interface: *mut *mut c_void,
    ) -> Status,
}

#[repr(C)]
struct Guid {
    a: u32,
    b: u16,
    c: u16,
    d: [u8; 8],
}

/// Graphics Output Protocol — доступ к кадровому буферу.
const GOP_GUID: Guid = Guid {
    a: 0x9042_a9de,
    b: 0x23dc,
    c: 0x4a38,
    d: [0x96, 0xfb, 0x7a, 0xde, 0xd0, 0x80, 0x51, 0x6a],
};

#[repr(C)]
struct GraphicsOutput {
    _query_mode: usize,
    _set_mode: usize,
    _blt: usize,
    mode: *const GraphicsMode,
}

#[repr(C)]
struct GraphicsMode {
    max_mode: u32,
    mode: u32,
    info: *const GraphicsModeInfo,
    size_of_info: usize,
    frame_buffer_base: u64,
    frame_buffer_size: usize,
}

#[repr(C)]
struct GraphicsModeInfo {
    version: u32,
    horizontal_resolution: u32,
    vertical_resolution: u32,
    pixel_format: u32,
    pixel_information: [u32; 4],
    pixels_per_scan_line: u32,
}

const PIXEL_RGB: u32 = 0;
const PIXEL_BGR: u32 = 1;

/// Всё, что ядро получает от прошивки перед тем, как остаться одному.
pub struct BootInfo {
    pub framebuffer: Option<FramebufferInfo>,
    /// Адрес корневого указателя таблиц ACPI или 0, если прошивка его не дала.
    pub acpi_rsdp: u64,
    pub memory_map: MemoryMap,
}

/// Буфер под карту памяти. Статический, чтобы не выделять память у прошивки:
/// любое выделение меняет карту и делает её ключ недействительным.
const MAP_BUFFER_SIZE: usize = 64 * 1024;
#[repr(align(8))]
struct MapBuffer(#[allow(dead_code)] [u8; MAP_BUFFER_SIZE]);
static mut MAP_BUFFER: MapBuffer = MapBuffer([0; MAP_BUFFER_SIZE]);

unsafe fn find_framebuffer(boot_services: &BootServices) -> Option<FramebufferInfo> {
    let mut interface: *mut c_void = ptr::null_mut();
    let status = (boot_services.locate_protocol)(&GOP_GUID, ptr::null_mut(), &mut interface);
    if status != SUCCESS || interface.is_null() {
        return None;
    }
    let gop = &*(interface as *const GraphicsOutput);
    if gop.mode.is_null() || (*gop.mode).info.is_null() {
        return None;
    }
    let mode = &*gop.mode;
    let info = &*mode.info;
    let bgr = match info.pixel_format {
        PIXEL_RGB => false,
        PIXEL_BGR => true,
        _ => return None, // режимы без прямого доступа к пикселям не поддерживаем
    };
    Some(FramebufferInfo {
        base: mode.frame_buffer_base as *mut u32,
        width: info.horizontal_resolution as usize,
        height: info.vertical_resolution as usize,
        stride: info.pixels_per_scan_line as usize,
        bgr,
    })
}

const ACPI_2_GUID: Guid = Guid {
    a: 0x8868_e871,
    b: 0xe4f1,
    c: 0x11d3,
    d: [0xbc, 0x22, 0x00, 0x80, 0xc7, 0x3c, 0x88, 0x81],
};
const ACPI_1_GUID: Guid = Guid {
    a: 0xeb9d_2d30,
    b: 0x2d88,
    c: 0x11d3,
    d: [0x9a, 0x16, 0x00, 0x90, 0x27, 0x3f, 0xc1, 0x4d],
};

/// Найти таблицы ACPI в списке таблиц, которые прошивка передаёт системе.
unsafe fn find_acpi(system_table: &SystemTable) -> u64 {
    #[repr(C)]
    struct ConfigurationEntry {
        guid: Guid,
        table: u64,
    }
    let same = |left: &Guid, right: &Guid| left.a == right.a && left.b == right.b && left.c == right.c && left.d == right.d;
    let entries = system_table.configuration_table as *const ConfigurationEntry;
    if entries.is_null() {
        return 0;
    }
    let mut found = 0;
    for index in 0..system_table.number_of_table_entries {
        let entry = &*entries.add(index);
        if same(&entry.guid, &ACPI_2_GUID) {
            return entry.table;
        }
        if same(&entry.guid, &ACPI_1_GUID) {
            found = entry.table;
        }
    }
    found
}

/// Собрать сведения у прошивки и завершить её загрузочные службы.
/// После успешного возврата машиной управляет только ядро.
///
/// # Safety
/// `system_table` должен быть указателем, который прошивка передала в точку входа.
pub unsafe fn exit_to_kernel(image: Handle, system_table: *mut SystemTable) -> Result<BootInfo, Status> {
    if system_table.is_null() || (*system_table).boot_services.is_null() {
        return Err(LOAD_ERROR);
    }
    let boot_services = &*(*system_table).boot_services;
    let framebuffer = find_framebuffer(boot_services);
    let acpi_rsdp = find_acpi(&*system_table);

    let buffer = (&raw mut MAP_BUFFER) as *mut u8;
    // Ключ карты устаревает, если прошивка успела что-то выделить между
    // двумя вызовами, поэтому по спецификации делаем вторую попытку.
    for _ in 0..2 {
        let mut map_size = MAP_BUFFER_SIZE;
        let mut map_key = 0usize;
        let mut descriptor_size = 0usize;
        let mut descriptor_version = 0u32;
        let status = (boot_services.get_memory_map)(
            &mut map_size,
            buffer,
            &mut map_key,
            &mut descriptor_size,
            &mut descriptor_version,
        );
        if status != SUCCESS {
            return Err(status);
        }
        if (boot_services.exit_boot_services)(image, map_key) == SUCCESS {
            return Ok(BootInfo {
                framebuffer,
                acpi_rsdp,
                memory_map: MemoryMap::new(buffer, map_size, descriptor_size),
            });
        }
    }
    Err(LOAD_ERROR)
}
