"""ECUX Launcher's Home ("garage"): the car first, then whether everything is ready, what was last read from the car
and updates; the rarely used tools fold away under Maintenance.

Built in place of OpenCAFDMap's Home (openlauncher.py calls build() when ocm/brand.py sets HOME), with the same
widgets and attributes the rest of the launcher drives (Start E-Sys, update buttons, status values, latest log
line), so OpenCAFDMap's own logic keeps working unchanged underneath."""
import csv
import datetime
import glob
import gzip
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
            out["ecus"] = ecu_count(svt[1])
        except OSError:
            pass
    return out


def ecu_count(path):
    try:
        return len(re.findall(r"<(?:\w+:)?ecu[ >]", open(path, encoding="utf-8", errors="replace").read()))
    except OSError:
        return 0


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


CAR_WIDTHS = (300, 380, 460, 540)       # assets/ecux-car-<w>.png, made by assets/make_ecux_car.py


def car_image(app, room):
    """The largest pre-rendered car that fits `room` px (PhotoImages are kept on the app)."""
    cache = app.__dict__.setdefault("_ecux_car", {})
    w = max([w for w in CAR_WIDTHS if w <= room] or [CAR_WIDTHS[0]])
    if w not in cache:
        try:
            cache[w] = tk.PhotoImage(file=os.path.join(config.ROOT, "assets", f"ecux-car-{w}.png"))
        except tk.TclError:
            cache[w] = None
    return cache[w]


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
    st.configure("Row.TFrame", background=C["bg"])
    st.configure("RowHover.TFrame", background=C["card"])
    for base, fg, fnt in (("RowName", C["text"], app.f["body"]), ("RowMeta", C["muted"], app.f["small"]),
                          ("RowGo", C["bg"], app.f["small"])):
        st.configure(f"{base}.TLabel", background=C["bg"], foreground=fg, font=fnt)
        st.configure(f"{base}Hover.TLabel", background=C["card"], font=fnt,
                     foreground=C["accent_hi"] if base == "RowGo" else fg)
    st.configure("Value.TLabel", background=C["card"], foreground=C["text"], font=_fonts(app)["value"])


