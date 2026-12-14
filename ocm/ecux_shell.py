"""ECUX's window around the pages: sidebar icons and build line, page subtitles, Activity's toolbar and empty state.

ecux_home.build() calls apply(app) last (Home is built last), so OpenCAFDMap's window code stays as it is."""
import os
import sys
import tkinter as tk
from tkinter import ttk

import config
import ui_theme as ui
import updater

C = ui.C
SUBTITLES = {"settings": "Saved automatically as you change them",
             "activity": "What ECUX did this session"}
EMPTY = ("Nothing yet this session.\n\nUpdates, starting E-Sys, building definitions and every other step "
         "ECUX takes show up here, with errors in red.")


def _nav_icons(app):
    imgs = {}
    for key in app.nav:
        try:
            imgs[key] = {s: tk.PhotoImage(file=os.path.join(config.ROOT, "assets", f"nav-{key}-{s}.png"))
                         for s in ("off", "on")}
        except tk.TclError:
            return {}
    return imgs


def apply(app):
    mod = sys.modules[type(app).__module__]
    for key, sub in SUBTITLES.items():
        if key in mod.PAGES:
            nav, title, _ = mod.PAGES[key]
            mod.PAGES[key] = (nav, title, sub)

    # sidebar: drawn icons in one style, the page name beside them; what this build is under the name
    app._ecux_nav = _nav_icons(app)
    for key, b in app.nav.items():
        _, title, _ = mod.PAGES[key]
        if app._ecux_nav:
            b.configure(text=f"  {title}", image=app._ecux_nav[key]["off"], compound="left")
    for w in _walk(app):
        if isinstance(w, ttk.Label) and str(w.cget("text")) == "source checkout":
            w.configure(text="Development build" if updater.is_git_clone() else "Source build")
    show = app.show_page

    def show_page(key):
        show(key)
        for k, b in app.nav.items():
            if app._ecux_nav:
                b.configure(image=app._ecux_nav[k]["on" if k == key else "off"])
    app.show_page = show_page

    # Activity: buttons that sit on the page, and a word when there's nothing to show yet
    page = app.pages["activity"]
    for w in _walk(page):
        if isinstance(w, ttk.Button) and str(w.cget("style")) == "Ghost.TButton":
            w.configure(style="BgGhost.TButton")
    app.log.tag_configure("empty", foreground=C["faint"], spacing1=4)

    def empty():
        if not app.log.get("1.0", "end").strip():
            app.log.insert("1.0", EMPTY, ("empty",))
    empty()
    for w in _walk(page):
        if isinstance(w, ttk.Button) and str(w.cget("text")) == "Clear":
            w.configure(command=lambda: (app.log.delete("1.0", "end"), empty()))
    write = app.write

    def write_(line):
        if app.log.tag_ranges("empty"):
            app.log.delete("1.0", "end")
        write(line)
    app.write = write_


def _walk(w):
    for c in w.winfo_children():
        yield c
        yield from _walk(c)
