"""ECUX Launcher's Settings: fields grouped by what they're for (E-Sys, your car, data), each row a label with its
help on the left and the control on the right, saved automatically; About holds the credits and links.

Built in place of OpenCAFDMap's Settings (openlauncher.py calls build() when ocm/brand.py sets SETTINGS), with the
attributes its logic uses (vars, ista_status, all_versions, try_untested), so save(), browse() and the ISTA check
keep working unchanged."""
import glob
import os
import sys
import tkinter as tk
import webbrowser
from tkinter import ttk

import brand
import config
import esys
import ui_theme as ui

C = ui.C
GROUPS = (
    ("E-Sys", "Where E-Sys and its data are, and how ECUX starts it",
     ("esys_dir", "psdzdata_dir", "esys_ui_scale", "esys_language")),
    ("Your car", "Value labels and their option codes are worked out for this car",
     ("series", "context")),
    ("Data", "Your workspace and the optional sources ECUX can use",
     ("workspace", "bimmercode_backups_dir", "cheat_sheets_dir", "ista_db")),
)


HELP = {   # shorter than OpenCAFDMap's: the section says what the group is for
    "series": "Value labels are worked out for it. Not the E-Sys target: see Chassis lookup",
    "context": "Shortens value labels to what matters for this class",
    "esys_ui_scale": "Try 1 if E-Sys draws over itself on a scaled display",
    "esys_language": "Menus and messages of E-Sys started by ECUX",
    "workspace": "Database, cache, definitions and logs",
}


def _styles(app):
    st = ttk.Style(app)
    st.configure("SetLabel.TLabel", background=C["card"], foreground=C["text"], font=app.f["bold"])
    st.configure("SetHelp.TLabel", background=C["card"], foreground=C["muted"], font=app.f["small"])
    st.configure("SecH.TLabel", background=C["bg"], foreground=C["text"], font=app.f["h2"])
    st.configure("SecSub.TLabel", background=C["bg"], foreground=C["muted"], font=app.f["small"])
    st.configure("Saved.TLabel", background=C["bg"], foreground=C["ok"], font=app.f["small"])
    st.configure("Link.TLabel", background=C["card"], foreground=C["accent_hi"], font=app.f["body"])
    st.configure("LinkHover.TLabel", background=C["card"], foreground=C["text"], font=app.f["body"])


def _section(page, title, sub, first=False, aside=None):
    head = ttk.Frame(page)
    head.pack(fill="x", padx=4, pady=(0 if first else 22, 0))
    ttk.Label(head, text=title, style="SecH.TLabel").pack(side="left")
    if aside:
        aside(head).pack(side="right", anchor="s")
    if sub:
        ttk.Label(page, text=sub, style="SecSub.TLabel").pack(anchor="w", padx=4, pady=(0, 8))
    s = ui.card(page, padding=(20, 6))
    s.outer.pack(fill="x")
    s.columnconfigure(0, minsize=290)          # the same columns in every section: the controls line up
    s.columnconfigure(1, weight=1)
    s.columnconfigure(2, minsize=112)
    return s


def _row(app, sec, r, label, help_text):
    if r:
        tk.Frame(sec, bg=C["border"], height=1).grid(row=r * 2 - 1, column=0, columnspan=3, sticky="ew")
    left = ttk.Frame(sec, style="Card.TFrame")
    left.grid(row=r * 2, column=0, sticky="nw", pady=12, padx=(0, 24))
    ttk.Label(left, text=label, style="SetLabel.TLabel").pack(anchor="w")
    hl = ttk.Label(left, text=help_text, style="SetHelp.TLabel", wraplength=250, justify="left")
    hl.pack(anchor="w", pady=(2, 0))
    return hl


