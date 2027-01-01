r"""Генератор векторного шрифта иконок `assets/violet-icons.ttf` для macOS (и кроссплатформенного UI).

Без внешних зависимостей (чистый Python). Генерирует TrueType-шрифт семейства «Violet Icons»,
покрывающий все 68 кодовых точек иконок интерфейса Violet (`\u{E707}`…`\u{F012}`), чтобы на macOS
все кнопки, вкладки, меню и панели имели чёткие векторные иконки на любом Retina-масштабе.

Запуск: python assets/make_icon_font.py
"""
import math
import os
import struct

HERE = os.path.dirname(os.path.abspath(__file__))
UPM = 1000
STROKE = 70.0


# ─────────────────────── Геометрия векторных контуров ───────────────────────

def signed_area(pts):
    a = 0.0
    n = len(pts)
    for i in range(n):
        x1, y1 = pts[i]
        x2, y2 = pts[(i + 1) % n]
        a += x1 * y2 - x2 * y1
    return 0.5 * a


def orient_cw(pts):
    """Внешний контур TrueType (по часовой стрелке в Y-вверх = отрицательная площадь)."""
    return pts if signed_area(pts) < 0 else list(reversed(pts))


def orient_ccw(pts):
    """Внутреннее отверстие TrueType (против часовой стрелки = положительная площадь)."""
    return pts if signed_area(pts) > 0 else list(reversed(pts))


def clean_poly(pts):
    out = []
    for x, y in pts:
        ix, iy = int(round(x)), int(round(y))
        if not out or out[-1] != (ix, iy):
            out.append((ix, iy))
    if len(out) > 1 and out[0] == out[-1]:
        out.pop()
    return out


def circle_pts(cx, cy, r, n=24):
    return [(cx + r * math.cos(2 * math.pi * i / n), cy + r * math.sin(2 * math.pi * i / n)) for i in range(n)]


def oval_pts(cx, cy, rx, ry, n=24):
    return [(cx + rx * math.cos(2 * math.pi * i / n), cy + ry * math.sin(2 * math.pi * i / n)) for i in range(n)]


def rrect_pts(x0, y0, x1, y1, r, n_corner=5):
    r = max(0.0, min(r, (x1 - x0) * 0.5, (y1 - y0) * 0.5))
    if r <= 1.0:
        return [(x0, y0), (x0, y1), (x1, y1), (x1, y0)]
    pts = []
    corners = [
        (x0 + r, y1 - r, math.pi, math.pi * 0.5),
        (x1 - r, y1 - r, math.pi * 0.5, 0.0),
        (x1 - r, y0 + r, 0.0, -math.pi * 0.5),
        (x0 + r, y0 + r, -math.pi * 0.5, -math.pi),
    ]
    for cx, cy, a0, a1 in corners:
        for i in range(n_corner + 1):
            t = i / n_corner
            a = a0 + (a1 - a0) * t
            pts.append((cx + r * math.cos(a), cy + r * math.sin(a)))
    return pts


def stroke_segment(x0, y0, x1, y1, w=STROKE, cap_steps=6):
    dx, dy = x1 - x0, y1 - y0
    d = math.hypot(dx, dy)
    r = w * 0.5
    if d < 1e-3:
        return [orient_cw(clean_poly(circle_pts(x0, y0, r, 14)))]
    ang = math.atan2(dy, dx)
    pts = []
    # Полукруг в конце (x1, y1)
    for i in range(cap_steps + 1):
        a = ang - math.pi * 0.5 + math.pi * (i / cap_steps)
        pts.append((x1 + r * math.cos(a), y1 + r * math.sin(a)))
    # Полукруг в начале (x0, y0)
    for i in range(cap_steps + 1):
        a = ang + math.pi * 0.5 + math.pi * (i / cap_steps)
        pts.append((x0 + r * math.cos(a), y0 + r * math.sin(a)))
    return [orient_cw(clean_poly(pts))]


def stroke_polyline(points, w=STROKE, closed=False):
    contours = []
    n = len(points)
    segs = n if closed else n - 1
    for i in range(segs):
        x0, y0 = points[i]
        x1, y1 = points[(i + 1) % n]
        contours.extend(stroke_segment(x0, y0, x1, y1, w))
    return contours


def stroke_arc(cx, cy, r, deg0, deg1, w=STROKE, steps=18):
    pts = []
    for i in range(steps + 1):
        a = math.radians(deg0 + (deg1 - deg0) * (i / steps))
        pts.append((cx + r * math.cos(a), cy + r * math.sin(a)))
    return stroke_polyline(pts, w, closed=False)


