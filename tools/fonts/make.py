#!/usr/bin/env python3
"""Готовит шрифты для Domovoy: рисует каждый символ заранее и складывает в файл.

В системе пока нет разбора файлов шрифтов, поэтому программы пользуются
готовыми изображениями символов нужного размера (со сглаживанием). Файлы
лежат в assets/fonts и хранятся в репозитории: запускать этот скрипт нужно,
только чтобы добавить размер или символы. Нужен Python с библиотекой Pillow.

Формат файла (числа в порядке от младшего байта):
  заголовок: "DFNT", u16 размер, i16 подъём, i16 спуск, u16 высота строки, u16 число символов;
  таблица по возрастанию кода, 16 байт на символ: u32 код, u16 шаг в 1/64 точки,
    i8 сдвиг влево, i8 сдвиг вверх от базовой линии, u8 ширина, u8 высота, u32 место данных, u16 ноль;
  данные: по байту на точку, 0 — пусто, 255 — закрашено.
"""
import struct
import sys
from pathlib import Path

from PIL import ImageFont

INTER = "/usr/share/fonts/opentype/inter/"
FONTS = [
    ("inter-14", INTER + "Inter-Regular.otf", 14),
    ("inter-semibold-14", INTER + "Inter-SemiBold.otf", 14),
    ("inter-bold-28", INTER + "Inter-Bold.otf", 28),
    ("mono-15", "/usr/share/fonts/truetype/dejavu/DejaVuSansMono.ttf", 15),
]
SYMBOLS = (
    [chr(code) for code in range(32, 127)]
    + [chr(code) for code in range(0x410, 0x450)]
    + list("Ёё«»—–…·×№„“”‘’•→°€₽")
)


def build(path: str, size: int) -> bytes:
    font = ImageFont.truetype(path, size)
    ascent, descent = font.getmetrics()
    table, data = b"", b""
    for symbol in sorted(set(SYMBOLS)):
        left, top, right, bottom = font.getbbox(symbol, anchor="ls")
        mask = font.getmask(symbol, mode="L")
        width, height = mask.size
        pixels = bytes(mask) if width and height else b""
        table += struct.pack(
            "<IHbbBBIH", ord(symbol), round(font.getlength(symbol) * 64), left, -top, width, height, len(data), 0
        )
        data += pixels
    count = len(set(SYMBOLS))
    header = b"DFNT" + struct.pack("<HhhHH", size, ascent, descent, ascent + descent + max(2, size // 6), count)
    return header + table + data


def main() -> None:
    target = Path(sys.argv[1] if len(sys.argv) > 1 else "assets/fonts")
    target.mkdir(parents=True, exist_ok=True)
    for name, path, size in FONTS:
        content = build(path, size)
        (target / f"{name}.dfnt").write_bytes(content)
        print(f"{name}: {len(content)} bytes")


if __name__ == "__main__":
    main()