def build(app, page, fields, series_label, chassis_target, explain):
    """Settings for ECUX (openlauncher.py passes its FIELDS and the chassis helpers)."""
    _styles(app)
    app.vars = {}
    meta = {k: (label, kind, hlp) for k, label, kind, hlp in fields}
    contexts = ["none"] + sorted(os.path.basename(p) for p in glob.glob(os.path.join(config.DATA, "contexts", "*.xml")))
    series_values = [series_label(c) for c in sys.modules[type(app).__module__].MAIN_SERIES]

    for gi, (title, sub, keys) in enumerate(GROUPS):
        sec = _section(page, title, sub, first=gi == 0)
        for r, key in enumerate(keys):
            label, kind, hlp = meta[key]
            hlp = HELP.get(key, hlp[:1].upper() + hlp[1:])
            hl = _row(app, sec, r, label, hlp)
            v = app.vars[key] = tk.StringVar(value=str(app.cfg.get(key) or ""))
            if kind == "context":
                w = ttk.Combobox(sec, textvariable=v, values=contexts, state="readonly")
            elif kind == "series":
                v.set(series_label(v.get()))
                w = ttk.Combobox(sec, textvariable=v, values=series_values, height=16)
            elif kind == "uiscale":
                v.set(esys.ui_scale_label(v.get()))
                w = ttk.Combobox(sec, textvariable=v, values=[lbl for _, lbl in esys.UI_SCALES])
            elif kind == "esyslang":
                v.set(esys.esys_language_label(v.get()))
                w = ttk.Combobox(sec, textvariable=v, values=[lbl for _, lbl in esys.ESYS_LANGUAGES], state="readonly")
            else:
                w = ttk.Entry(sec, textvariable=v)
            w.grid(row=r * 2, column=1, sticky="ew", pady=12)
            if kind in ("dir", "file"):
                ttk.Button(sec, text="Browse", style="Ghost.TButton",
                           command=lambda k=key, t=kind: app.browse(k, t)).grid(row=r * 2, column=2, padx=(8, 0))
            if key == "ista_db":
                app.ista_status = hl
                v.trace_add("write", lambda *_: app._ista_status())
                app._ista_status()
        if title == "Your car":                          # the chassis lookup belongs with the car
            r = len(keys)
            tk.Frame(sec, bg=C["border"], height=1).grid(row=r * 2 - 1, column=0, columnspan=3, sticky="ew")
            hl = _row(app, sec, r, "Chassis lookup", "Main series and E-Sys connection target of a chassis")
            box = ttk.Frame(sec, style="Card.TFrame")
            box.grid(row=r * 2, column=1, columnspan=2, sticky="ew", pady=12)
            chassis = ttk.Combobox(box, values=list(chassis_target), state="readonly", width=12)
            chassis.pack(side="left", anchor="n")
            out = ttk.Label(box, text="Choose a chassis code" if chassis_target else
                            "No chassis list yet: Check for updates brings data\\fa",
                            style="SetHelp.TLabel", wraplength=420, justify="left")
            out.pack(side="left", padx=(12, 0))
            chassis.bind("<<ComboboxSelected>>", lambda _e, c=chassis, o=out: o.configure(text=explain(c.get())))

    sec = _section(page, "Advanced", "")
    app.all_versions = tk.BooleanVar(value=bool(app.cfg.get("export_all_versions")))
    app.try_untested = tk.BooleanVar(value=bool(app.cfg.get("try_untested_esys")))
    for r, (var, label, hlp) in enumerate((
            (app.all_versions, "Export every CAFD version",
             "Bigger. Otherwise the newest 3 plus the versions in your BimmerCode backups"),
            (app.try_untested, "Cheat Sheet Apply on untested E-Sys",
             f"Allows Apply on E-Sys versions not tested yet (tested: {', '.join(esys.TESTED_ESYS)}x)"))):
        _row(app, sec, r, label, hlp)
        ttk.Checkbutton(sec, variable=var, style="Card.TCheckbutton",
                        command=lambda: schedule()).grid(row=r * 2, column=2, sticky="e", pady=12)

    # About: the product, what it's built on, the links (they left the sidebar)
    sec = _section(page, "About", "")
    ver = config.app_version()
    _row(app, sec, 0, brand.APP_NAME, f"Version {ver}" if ver else "Source checkout")
    txt = ttk.Frame(sec, style="Card.TFrame")
    txt.grid(row=0, column=1, columnspan=2, sticky="w", pady=12)
    ttk.Label(txt, text=f"Based on {brand.UPSTREAM_NAME} by the Open CAFD Map contributors, MIT licence. Names and "
                        f"definitions come straight from {brand.UPSTREAM_NAME}.", style="SetHelp.TLabel",
              wraplength=460, justify="left").pack(anchor="w")
    links = ttk.Frame(txt, style="Card.TFrame")
    links.pack(anchor="w", pady=(8, 0))
    for text, url in ((f"github.com/{brand.LAUNCHER_REPO}", f"https://github.com/{brand.LAUNCHER_REPO}"),
                      (brand.UPSTREAM_NAME, brand.UPSTREAM_URL),
                      (f"Support {brand.UPSTREAM_NAME} on Ko-fi", "https://ko-fi.com/shamair")):
        lk = ttk.Label(links, text=text, style="Link.TLabel", cursor="hand2")
        lk.pack(side="left", padx=(0, 18))
        lk.bind("<Button-1>", lambda e, u=url: webbrowser.open(u))
        lk.bind("<Enter>", lambda e, w=lk: w.configure(style="LinkHover.TLabel"))
        lk.bind("<Leave>", lambda e, w=lk: w.configure(style="Link.TLabel"))
    ttk.Label(txt, text=f"{brand.APP_NAME} is free. If you paid for it, ask for a refund and download the verified "
                        "release from GitHub.", style="SetHelp.TLabel").pack(anchor="w", pady=(8, 0))
    ttk.Frame(page, height=16).pack()

    # save automatically, a moment after the last change (typing a path doesn't save every key)
    state = {"job": None, "busy": False}

    def current():
        return {k: v.get().strip() for k, v in app.vars.items()} | {
            "_all": app.all_versions.get(), "_try": app.try_untested.get()}
    state["last"] = current()

    def commit():
        state["job"] = None
        now = current()
        if now == state["last"] or state["busy"]:
            return
        state["busy"] = True
        try:
            app.save(quiet=True)
            state["last"] = current()
            app.write("Settings saved")
            before = app.page_sub.get()               # the page's subtitle says it, briefly
            app.page_sub.set("✓  Saved")
            app.after(2000, lambda: app.page_sub.get() == "✓  Saved" and app.page_sub.set(before))
        finally:
            state["busy"] = False

    def schedule(*_):
        if state["busy"]:
            return
        if state["job"]:
            app.after_cancel(state["job"])
        state["job"] = app.after(900, commit)
    for v in app.vars.values():
        v.trace_add("write", schedule)
