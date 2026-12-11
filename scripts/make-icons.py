#!/usr/bin/env python3
"""Draws the ByMeVPN mark and every icon Windows asks for.

The mark is the shield and the infinity ribbon from the product artwork, on a
transparent canvas: no plate, no square, no coloured box behind it. Run this
script from the repository root after changing the artwork:

    python3 scripts/make-icons.py
"""
from __future__ import annotations

import os
import re

from PIL import Image, ImageDraw, ImageFont

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
ICON_DIR = os.path.join(ROOT, "src-tauri", "icons")
INSTALLER_DIR = os.path.join(ICON_DIR, "installer")

# --- artwork -------------------------------------------------------------

SHIELD = "M15 11 Q46 -1 77 11 Q90 44 72 72 Q60 88 46 100 Q32 88 20 72 Q2 44 15 11 Z"
INFINITY_OUTER = (
    "M12 51 C21 26 35 34 46 44 C57 34 72 26 80 51 "
    "C71 75 58 67 46 55 C34 67 21 75 12 51 Z"
)
INFINITY_HOLE_LEFT = "M17 51 C24 61 31 59 41 51 C31 42 23 40 17 51 Z"
INFINITY_HOLE_RIGHT = "M51 51 C62 59 70 61 75 51 C69 40 61 42 51 51 Z"

STOPS = [(0.0, (0x00, 0x77, 0xFF)), (0.55, (0x00, 0xD8, 0xFF)), (1.0, (0x42, 0xF5, 0x9B))]


def parse_path(path: str) -> list[list[tuple[float, float]]]:
    """Closed sub-paths from absolute M/L/Q/C/Z commands."""
    tokens = re.findall(r"[A-Za-z]|-?\d*\.?\d+", path)
    subpaths: list[list[tuple[float, float]]] = []
    points: list[tuple[float, float]] = []
    i = 0
    command = None
    current = (0.0, 0.0)
    while i < len(tokens):
        token = tokens[i]
        if token.isalpha():
            command = token
            i += 1
            if command == "Z":
                if points:
                    subpaths.append(points)
                    points = []
            continue
        if command == "M":
            current = (float(tokens[i]), float(tokens[i + 1]))
            if points:
                subpaths.append(points)
            points = [current]
            i += 2
            command = "L"
        elif command == "L":
            current = (float(tokens[i]), float(tokens[i + 1]))
            points.append(current)
            i += 2
        elif command == "Q":
            control = (float(tokens[i]), float(tokens[i + 1]))
            end = (float(tokens[i + 2]), float(tokens[i + 3]))
            points.extend(quadratic(current, control, end))
            current = end
            i += 4
        elif command == "C":
            c1 = (float(tokens[i]), float(tokens[i + 1]))
            c2 = (float(tokens[i + 2]), float(tokens[i + 3]))
            end = (float(tokens[i + 4]), float(tokens[i + 5]))
            points.extend(cubic(current, c1, c2, end))
            current = end
            i += 6
        else:
            i += 1
    if points:
        subpaths.append(points)
    return subpaths


def quadratic(p0, p1, p2, steps=48):
    out = []
    for n in range(1, steps + 1):
        t = n / steps
        x = (1 - t) ** 2 * p0[0] + 2 * (1 - t) * t * p1[0] + t * t * p2[0]
        y = (1 - t) ** 2 * p0[1] + 2 * (1 - t) * t * p1[1] + t * t * p2[1]
        out.append((x, y))
    return out


def cubic(p0, p1, p2, p3, steps=64):
    out = []
    for n in range(1, steps + 1):
        t = n / steps
        mt = 1 - t
        x = mt**3 * p0[0] + 3 * mt * mt * t * p1[0] + 3 * mt * t * t * p2[0] + t**3 * p3[0]
        y = mt**3 * p0[1] + 3 * mt * mt * t * p1[1] + 3 * mt * t * t * p2[1] + t**3 * p3[1]
        out.append((x, y))
    return out


def gradient(size: int) -> Image.Image:
    """The product gradient, projected along the artwork's own axis."""
    image = Image.new("RGB", (size, size))
    pixels = image.load()
    # Axis from (2, 80) to (94, 17) of the 92x104 artwork.
    ax, ay = 2.0, 80.0
    bx, by = 94.0, 17.0
    dx, dy = bx - ax, by - ay
    length2 = dx * dx + dy * dy
    for y in range(size):
        for x in range(size):
            # Normalise the pixel back into artwork units.
            ux = x / size * 92.0
            uy = y / size * 104.0
            t = ((ux - ax) * dx + (uy - ay) * dy) / length2
            t = min(1.0, max(0.0, t))
            for index in range(len(STOPS) - 1):
                left, colour_a = STOPS[index]
                right, colour_b = STOPS[index + 1]
                if left <= t <= right:
                    span = right - left
                    k = 0.0 if span == 0 else (t - left) / span
                    pixels[x, y] = tuple(
                        int(colour_a[c] + (colour_b[c] - colour_a[c]) * k) for c in range(3)
                    )
                    break
    return image


def shield_mask(size: int, scale: float = 1.0, supersample: int = 4) -> Image.Image:
    """Anti-aliased mask of the shield outline at the given scale."""
    big = size * supersample
    k = big / 92.0
    offset_x = (big - 92 * k) / 2
    offset_y = (big - 104 * k) / 2
    mask = Image.new("L", (big, big), 0)
    draw = ImageDraw.Draw(mask)
    for subpath in parse_path(SHIELD):
        points = [
            (
                offset_x + (46 + (x - 46) * scale) * k,
                offset_y + (52 + (y - 52) * scale) * k,
            )
            for x, y in subpath
        ]
        draw.polygon(points, fill=255)
    return mask.resize((size, size), Image.LANCZOS)


