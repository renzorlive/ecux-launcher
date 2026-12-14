"""ECUX Launcher's Home ("garage"): the car first, then whether everything is ready, what was last read from the car
and updates; the rarely used tools fold away under Maintenance.

Built in place of OpenCAFDMap's Home (openlauncher.py calls build() when ocm/brand.py sets HOME), with the same
widgets and attributes the rest of the launcher drives (Start E-Sys, update buttons, status values, latest log
line), so OpenCAFDMap's own logic keeps working unchanged underneath."""
import csv
import datetime
import glob
import gzip
import math
import os
import re
import tkinter as tk
from tkinter import font as tkfont
from tkinter import ttk

import config
import esys_targets
import ui_theme as ui
import updater

C = ui.C
BODY = {"LIM": "Sedan", "TOU": "Touring", "CPE": "Coupé", "CAB": "Convertible", "GC": "Gran Coupé", "SAV": "SAV",
        "SAC": "SAC", "HC": "Hatch", "GT": "Gran Turismo", "RDS": "Roadster", "COMBI": "Touring"}
KINDS = (("_SVT_SOLL", "SVT target"), ("_SVT_IST", "SVT actual"), ("_FA", "FA"))


# ------------------------------------------------------------------ the car, from the latest backups
def _typekey(tk_code):
    p = os.path.join(config.ROOT, "data", "fa", "typekeys.tsv.gz")
    try:
        with gzip.open(p, "rt", encoding="utf-8") as f:
            for r in csv.DictReader(f, delimiter="\t"):
                if r.get("typekey") == tk_code:
                    return r
    except OSError:
        pass
    return {}


def _home(cfg):
    try:
        return config.esys_properties(cfg).get("Path.Home", "")
    except Exception:  # noqa: BLE001 - no E-Sys yet
        return ""


def backups(cfg, limit=6):
    """Newest FA / SVT files in E-Sys's FA\\FABak and SVT\\SVTBak: [(kind, path, mtime)]."""
    home = _home(cfg)
    if not home:
        return []
    files = []
    for sub in ("FA/FABak", "SVT/SVTBak"):
        for p in glob.glob(os.path.join(home, sub, "*.xml")):
            stem = os.path.splitext(os.path.basename(p))[0].upper()
            kind = next((k for suf, k in KINDS if stem.endswith(suf)), "FA" if sub.startswith("FA") else "SVT")
            try:
                files.append((kind, p, os.path.getmtime(p)))
            except OSError:
                pass
    return sorted(files, key=lambda x: -x[2])[:limit]


def car(cfg):
    """What ECUX knows about the car: from the newest FA backup (type key, VIN), the type key table (model, body,
    engine) and the newest SVT (ECU count). Falls back to the main series in Settings."""
    out = {"series": cfg.get("series", ""), "chassis": "", "model": "", "vin7": "", "fa_time": None, "ecus": 0}
    chs = esys_targets.SERIES_CHASSIS.get(out["series"]) or []
    out["chassis"] = chs[0] if chs else out["series"]
    files = backups(cfg, limit=200)
    fa = next((f for f in files if f[0] == "FA"), None)
    if fa:
        try:
            s = open(fa[1], encoding="utf-8", errors="replace").read()
        except OSError:
            s = ""
        tkc = re.search(r"<(?:\w+:)?typeKey[^>]*>\s*([0-9A-Z]{4})", s) or re.search(r'typeKey="([0-9A-Z]{4})"', s)
        vin = re.search(r"[A-HJ-NPR-Z0-9]{17}", os.path.basename(fa[1]))
        row = _typekey(tkc.group(1)) if tkc else {}
        if row:
            out["chassis"] = row.get("series") or out["chassis"]
            out["series"] = row.get("main_series") or out["series"]
            body = BODY.get((row.get("body") or "").upper(), row.get("body") or "")
            model = re.sub(r"(\d)([DIEX])\b", lambda m: m.group(1) + m.group(2).lower(), row.get("model", ""))
            model = model.replace("XDRIVE", "xDrive").replace("SDRIVE", "sDrive")
            out["model"] = " ".join(x for x in (model, body) if x)
            out["engine"], out["market"], out["drive"] = row.get("engine", ""), row.get("market", ""), row.get("drive", "")
            out["typekey"] = tkc.group(1)
        if vin:
            out["vin7"] = vin.group(0)[-7:]
        out["fa_time"] = fa[2]
    svt = next((f for f in files if f[0] == "SVT actual"), None)
    if svt:
        try:
            out["ecus"] = len(re.findall(r"<(?:\w+:)?ecu[ >]", open(svt[1], encoding="utf-8", errors="replace").read()))
        except OSError:
            pass
    return out