def ring(cx, cy, r_out, w=STROKE, n=28):
    r_in = max(10.0, r_out - w)
    return [orient_cw(clean_poly(circle_pts(cx, cy, r_out, n))),
            orient_ccw(clean_poly(circle_pts(cx, cy, r_in, n)))]


def rrect_outline(x0, y0, x1, y1, r, w=STROKE):
    outer = orient_cw(clean_poly(rrect_pts(x0, y0, x1, y1, r)))
    inner = orient_ccw(clean_poly(rrect_pts(x0 + w, y0 + w, x1 - w, y1 - w, max(0.0, r - w))))
    return [outer, inner]


def fill_circle(cx, cy, r, n=18):
    return [orient_cw(clean_poly(circle_pts(cx, cy, r, n)))]


def fill_poly(pts):
    return [orient_cw(clean_poly(pts))]


def fill_rrect(x0, y0, x1, y1, r):
    return [orient_cw(clean_poly(rrect_pts(x0, y0, x1, y1, r)))]


def rotate_contours(contours, deg, cx=500.0, cy=500.0):
    rad = math.radians(deg)
    ca, sa = math.cos(rad), math.sin(rad)
    out = []
    for c in contours:
        nc = []
        for x, y in c:
            dx, dy = x - cx, y - cy
            nc.append((int(round(cx + dx * ca - dy * sa)), int(round(cy + dx * sa + dy * ca))))
        out.append(nc)
    return out


# ─────────────────────── Определения всех 67 иконок ───────────────────────

