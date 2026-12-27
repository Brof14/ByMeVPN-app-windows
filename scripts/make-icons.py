#!/usr/bin/env python3
"""Builds every Windows icon and installer image from the ByMeVPN artwork.

The source is ui/assets/byme-logo.png: the round winter mascot badge. Run this
script from the repository root after changing the artwork:

    python3 scripts/make-icons.py
"""
from __future__ import annotations

import os

from PIL import Image, ImageDraw, ImageFont

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
ICON_DIR = os.path.join(ROOT, "src-tauri", "icons")
INSTALLER_DIR = os.path.join(ICON_DIR, "installer")
SOURCE = os.path.join(ROOT, "ui", "assets", "byme-logo.png")
NAVY = (6, 18, 41)


def artwork(size: int) -> Image.Image:
    """Round badge on a transparent square, anti-aliased at the target size."""
    image = Image.open(SOURCE).convert("RGBA").resize((size, size), Image.LANCZOS)
    mask = Image.new("L", (size, size), 0)
    ImageDraw.Draw(mask).ellipse((0, 0, size - 1, size - 1), fill=255)
    image.putalpha(mask)
    return image


def font(size: int) -> ImageFont.FreeTypeFont:
    for name in ("Roboto-Variable.ttf",):
        path = os.path.join(ROOT, "ui", "assets", "fonts", name)
        if os.path.exists(path):
            return ImageFont.truetype(path, size)
    for path in (
        "/usr/share/fonts/truetype/dejavu/DejaVuSans-Bold.ttf",
        "/usr/share/fonts/truetype/liberation/LiberationSans-Bold.ttf",
    ):
        if os.path.exists(path):
            return ImageFont.truetype(path, size)
    return ImageFont.load_default()


def installer_images(icon: Image.Image) -> None:
    os.makedirs(INSTALLER_DIR, exist_ok=True)

    header = Image.new("RGB", (150, 57), NAVY)
    small = icon.resize((42, 42), Image.LANCZOS)
    header.paste(small, (8, 7), small)
    draw = ImageDraw.Draw(header)
    draw.text((58, 14), "ByMeVPN", font=font(16), fill=(236, 248, 255))
    header.save(os.path.join(INSTALLER_DIR, "header.bmp"))

    sidebar = Image.new("RGB", (164, 314), NAVY)
    big = icon.resize((112, 112), Image.LANCZOS)
    sidebar.paste(big, ((164 - big.width) // 2, 78), big)
    draw = ImageDraw.Draw(sidebar)
    draw.text((30, 214), "ByMeVPN", font=font(20), fill=(236, 248, 255))
    draw.text((26, 246), "Быстрый VPN", font=font(10), fill=(158, 180, 212))
    draw.text((26, 262), "для Windows", font=font(10), fill=(158, 180, 212))
    sidebar.save(os.path.join(INSTALLER_DIR, "sidebar.bmp"))


def main() -> None:
    os.makedirs(ICON_DIR, exist_ok=True)
    icon = artwork(1024)
    icon.save(os.path.join(ICON_DIR, "icon.png"))
    icon.resize((256, 256), Image.LANCZOS).save(os.path.join(ICON_DIR, "128x128@2x.png"))
    for name, size in (
        ("32x32.png", 32),
        ("64x64.png", 64),
        ("128x128.png", 128),
    ):
        icon.resize((size, size), Image.LANCZOS).save(os.path.join(ICON_DIR, name))
    icon.save(
        os.path.join(ICON_DIR, "icon.ico"),
        format="ICO",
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
        icon.resize((size, size), Image.LANCZOS).save(os.path.join(ICON_DIR, name))
    try:
        icon.resize((512, 512), Image.LANCZOS).save(os.path.join(ICON_DIR, "icon.icns"))
    except Exception:
        pass
    installer_images(icon)
    print("icons written")


if __name__ == "__main__":
    main()