def when(ts):
    d = datetime.datetime.fromtimestamp(ts)
    today = datetime.date.today()
    if d.date() == today:
        return f"today {d:%H:%M}"
    if d.date() == today - datetime.timedelta(days=1):
        return f"yesterday {d:%H:%M}"
    return f"{d:%d %b %Y}"


# ------------------------------------------------------------------ drawing
def _hex(c):
    return tuple(int(c[i:i + 2], 16) for i in (1, 3, 5))


def _mix(a, b, t):
    a, b = _hex(a), _hex(b)
    return "#%02x%02x%02x" % tuple(round(x + (y - x) * t) for x, y in zip(a, b))


def _arch(cx, cy, r, a0, a1, n=18):
    return [(cx + r * math.cos(math.radians(a0 + (a1 - a0) * i / n)),
             cy - r * math.sin(math.radians(a0 + (a1 - a0) * i / n))) for i in range(n + 1)]


def draw_car(cv, x0, ground, w, paint):
    """A generic sedan in side view, nose left: light from the top left, a soft floor shadow, glass, wheels.
    (x0, ground): front bottom; w: overall length in px."""
    def P(pts):
        return [v for x, y in pts for v in (x0 + x * w, ground - (0.30 - y) * w)]
    light, dark = _mix(paint, "#ffffff", 0.28), _mix(paint, "#000000", 0.45)
    # floor shadow: soft, wider than the car
    for i in range(8):
        t = 1 - i / 7                       # outer (faint) to inner (dark)
        cv.create_oval(x0 + w * (0.04 - 0.05 * t), ground - w * (0.008 + 0.01 * t), x0 + w * (0.96 + 0.05 * t),
                       ground + w * (0.008 + 0.01 * t), fill=_mix("#04060a", "#1b2d4d", 0.25 + 0.6 * t), outline="")
    rw, fw = 0.80, 0.205                  # wheel centres (x), radius below
    r = 0.074
    body = [(0.015, 0.212), (0.0, 0.19), (0.004, 0.158), (0.03, 0.14), (0.12, 0.128), (0.275, 0.112),
            (0.335, 0.08), (0.405, 0.047), (0.47, 0.036), (0.56, 0.035), (0.63, 0.045), (0.705, 0.08),
            (0.745, 0.098), (0.85, 0.104), (0.95, 0.108), (0.985, 0.13), (0.995, 0.17), (0.99, 0.21)]
    body += [(0.90, 0.214)] + _arch(rw, 0.226, r + 0.014, 0, 180) + [(0.70, 0.216), (0.30, 0.216)] \
        + _arch(fw, 0.226, r + 0.014, 0, 180) + [(0.11, 0.214)]
    cv.create_polygon(P(body), fill=paint, outline="", smooth=True, splinesteps=12)
    # lower body in shade, shoulder catching the light
    cv.create_polygon(P([(0.02, 0.188), (0.12, 0.192), (0.30, 0.196), (0.70, 0.196), (0.90, 0.194), (0.99, 0.19),
                         (0.99, 0.21), (0.90, 0.214), (0.70, 0.216), (0.30, 0.216), (0.11, 0.214), (0.015, 0.212)]),
                      fill=dark, outline="", smooth=True)
    cv.create_line(P([(0.03, 0.142), (0.15, 0.131), (0.30, 0.121), (0.50, 0.117), (0.72, 0.112), (0.88, 0.112),
                      (0.975, 0.124)]), fill=light, width=max(1, w * 0.004), smooth=True)
    # glass (greenhouse) with a reflection
    glass = [(0.295, 0.110), (0.345, 0.078), (0.41, 0.051), (0.47, 0.042), (0.56, 0.041), (0.625, 0.05),
             (0.69, 0.083), (0.715, 0.101), (0.50, 0.106)]
    cv.create_polygon(P(glass), fill="#070b14", outline="#0d1322", width=max(2, w * 0.006), smooth=True)
    cv.create_polygon(P([(0.33, 0.104), (0.37, 0.078), (0.41, 0.06), (0.43, 0.06), (0.39, 0.104)]),
                      fill=_mix("#0a1220", "#9fb7dd", 0.22), outline="", smooth=True)
    cv.create_line(P([(0.515, 0.043), (0.512, 0.106)]), fill=paint, width=max(2, w * 0.008))   # B-pillar
    # door shut lines and handle
    for xs in ((0.33, 0.115, 0.335, 0.205), (0.515, 0.11, 0.52, 0.21), (0.705, 0.106, 0.70, 0.205)):
        cv.create_line(P([(xs[0], xs[1]), (xs[2], xs[3])]), fill=dark, width=1)
    for hx in (0.44, 0.62):
        cv.create_line(P([(hx, 0.128), (hx + 0.035, 0.128)]), fill=light, width=max(1, w * 0.004))
    # lights
    cv.create_polygon(P([(0.008, 0.155), (0.06, 0.142), (0.075, 0.147), (0.02, 0.163)]), fill="#d9f3ff",
                      outline="", smooth=True)
    cv.create_polygon(P([(0.955, 0.122), (0.992, 0.13), (0.994, 0.145), (0.96, 0.138)]), fill="#ff3b4e",
                      outline="", smooth=True)
    # wheels: tyre, rim, spokes, hub
    for cx in (fw, rw):
        X, Y = x0 + cx * w, ground - (0.30 - 0.226) * w
        R = r * w
        cv.create_oval(X - R, Y - R, X + R, Y + R, fill="#07090d", outline="")
        rr = R * 0.66
        cv.create_oval(X - rr, Y - rr, X + rr, Y + rr, fill="#8b95a7", outline="#c5ccd8")
        for k in range(5):
            a = math.radians(90 + k * 72)
            cv.create_line(X, Y, X + rr * 0.92 * math.cos(a), Y - rr * 0.92 * math.sin(a), fill="#3a4252",
                           width=max(2, R * 0.16))
        cv.create_oval(X - rr * 0.2, Y - rr * 0.2, X + rr * 0.2, Y + rr * 0.2, fill="#c5ccd8", outline="")


