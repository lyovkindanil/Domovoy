//! Первые программы для кольца 3.
//!
//! Пока у системы нет файловой системы и загрузчика программ, три крошечные
//! программы написаны на ассемблере и лежат прямо в образе ядра. При запуске
//! ядро копирует каждую в отдельное адресное пространство. Код не зависит от
//! адреса, по которому он размещён.
//!
//! Системные вызовы (номер в RAX, вызов через `int 0x80`):
//!   0 — записать строку в журнал: RDI = адрес, RSI = длина, RDX = число;
//!   1 — отправить сообщение:      RDI = канал, RSI = значение; в RAX 0 или -1;
//!   2 — получить сообщение:       RDI = канал; в RAX 0 или -1, в RSI значение;
//!   3 — завершиться:              RDI = код завершения.

use core::arch::global_asm;

/// Канал, по которому «ping» отправляет запросы, а «pong» их принимает.
pub const ENDPOINT_REQUESTS: usize = 1;
/// Канал для ответов.
pub const ENDPOINT_REPLIES: usize = 2;

global_asm!(
    r#"
// --- ping: отправляет три запроса и проверяет, что ответ равен удвоенному запросу ---
.global domovoy_user_ping_start
.global domovoy_user_ping_end
domovoy_user_ping_start:
    mov r12, 1
ping_loop:
    lea rdi, [rip + ping_text_request]
    mov rsi, 12
    mov rdx, r12
    mov eax, 0
    int 0x80
    mov eax, 1
    mov edi, 1
    mov rsi, r12
    int 0x80
    test rax, rax
    jnz ping_failed
    mov eax, 2
    mov edi, 2
    int 0x80
    test rax, rax
    jnz ping_failed
    mov r13, rsi
    lea rdi, [rip + ping_text_reply]
    mov rsi, 9
    mov rdx, r13
    mov eax, 0
    int 0x80
    lea rax, [r12 + r12]
    cmp r13, rax
    jne ping_failed
    inc r12
    cmp r12, 3
    jbe ping_loop
    mov eax, 3
    xor edi, edi
    int 0x80
ping_failed:
    mov eax, 3
    mov edi, 1
    int 0x80
ping_text_request:
    .ascii "sent request"
ping_text_reply:
    .ascii "got reply"
domovoy_user_ping_end:

// --- pong: бесконечно принимает запросы и отвечает удвоенным значением ---
.global domovoy_user_pong_start
.global domovoy_user_pong_end
domovoy_user_pong_start:
pong_loop:
    mov eax, 2
    mov edi, 1
    int 0x80
    mov r12, rsi
    lea rdi, [rip + pong_text]
    mov rsi, 11
    mov rdx, r12
    mov eax, 0
    int 0x80
    lea rsi, [r12 + r12]
    mov eax, 1
    mov edi, 2
    int 0x80
    jmp pong_loop
pong_text:
    .ascii "got request"
domovoy_user_pong_end:

// --- rogue: нарушитель. Пишет в чужой канал, занимает процессор, лезет в память ядра ---
.global domovoy_user_rogue_start
.global domovoy_user_rogue_end
domovoy_user_rogue_start:
    mov eax, 1
    mov edi, 1
    mov rsi, 666
    int 0x80
    mov r12, rax
    lea rdi, [rip + rogue_text_send]
    mov rsi, 29
    mov rdx, r12
    mov eax, 0
    int 0x80
    // Долгий цикл без единого системного вызова: ядро должно само отобрать процессор.
    mov rcx, 100000000
rogue_spin:
    dec rcx
    jnz rogue_spin
    lea rdi, [rip + rogue_text_write]
    mov rsi, 54
    mov rdx, 0
    mov eax, 0
    int 0x80
    mov rax, 0x100000
    mov qword ptr [rax], 1
    // Сюда управление попасть не должно.
    mov eax, 3
    mov edi, 1
    int 0x80
rogue_text_send:
    .ascii "send without a right returned"
rogue_text_write:
    .ascii "writing to kernel memory at 1 MiB, expect to be killed"
domovoy_user_rogue_end:
"#
);

extern "C" {
    static domovoy_user_ping_start: u8;
    static domovoy_user_ping_end: u8;
    static domovoy_user_pong_start: u8;
    static domovoy_user_pong_end: u8;
    static domovoy_user_rogue_start: u8;
    static domovoy_user_rogue_end: u8;
}

fn image(start: *const u8, end: *const u8) -> &'static [u8] {
    unsafe { core::slice::from_raw_parts(start, end as usize - start as usize) }
}

pub fn ping() -> &'static [u8] {
    image(&raw const domovoy_user_ping_start, &raw const domovoy_user_ping_end)
}

pub fn pong() -> &'static [u8] {
    image(&raw const domovoy_user_pong_start, &raw const domovoy_user_pong_end)
}

pub fn rogue() -> &'static [u8] {
    image(&raw const domovoy_user_rogue_start, &raw const domovoy_user_rogue_end)
}
