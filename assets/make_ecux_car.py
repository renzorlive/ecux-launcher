"""Renders the car on ECUX's Home (assets/ecux-car-<width>.png): a generic sedan in side view, nose left, with its
floor shadow and a soft glow, on a transparent background. Drawn 4x larger and scaled down, so every edge is smooth.

    python assets/make_ecux_car.py          (needs Pillow; the launcher itself only loads the PNGs)
"""
import math
import os

from PIL import Image, ImageChops, ImageDraw, ImageFilter

HERE = os.path.dirname(os.path.abspath(__file__))
WIDTHS = (300, 380, 460, 540)
SS = 4                                         # supersampling

PAINT_TOP, PAINT, PAINT_LOW = (104, 140, 196), (52, 82, 128), (20, 30, 48)
GLASS_TOP, GLASS_LOW = (30, 44, 68), (7, 11, 20)
FRONT_WHEEL, REAR_WHEEL, WHEEL_Y, WHEEL_R = 0.205, 0.80, 0.226, 0.074

BODY = [(0.015, 0.212), (0.0, 0.19), (0.004, 0.158), (0.03, 0.14), (0.12, 0.128), (0.275, 0.112),
        (0.335, 0.08), (0.405, 0.047), (0.47, 0.036), (0.56, 0.035), (0.63, 0.045), (0.705, 0.08),
        (0.745, 0.098), (0.85, 0.104), (0.95, 0.108), (0.985, 0.13), (0.995, 0.17), (0.99, 0.21)]
GLASS = [(0.298, 0.110), (0.345, 0.079), (0.41, 0.052), (0.47, 0.043), (0.56, 0.042), (0.625, 0.051),
         (0.688, 0.083), (0.712, 0.101), (0.50, 0.107)]


def spline(pts, n=10, closed=True):
    """Catmull-Rom through the points: smooth curves instead of corners."""
    out, k = [], len(pts)
    rng = range(k) if closed else range(k - 1)
    for i in rng:
        p0, p1, p2, p3 = (pts[(i + j) % k] if closed else pts[max(0, min(k - 1, i + j))] for j in (-1, 0, 1, 2))
        for s in range(n):
            t = s / n
            out.append(tuple(0.5 * (2 * b + (-a + c) * t + (2 * a - 5 * b + 4 * c - d) * t * t
                                    + (-a + 3 * b - 3 * c + d) * t ** 3) for a, b, c, d in zip(p0, p1, p2, p3)))
    return out


def vgrad(size, y0, y1, stops):
    """Vertical gradient between rows y0 and y1 through the colour stops [(t, rgb)]."""
    w, h = size
    img = Image.new("RGB", size)
    d = ImageDraw.Draw(img)
    for y in range(h):
        t = min(1, max(0, (y - y0) / max(1, y1 - y0)))
        for (ta, ca), (tb, cb) in zip(stops, stops[1:]):
            if ta <= t <= tb:
                u = (t - ta) / max(1e-6, tb - ta)
                d.line([(0, y), (w, y)], fill=tuple(round(a + (b - a) * u) for a, b in zip(ca, cb)))
                break
    return img


