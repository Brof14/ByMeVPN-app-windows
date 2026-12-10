"""Build the app icon and NSIS installer art from the ByMeVPN shield emblem.

The real brand mark is the 3D shield in ui/assets/byme-connect-shield.png, not
the flat vector copy. This script removes its white background, places it on a
dark rounded tile and writes every file the Windows bundle needs:
src-tauri/icons/* and src-tauri/icons/installer/*.bmp.

Run from the repository root: python scripts/build-brand-assets.py
The build only needs Pillow.
"""

from pathlib import Path

from PIL import Image, ImageDraw, ImageFont

ROOT = Path(__file__).resolve().parent.parent
SOURCE = ROOT / "ui/assets/byme-connect-shield.png"
ICONS = ROOT / "src-tauri/icons"
INSTALLER = ICONS / "installer"
FONT = ROOT / "ui/assets/fonts/Roboto-Variable.ttf"

NAVY = (6, 18, 41, 255)
NAVY_LIGHT = (11, 34, 66, 255)


def emblem() -> Image.Image:
    """The shield with the white studio background removed."""
    image = Image.open(SOURCE).convert("RGBA")
    width, height = image.size
    for corner in ((0, 0), (width - 1, 0), (0, height - 1), (width - 1, height - 1)):
        ImageDraw.floodfill(image, corner, (0, 0, 0, 0), thresh=48)
    box = image.getchannel("A").point(lambda value: 255 if value > 8 else 0).getbbox()
    if box is None:
        raise SystemExit("the shield emblem could not be isolated")
    return image.crop(box)


def tile(mark: Image.Image, size: int) -> Image.Image:
    """A square icon: rounded dark tile with the emblem inside."""
    canvas = Image.new("RGBA", (size, size), (0, 0, 0, 0))
    draw = ImageDraw.Draw(canvas)
    draw.rounded_rectangle(
        (0, 0, size - 1, size - 1), radius=int(size * 0.22), fill=NAVY
    )
    # A faint vertical gradient keeps the tile from reading as a flat square
    # without adding a second visible edge.
    column = Image.new("RGBA", (1, size))
    for y in range(size):
        blend = y / max(size - 1, 1)
        color = tuple(
            int(NAVY_LIGHT[i] + (NAVY[i] - NAVY_LIGHT[i]) * blend) for i in range(3)
        )
        column.putpixel((0, y), (*color, 255))
    gradient = column.resize((size, size))
    mask = Image.new("L", (size, size), 0)
    ImageDraw.Draw(mask).rounded_rectangle(
        (0, 0, size - 1, size - 1), radius=int(size * 0.22), fill=255
    )
    canvas.paste(gradient, (0, 0), mask)
    inner = int(size * 0.78)
    scaled = mark.copy()
    scaled.thumbnail((inner, inner), Image.LANCZOS)
    canvas.alpha_composite(
        scaled,
        ((size - scaled.width) // 2, (size - scaled.height) // 2),
    )
    return canvas


def save(name: str, image: Image.Image) -> None:
    image.save(ICONS / name, "PNG")


def main() -> None:
    mark = emblem()
    base = tile(mark, 1024)

    save("icon.png", base)
    save("128x128@2x.png", base.resize((256, 256), Image.LANCZOS))
    save("128x128.png", base.resize((128, 128), Image.LANCZOS))
    save("64x64.png", base.resize((64, 64), Image.LANCZOS))
    save("32x32.png", base.resize((32, 32), Image.LANCZOS))
    save("Square30x30Logo.png", base.resize((30, 30), Image.LANCZOS))
    save("Square44x44Logo.png", base.resize((44, 44), Image.LANCZOS))
    save("Square71x71Logo.png", base.resize((71, 71), Image.LANCZOS))
    save("Square89x89Logo.png", base.resize((89, 89), Image.LANCZOS))
    save("Square107x107Logo.png", base.resize((107, 107), Image.LANCZOS))
    save("Square142x142Logo.png", base.resize((142, 142), Image.LANCZOS))
    save("Square150x150Logo.png", base.resize((150, 150), Image.LANCZOS))
    save("Square284x284Logo.png", base.resize((284, 284), Image.LANCZOS))
    save("Square310x310Logo.png", base.resize((310, 310), Image.LANCZOS))
    save("StoreLogo.png", base.resize((50, 50), Image.LANCZOS))
    base.save(
        ICONS / "icon.ico",
        format="ICO",
        sizes=[(16, 16), (24, 24), (32, 32), (48, 48), (64, 64), (128, 128), (256, 256)],
    )

    INSTALLER.mkdir(exist_ok=True)
    font = ImageFont.truetype(str(FONT), 15)

    # NSIS header: 150 x 57, sits at the top of every installer page.
    header = Image.new("RGB", (150, 57), NAVY[:3])
    header_mark = mark.copy()
    header_mark.thumbnail((44, 44), Image.LANCZOS)
    header.paste(header_mark, (8, (57 - header_mark.height) // 2), header_mark)
    ImageDraw.Draw(header).text(
        (60, 20), "ByMeVPN", font=font, fill=(236, 248, 255)
    )
    header.save(INSTALLER / "header.bmp", "BMP")

    # Welcome/Finish sidebar: 164 x 314.
    sidebar = Image.new("RGB", (164, 314), NAVY[:3])
    sidebar_draw = ImageDraw.Draw(sidebar)
    sidebar_draw.rectangle((0, 0, 164, 6), fill=(46, 233, 184))
    big = mark.copy()
    big.thumbnail((120, 120), Image.LANCZOS)
    sidebar.paste(big, ((164 - big.width) // 2, 86), big)
    label = ImageFont.truetype(str(FONT), 20)
    sidebar_draw.text((24, 232), "ByMeVPN", font=label, fill=(236, 248, 255))
    small = ImageFont.truetype(str(FONT), 11)
    sidebar_draw.text((24, 262), "Защита для Windows", font=small, fill=(158, 180, 212))
    sidebar.save(INSTALLER / "sidebar.bmp", "BMP")


if __name__ == "__main__":
    main()