def build_glyphs():
    g = {}

    # E707: MapPin / Geolocation
    g[0xE707] = (
        stroke_arc(500, 610, 230, -25, 205, STROKE, 20)
        + stroke_polyline([(292, 513), (500, 140), (708, 513)])
        + ring(500, 610, 95, 58, 18)
    )

    # E70D: ChevronDown
    g[0xE70D] = stroke_polyline([(200, 640), (500, 340), (800, 640)], 74)

    # E70E: ChevronUp
    g[0xE70E] = stroke_polyline([(200, 360), (500, 660), (800, 360)], 74)

    # E70F: Edit / Pencil
    g[0xE70F] = (
        stroke_polyline([(180, 180), (235, 415), (675, 855), (845, 685), (405, 245), (180, 180)], 64)
        + stroke_segment(580, 760, 750, 590, 58)
    )

    # E710: Add / Plus
    g[0xE710] = stroke_segment(500, 160, 500, 840, 76) + stroke_segment(160, 500, 840, 500, 76)

    # E711: Cancel / Stop X
    g[0xE711] = stroke_segment(210, 210, 790, 790, 76) + stroke_segment(210, 790, 790, 210, 76)

    # E713: Settings / Gear
    teeth = []
    for i in range(8):
        a = i * math.pi / 4.0
        teeth += stroke_segment(500 + 275 * math.cos(a), 500 + 275 * math.sin(a),
                                500 + 385 * math.cos(a), 500 + 385 * math.sin(a), 86)
    g[0xE713] = ring(500, 500, 315, 95, 28) + ring(500, 500, 145, 60, 20) + teeth

    # E714: Video / Media
    g[0xE714] = (
        rrect_outline(110, 250, 660, 750, 85, 66)
        + stroke_polyline([(660, 585), (890, 725), (890, 275), (660, 415)], 64)
    )

    # E718: Pin
    g[0xE718] = rotate_contours(
        stroke_segment(500, 120, 500, 390, 68)
        + stroke_polyline([(280, 390), (720, 390)], 72)
        + stroke_polyline([(350, 390), (390, 760), (610, 760), (650, 390)], 64)
        + stroke_segment(320, 760, 680, 760, 72),
        -38,
    )

    # E71B: Link
    g[0xE71B] = rotate_contours(
        rrect_outline(140, 375, 555, 625, 125, 66)
        + rrect_outline(445, 375, 860, 625, 125, 66),
        45,
    )

    # E720: Microphone
    g[0xE720] = (
        rrect_outline(375, 420, 625, 860, 125, 64)
        + stroke_arc(500, 500, 235, 180, 360, 64, 18)
        + stroke_segment(500, 130, 500, 265, 64)
        + stroke_segment(350, 130, 650, 130, 64)
    )

    # E721: Search
    g[0xE721] = ring(430, 570, 290, 70, 28) + stroke_segment(635, 365, 855, 145, 76)

    # E722: Camera
    g[0xE722] = (
        rrect_outline(120, 210, 880, 720, 90, 66)
        + stroke_polyline([(340, 720), (400, 830), (600, 830), (660, 720)], 64)
        + ring(500, 465, 155, 60, 22)
    )

    # E727: InPrivate / Incognito (hat + glasses)
    g[0xE727] = (
        stroke_polyline([(245, 565), (350, 820), (500, 775), (650, 820), (755, 565)], 64)
        + stroke_segment(115, 560, 885, 560, 68)
        + ring(320, 315, 145, 62, 22)
        + ring(680, 315, 145, 62, 22)
        + stroke_segment(455, 330, 545, 330, 58)
    )

    # E72A: Forward Arrow ->
    g[0xE72A] = stroke_segment(170, 500, 815, 500, 74) + stroke_polyline([(555, 760), (825, 500), (555, 240)], 74)

    # E72B: Back Arrow <-
    g[0xE72B] = stroke_segment(830, 500, 185, 500, 74) + stroke_polyline([(445, 760), (175, 500), (445, 240)], 74)

    # E72C: Refresh / Reload
    g[0xE72C] = (
        stroke_arc(500, 500, 310, 45, 345, 70, 24)
        + stroke_polyline([(740, 810), (740, 645), (575, 645)], 70)
    )

    # E72E: Lock
    g[0xE72E] = (
        rrect_outline(200, 150, 800, 595, 80, 68)
        + stroke_arc(500, 595, 175, 0, 180, 68, 18)
        + stroke_segment(325, 560, 325, 610, 68)
        + stroke_segment(675, 560, 675, 610, 68)
        + fill_circle(500, 385, 56, 16)
    )

    # E737: WindowManagement / Multi-window
    g[0xE737] = (
        rrect_outline(130, 170, 680, 650, 70, 62)
        + stroke_segment(130, 520, 680, 520, 54)
        + stroke_polyline([(320, 650), (320, 830), (870, 830), (870, 350), (680, 350)], 62)
    )

    # E73E: Checkmark
    g[0xE73E] = stroke_polyline([(180, 490), (405, 265), (835, 725)], 82)

    # E740: PictureInPicture
    g[0xE740] = (
        rrect_outline(120, 200, 880, 800, 80, 64)
        + fill_rrect(495, 285, 805, 520, 45)
    )

    # E749: Print
    g[0xE749] = (
        rrect_outline(140, 310, 860, 660, 75, 64)
        + stroke_polyline([(280, 660), (280, 845), (720, 845), (720, 660)], 62)
        + rrect_outline(270, 145, 730, 445, 35, 60)
    )

    # E74C: Programs / Package / App
    g[0xE74C] = (
        rrect_outline(155, 155, 845, 845, 100, 64)
        + stroke_segment(155, 650, 845, 650, 56)
        + stroke_segment(330, 340, 440, 450, 60)
        + stroke_segment(440, 450, 330, 560, 60)
        + stroke_segment(500, 355, 690, 355, 60)
    )

    # E74D: Trash / Delete
    g[0xE74D] = (
        stroke_segment(165, 760, 835, 760, 68)
        + stroke_polyline([(375, 760), (415, 865), (585, 865), (625, 760)], 62)
        + stroke_polyline([(245, 755), (295, 165), (705, 165), (755, 755)], 64)
        + stroke_segment(415, 620, 430, 300, 54)
        + stroke_segment(585, 620, 570, 300, 54)
    )

    # E74E: Save / Floppy
    g[0xE74E] = (
        stroke_polyline([(175, 165), (175, 835), (710, 835), (835, 710), (835, 165), (175, 165)], 64)
        + rrect_outline(320, 610, 640, 835, 25, 56)
        + rrect_outline(310, 165, 690, 450, 35, 56)
    )

    # E74F: Mute / Speaker Off
    g[0xE74F] = (
        stroke_polyline([(140, 390), (295, 390), (505, 210), (505, 790), (295, 610), (140, 610), (140, 390)], 62)
        + stroke_segment(640, 375, 875, 610, 66)
        + stroke_segment(640, 610, 875, 375, 66)
    )

    # E767: Volume / Speaker On
    g[0xE767] = (
        stroke_polyline([(140, 390), (295, 390), (505, 210), (505, 790), (295, 610), (140, 610), (140, 390)], 62)
        + stroke_arc(540, 500, 160, -48, 48, 62, 12)
        + stroke_arc(540, 500, 290, -52, 52, 62, 14)
    )

    # E768: Play
    g[0xE768] = stroke_polyline([(260, 185), (260, 815), (810, 500), (260, 185)], 70)

    # E769: Pause
    g[0xE769] = fill_rrect(255, 190, 410, 810, 45) + fill_rrect(590, 190, 745, 810, 45)

    # E76B: ChevronLeft
    g[0xE76B] = stroke_polyline([(640, 800), (340, 500), (640, 200)], 74)

    # E76C: ChevronRight
    g[0xE76C] = stroke_polyline([(360, 800), (660, 500), (360, 200)], 74)

    # E76E: Emoji / Smile
    g[0xE76E] = (
        ring(500, 500, 360, 66, 28)
        + fill_circle(375, 585, 45, 14)
        + fill_circle(625, 585, 45, 14)
        + stroke_arc(500, 490, 185, 210, 330, 60, 14)
    )

    # E77A: Unpin (Pin with diagonal slash)
    g[0xE77A] = g[0xE718] + stroke_segment(160, 830, 840, 170, 68)

    # E77F: Paste / Clipboard
    g[0xE77F] = (
        rrect_outline(210, 130, 790, 780, 75, 64)
        + rrect_outline(365, 725, 635, 880, 45, 60)
    )

    # E7A6: Redo
    g[0xE7A6] = (
        stroke_arc(470, 430, 260, 45, 215, 68, 18)
        + stroke_polyline([(615, 760), (770, 610), (575, 560)], 68)
    )

    # E7A7: Undo / Reset
    g[0xE7A7] = (
        stroke_arc(530, 430, 260, -35, 135, 68, 18)
        + stroke_polyline([(385, 760), (230, 610), (425, 560)], 68)
    )

    # E7B3: Eye / Show password
    g[0xE7B3] = (
        stroke_arc(500, 130, 560, 42, 138, 64, 18)
        + stroke_arc(500, 870, 560, 222, 318, 64, 18)
        + ring(500, 500, 140, 62, 20)
    )

    # E7BA: Warning Triangle
    g[0xE7BA] = (
        stroke_polyline([(500, 845), (140, 185), (860, 185), (500, 845)], 66)
        + stroke_segment(500, 620, 500, 415, 66)
        + fill_circle(500, 290, 42, 14)
    )

    # E7C3: Generic File / Page
    g[0xE7C3] = (
        stroke_polyline([(225, 140), (225, 860), (595, 860), (775, 680), (775, 140), (225, 140)], 64)
        + stroke_polyline([(595, 860), (595, 680), (775, 680)], 58)
    )

    # E80F: Home
    g[0xE80F] = (
        stroke_polyline([(140, 495), (500, 840), (860, 495)], 70)
        + stroke_polyline([(240, 560), (240, 160), (760, 160), (760, 560)], 66)
        + stroke_polyline([(415, 160), (415, 420), (585, 420), (585, 160)], 58)
    )

    # E81C: History / Clock
    g[0xE81C] = (
        ring(500, 500, 360, 68, 28)
        + stroke_segment(500, 500, 500, 725, 66)
        + stroke_segment(500, 500, 685, 405, 66)
    )

    # E896: Download / Import
    g[0xE896] = (
        stroke_segment(500, 840, 500, 310, 70)
        + stroke_polyline([(290, 515), (500, 295), (710, 515)], 70)
        + stroke_polyline([(175, 315), (175, 165), (825, 165), (825, 315)], 68)
    )

    # E898: Upload / Export
    g[0xE898] = (
        stroke_segment(500, 310, 500, 840, 70)
        + stroke_polyline([(290, 635), (500, 850), (710, 635)], 70)
        + stroke_polyline([(175, 315), (175, 165), (825, 165), (825, 315)], 68)
    )

    # E8A5: Document with lines
    g[0xE8A5] = (
        g[0xE7C3]
        + stroke_segment(350, 515, 640, 515, 54)
        + stroke_segment(350, 375, 640, 375, 54)
        + stroke_segment(350, 250, 520, 250, 54)
    )

    # E8A7: OpenInNewWindow / External link
    g[0xE8A7] = (
        stroke_polyline([(525, 815), (175, 815), (175, 175), (815, 175), (815, 475)], 64)
        + stroke_segment(460, 540, 835, 835, 68)
        + stroke_polyline([(615, 835), (835, 835), (835, 615)], 68)
    )

    # E8B3: SelectAll (dashed square + inner box)
    g[0xE8B3] = (
        stroke_polyline([(160, 670), (160, 840), (330, 840)], 64)
        + stroke_polyline([(670, 840), (840, 840), (840, 670)], 64)
        + stroke_polyline([(840, 330), (840, 160), (670, 160)], 64)
        + stroke_polyline([(330, 160), (160, 160), (160, 330)], 64)
        + rrect_outline(320, 320, 680, 680, 40, 62)
    )

    # E8B7: Folder
    g[0xE8B7] = stroke_polyline(
        [(135, 205), (135, 800), (430, 800), (505, 705), (865, 705), (865, 205), (135, 205)], 64
    )

    # E8BB: ChromeClose (small crisp X)
    g[0xE8BB] = stroke_segment(220, 220, 780, 780, 72) + stroke_segment(220, 780, 780, 220, 72)

    # E8C6: Cut / Scissors
    g[0xE8C6] = (
        ring(285, 280, 125, 58, 20)
        + ring(285, 720, 125, 58, 20)
        + stroke_segment(375, 345, 840, 730, 62)
        + stroke_segment(375, 655, 840, 270, 62)
    )

    # E8C8: Copy (two overlapping sheets)
    g[0xE8C8] = (
        rrect_outline(320, 155, 825, 710, 65, 62)
        + stroke_polyline([(320, 290), (175, 290), (175, 845), (670, 845), (670, 710)], 62)
    )

    # E8D2: Font / SpellCheck (Letter A)
    g[0xE8D2] = (
        stroke_polyline([(200, 180), (500, 845), (800, 180)], 72)
        + stroke_segment(305, 395, 695, 395, 66)
    )

    # E8D6: Music / MIDI
    g[0xE8D6] = (
        fill_circle(300, 255, 110, 18)
        + fill_circle(700, 325, 110, 18)
        + stroke_segment(385, 260, 385, 760, 66)
        + stroke_segment(785, 330, 785, 830, 66)
        + stroke_segment(385, 760, 785, 830, 74)
    )

    # E8D7: Key / Passwords
    g[0xE8D7] = (
        ring(320, 500, 195, 68, 24)
        + stroke_segment(490, 500, 870, 500, 70)
        + stroke_segment(710, 500, 710, 345, 66)
        + stroke_segment(835, 500, 835, 375, 66)
    )

    # E8EE: Repeat / Loop
    g[0xE8EE] = (
        stroke_polyline([(190, 590), (190, 715), (780, 715)], 66)
        + stroke_polyline([(660, 835), (795, 715), (660, 595)], 66)
        + stroke_polyline([(810, 410), (810, 285), (220, 285)], 66)
        + stroke_polyline([(340, 405), (205, 285), (340, 165)], 66)
    )

    # E90F: Wrench / Inspect
    g[0xE90F] = rotate_contours(
        stroke_arc(500, 710, 185, 130, 410, 66, 18)
        + stroke_segment(500, 150, 500, 540, 82),
        -40,
    )

    # E921: ChromeMinimize (horizontal bar)
    g[0xE921] = stroke_segment(175, 490, 825, 490, 74)

    # E922: ChromeMaximize (square outline)
    g[0xE922] = rrect_outline(180, 180, 820, 820, 40, 70)

    # E923: ChromeRestore (two offset squares)
    g[0xE923] = (
        rrect_outline(165, 165, 700, 700, 35, 66)
        + stroke_polyline([(300, 700), (300, 835), (835, 835), (835, 300), (700, 300)], 66)
    )

    # E943: Code / View Source (`< >`)
    g[0xE943] = (
        stroke_polyline([(360, 735), (140, 500), (360, 265)], 70)
        + stroke_polyline([(640, 735), (860, 500), (640, 265)], 70)
        + stroke_segment(440, 235, 560, 765, 62)
    )

    # E946: Info (circle + i)
    g[0xE946] = (
        ring(500, 500, 360, 66, 28)
        + fill_circle(500, 675, 44, 14)
        + stroke_segment(500, 535, 500, 305, 66)
    )

    # E950: Sensors / Compass
    g[0xE950] = (
        ring(500, 500, 360, 64, 28)
        + stroke_polyline([(345, 345), (455, 545), (655, 655), (545, 455), (345, 345)], 54)
    )

    # E9D5: Hash / Checksum (`#`)
    g[0xE9D5] = (
        stroke_segment(365, 180, 415, 820, 68)
        + stroke_segment(585, 180, 635, 820, 68)
        + stroke_segment(210, 615, 815, 615, 68)
        + stroke_segment(185, 385, 790, 385, 68)
    )

    # E9E9: SitePermissions / Sliders
    g[0xE9E9] = (
        stroke_segment(165, 700, 835, 700, 62)
        + stroke_segment(165, 500, 835, 500, 62)
        + stroke_segment(165, 300, 835, 300, 62)
        + fill_circle(350, 700, 85, 16)
        + fill_circle(650, 500, 85, 16)
        + fill_circle(410, 300, 85, 16)
    )

    # EA18: Cookies (shield/cookie with bite & chips)
    g[0xEA18] = (
        stroke_arc(500, 500, 350, 58, 355, 68, 24)
        + stroke_arc(730, 710, 145, 145, 290, 62, 12)
        + fill_circle(385, 595, 50, 14)
        + fill_circle(420, 360, 46, 14)
        + fill_circle(615, 455, 48, 14)
    )

    # EA86: Extensions / Puzzle piece
    g[0xEA86] = (
        rrect_outline(175, 175, 715, 715, 70, 64)
        + stroke_arc(445, 760, 105, -20, 200, 62, 14)
        + stroke_arc(760, 445, 105, -110, 110, 62, 14)
    )

    # EA8F: Notifications / Bell
    g[0xEA8F] = (
        stroke_arc(500, 560, 225, 0, 180, 66, 18)
        + stroke_polyline([(275, 560), (275, 370), (195, 260), (805, 260), (725, 370), (725, 560)], 66)
        + stroke_arc(500, 260, 95, 180, 360, 62, 12)
    )

    # EB9F: Image / Photo
    g[0xEB9F] = (
        rrect_outline(135, 185, 865, 815, 80, 64)
        + fill_circle(335, 635, 62, 16)
        + stroke_polyline([(195, 285), (415, 505), (565, 360), (675, 470), (820, 310)], 60)
    )

    # F012: Archive / ZIP box
    g[0xF012] = (
        rrect_outline(165, 155, 835, 845, 80, 64)
        + stroke_segment(500, 155, 500, 845, 56)
        + stroke_segment(425, 700, 575, 700, 58)
        + stroke_segment(425, 540, 575, 540, 58)
        + stroke_segment(425, 380, 575, 380, 58)
    )

    return g