# ------------------------------------------------------------------ Home
def _fonts(app):
    fams = set(tkfont.families(app))
    disp = next((f for f in ("Segoe UI Variable Display", "Segoe UI Semibold", "Segoe UI") if f in fams), "TkDefaultFont")
    text = next((f for f in ("Segoe UI Variable Text", "Segoe UI") if f in fams), "TkDefaultFont")
    return {"hero": (disp, 46, "bold"), "model": (disp, 15), "meta": (text, 10), "small": (text, 9),
            "h": (disp, 13, "bold"), "step": (text, 9), "value": (disp, 12, "bold")}


def _styles(app):
    st = ttk.Style(app)
    for name, fg in (("BgOk.TLabel", C["ok"]), ("BgWarn.TLabel", C["warn"]), ("BgBad.TLabel", C["bad"]),
                     ("BgMuted.TLabel", C["muted"])):
        st.configure(name, background=C["bg"], foreground=fg, font=app.f["small"])
    st.configure("H.TLabel", background=C["bg"], foreground=C["text"], font=_fonts(app)["h"])
    st.configure("Row.TLabel", background=C["bg"], foreground=C["text"], font=app.f["body"])
    st.configure("RowHover.TLabel", background=C["bg"], foreground=C["accent_hi"], font=app.f["body"])
    st.configure("Value.TLabel", background=C["card"], foreground=C["text"], font=_fonts(app)["value"])


