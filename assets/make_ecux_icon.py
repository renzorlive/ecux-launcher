#!/usr/bin/env python3
"""Draws ECUX's icon: an X of two crossing signal traces (blue and cyan) with ECU pin nodes on a dark rounded
square. Writes assets/ecux.png (256 px), assets/ecux-40.png (sidebar) and assets/ecux.ico (16-256 px).

    python assets/make_ecux_icon.py
"""
import os

from PIL import Image, ImageDraw

HERE = os.path.dirname(os.path.abspath(__file__))
S = 1024  # draw large, scale down for crisp small sizes


def lerp(a, b, t):
    return tuple(round(x + (y - x) * t) for x, y in zip(a, b))


def draw():
    img = Image.new("RGBA", (S, S), (0, 0, 0, 0))
    grad = Image.new("RGBA", (S, S))
    gd = ImageDraw.Draw(grad)
    top, bottom = (22, 30, 48), (9, 13, 22)
    for y in range(S):
        gd.line([(0, y), (S, y)], fill=lerp(top, bottom, y / (S - 1)) + (255,))
    mask = Image.new("L", (S, S), 0)
    ImageDraw.Draw(mask).rounded_rectangle([24, 24, S - 24, S - 24], radius=220, fill=255)
    img.paste(grad, (0, 0), mask)
    d = ImageDraw.Draw(img)
    # thin inner rim
    d.rounded_rectangle([40, 40, S - 40, S - 40], radius=205, outline=(255, 255, 255, 28), width=6)
    lo, hi = 300, S - 300
    w = 92
    blue, cyan = (59, 130, 246, 255), (34, 211, 238, 255)
    d.line([(lo, lo), (hi, hi)], fill=blue, width=w)
    d.line([(lo, hi), (hi, lo)], fill=cyan, width=w)
    # round caps + pin nodes at the four ends
    for (x, y), col in (((lo, lo), blue), ((hi, hi), blue), ((lo, hi), cyan), ((hi, lo), cyan)):
        r = w // 2
        d.ellipse([x - r, y - r, x + r, y + r], fill=col)
        r2 = 70
        nx, ny = x + (-1 if x < S / 2 else 1) * 95, y + (-1 if y < S / 2 else 1) * 95
        d.ellipse([nx - r2, ny - r2, nx + r2, ny + r2], fill=(9, 13, 22, 255), outline=col, width=30)
    # centre junction
    r = 64
    c = S // 2
    d.ellipse([c - r, c - r, c + r, c + r], fill=(232, 237, 245, 255))
    return img


def main():
    big = draw()
    big.resize((256, 256), Image.LANCZOS).save(os.path.join(HERE, "ecux.png"))
    big.resize((40, 40), Image.LANCZOS).save(os.path.join(HERE, "ecux-40.png"))
    big.save(os.path.join(HERE, "ecux.ico"), sizes=[(16, 16), (24, 24), (32, 32), (48, 48), (64, 64), (128, 128),
                                                     (256, 256)])


if __name__ == "__main__":
    main()