class Hero:
    """The car band: drawn car on the right, its identity and the launch buttons on the left."""
    H = 300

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
        self.info, self.show_vin = {}, False
        self.cv.bind("<Configure>", lambda e: self.draw())
        self.cv.tag_bind("vin", "<Button-1>", lambda e: self.toggle_vin())
        self.cv.tag_bind("vin", "<Enter>", lambda e: self.cv.configure(cursor="hand2"))
        self.cv.tag_bind("vin", "<Leave>", lambda e: self.cv.configure(cursor=""))

    def toggle_vin(self):
        self.show_vin = not self.show_vin
        self.draw()

    def set_car(self, info):
        self.info = info
        self.draw()

    def draw(self):
        cv, W, H = self.cv, self.cv.winfo_width(), self.H
        if W < 50:
            return
        cv.delete("all")
        # ground: flat on the left (text, buttons), a little cooler on the right where the car stands
        split = int(W * 0.42)
        for i in range(0, W - split, 2):
            t = i / max(W - split, 1)
            cv.create_line(split + i, 0, split + i, H, fill=_mix(C["card"], "#15213a", min(1, t * 1.6) * 0.8), width=2)
        img = car_image(self.app, W - split - 8) if W - split >= 290 else None     # no room: no car
        if img:
            cv.create_image(split + (W - split) / 2, H - 22, anchor="s", image=img)
        # identity
        f, i = self.fonts, self.info
        x = 28
        cv.create_text(x, 22, anchor="nw", text="Your car", fill=C["muted"], font=f["meta"])
        cv.create_text(x - 3, 38, anchor="nw", text=i.get("chassis") or "No car yet", fill=C["text"], font=f["hero"])
        line = i.get("model") or (f"Main series {i.get('series')}" if i.get("series") else "")
        cv.create_text(x, 104, anchor="nw", text=line, fill=C["text"], font=f["model"])
        ident = [v for v in (i.get("engine"), i.get("market")) if v]
        seen = [v for v in (f"FA read {when(i['fa_time'])}" if i.get("fa_time") else "",
                            f"{i['ecus']} ECUs" if i.get("ecus") else "") if v]
        if not ident and not seen and not i.get("vin7"):
            ident = ["Read the FA in E-Sys: ECUX saves it and shows the car here"]
        text = "  ·  ".join(ident)
        cv.create_text(x, 132, anchor="nw", fill=C["muted"], font=f["meta"], text=text)
        if i.get("vin7"):          # hidden by default: Home ends up in screenshots people post
            vx = x + tkfont.Font(font=f["meta"]).measure(text + ("  ·  " if text else ""))
            cv.create_text(vx, 132, anchor="nw", font=f["meta"], tags="vin", fill=C["accent_hi"],
                           text=f"VIN …{i['vin7']}  (hide)" if self.show_vin else "Show VIN")
        cv.create_text(x, 151, anchor="nw", fill=C["muted"], font=f["meta"], text="  ·  ".join(seen))
        cv.create_window(x - 2, 184, anchor="nw", window=self.left)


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
    ready = ttk.Frame(surface, style="Card.TFrame", padding=(28, 13, 28, 14))     # when everything is fine: one line
    rdot = tk.Canvas(ready, width=10, height=10, bg=C["card"], highlightthickness=0)
    rdot.create_oval(1, 1, 9, 9, fill=C["ok"], outline="")
    rdot.pack(side="left", padx=(0, 8))
    ttk.Label(ready, text="Ready", style="CardBold.TLabel").pack(side="left")
    rsum = ttk.Label(ready, style="CardMuted.TLabel")
    rsum.pack(side="left", padx=(12, 0))
    more_btn = ttk.Button(ready, text="Details", style="Ghost.TButton")
    more_btn.pack(side="right")
    steps = ttk.Frame(surface, style="Card.TFrame", padding=(28, 14, 28, 16))     # otherwise: each part
    app.stat, dots, levels, titles = {}, {}, {}, {}
    view = {"details": False}
    for col, (key, title) in enumerate((("esys", "E-Sys"), ("psdz", "psdzdata"), ("defs", "Labels in E-Sys"),
                                        ("db", "Backup Editor"))):
        titles[key] = title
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
    hide = ttk.Button(steps, text="Hide details", style="Ghost.TButton")
    hide.grid(row=0, column=4, sticky="ne")

    def layout():
        fine = len(levels) == 4 and all(lv == "ok" for lv in levels.values())
        if fine and not view["details"]:
            steps.pack_forget()
            ready.pack(fill="x")
            psdz = re.search(r"v?\d+(?:\.\d+){2,}", app.stat["psdz"][1].get()) or None
            parts = [f"E-Sys {app.stat['esys'][0].get()}",
                     f"psdzdata {psdz.group(0)}" if psdz else "psdzdata ready",
                     f"{app.stat['defs'][0].get()} with labels", f"Backup Editor {app.stat['db'][0].get().lower()}"]
            rsum.configure(text="   ·   ".join(parts))
        else:
            ready.pack_forget()
            steps.pack(fill="x")
            hide.grid() if fine else hide.grid_remove()

    def details(on):
        view["details"] = on
        layout()
    more_btn.configure(command=lambda: details(True))
    hide.configure(command=lambda: details(False))

    plain = type(app)._set_stat

    def set_stat(key, value, detail, level="ok"):
        if re.match(r"^[A-Za-z]:\\", detail or "") and len(detail) > 26:      # a path: its last two parts
            detail = "…\\" + "\\".join(detail.rstrip("\\").split("\\")[-2:])
        value = re.sub(r"^1 (\w+?)s$", r"1 \1", value or "")                 # "1 CAFDs" -> "1 CAFD"
        plain(app, key, value, detail, level)
        app.stat[key][2].configure(style="CardMuted.TLabel")      # the dot carries the state, the text stays calm
        dot = dots[key]
        dot.delete("all")
        dot.create_oval(1, 1, 9, 9, fill={"ok": C["ok"], "warn": C["warn"], "bad": C["bad"]}.get(level, C["faint"]),
                        outline="")
        levels[key] = level
        layout()
    app._set_stat = set_stat
    layout()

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
    rows.pack(fill="x", pady=(6, 0))

    upd = ttk.Frame(cols)
    upd.grid(row=0, column=1, sticky="nsew")
    ttk.Label(upd, text="Updates", style="H.TLabel").pack(anchor="w")
    ttk.Label(upd, text="Checked when ECUX starts", style="BgMuted.TLabel").pack(anchor="w")
    app.update_state, app.launcher_state, app.launcher_new = "check", "check", None
    app.update_label, app.launcher_label = tk.StringVar(), tk.StringVar()
    lines = ttk.Frame(upd)
    lines.pack(fill="x", pady=(8, 0))
    state_txt = {}
    for row, (name, var) in enumerate((("Names and definitions", app.update_label),
                                       ("ECUX Launcher", app.launcher_label))):
        lines.columnconfigure(1, weight=1)
        ttk.Label(lines, text=name, style="Row.TLabel").grid(row=row * 2, column=0, sticky="w")
        st = ttk.Label(lines, style="BgMuted.TLabel")
        st.grid(row=row * 2, column=1, sticky="e")
        state_txt[name] = st
        ttk.Label(lines, textvariable=var, style="BgMuted.TLabel", wraplength=360, justify="left"
                  ).grid(row=row * 2 + 1, column=0, columnspan=2, sticky="w", pady=(0, 8))
    acts = ttk.Frame(upd)
    acts.pack(anchor="w", pady=(4, 0))
    # one button checks both; "Update now" / "Update launcher" appear only when there is something to install
    app.btn_update = ttk.Button(acts, text="Update now", style="BgAccent.TButton", command=app.update_clicked)
    app.btn_launcher = ttk.Button(acts, text="Update launcher", style="BgAccent.TButton",
                                  command=app.launcher_clicked)
    check = ttk.Button(acts, text="Check for updates", style="Bg.TButton",
                       command=lambda: (app.check_updates(), app.after(300, app.check_launcher)))
    check.pack(side="left")
    word = {"check": ("", "BgMuted.TLabel"), "busy": ("Checking…", "BgMuted.TLabel"),
            "current": ("Up to date", "BgOk.TLabel"), "available": ("Update available", "BgWarn.TLabel"),
            "blocked": ("Off", "BgMuted.TLabel")}

    def show(name, btn, state):
        text, style = word.get(state, ("", "BgMuted.TLabel"))
        state_txt[name].configure(text=text, style=style)
        if state == "available":
            btn.pack(side="left", padx=(0, 8), before=check)
        else:
            btn.pack_forget()
    plain_u, plain_l = type(app).set_update_state, type(app).set_launcher_state

    def set_update_state(state, available=None):
        plain_u(app, state, available)
        show("Names and definitions", app.btn_update, state)

    def set_launcher_state(state, available=None, git=None):
        plain_l(app, state, available, git)
        show("ECUX Launcher", app.btn_launcher, app.launcher_state)
    app.set_update_state, app.set_launcher_state = set_update_state, set_launcher_state
    app.show_versions(None)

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
    app.btn_force = ttk.Button(links, text="Force launcher update", style="BgGhost.TButton",
                               command=app.force_launcher_update)
    if updater.is_preview():
        app.btn_stable = ttk.Button(links, text="Back to stable", style="BgGhost.TButton", command=app.back_to_stable)
    else:
        app.btn_stable = ttk.Button(links, text="Try the preview", style="BgGhost.TButton", command=app.try_preview)
    app.set_launcher_state("check")
    for text, cmd in (("Workspace", lambda: app.open_dir(config.paths().workspace)),
                      ("Names", lambda: app.open_dir(config.NAMES)),
                      ("Logs", lambda: app.open_dir(config.paths().logs)),
                      ("Desktop shortcut", app.make_shortcut)):
        ttk.Button(links, text=text, style="BgGhost.TButton", command=cmd).pack(side="left", padx=(0, 6))
    if updater.is_git_clone():
        app.btn_force.pack(side="left", padx=(0, 6))
    app.btn_stable.pack(side="left", padx=(0, 6))

    def show_file(p):
        try:
            import subprocess
            subprocess.Popen(["explorer", "/select,", os.path.normpath(p)])
        except OSError:
            app.open_dir(os.path.dirname(p))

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
                r = ttk.Frame(rows, style="Row.TFrame", padding=(8, 4), cursor="hand2")
                r.pack(fill="x")
                k = ttk.Label(r, text="SVT" if kind == "SVT" else kind, style="RowName.TLabel", width=11)
                k.pack(side="left")
                n = ecu_count(path) if kind.startswith("SVT") else 0
                extra = ttk.Label(r, text=f"{n} ECUs" if n else ("saved by E-Sys" if kind == "SVT" else ""),
                                  style="RowMeta.TLabel", width=14)
                extra.pack(side="left")
                t = ttk.Label(r, text=when(ts), style="RowMeta.TLabel")
                t.pack(side="left")
                go = ttk.Label(r, text="Show in folder  ›", style="RowGo.TLabel")
                go.pack(side="right")
                parts = (r, k, extra, t, go)

                def hover(on, parts=parts):
                    parts[0].configure(style="RowHover.TFrame" if on else "Row.TFrame")
                    for w, base in zip(parts[1:], ("RowName", "RowMeta", "RowMeta", "RowGo")):
                        w.configure(style=f"{base}{'Hover' if on else ''}.TLabel")
                for w in parts:
                    w.configure(cursor="hand2")
                    w.bind("<Button-1>", lambda e, p=path: show_file(p))
                    w.bind("<Enter>", lambda e, h=hover: h(True))
                    w.bind("<Leave>", lambda e, h=hover: h(False))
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
    # narrow window: "Updates" goes under "Read from the car" instead of beside it
    def reflow(e):
        narrow = e.width < 640
        if narrow == getattr(cols, "_narrow", None):
            return
        cols._narrow = narrow
        cols.columnconfigure(1, weight=0 if narrow else 1, uniform="" if narrow else "c")
        cols.columnconfigure(0, uniform="" if narrow else "c")
        recent.grid_configure(padx=0 if narrow else (0, 28))
        upd.grid_configure(row=1 if narrow else 0, column=0 if narrow else 1, pady=(22, 0) if narrow else 0)
    cols.bind("<Configure>", reflow)

    __import__("ecux_shell").apply(app)       # the window around the pages
    app.after(300, refresh_car)
    app.bind("<FocusIn>", lambda e: e.widget is app and app.after_idle(refresh_car), add="+")