# ─────────────────────── Сборщик TrueType (.ttf) ───────────────────────

def pad4(b):
    rem = len(b) & 3
    return b + (b"\0" * (4 - rem) if rem else b"")


def table_checksum(data):
    padded = pad4(data)
    total = 0
    for i in range(0, len(padded), 4):
        total = (total + struct.unpack(">I", padded[i:i + 4])[0]) & 0xFFFFFFFF
    return total


def encode_simple_glyph(contours):
    if not contours:
        return b""
    contours = [c for c in contours if len(c) >= 3]
    if not contours:
        return b""
    all_pts = [p for c in contours for p in c]
    xs = [p[0] for p in all_pts]
    ys = [p[1] for p in all_pts]
    xmin, ymin, xmax, ymax = min(xs), min(ys), max(xs), max(ys)

    header = struct.pack(">hhhhh", len(contours), xmin, ymin, xmax, ymax)
    end_pts = bytearray()
    idx = -1
    for c in contours:
        idx += len(c)
        end_pts += struct.pack(">H", idx)
    instr = struct.pack(">H", 0)

    flags = bytearray()
    x_data = bytearray()
    y_data = bytearray()
    px, py = 0, 0
    for x, y in all_pts:
        dx, dy = x - px, y - py
        px, py = x, y
        f = 0x01  # on-curve
        if dx == 0:
            f |= 0x10
        elif -255 <= dx <= 255:
            f |= 0x02 | (0x10 if dx > 0 else 0)
            x_data.append(abs(dx))
        else:
            x_data += struct.pack(">h", dx)
        if dy == 0:
            f |= 0x20
        elif -255 <= dy <= 255:
            f |= 0x04 | (0x20 if dy > 0 else 0)
            y_data.append(abs(dy))
        else:
            y_data += struct.pack(">h", dy)
        flags.append(f)

    return pad4(header + bytes(end_pts) + instr + bytes(flags) + bytes(x_data) + bytes(y_data))


