"""ECUX look for the BimmerCode Backup Editor (ocm/bc_gui.py): dark like the launcher, a header with the actions, and
the three panes as the three steps of an edit (pick a backup, pick a parameter, stage and write).

bc_gui calls restyle(app) at the end of its layout when ocm/brand.py sets BC_STYLE. Only looks and labels change: the
widgets, their commands and the editor's logic stay OpenCAFDMap's."""
import tkinter as tk
from tkinter import ttk

import brand
import ui_theme as ui

C = ui.C
HEADINGS = {"src": "From", "diag": "Diag", "ecu": "ECU", "cafd": "CAFD", "date": "Saved", "grp": "Group",
            "name": "Parameter", "value": "Value", "label": "Meaning", "staged": "Staged", "hex": "Hex",
            "param": "Parameter", "old": "Old", "new": "New"}


def _walk(w):
    for c in w.winfo_children():
        yield c
        yield from _walk(c)


def _styles(app):
    f = ui.apply(app)
    app.f = f
    st = ttk.Style(app)
    st.configure("Treeview", background=C["card"], fieldbackground=C["card"], foreground=C["text"], rowheight=24,
                 borderwidth=0, relief="flat", font=f["body"])
    st.map("Treeview", background=[("selected", C["accent_lo"])], foreground=[("selected", "#ffffff")])
    st.configure("Treeview.Heading", background=C["card2"], foreground=C["muted"], relief="flat", borderwidth=0,
                 font=f["small"], padding=(8, 5), lightcolor=C["card2"], darkcolor=C["card2"], bordercolor=C["border"])
    st.map("Treeview.Heading", background=[("active", C["btn_hover"])], foreground=[("active", C["text"])])
    st.layout("Treeview", [("Treeview.treearea", {"sticky": "nswe"})])          # no sunken frame around it
    st.configure("TPanedwindow", background=C["bg"])
    st.configure("Sash", sashthickness=6, gripcount=0, background=C["bg"], lightcolor=C["bg"], darkcolor=C["bg"],
                 bordercolor=C["bg"])
    st.configure("TLabelframe", background=C["bg"], bordercolor=C["border"], lightcolor=C["border"],
                 darkcolor=C["border"], relief="solid")
    st.configure("TLabelframe.Label", background=C["bg"], foreground=C["muted"], font=f["small"])
    st.configure("Head.TFrame", background=C["card"])
    st.configure("HeadTitle.TLabel", background=C["card"], foreground=C["text"], font=f["brand"])
    st.configure("HeadStatus.TLabel", background=C["card"], foreground=C["muted"], font=f["small"])
    st.configure("Step.TLabel", background=C["bg"], foreground=C["text"], font=f["h2"])
    st.configure("StepNo.TLabel", background=C["bg"], foreground=C["accent_hi"], font=f["h2"])
    st.configure("Hint.TLabel", background=C["bg"], foreground=C["muted"], font=f["small"])
    st.configure("Warn.TLabel", background=C["bg"], foreground=C["warn"], font=f["small"])
    st.configure("TCheckbutton", background=C["bg"], foreground=C["text"], focusthickness=0)
    st.map("TCheckbutton", background=[("active", C["bg"])], foreground=[("disabled", C["faint"])])
    try:
        st.layout("TCheckbutton", st.layout("Card.TCheckbutton"))            # the launcher's checkboxes
    except tk.TclError:
        pass
    return f


def _step(parent, no, title, hint, before):
    row = ttk.Frame(parent)
    row.pack(fill="x", pady=(2, 8), before=before)
    ttk.Label(row, text=f"{no}", style="StepNo.TLabel").pack(side="left", padx=(0, 8))
    ttk.Label(row, text=title, style="Step.TLabel").pack(side="left")
    if hint:
        ttk.Label(row, text=hint, style="Hint.TLabel").pack(side="left", padx=(12, 0), pady=(3, 0))