def render(width):
    W = width * SS
    cw = W / 1.16                              # the car's length; the rest is room for the glow and shadow
    ox, oy = (W - cw) / 2, cw * 0.03
    H = int(cw * 0.40)

    def P(pts):
        return [(ox + x * cw, oy + y * cw) for x, y in pts]

    img = Image.new("RGBA", (W, H), (0, 0, 0, 0))
    ground = oy + 0.30 * cw

    # glow behind the car and the floor it stands on
    glow = Image.new("L", (W, H), 0)
    ImageDraw.Draw(glow).ellipse([ox + 0.02 * cw, ground - 0.17 * cw, ox + 0.98 * cw, ground + 0.06 * cw], fill=120)
    glow = glow.filter(ImageFilter.GaussianBlur(cw * 0.06))
    img.paste(Image.new("RGBA", (W, H), (43, 90, 168, 255)), (0, 0), glow)
    floor = Image.new("L", (W, H), 0)
    ImageDraw.Draw(floor).line([(ox + 0.05 * cw, ground), (ox + 0.95 * cw, ground)], fill=110, width=max(1, SS))
    fade = Image.linear_gradient("L").rotate(90, expand=True).resize((W, H))
    fade = ImageChops.multiply(fade, fade.transpose(Image.FLIP_LEFT_RIGHT)).point(lambda v: min(255, v * 4))
    img.paste(Image.new("RGBA", (W, H), (120, 150, 200, 255)), (0, 0), ImageChops.multiply(floor, fade))

    # shadow on the floor, darker right under the tyres
    sh = Image.new("L", (W, H), 0)
    d = ImageDraw.Draw(sh)
    d.ellipse([ox + 0.03 * cw, ground - 0.022 * cw, ox + 0.97 * cw, ground + 0.022 * cw], fill=210)
    for cx in (FRONT_WHEEL, REAR_WHEEL):
        d.ellipse([ox + (cx - 0.09) * cw, ground - 0.012 * cw, ox + (cx + 0.09) * cw, ground + 0.012 * cw], fill=255)
    sh = sh.filter(ImageFilter.GaussianBlur(cw * 0.012))
    img.paste(Image.new("RGBA", (W, H), (2, 4, 8, 255)), (0, 0), sh)

    # body: outline with the wheel arches cut out, shaded from a lit shoulder to a dark sill
    ar = WHEEL_R + 0.012
    outline = spline(BODY, closed=False) + [(0.99, 0.212), (REAR_WHEEL + ar, 0.214)]
    outline += [(REAR_WHEEL + ar * math.cos(math.radians(a)), WHEEL_Y - ar * math.sin(math.radians(a)))
                for a in range(0, 181, 6)]
    outline += [(FRONT_WHEEL + ar, 0.216)]
    outline += [(FRONT_WHEEL + ar * math.cos(math.radians(a)), WHEEL_Y - ar * math.sin(math.radians(a)))
                for a in range(0, 181, 6)]
    outline += [(0.015, 0.214)]
    mask = Image.new("L", (W, H), 0)
    ImageDraw.Draw(mask).polygon(P(outline), fill=255)
    y = lambda v: oy + v * cw                                               # noqa: E731
    body = vgrad((W, H), y(0.035), y(0.215), [(0, PAINT_TOP), (0.42, PAINT), (0.62, PAINT), (1, PAINT_LOW)])
    img.paste(body, (0, 0), mask)
    # shoulder line catching the light, sill in shade
    hl = Image.new("L", (W, H), 0)
    ImageDraw.Draw(hl).line(P(spline([(0.03, 0.141), (0.15, 0.130), (0.30, 0.120), (0.50, 0.116), (0.72, 0.111),
                                      (0.88, 0.111), (0.975, 0.123)], closed=False)), fill=150, width=int(cw * 0.004))
    hl = ImageChops.multiply(hl.filter(ImageFilter.GaussianBlur(cw * 0.002)), mask)
    img.paste(Image.new("RGBA", (W, H), (190, 214, 245, 255)), (0, 0), hl)
    sill = Image.new("L", (W, H), 0)
    ImageDraw.Draw(sill).polygon(P([(0.0, 0.192), (0.3, 0.198), (0.7, 0.198), (1.0, 0.192), (1.0, 0.23), (0.0, 0.23)]),
                                 fill=120)
    img.paste(Image.new("RGBA", (W, H), (6, 9, 16, 255)), (0, 0),
              ImageChops.multiply(sill.filter(ImageFilter.GaussianBlur(cw * 0.006)), mask))

    # glass, with a window frame, a B-pillar and a reflection
    gm = Image.new("L", (W, H), 0)
    ImageDraw.Draw(gm).polygon(P(spline(GLASS, n=8)), fill=255)
    frame = gm.filter(ImageFilter.MaxFilter(int(cw * 0.006) | 1))
    img.paste(Image.new("RGBA", (W, H), (12, 18, 30, 255)), (0, 0), frame)
    img.paste(vgrad((W, H), y(0.04), y(0.11), [(0, GLASS_TOP), (1, GLASS_LOW)]), (0, 0), gm)
    refl = Image.new("L", (W, H), 0)
    ImageDraw.Draw(refl).polygon(P([(0.335, 0.104), (0.375, 0.077), (0.415, 0.058), (0.445, 0.058), (0.395, 0.104)]),
                                 fill=70)
    img.paste(Image.new("RGBA", (W, H), (170, 200, 240, 255)), (0, 0), ImageChops.multiply(refl, gm))
    ImageDraw.Draw(img).line(P([(0.517, 0.044), (0.513, 0.107)]), fill=PAINT_LOW, width=int(cw * 0.008))

    # door shut lines and handles
    d = ImageDraw.Draw(img)
    for x0, y0, x1, y1 in ((0.335, 0.116, 0.338, 0.205), (0.517, 0.111, 0.521, 0.209), (0.705, 0.106, 0.701, 0.204)):
        d.line(P([(x0, y0), (x1, y1)]), fill=(14, 20, 32, 255), width=max(1, int(cw * 0.0022)))
    for hx in (0.44, 0.625):
        d.rounded_rectangle([*P([(hx, 0.1265)])[0], *P([(hx + 0.034, 0.1305)])[0]], radius=cw * 0.002,
                            fill=(150, 178, 215, 255))

    # lights, with a little bloom
    for pts, col in (([(0.006, 0.156), (0.03, 0.146), (0.07, 0.141), (0.078, 0.146), (0.03, 0.158), (0.012, 0.164)],
                      (225, 246, 255)),
                     ([(0.952, 0.121), (0.99, 0.129), (0.994, 0.144), (0.958, 0.137)], (255, 52, 74))):
        lm = Image.new("L", (W, H), 0)
        ImageDraw.Draw(lm).polygon(P(spline(pts, n=6)), fill=255)
        img.paste(Image.new("RGBA", (W, H), (*col, 255)), (0, 0), lm.filter(ImageFilter.GaussianBlur(cw * 0.008))
                  .point(lambda v: v // 2))
        img.paste(Image.new("RGBA", (W, H), (*col, 255)), (0, 0), lm)

    # wheels: tyre, a five double-spoke rim, hub
    d = ImageDraw.Draw(img)
    for cx in (FRONT_WHEEL, REAR_WHEEL):
        X, Y = ox + cx * cw, oy + WHEEL_Y * cw
        R = WHEEL_R * cw
        d.ellipse([X - R, Y - R, X + R, Y + R], fill=(9, 11, 15, 255))
        d.ellipse([X - R * 0.93, Y - R * 0.93, X + R * 0.93, Y + R * 0.93], outline=(24, 28, 36, 255),
                  width=max(1, int(R * 0.04)))
        rr = R * 0.68
        d.ellipse([X - rr, Y - rr, X + rr, Y + rr], fill=(150, 160, 176, 255))
        d.ellipse([X - rr * 0.9, Y - rr * 0.9, X + rr * 0.9, Y + rr * 0.9], fill=(30, 35, 45, 255))
        for k in range(5):
            for off in (-7, 7):
                a = math.radians(90 + k * 72 + off)
                d.line([(X + rr * 0.18 * math.cos(a), Y - rr * 0.18 * math.sin(a)),
                        (X + rr * 0.9 * math.cos(a), Y - rr * 0.9 * math.sin(a))],
                       fill=(178, 188, 204, 255), width=max(2, int(R * 0.09)))
        d.ellipse([X - rr * 0.24, Y - rr * 0.24, X + rr * 0.24, Y + rr * 0.24], fill=(196, 204, 216, 255))
        d.ellipse([X - rr * 0.1, Y - rr * 0.1, X + rr * 0.1, Y + rr * 0.1], fill=(60, 68, 82, 255))

    return img.resize((width, H // SS), Image.LANCZOS)


if __name__ == "__main__":
    for w in WIDTHS:
        p = os.path.join(HERE, f"ecux-car-{w}.png")
        render(w).save(p, optimize=True)
        print(p, os.path.getsize(p))