def build_cmap(codepoints_to_gid):
    # Собираем непрерывные сегменты (Format 4)
    cps = sorted(codepoints_to_gid.keys())
    segs = []
    start = prev = cps[0]
    for cp in cps[1:]:
        if cp == prev + 1 and codepoints_to_gid[cp] == codepoints_to_gid[prev] + 1:
            prev = cp
        else:
            segs.append((start, prev, (codepoints_to_gid[start] - start) & 0xFFFF))
            start = prev = cp
    segs.append((start, prev, (codepoints_to_gid[start] - start) & 0xFFFF))
    segs.append((0xFFFF, 0xFFFF, 1))

    seg_count = len(segs)
    seg_count_x2 = seg_count * 2
    entry_selector = int(math.floor(math.log2(seg_count)))
    search_range = (1 << entry_selector) * 2
    range_shift = seg_count_x2 - search_range

    end_codes = b"".join(struct.pack(">H", s[1]) for s in segs)
    start_codes = b"".join(struct.pack(">H", s[0]) for s in segs)
    id_deltas = b"".join(struct.pack(">H", s[2]) for s in segs)
    id_range_offsets = b"\0\0" * seg_count

    fmt4_body = (
        struct.pack(">HHHH", seg_count_x2, search_range, entry_selector, range_shift)
        + end_codes
        + struct.pack(">H", 0)
        + start_codes
        + id_deltas
        + id_range_offsets
    )
    fmt4 = struct.pack(">HHH", 4, 6 + len(fmt4_body), 0) + fmt4_body

    # Два encoding record (Unicode BMP 0/3 и Windows Unicode BMP 3/1) указывают на одну таблицу
    header = struct.pack(">HH", 0, 2)
    off = 4 + 2 * 8
    rec0 = struct.pack(">HHI", 0, 3, off)
    rec1 = struct.pack(">HHI", 3, 1, off)
    return header + rec0 + rec1 + fmt4