def restyle(app):
    f = _styles(app)
    ui.dark_titlebar(app)
    app.title(f"Backup Editor - {brand.APP_NAME}")

    # header: what this is, what's happening, the actions --------------------------------------------------
    top = app.top_buttons[0].master
    status = next(w for w in top.winfo_children() if isinstance(w, ttk.Label))
    for w in top.winfo_children():
        w.pack_forget()
    top.configure(style="Head.TFrame", padding=(20, 12))
    ttk.Label(top, text="BimmerCode Backup Editor", style="HeadTitle.TLabel").pack(side="left")
    status.configure(style="HeadStatus.TLabel")
    status.pack(side="left", padx=(16, 0), pady=(3, 0))
    labels = ("Refresh", "Compare 2 backups", "Check originals", "Open out folder", "Import new backups")
    for b, text in reversed(list(zip(app.top_buttons, labels))):
        b.configure(text=text, style="Accent.TButton" if text.startswith("Import") else "Ghost.TButton")
        b.pack(side="right", padx=(6, 0))
    tk.Frame(app, bg=C["border"], height=1).pack(fill="x", after=top)
    app.pan.pack_configure(padx=16, pady=(12, 10))
    def sashes():                                  # once the window has its size (at 150 ms it may not yet)
        w = app.pan.winfo_width()
        if w > 1100:
            app.pan.sashpos(0, int(w * 0.24))
            app.pan.sashpos(1, w - 540)
    app.after(700, sashes)

    # the three panes are the three steps ---------------------------------------------------------------------
    lf, mf, rf = (app.nametowidget(p) for p in app.pan.panes())
    for pane in (lf, mf, rf):
        pane.configure(padding=(4, 0, 10, 0))
    old = next(w for w in lf.winfo_children() if isinstance(w, ttk.Label))
    _step(lf, 1, "Backup", "ctrl-click two to compare", old)
    old.destroy()
    flt = mf.winfo_children()[0]
    _step(mf, 2, "Parameter", "", flt)
    kids = flt.winfo_children()                     # the filter on two lines: the pane is narrower now
    row1, row2 = ttk.Frame(flt), ttk.Frame(flt)
    for w in kids:
        w.pack_forget()
        if isinstance(w, (ttk.Checkbutton, ttk.Button)):
            w.pack(in_=row2, side="left", padx=(0, 14) if isinstance(w, ttk.Checkbutton) else 0)
        elif isinstance(w, ttk.Entry) and not isinstance(w, ttk.Combobox):
            w.pack(in_=row1, side="left", fill="x", expand=True, padx=(6, 12))
        else:
            w.pack(in_=row1, side="left", padx=(0, 6) if isinstance(w, ttk.Combobox) else 0)
        w.lift()                                    # created before the rows: bring them above
    row1.pack(fill="x")
    row2.pack(fill="x", pady=(6, 8))
    _step(rf, 3, "Change and write", "", rf.winfo_children()[0])

    for w in _walk(app):
        if isinstance(w, ttk.Treeview):
            for c in w["columns"]:
                if c in HEADINGS:
                    w.heading(c, text=HEADINGS[c])
            w.tag_configure("staged", background="#3a2f12", foreground="#fde68a")
            w.tag_configure("system", foreground=C["faint"])
            if w.master.master is rf and int(w.cget("height")) > 6:       # the right pane must fit 850 px
                w.configure(height=5 if w is app.tv else 3)
        elif isinstance(w, tk.Text):
            w.configure(height=3, bg=C["card"], fg=C["text"], insertbackground=C["text"], selectbackground=C["accent"],
                        relief="flat", bd=0, padx=10, pady=8, font=f["mono"], highlightthickness=0)
        elif isinstance(w, ttk.Button) and w not in app.top_buttons:
            text = str(w.cget("text"))
            w.configure(style="BgAccent.TButton" if text == "Write new backup" else "Bg.TButton")
        elif isinstance(w, ttk.Label) and str(w.cget("foreground")) == "#a33":
            w.configure(style="Warn.TLabel", foreground="", wraplength=520)
            w.pack_configure(before=next(b for b in rf.winfo_children() if isinstance(b, ttk.Button)
                                         and str(b.cget("text")) == "Write new backup"), pady=(6, 4))
        elif isinstance(w, ttk.Label) and not str(w.cget("style")):
            if w.master in (lf, mf, rf) and w is not app.stage_lbl:
                w.configure(style="Hint.TLabel")

    def say(text, kind="info"):
        app.stage_msg.set(text)
        app.stage_lbl.configure(foreground={"error": C["bad"], "ok": C["ok"]}.get(kind, C["muted"]))
    app.say = say
    app.stage_lbl.pack_configure(pady=(2, 0))
