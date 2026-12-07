//! Куча ядра: динамическая память для `Box`, `Vec` и других коллекций.
//!
//! Блоки до 4 КиБ берутся из списков свободных блоков по классам размеров
//! (16, 32, … 4096 байт); каждый класс пополняется целым кадром, нарезанным
//! на равные части. Блоки крупнее занимают несколько кадров подряд и при
//! освобождении возвращаются выделителю кадров.

use crate::memory::{frames, FRAME_SIZE, phys_to_virt, virt_to_phys};
use core::alloc::{GlobalAlloc, Layout};

const CLASSES: usize = 9;
const SMALLEST: usize = 16;

pub struct KernelHeap;

static mut FREE: [*mut u8; CLASSES] = [core::ptr::null_mut(); CLASSES];

fn block_size(layout: Layout) -> usize {
    layout.size().max(layout.align()).max(SMALLEST).next_power_of_two()
}

fn class_of(size: usize) -> usize {
    (size.trailing_zeros() - SMALLEST.trailing_zeros()) as usize
}

// Ядро выделяет память только с запрещёнными прерываниями и на одном
// процессоре, поэтому блокировка здесь не нужна.
unsafe impl GlobalAlloc for KernelHeap {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        if layout.align() > FRAME_SIZE as usize {
            return core::ptr::null_mut();
        }
        let size = block_size(layout);
        if size > FRAME_SIZE as usize {
            let count = (size as u64).div_ceil(FRAME_SIZE);
            return frames().allocate_contiguous(count).map_or(core::ptr::null_mut(), |frame| phys_to_virt(frame) as *mut u8);
        }
        let free = &mut (*(&raw mut FREE))[class_of(size)];
        if free.is_null() {
            let Some(frame) = frames().allocate() else { return core::ptr::null_mut() };
            // Нарезаем кадр на блоки и связываем их в список.
            let mut offset = 0;
            while offset < FRAME_SIZE as usize {
                let block = (phys_to_virt(frame) as usize + offset) as *mut u8;
                (block as *mut *mut u8).write(*free);
                *free = block;
                offset += size;
            }
        }
        let block = *free;
        *free = (block as *mut *mut u8).read();
        block
    }

    unsafe fn dealloc(&self, pointer: *mut u8, layout: Layout) {
        let size = block_size(layout);
        if size > FRAME_SIZE as usize {
            for index in 0..(size as u64).div_ceil(FRAME_SIZE) {
                frames().free(virt_to_phys(pointer as u64) + index * FRAME_SIZE);
            }
            return;
        }
        let free = &mut (*(&raw mut FREE))[class_of(size)];
        (pointer as *mut *mut u8).write(*free);
        *free = pointer;
    }
}