class Hero:
    """The car band: drawn car on the right, its identity and the launch buttons on the left."""
    H = 288

    def __init__(self, app, parent):
        self.app, self.fonts = app, _fonts(app)
        self.cv = tk.Canvas(parent, height=self.H, bg=C["card"], highlightthickness=0, bd=0)
        self.cv.pack(fill="x")
        self.left = ttk.Frame(self.cv, style="Card.TFrame")
        row = ttk.Frame(self.left, style="Card.TFrame")
        row.pack(anchor="w")
        app.btn_esys = ttk.Button(row, text="▶  Start E-Sys", style="Hero.TButton", command=app.start_esys)
        app.btn_esys.pack(side="left")
        ttk.Button(row, text="Backup Editor", command=app.start_bc).pack(side="left", padx=10)
        app._build_launch_options(self.left)
        self.info = {}
        self.cv.bind("<Configure>", lambda e: self.draw())

    def set_car(self, info):
        self.info = info
        self.draw()

    def draw(self):
        cv, W, H = self.cv, self.cv.winfo_width(), self.H
        if W < 50:
            return
        cv.delete("all")
        # ground: flat on the left (text, buttons), a cool glow under the car on the right
        split = int(W * 0.42)
        for i in range(0, W - split, 2):
            t = i / max(W - split, 1)
            cv.create_line(split + i, 0, split + i, H, fill=_mix(C["card"], "#16233d", min(1, t * 1.4) * 0.85), width=2)
        base = _mix(C["card"], "#16233d", 0.85)
        for i in range(16):
            t = i / 15
            cx, cy = split + (W - split) * 0.55, H * 0.8
            rx, ry = (W - split) * (0.45 - 0.3 * t), H * (0.26 - 0.16 * t)
            cv.create_oval(cx - rx, cy - ry, cx + rx, cy + ry, fill=_mix(base, "#1f3a66", t * 0.7), outline="")
        cv.create_line(split, H * 0.86, W, H * 0.86, fill=_mix(C["card"], "#2b3b5c", 0.6))
        cw = min((W - split) * 0.92, 560)
        draw_car(cv, split + (W - split - cw) / 2 + 8, H * 0.86, cw, "#3d5a86")
        # identity
        f, i = self.fonts, self.info
        x = 28
        cv.create_text(x, 22, anchor="nw", text="Your car", fill=C["muted"], font=f["meta"])
        cv.create_text(x - 3, 38, anchor="nw", text=i.get("chassis") or "No car yet", fill=C["text"], font=f["hero"])
        line = i.get("model") or (f"Main series {i.get('series')}" if i.get("series") else "")
        cv.create_text(x, 104, anchor="nw", text=line, fill=C["text"], font=f["model"])
        ident = [v for v in (i.get("engine"), i.get("market"), f"VIN …{i['vin7']}" if i.get("vin7") else "") if v]
        seen = [v for v in (f"FA read {when(i['fa_time'])}" if i.get("fa_time") else "",
                            f"{i['ecus']} ECUs" if i.get("ecus") else "") if v]
        if not ident and not seen:
            ident = ["Read the FA in E-Sys: ECUX saves it and shows the car here"]
        cv.create_text(x, 132, anchor="nw", fill=C["muted"], font=f["meta"], text="  ·  ".join(ident))
        cv.create_text(x, 151, anchor="nw", fill=C["muted"], font=f["meta"], text="  ·  ".join(seen))
        cv.create_window(x - 2, 182, anchor="nw", window=self.left)