def build_name():
    records = [
        (1, "Violet Icons"),
        (2, "Regular"),
        (3, "Violet Icons 1.0"),
        (4, "Violet Icons"),
        (5, "Version 1.0"),
        (6, "VioletIcons"),
    ]
    entries = []
    strings = bytearray()
    for name_id, text in records:
        # Mac Roman (platform 1, encoding 0, lang 0)
        b_mac = text.encode("ascii")
        entries.append((1, 0, 0, name_id, len(b_mac), len(strings)))
        strings += b_mac
        # Windows Unicode BMP (platform 3, encoding 1, lang 0x0409)
        b_win = text.encode("utf-16-be")
        entries.append((3, 1, 0x0409, name_id, len(b_win), len(strings)))
        strings += b_win
    entries.sort(key=lambda e: (e[0], e[1], e[2], e[3]))
    str_offset = 6 + 12 * len(entries)
    out = bytearray(struct.pack(">HHH", 0, len(entries), str_offset))
    for p, enc, lang, nid, length, off in entries:
        out += struct.pack(">HHHHHH", p, enc, lang, nid, length, off)
    out += strings
    return bytes(out)


def build_ttf(glyph_map):
    # GID 0 = .notdef (пустой квадрат-рамка)
    notdef = rrect_outline(160, 160, 840, 840, 40, 60)
    ordered_cps = sorted(glyph_map.keys())
    glyph_list = [notdef] + [glyph_map[cp] for cp in ordered_cps]
    cp_to_gid = {cp: i + 1 for i, cp in enumerate(ordered_cps)}

    glyf = bytearray()
    loca_offsets = []
    hmtx = bytearray()
    max_pts = 0
    max_contours = 0
    g_xmin, g_ymin, g_xmax, g_ymax = 1000, 1000, 0, 0

    for contours in glyph_list:
        loca_offsets.append(len(glyf))
        encoded = encode_simple_glyph(contours)
        glyf += encoded
        pts = [p for c in contours for p in c]
        if pts:
            xs = [p[0] for p in pts]
            ys = [p[1] for p in pts]
            xmin, ymin, xmax, ymax = min(xs), min(ys), max(xs), max(ys)
            g_xmin, g_ymin = min(g_xmin, xmin), min(g_ymin, ymin)
            g_xmax, g_ymax = max(g_xmax, xmax), max(g_ymax, ymax)
            max_pts = max(max_pts, len(pts))
            max_contours = max(max_contours, len(contours))
            hmtx += struct.pack(">Hh", UPM, xmin)
        else:
            hmtx += struct.pack(">Hh", UPM, 0)
    loca_offsets.append(len(glyf))
    loca = b"".join(struct.pack(">I", o) for o in loca_offsets)

    num_glyphs = len(glyph_list)
    min_cp, max_cp = ordered_cps[0], ordered_cps[-1]

    head = struct.pack(
        ">IIIIHHQQhhhhHHhhh",
        0x00010000,  # version
        0x00010000,  # fontRevision
        0,           # checkSumAdjustment (filled later)
        0x5F0F3CF5,  # magicNumber
        0x000B,      # flags
        UPM,         # unitsPerEm
        0, 0,        # created, modified
        g_xmin, g_ymin, g_xmax, g_ymax,
        0,           # macStyle
        8,           # lowestRecPPEM
        2,           # fontDirectionHint
        1,           # indexToLocFormat (32-bit)
        0,           # glyphDataFormat
    )
    assert len(head) == 54

    hhea = struct.pack(
        ">IhhhHhhhhhhhhhhhH",
        0x00010000,
        UPM, 0, 0,   # ascent, descent, lineGap
        UPM,         # advanceWidthMax
        g_xmin,      # minLeftSideBearing
        UPM - g_xmax,# minRightSideBearing
        g_xmax,      # xMaxExtent
        1, 0, 0,     # caretSlopeRise, caretSlopeRun, caretOffset
        0, 0, 0, 0,  # reserved
        0,           # metricDataFormat
        num_glyphs,
    )
    assert len(hhea) == 36

    maxp = struct.pack(
        ">IHHHHHHHHHHHHHH",
        0x00010000,
        num_glyphs,
        max_pts, max_contours,
        0, 0, 1, 0, 0, 0, 0, 0, 0, 0, 0,
    )
    assert len(maxp) == 32

    os2 = struct.pack(
        ">HhHHHhhhhhhhhhhh10sIIII4sHHHhhhHHIIhhHHH",
        4,           # version
        UPM,         # xAvgCharWidth
        400,         # usWeightClass (Regular)
        5,           # usWidthClass (Normal)
        0,           # fsType (installable)
        650, 600, 0, 75,
        650, 600, 0, 350,
        50, 250,
        0,           # sFamilyClass
        bytes([2, 0, 5, 3, 0, 0, 0, 0, 0, 0]),  # panose
        0, 0, 0, 0,  # ulUnicodeRange1..4
        b"VLET",     # achVendID
        0x0040,      # fsSelection (REGULAR)
        min_cp, max_cp,
        UPM, 0, 0,   # sTypoAscender, sTypoDescender, sTypoLineGap
        UPM, 0,      # usWinAscent, usWinDescent
        1, 0,        # ulCodePageRange1..2
        500, 750,    # sxHeight, sCapHeight
        0, 0x20, 1,  # usDefaultChar, usBreakChar, usMaxContext
    )
    assert len(os2) == 96

    post = struct.pack(">IIhhIIIII", 0x00030000, 0, -100, 50, 0, 0, 0, 0, 0)
    assert len(post) == 32

    tables = {
        b"OS/2": os2,
        b"cmap": build_cmap(cp_to_gid),
        b"glyf": bytes(glyf),
        b"head": head,
        b"hhea": hhea,
        b"hmtx": bytes(hmtx),
        b"loca": loca,
        b"maxp": maxp,
        b"name": build_name(),
        b"post": post,
    }

    tags = sorted(tables.keys())
    num_tables = len(tags)
    entry_sel = int(math.floor(math.log2(num_tables)))
    search_range = (1 << entry_sel) * 16
    range_shift = num_tables * 16 - search_range

    offset = 12 + num_tables * 16
    records = bytearray()
    body = bytearray()
    head_offset = 0
    for tag in tags:
        raw = tables[tag]
        if tag == b"head":
            head_offset = offset
        cs = table_checksum(raw)
        records += tag + struct.pack(">III", cs, offset, len(raw))
        padded = pad4(raw)
        body += padded
        offset += len(padded)

    sfnt = bytearray(struct.pack(">IHHHH", 0x00010000, num_tables, search_range, entry_sel, range_shift))
    sfnt += records
    sfnt += body

    full_cs = table_checksum(bytes(sfnt))
    adj = (0xB1B0AFBA - full_cs) & 0xFFFFFFFF
    sfnt[head_offset + 8:head_offset + 12] = struct.pack(">I", adj)
    return bytes(sfnt)


def main():
    glyphs = build_glyphs()
    ttf = build_ttf(glyphs)
    out_path = os.path.join(HERE, "violet-icons.ttf")
    with open(out_path, "wb") as f:
        f.write(ttf)
    print(f"ok: {len(glyphs)} glyphs -> {out_path} ({len(ttf)} bytes)")


if __name__ == "__main__":
    main()
