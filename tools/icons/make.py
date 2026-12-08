#!/usr/bin/env python3
"""Готовит значки Domovoy: рисует каждый заранее и складывает в один файл.

Значки собственные: каждый описан ниже ломаными, дугами и кругами на поле
24x24 и обводится линией со скруглёнными концами. В системе пока нет
векторной отрисовки, поэтому программы пользуются готовыми изображениями
(со сглаживанием), как и для шрифтов. Файлы лежат в assets/icons и хранятся
в репозитории: запускать скрипт нужно, только чтобы добавить значок или
размер. Нужен Python с библиотекой Pillow.

Формат файла: "DICN", u16 сторона значка, u16 число значков, затем значки
подряд в порядке списка ICONS, по байту на точку (0 — пусто, 255 — закрашено).
Порядок значков повторяет перечисление `Icon` в user/src/icon.rs.
"""
import math
import struct
import sys
from pathlib import Path

from PIL import Image, ImageDraw

SCALE = 8  # во сколько раз крупнее рисуем перед уменьшением
SIZES = [(16, 2.3), (24, 1.8)]  # сторона значка и толщина линии на поле 24x24


def arc(cx, cy, radius, start, end, steps=48):
    """Дуга как ломаная; углы в градусах, 0 — вправо, 90 — вниз."""
    points = []
    for step in range(steps + 1):
        angle = math.radians(start + (end - start) * step / steps)
        points.append((cx + radius * math.cos(angle), cy + radius * math.sin(angle)))
    return points


def box(left, top, right, bottom, radius):
    """Прямоугольник со скруглёнными углами как замкнутая ломаная."""
    points = []
    for cx, cy, start in [
        (right - radius, top + radius, -90),
        (right - radius, bottom - radius, 0),
        (left + radius, bottom - radius, 90),
        (left + radius, top + radius, 180),
    ]:
        points += arc(cx, cy, radius, start, start + 90, 12)
    return points + points[:1]


# Каждый значок — список ломаных; точка из одной пары рисуется кругом.
ICONS = [
    ("terminal", [box(3, 4.5, 21, 19.5, 3), [(7.5, 9.5), (10.5, 12), (7.5, 14.5)], [(12.5, 15), (16.5, 15)]]),
    ("info", [arc(12, 12, 8.5, 0, 360), [(12, 11.5), (12, 16)], [(12, 8), (12, 8.1)]]),
    ("power", [arc(12, 13, 7.5, -55, 235), [(12, 3.5), (12, 11.5)]]),
    ("minimize", [[(6, 12), (18, 12)]]),
    ("maximize", [box(6, 6, 18, 18, 2.5)]),
    ("restore", [box(5.5, 8.5, 15.5, 18.5, 2.2), [(9, 5.5), (16.5, 5.5), (18.5, 7.5), (18.5, 15)]]),
    ("close", [[(6.5, 6.5), (17.5, 17.5)], [(17.5, 6.5), (6.5, 17.5)]]),
    ("user", [arc(12, 8.5, 3.8, 0, 360), arc(12, 20.5, 7.2, 195, 345)]),
    ("app", [box(3.5, 4.5, 20.5, 19.5, 3), [(3.5, 9.5), (20.5, 9.5)]]),
    ("settings", [[(4, 8), (10.5, 8)], [(16.5, 8), (20, 8)], arc(13.5, 8, 2.6, 0, 360),
                  [(4, 16), (7.5, 16)], [(13.5, 16), (20, 16)], arc(10.5, 16, 2.6, 0, 360)]),
    ("plus", [[(6, 12), (18, 12)], [(12, 6), (12, 18)]]),
    # Искра: четыре вогнутые дуги между остриями, и маленькая искра рядом.
    ("ai", [arc(4.5, 5, 6.5, 0, 90) + arc(4.5, 18, 6.5, -90, 0) + arc(17.5, 18, 6.5, 180, 270) + arc(17.5, 5, 6.5, 90, 180),
            [(19, 3.5), (19, 7.5)], [(17, 5.5), (21, 5.5)]]),
]


def render(lines, size, stroke):
    side = size * SCALE
    image = Image.new("L", (side, side), 0)
    pen = ImageDraw.Draw(image)
    unit = side / 24
    radius = stroke * unit / 2
    for line in lines:
        points = [(x * unit, y * unit) for x, y in line]
        pen.line(points, fill=255, width=round(radius * 2), joint="curve")
        for x, y in (points[0], points[-1]):
            pen.ellipse((x - radius, y - radius, x + radius, y + radius), fill=255)
    return image.resize((size, size), Image.BOX).tobytes()


def main() -> None:
    target = Path(sys.argv[1] if len(sys.argv) > 1 else "assets/icons")
    target.mkdir(parents=True, exist_ok=True)
    for size, stroke in SIZES:
        content = b"DICN" + struct.pack("<HH", size, len(ICONS))
        for _, lines in ICONS:
            content += render(lines, size, stroke)
        (target / f"icons-{size}.dicn").write_bytes(content)
        print(f"icons-{size}: {len(content)} bytes, {len(ICONS)} icons")


if __name__ == "__main__":
    main()