def build(app, page):
    """Home for ECUX. Creates every attribute OpenCAFDMap's Home has (openlauncher.py drives them)."""
    _styles(app)
    f = _fonts(app)
    app.launch_sub, app.esys_info = tk.StringVar(), tk.StringVar()      # kept for refresh_status

    # car + readiness: one surface ---------------------------------------------------------------
    surface = ui.card(page, padding=0)
    surface.outer.pack(fill="x")
    hero = Hero(app, surface)
    tk.Frame(surface, bg=C["border"], height=1).pack(fill="x")
    steps = ttk.Frame(surface, style="Card.TFrame", padding=(28, 14, 28, 16))
    steps.pack(fill="x")
    app.stat, dots = {}, {}
    for col, (key, title) in enumerate((("esys", "E-Sys"), ("psdz", "psdzdata"), ("defs", "Labels in E-Sys"),
                                        ("db", "Backup Editor"))):
        steps.columnconfigure(col, weight=1, uniform="step")
        cell = ttk.Frame(steps, style="Card.TFrame")
        cell.grid(row=0, column=col, sticky="nsew", padx=(0, 16))
        head = ttk.Frame(cell, style="Card.TFrame")
        head.pack(anchor="w")
        dot = tk.Canvas(head, width=10, height=10, bg=C["card"], highlightthickness=0)
        dot.pack(side="left", padx=(0, 7))
        dots[key] = dot
        ttk.Label(head, text=title, style="CardMuted.TLabel").pack(side="left")
        v, d = tk.StringVar(), tk.StringVar()
        ttk.Label(cell, textvariable=v, style="Value.TLabel").pack(anchor="w", pady=(4, 0))
        dl = ttk.Label(cell, textvariable=d, style="CardMuted.TLabel")
        dl.pack(anchor="w")
        app.stat[key] = (v, d, dl)

    plain = type(app)._set_stat

    def set_stat(key, value, detail, level="ok"):
        if re.match(r"^[A-Za-z]:\\", detail or "") and len(detail) > 26:      # a path: its last two parts
            detail = "…\\" + "\\".join(detail.rstrip("\\").split("\\")[-2:])
        plain(app, key, value, detail, level)
        app.stat[key][2].configure(style="CardMuted.TLabel")      # the dot carries the state, the text stays calm
        dot = dots[key]
        dot.delete("all")
        dot.create_oval(1, 1, 9, 9, fill={"ok": C["ok"], "warn": C["warn"], "bad": C["bad"]}.get(level, C["faint"]),
                        outline="")
    app._set_stat = set_stat

    # from the car + updates ------------------------------------------------------------------------
    cols = ttk.Frame(page, padding=(4, 22, 4, 0))
    cols.pack(fill="x")
    cols.columnconfigure(0, weight=1, uniform="c")
    cols.columnconfigure(1, weight=1, uniform="c")
    recent = ttk.Frame(cols)
    recent.grid(row=0, column=0, sticky="nsew", padx=(0, 28))
    ttk.Label(recent, text="Read from the car", style="H.TLabel").pack(anchor="w")
    ttk.Label(recent, text="Saved automatically in FA\\FABak and SVT\\SVTBak", style="BgMuted.TLabel").pack(anchor="w")
    rows = ttk.Frame(recent)
    rows.pack(fill="x", pady=(8, 0))

    upd = ttk.Frame(cols)
    upd.grid(row=0, column=1, sticky="nsew")
    ttk.Label(upd, text="Updates", style="H.TLabel").pack(anchor="w")
    app.update_state, app.launcher_state, app.launcher_new = "check", "check", None
    app.update_label, app.launcher_label = tk.StringVar(), tk.StringVar()
    r1 = ttk.Frame(upd)
    r1.pack(fill="x", pady=(10, 0))
    ttk.Label(r1, text="Names and definitions", style="Row.TLabel").pack(anchor="w")
    ttk.Label(r1, textvariable=app.update_label, style="BgMuted.TLabel").pack(anchor="w")
    app.btn_update = ttk.Button(r1, text="Check for updates", style="Bg.TButton", command=app.update_clicked)
    app.btn_update.pack(anchor="w", pady=(6, 0))
    app.show_versions(None)
    r2 = ttk.Frame(upd)
    r2.pack(fill="x", pady=(14, 0))
    ttk.Label(r2, text="ECUX Launcher", style="Row.TLabel").pack(anchor="w")
    ttk.Label(r2, textvariable=app.launcher_label, style="BgMuted.TLabel", wraplength=360,
              justify="left").pack(anchor="w")
    b2 = ttk.Frame(r2)
    b2.pack(anchor="w", pady=(6, 0))
    app.btn_launcher = ttk.Button(b2, text="Check for launcher update", style="Bg.TButton",
                                  command=app.launcher_clicked)
    app.btn_launcher.pack(side="left")
    app.btn_force = ttk.Button(b2, text="Force update", style="BgGhost.TButton", command=app.force_launcher_update)
    if updater.is_git_clone():
        app.btn_force.pack(side="left", padx=(6, 0))
    if updater.is_preview():
        app.btn_stable = ttk.Button(r2, text="Back to stable", style="BgGhost.TButton", command=app.back_to_stable)
    else:
        app.btn_stable = ttk.Button(r2, text="Try the preview", style="BgGhost.TButton", command=app.try_preview)
    app.btn_stable.pack(anchor="w", pady=(4, 0))
    app.set_launcher_state("check")

    # maintenance: folded away -----------------------------------------------------------------------
    tk.Frame(page, bg=C["border"], height=1).pack(fill="x", pady=(24, 0))
    more = ttk.Frame(page, padding=(4, 8, 4, 0))
    more.pack(fill="x")
    body = ttk.Frame(page, padding=(4, 4, 4, 0))
    open_ = {"v": False}
    tog = ttk.Button(more, text="Maintenance  ▸", style="BgGhost.TButton")
    tog.pack(side="left")
    app.last_line = tk.StringVar(value="Ready.")
    app._last_full = "Ready."
    app._last_font = tkfont.Font(font=app.f["small"])
    app._last_box = ttk.Frame(more)
    app._last_box.pack(side="left", fill="x", expand=True, padx=(12, 0))
    last = ttk.Label(app._last_box, textvariable=app.last_line, style="BgMuted.TLabel", cursor="hand2", anchor="e")
    last.pack(fill="x")
    last.bind("<Button-1>", lambda e: app.show_page("activity"))
    app._last_box.bind("<Configure>", lambda e: app._fit_last())

    def toggle():
        open_["v"] = not open_["v"]
        tog.configure(text="Maintenance  ▾" if open_["v"] else "Maintenance  ▸")
        if open_["v"]:
            body.pack(fill="x", after=more)
            page.after(60, lambda: page.master.yview_moveto(1))     # bring it into view
        else:
            body.pack_forget()
    tog.configure(command=toggle)
    app.btns = []
    tools = ttk.Frame(body)
    tools.pack(fill="x")
    for text, step, tip in (("Build definitions", "build", "Not needed: built on demand"),
                            ("Apply names", "names", "After editing names"),
                            ("Check contributions", "check", "Before you contribute")):
        cell = ttk.Frame(tools)
        cell.pack(side="left", padx=(0, 18))
        w = ttk.Button(cell, text=text, style="Bg.TButton", command=lambda s=step: app.run_step(s))
        w.pack(anchor="w")
        ttk.Label(cell, text=tip, style="BgMuted.TLabel").pack(anchor="w", pady=(3, 0))
        app.btns.append(w)
    links = ttk.Frame(body)
    links.pack(fill="x", pady=(12, 0))
    for text, cmd in (("Workspace", lambda: app.open_dir(config.paths().workspace)),
                      ("Names", lambda: app.open_dir(config.NAMES)),
                      ("Logs", lambda: app.open_dir(config.paths().logs)),
                      ("Desktop shortcut", app.make_shortcut)):
        ttk.Button(links, text=text, style="BgGhost.TButton", command=cmd).pack(side="left", padx=(0, 6))

    # car + recent backups, now and whenever the window comes back to the front ---------------------
    def refresh_car():
        try:
            hero.set_car(car(app.cfg))
            for w in rows.winfo_children():
                w.destroy()
            files = backups(app.cfg)
            if not files:
                ttk.Label(rows, text="Nothing yet. Read the FA or SVT in E-Sys and it appears here.",
                          style="BgMuted.TLabel").pack(anchor="w")
            for kind, path, ts in files:
                r = ttk.Frame(rows, cursor="hand2")
                r.pack(fill="x", pady=1)
                k = ttk.Label(r, text=kind, style="Row.TLabel", width=11, cursor="hand2")
                k.pack(side="left")
                t = ttk.Label(r, text=when(ts), style="BgMuted.TLabel", cursor="hand2")
                t.pack(side="left")
                for w in (r, k, t):
                    w.bind("<Button-1>", lambda e, p=path: app.open_dir(os.path.dirname(p)))
                    w.bind("<Enter>", lambda e, k=k: k.configure(style="RowHover.TLabel"))
                    w.bind("<Leave>", lambda e, k=k: k.configure(style="Row.TLabel"))
        except Exception as e:  # noqa: BLE001 - the Home must open whatever the backups look like
            app.write(f"Home: couldn't read the latest backups ({e})")
    app.refresh_car = refresh_car

    # the car band is the Home's title: no page header above it
    head = page.outer.master.winfo_children()[0]
    slot = page.outer.master.winfo_children()[1]
    show = type(app).show_page

    def show_page(key):
        show(app, key)
        if key == "home":
            head.pack_forget()
        elif not head.winfo_ismapped():
            head.pack(fill="x", before=slot)
    app.show_page = show_page
    app.after(300, refresh_car)
    app.bind("<FocusIn>", lambda e: e.widget is app and app.after_idle(refresh_car), add="+")
