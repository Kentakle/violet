"""Генератор логотипа Violet: рисует иконку (SDF + сглаживание) и собирает violet.ico / violet.icns.

Без внешних зависимостей. Запуск:  python assets/make_icon.py
Результат: assets/violet.ico (16…256 px), assets/violet.icns (macOS Retina) и assets/violet.png (превью 256 px).
"""
import math
import os
import struct
import zlib

HERE = os.path.dirname(os.path.abspath(__file__))

# Палитра (из src/theme.rs, чуть светлее для узнаваемости на рабочем столе)
TOP_LEFT = (0xB9, 0xAA, 0xF8)      # светлый фиолетовый
BOTTOM_RIGHT = (0x4F, 0x3F, 0xA6)  # глубокий фиолетовый
MARK = (0xF7, 0xF4, 0xFF)          # почти белый


def lerp(a, b, t):
    return a + (b - a) * t


def clamp01(x):
    return 0.0 if x < 0 else 1.0 if x > 1 else x


def sd_round_rect(px, py, cx, cy, hw, hh, r):
    qx = abs(px - cx) - hw + r
    qy = abs(py - cy) - hh + r
    ox, oy = max(qx, 0.0), max(qy, 0.0)
    return math.hypot(ox, oy) + min(max(qx, qy), 0.0) - r


def sd_capsule(px, py, ax, ay, bx, by, r):
    pax, pay = px - ax, py - ay
    bax, bay = bx - ax, by - ay
    h = clamp01((pax * bax + pay * bay) / (bax * bax + bay * bay))
    return math.hypot(pax - bax * h, pay - bay * h) - r


def over(dst, src_rgb, a):
    """Наложение цвета с непрозрачностью a поверх dst (rgb, alpha) — straight alpha."""
    r, g, b, da = dst
    oa = a + da * (1 - a)
    if oa <= 0:
        return (0.0, 0.0, 0.0, 0.0)
    k = da * (1 - a)
    return (
        (src_rgb[0] * a + r * k) / oa,
        (src_rgb[1] * a + g * k) / oa,
        (src_rgb[2] * a + b * k) / oa,
        oa,
    )


def render(size):
    px_size = 1.0 / size
    aa = lambda d: clamp01(0.5 - d / px_size)  # покрытие пикселя по расстоянию

    # На мелких размерах линии толще, иначе «V» растворяется
    stroke = 0.080 if size >= 48 else 0.095 if size >= 24 else 0.11
    # Буква V: две «ленты», правая лежит поверх левой — как сложенный лепесток
    tip = (0.50, 0.715)
    left = (0.305, 0.295)
    right = (0.695, 0.295)
    shadow_dy = 0.022

    out = bytearray()
    for y in range(size):
        for x in range(size):
            u = (x + 0.5) / size
            v = (y + 0.5) / size

            # Фон: скруглённый квадрат с диагональным градиентом
            d_bg = sd_round_rect(u, v, 0.5, 0.5, 0.44, 0.44, 0.215)
            cov = aa(d_bg)
            if cov <= 0:
                out += b"\0\0\0\0"
                continue
            t = clamp01((u + v - 0.12) / 1.76)
            col = [lerp(TOP_LEFT[i], BOTTOM_RIGHT[i], t) / 255 for i in range(3)]
            # мягкий блик в верхней части
            hl = clamp01(1 - math.hypot(u - 0.32, (v - 0.18) * 1.3) / 0.55) ** 2 * 0.18
            col = [c + (1 - c) * hl for c in col]
            px = (col[0], col[1], col[2], 1.0)

            # Тень под знаком
            ds = min(
                sd_capsule(u, v - shadow_dy, *left, *tip, stroke),
                sd_capsule(u, v - shadow_dy, *right, *tip, stroke),
            )
            sh = clamp01(0.5 - ds / (px_size + 0.03)) * 0.28
            px = over(px, (0.12, 0.08, 0.28), sh)

            # Левая лента — чуть прозрачнее, правая — сплошная поверх
            px = over(px, MARK_F, aa(sd_capsule(u, v, *left, *tip, stroke)) * 0.72)
            px = over(px, MARK_F, aa(sd_capsule(u, v, *right, *tip, stroke)))

            a = px[3] * cov
            out += bytes(
                (round(px[0] * 255), round(px[1] * 255), round(px[2] * 255), round(a * 255))
            )
    return bytes(out)


MARK_F = tuple(c / 255 for c in MARK)


def png(size, rgba):
    raw = b"".join(b"\0" + rgba[y * size * 4:(y + 1) * size * 4] for y in range(size))

    def chunk(tag, data):
        return struct.pack(">I", len(data)) + tag + data + struct.pack(">I", zlib.crc32(tag + data))

    return (
        b"\x89PNG\r\n\x1a\n"
        + chunk(b"IHDR", struct.pack(">IIBBBBB", size, size, 8, 6, 0, 0, 0))
        + chunk(b"IDAT", zlib.compress(raw, 9))
        + chunk(b"IEND", b"")
    )


def ico(images):
    head = struct.pack("<HHH", 0, 1, len(images))
    offset = 6 + 16 * len(images)
    dir_, data = b"", b""
    for size, blob in images:
        s = 0 if size >= 256 else size
        dir_ += struct.pack("<BBBBHHII", s, s, 0, 0, 1, 32, len(blob), offset + len(data))
        data += blob
    return head + dir_ + data


def icns(images_by_size):
    """Собирает macOS .icns с современными PNG-слоями (включая @2x Retina)."""
    # (OSType, размер PNG)
    slots = [
        (b"icp4", 16),
        (b"icp5", 32),
        (b"icp6", 64),
        (b"ic07", 128),
        (b"ic08", 256),
        (b"ic09", 512),
        (b"ic10", 1024),
        (b"ic11", 32),
        (b"ic12", 64),
        (b"ic13", 256),
        (b"ic14", 512),
    ]
    body = bytearray()
    for tag, size in slots:
        blob = images_by_size[size]
        body += tag + struct.pack(">I", 8 + len(blob)) + blob
    return b"icns" + struct.pack(">I", 8 + len(body)) + bytes(body)


def main():
    ico_sizes = (256, 64, 48, 40, 32, 24, 20, 16)
    icns_extra = (128, 512, 1024)
    all_sizes = sorted(set(ico_sizes) | set(icns_extra))
    rendered = {}
    for size in all_sizes:
        rendered[size] = png(size, render(size))
    ico_images = [(size, rendered[size]) for size in ico_sizes]
    with open(os.path.join(HERE, "violet.ico"), "wb") as f:
        f.write(ico(ico_images))
    with open(os.path.join(HERE, "violet.icns"), "wb") as f:
        f.write(icns(rendered))
    with open(os.path.join(HERE, "violet.png"), "wb") as f:
        f.write(rendered[256])
    print("ok:", all_sizes)


if __name__ == "__main__":
    main()