def mark(size: int = 1024) -> Image.Image:
    """The final icon: gradient shield and ribbon, transparent everywhere else."""
    colour = gradient(size)
    outer = shield_mask(size, 1.0)
    inner = shield_mask(size, 0.84)

    canvas = Image.new("RGBA", (size, size), (0, 0, 0, 0))
    canvas.paste(colour, (0, 0), outer)
    # Clear the inside of the ring so the mark keeps its shape on any backdrop.
    canvas.paste((0, 0, 0, 0), (0, 0), inner)

    # The ribbon: one filled outline with two holes, cut from the same mask.
    big = size * 4
    k = big / 92.0
    offset_x = (big - 92 * k) / 2
    offset_y = (big - 104 * k) / 2

    def to_pixels(path):
        return [
            (offset_x + x * k, offset_y + y * k)
            for subpath in parse_path(path)
            for x, y in subpath
        ]

    ribbon = Image.new("L", (big, big), 0)
    ribbon_draw = ImageDraw.Draw(ribbon)
    ribbon_draw.polygon(to_pixels(INFINITY_OUTER), fill=255)
    for hole in (INFINITY_HOLE_LEFT, INFINITY_HOLE_RIGHT):
        ribbon_draw.polygon(to_pixels(hole), fill=0)
    ribbon = ribbon.resize((size, size), Image.LANCZOS)
    canvas.paste(colour, (0, 0), ribbon)
    return canvas


def square(icon: Image.Image, size: int) -> Image.Image:
    """A Windows tile: transparent around the mark, never a filled plate."""
    return icon.resize((size, size), Image.LANCZOS)


def font(size: int) -> ImageFont.FreeTypeFont:
    for candidate in (
        "/usr/share/fonts/truetype/dejavu/DejaVuSans-Bold.ttf",
        "/usr/share/fonts/truetype/liberation/LiberationSans-Bold.ttf",
    ):
        if os.path.exists(candidate):
            return ImageFont.truetype(candidate, size)
    return ImageFont.load_default()


def installer_images(icon: Image.Image) -> None:
    os.makedirs(INSTALLER_DIR, exist_ok=True)

    header = Image.new("RGB", (150, 57), (6, 18, 41))
    small = icon.resize((38, 38), Image.LANCZOS)
    header.paste(small, (8, 10), small)
    draw = ImageDraw.Draw(header)
    draw.text((52, 14), "ByMeVPN", font=font(15), fill=(234, 246, 255))
    draw.text((52, 33), "Защита сети", font=font(9), fill=(143, 166, 196))
    header.save(os.path.join(INSTALLER_DIR, "header.bmp"))

    sidebar = Image.new("RGB", (164, 314), (6, 18, 41))
    side_pixels = sidebar.load()
    for y in range(314):
        for x in range(164):
            glow = max(0.0, 1.0 - (((x - 30) ** 2 + (y - 40) ** 2) ** 0.5) / 210.0)
            side_pixels[x, y] = (
                int(6 + 18 * glow),
                int(18 + 46 * glow),
                int(41 + 58 * glow),
            )
    large = icon.resize((96, 96), Image.LANCZOS)
    sidebar.paste(large, (34, 92), large)
    draw = ImageDraw.Draw(sidebar)
    draw.text((22, 208), "ByMeVPN", font=font(19), fill=(234, 246, 255))
    draw.text((22, 236), "Быстрый и стабильный", font=font(9), fill=(143, 166, 196))
    draw.text((22, 250), "VPN для Windows", font=font(9), fill=(143, 166, 196))
    sidebar.save(os.path.join(INSTALLER_DIR, "sidebar.bmp"))


def main() -> None:
    os.makedirs(ICON_DIR, exist_ok=True)
    icon = mark(1024)
    icon.save(os.path.join(ICON_DIR, "icon.png"))
    icon.resize((256, 256), Image.LANCZOS).save(os.path.join(ICON_DIR, "128x128@2x.png"))
    for name, size in (
        ("32x32.png", 32),
        ("64x64.png", 64),
        ("128x128.png", 128),
    ):
        icon.resize((size, size), Image.LANCZOS).save(os.path.join(ICON_DIR, name))
    # Windows reads the .ico; it must carry every size Explorer and the taskbar use.
    icon.save(
        os.path.join(ICON_DIR, "icon.ico"),
        sizes=[(16, 16), (24, 24), (32, 32), (48, 48), (64, 64), (128, 128), (256, 256)],
    )
    for name, size in (
        ("Square30x30Logo.png", 30),
        ("Square44x44Logo.png", 44),
        ("Square71x71Logo.png", 71),
        ("Square89x89Logo.png", 89),
        ("Square107x107Logo.png", 107),
        ("Square142x142Logo.png", 142),
        ("Square150x150Logo.png", 150),
        ("Square284x284Logo.png", 284),
        ("Square310x310Logo.png", 310),
        ("StoreLogo.png", 50),
    ):
        square(icon, size).save(os.path.join(ICON_DIR, name))
    installer_images(icon)
    print("icons written")


if __name__ == "__main__":
    main()
