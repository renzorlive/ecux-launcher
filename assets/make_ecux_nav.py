"""Renders ECUX's sidebar icons (assets/nav-<name>-<state>.png): one line style, 18 px, drawn 4x larger and scaled
down. States: "off" (muted, like the nav text) and "on" (the selected page's blue).

    python assets/make_ecux_nav.py          (needs Pillow; the launcher only loads the PNGs)
"""
import os

from PIL import Image, ImageDraw

HERE = os.path.dirname(os.path.abspath(__file__))
SIZE, SS = 18, 4
COLOURS = {"off": (148, 161, 181), "on": (96, 165, 250)}


def icon(name, rgb):
    S = SIZE * SS
    img = Image.new("RGBA", (S, S), (0, 0, 0, 0))
    d = ImageDraw.Draw(img)
    c, w = (*rgb, 255), int(1.6 * SS)

    def p(x, y):
        return x * SS, y * SS
    if name == "home":                                   # a house: roof and walls, a door
        d.line([p(2.5, 8.5), p(9, 3), p(15.5, 8.5)], fill=c, width=w, joint="curve")
        d.line([p(4.5, 7.5), p(4.5, 15), p(13.5, 15), p(13.5, 7.5)], fill=c, width=w, joint="curve")
        d.line([p(7.8, 15), p(7.8, 11), p(10.2, 11), p(10.2, 15)], fill=c, width=w, joint="curve")
    elif name == "settings":                             # three sliders
        for y, k in ((4.5, 11.5), (9, 6), (13.5, 10)):
            d.line([p(2.5, y), p(15.5, y)], fill=c, width=w)
            r = 2.0                                      # a ring knob: the line doesn't run through it
            d.ellipse([p(k - r, y - r), p(k + r, y + r)], fill=(0, 0, 0, 0))
            d.ellipse([p(k - r, y - r), p(k + r, y + r)], outline=c, width=w)
    elif name == "activity":                             # a pulse
        d.line([p(1.5, 9.5), p(5, 9.5), p(7, 4), p(10.5, 15), p(12.5, 9.5), p(16.5, 9.5)], fill=c, width=w,
               joint="curve")
    return img.resize((SIZE, SIZE), Image.LANCZOS)


if __name__ == "__main__":
    for name in ("home", "settings", "activity"):
        for state, rgb in COLOURS.items():
            p = os.path.join(HERE, f"nav-{name}-{state}.png")
            icon(name, rgb).save(p, optimize=True)
            print(p)
