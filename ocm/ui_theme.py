"""OpenLauncher's dark theme: plain tkinter / ttk (no extra packages), dark surfaces with red accents."""
import ctypes
import sys
import tkinter as tk
from tkinter import font as tkfont
from tkinter import ttk

C = {
    "bg": "#121214",         # window
    "side": "#0c0c0e",       # sidebar
    "card": "#1b1b1f",       # cards
    "card2": "#232328",      # inputs, hover
    "border": "#2c2c33",
    "text": "#ececf1",
    "muted": "#9b9ba7",
    "faint": "#6b6b76",
    "accent": "#e1323f",     # red
    "accent_hi": "#f2505c",
    "accent_lo": "#a8222d",
    "ok": "#38c983",
    "warn": "#f0a33a",
    "bad": "#ef4b56",
    "log": "#0e0e10",
    "nav_hover": "#17171b", "nav_on": "#1d1d22", "btn_hover": "#2e2e35",
    "chk_border": "#4a4a54", "chk_dis_border": "#33333a", "chk_on_dis": "#5a2a2f", "accent_dis_fg": "#d8b4b7",
}
try:                                      # a product built on OpenCAFDMap can bring its own colours (ocm/brand.py)
    import brand as _brand
    C.update(getattr(_brand, "THEME", {}))
    RADIUS = getattr(_brand, "RADIUS", 0)
except ImportError:
    RADIUS = 0


def fonts(root):
    fams = tkfont.families(root)
    fam = "Segoe UI" if "Segoe UI" in fams else "TkDefaultFont"
    semi = "Segoe UI Semibold" if "Segoe UI Semibold" in fams else fam
    mono = next((m for m in ("Cascadia Mono", "Consolas", "Courier New") if m in tkfont.families(root)), "TkFixedFont")
    return {
        "body": (fam, 10), "small": (fam, 9), "bold": (semi, 10), "title": (semi, 20),
        "h2": (semi, 12), "stat": (semi, 16), "big": (semi, 13), "mono": (mono, 9),
        "brand": (semi, 14),
    }


def dark_titlebar(win):
    """Windows 10/11: ask DWM for a dark title bar (no effect elsewhere)."""
    if sys.platform != "win32":
        return
    try:
        win.update_idletasks()
        hwnd = ctypes.windll.user32.GetParent(win.winfo_id())
        on = ctypes.c_int(1)
        for attr in (20, 19):   # DWMWA_USE_IMMERSIVE_DARK_MODE (20; 19 on early Windows 10 builds)
            if ctypes.windll.dwmapi.DwmSetWindowAttribute(hwnd, attr, ctypes.byref(on), ctypes.sizeof(on)) == 0:
                break
        if RADIUS:              # Windows 11: title bar in the window's own colour (DWMWA_CAPTION_COLOR, 0x00BBGGRR)
            r, g, b = (int(C["side"][i:i + 2], 16) for i in (1, 3, 5))
            col = ctypes.c_int(r | g << 8 | b << 16)
            ctypes.windll.dwmapi.DwmSetWindowAttribute(hwnd, 35, ctypes.byref(col), ctypes.sizeof(col))
    except Exception:  # noqa: BLE001 - purely cosmetic
        pass


def _checkbox_images(root):
    """16x16 checkbox images drawn pixel by pixel (no image library): off, on (red + white tick), greyed variants."""
    def box(fill, border, tick=None):
        img = tk.PhotoImage(master=root, width=20, height=16)          # 4 px transparent gap before the label
        for y in range(1, 15):
            row = []
            for x in range(1, 15):
                edge = x in (1, 14) or y in (1, 14)
                row.append(border if edge else fill)
            img.put("{" + " ".join(row) + "}", to=(1, y))
        if tick:
            pts = [(4, 8), (5, 9), (6, 10), (7, 11), (8, 10), (9, 9), (10, 8), (11, 7), (12, 6)]
            for x, y in pts:
                for dx, dy in ((0, 0), (0, -1), (1, 0)):
                    img.put(tick, to=(x + dx, y + dy))
        return img
    imgs = {
        "off": box(C["card2"], C["chk_border"]),
        "on": box(C["accent"], C["accent"], "#ffffff"),
        "off_dis": box(C["card"], C["chk_dis_border"]),
        "on_dis": box(C["chk_on_dis"], C["chk_on_dis"], C["muted"]),
    }
    root._ocm_checkbox_imgs = imgs        # keep references
    return imgs


def _rgb(h):
    return tuple(int(h[i:i + 2], 16) for i in (1, 3, 5))


def _rounded(root, fill, bg, r):
    """A (2r+2)-px square PhotoImage: a rounded rectangle in `fill` on `bg`, edges anti-aliased by hand (no image
    library). Used as a 9-slice ttk element: the corners stay, the middle stretches."""
    n = 2 * r + 2
    img = tk.PhotoImage(master=root, width=n, height=n)
    f, b = _rgb(fill), _rgb(bg)
    rows = []
    for y in range(n):
        row = []
        for x in range(n):
            # coverage of this pixel by the rounded rectangle, 4x4 supersampled
            hit = 0
            for sy in range(4):
                for sx in range(4):
                    px, py = x + (sx + 0.5) / 4, y + (sy + 0.5) / 4
                    cx = r if px < r else (n - r if px > n - r else px)
                    cy = r if py < r else (n - r if py > n - r else py)
                    hit += (px - cx) ** 2 + (py - cy) ** 2 <= r * r
            a = hit / 16
            row.append("#%02x%02x%02x" % tuple(round(bb + (ff - bb) * a) for ff, bb in zip(f, b)))
        rows.append("{" + " ".join(row) + "}")
    img.put(" ".join(rows))
    return img


def _rounded_buttons(root, st, f):
    """Rounded buttons (when the theme has a RADIUS): each style gets an image element per state."""
    r = 7
    keep = root.__dict__.setdefault("_ocm_button_imgs", [])
    specs = {   # style: (on, normal, hover, pressed, disabled)
        "TButton": (C["card"], C["card2"], C["btn_hover"], C["border"], C["card"]),
        "Accent.TButton": (C["card"], C["accent"], C["accent_hi"], C["accent_lo"], C["accent_lo"]),
        "Hero.TButton": (C["card"], C["accent"], C["accent_hi"], C["accent_lo"], C["accent_lo"]),
        "Ghost.TButton": (C["card"], C["card"], C["card2"], C["border"], C["card"]),
        "Bg.TButton": (C["bg"], C["card2"], C["btn_hover"], C["border"], C["card"]),       # on the page itself
        "BgGhost.TButton": (C["bg"], C["bg"], C["card2"], C["border"], C["bg"]),
        "BgAccent.TButton": (C["bg"], C["accent"], C["accent_hi"], C["accent_lo"], C["accent_lo"]),
        "Nav.TButton": (C["side"], C["side"], C["nav_hover"], C["nav_on"], C["side"]),     # sidebar: pills
        "NavOn.TButton": (C["side"], C["nav_on"], C["nav_on"], C["nav_on"], C["nav_on"]),
    }
    st.configure("Bg.TButton", foreground=C["text"], padding=(12, 6))
    st.configure("BgGhost.TButton", foreground=C["muted"], padding=(10, 5))
    st.configure("BgAccent.TButton", foreground="#ffffff", font=f["bold"], padding=(14, 7))
    st.map("BgGhost.TButton", foreground=[("active", C["text"]), ("disabled", C["faint"])])
    for style, (on, normal, hover, pressed, disabled) in specs.items():
        imgs = [_rounded(root, c, on, r) for c in (normal, hover, pressed, disabled)]
        keep.extend(imgs)
        el = f"ecux.{style}.border"
        try:
            st.element_create(el, "image", imgs[0], ("disabled", imgs[3]), ("pressed", imgs[2]), ("active", imgs[1]),
                              border=r + 1, padding=2, sticky="nsew")
        except tk.TclError:
            continue                           # second window: already there
        st.layout(style, [(el, {"sticky": "nswe", "children": [
            ("Button.padding", {"sticky": "nswe", "children": [("Button.label", {"sticky": "nswe"})]})]})])
        st.map(style, background=[("disabled", disabled), ("pressed", pressed), ("active", hover)])
        st.configure(style, background=normal)


def apply(root):
    f = fonts(root)
    root.configure(bg=C["bg"])
    st = ttk.Style(root)
    st.theme_use("clam")
    st.configure(".", background=C["bg"], foreground=C["text"], font=f["body"], bordercolor=C["border"],
                 lightcolor=C["border"], darkcolor=C["border"], troughcolor=C["card"], focuscolor=C["accent"],
                 selectbackground=C["accent"], selectforeground="#ffffff", fieldbackground=C["card2"],
                 insertcolor=C["text"])
    # frames / labels
    for name, bg in (("TFrame", C["bg"]), ("Side.TFrame", C["side"]), ("Card.TFrame", C["card"])):
        st.configure(name, background=bg)
    for name, bg, fg, fnt in (("TLabel", C["bg"], C["text"], f["body"]),
                              ("Muted.TLabel", C["bg"], C["muted"], f["small"]),
                              ("Title.TLabel", C["bg"], C["text"], f["title"]),
                              ("Side.TLabel", C["side"], C["text"], f["brand"]),
                              ("SideMuted.TLabel", C["side"], C["faint"], f["small"]),
                              ("SideBold.TLabel", C["side"], C["muted"], f["bold"]),
                              ("SideLink.TLabel", C["side"], "#c8c8d0", f["small"]),
                              ("SideLinkHover.TLabel", C["side"], C["accent_hi"], f["small"]),
                              ("SideNote.TLabel", C["side"], C["faint"], (f["small"][0], 8)),
                              ("Card.TLabel", C["card"], C["text"], f["body"]),
                              ("CardBold.TLabel", C["card"], C["text"], f["bold"]),
                              ("CardH.TLabel", C["card"], C["text"], f["h2"]),
                              ("CardMuted.TLabel", C["card"], C["muted"], f["small"]),
                              ("Stat.TLabel", C["card"], C["text"], f["stat"]),
                              ("StatOk.TLabel", C["card"], C["ok"], f["small"]),
                              ("StatWarn.TLabel", C["card"], C["warn"], f["small"]),
                              ("StatBad.TLabel", C["card"], C["bad"], f["small"])):
        st.configure(name, background=bg, foreground=fg, font=fnt)
    # buttons
    st.configure("TButton", background=C["card2"], foreground=C["text"], borderwidth=0, focusthickness=0,
                 padding=(12, 6), relief="flat")
    st.map("TButton", background=[("disabled", C["card"]), ("pressed", C["border"]), ("active", C["btn_hover"])],
           foreground=[("disabled", C["faint"])])
    for name, fnt, pad in (("Accent.TButton", f["bold"], (16, 8)), ("Hero.TButton", f["big"], (26, 14))):
        st.configure(name, background=C["accent"], foreground="#ffffff", font=fnt, padding=pad)
        st.map(name, background=[("disabled", C["accent_lo"]), ("pressed", C["accent_lo"]),
                                 ("active", C["accent_hi"])], foreground=[("disabled", C["accent_dis_fg"])])
    st.configure("Ghost.TButton", background=C["card"], foreground=C["muted"], padding=(10, 5))
    st.map("Ghost.TButton", background=[("active", C["card2"]), ("pressed", C["border"])],
           foreground=[("active", C["text"]), ("disabled", C["faint"])])
    st.configure("Nav.TButton", background=C["side"], foreground=C["muted"], anchor="w", padding=(18, 9),
                 font=f["body"])
    st.map("Nav.TButton", background=[("active", C["nav_hover"])], foreground=[("active", C["text"])])
    st.configure("NavOn.TButton", background=C["nav_on"], foreground=C["accent_hi"] if RADIUS else C["text"],
                 anchor="w", padding=(18, 9), font=f["bold"])
    st.map("NavOn.TButton", background=[("active", C["nav_on"])])
    # inputs
    st.configure("TEntry", fieldbackground=C["card2"], foreground=C["text"], bordercolor=C["border"],
                 lightcolor=C["card2"], darkcolor=C["card2"], padding=(6, 5))
    st.map("TEntry", bordercolor=[("focus", C["accent"])], lightcolor=[("focus", C["accent"])])
    st.configure("TCombobox", fieldbackground=C["card2"], background=C["card2"], foreground=C["text"],
                 arrowcolor=C["muted"], bordercolor=C["border"], lightcolor=C["card2"], darkcolor=C["card2"],
                 padding=(6, 5))
    st.map("TCombobox", background=[("readonly", C["card2"]), ("active", C["border"])],
           arrowcolor=[("active", C["text"])], fieldbackground=[("readonly", C["card2"])], foreground=[("readonly", C["text"])],
           selectbackground=[("readonly", C["card2"])], selectforeground=[("readonly", C["text"])],
           bordercolor=[("focus", C["accent"])])
    root.option_add("*TCombobox*Listbox.background", C["card2"])
    root.option_add("*TCombobox*Listbox.foreground", C["text"])
    root.option_add("*TCombobox*Listbox.selectBackground", C["accent"])
    root.option_add("*TCombobox*Listbox.selectForeground", "#ffffff")
    root.option_add("*TCombobox*Listbox.font", f["body"])
    ci = _checkbox_images(root)
    try:
        st.element_create("ocm.Checkbutton.indicator", "image", ci["off"], ("disabled", "selected", ci["on_dis"]),
                          ("selected", ci["on"]), ("disabled", ci["off_dis"]))
        st.layout("Card.TCheckbutton", [("Checkbutton.padding", {"sticky": "nswe", "children": [
            ("ocm.Checkbutton.indicator", {"side": "left", "sticky": ""}),
            ("Checkbutton.focus", {"side": "left", "sticky": "w", "children": [
                ("Checkbutton.label", {"sticky": "nswe"})]})]})])
    except tk.TclError:
        pass                                   # element already defined (second window): keep the default look
    st.configure("Card.TCheckbutton", background=C["card"], foreground=C["text"], focusthickness=0)
    st.map("Card.TCheckbutton", background=[("active", C["card"])], foreground=[("disabled", C["faint"])])
    # scrollbars + progress
    for o in ("Vertical", "Horizontal"):
        st.configure(f"{o}.TScrollbar", background=C["card2"], troughcolor=C["log"], bordercolor=C["log"],
                     arrowcolor=C["muted"], lightcolor=C["card2"], darkcolor=C["card2"], gripcount=0)
        st.map(f"{o}.TScrollbar", background=[("active", C["border"])])
    if RADIUS:
        _rounded_buttons(root, st, f)
        for o, side in (("Vertical", "ns"), ("Horizontal", "ew")):     # thin, no arrow buttons
            st.layout(f"{o}.TScrollbar", [(f"{o}.Scrollbar.trough", {"sticky": side, "children": [
                (f"{o}.Scrollbar.thumb", {"expand": 1, "sticky": "nswe"})]})])
            st.configure(f"{o}.TScrollbar", arrowsize=9, gripcount=0, troughcolor=C["bg"], bordercolor=C["bg"],
                         background=C["border"], lightcolor=C["border"], darkcolor=C["border"])
            st.map(f"{o}.TScrollbar", background=[("active", C["faint"])], lightcolor=[("active", C["faint"])],
                   darkcolor=[("active", C["faint"])])
    st.configure("Busy.Horizontal.TProgressbar", background=C["accent"], troughcolor=C["bg"], bordercolor=C["bg"],
                 lightcolor=C["accent"], darkcolor=C["accent"], thickness=3)
    return f


_SCROLLERS = []   # (canvas, inner) of every scrollable page, for the mouse wheel
_LAYOUTS = []     # their layout functions: a rounded card that grows later re-runs them


def _wheel(event):
    """Mouse wheel anywhere on a scrollable page scrolls that page (when it's taller than the window)."""
    w = str(event.widget)
    for canvas, inner in _SCROLLERS:
        if (w == str(canvas) or w.startswith(str(inner))) and canvas.winfo_ismapped():
            if inner.winfo_reqheight() > canvas.winfo_height():
                canvas.yview_scroll(int(-event.delta / 120) or (-1 if event.delta > 0 else 1), "units")
            return "break"
    return None


def scrollable(parent):
    """A page that scrolls when it doesn't fit (short laptop screens). Returns the frame to build into; pack
    `frame.outer`. The scrollbar only shows while the content is taller than the window, and the content fills the
    window's height otherwise, so pages lay out exactly as before on a big screen."""
    outer = ttk.Frame(parent)
    canvas = tk.Canvas(outer, bg=C["bg"], highlightthickness=0, bd=0)
    bar = ttk.Scrollbar(outer, orient="vertical", command=canvas.yview)
    inner = ttk.Frame(canvas)
    win = canvas.create_window(0, 0, window=inner, anchor="nw")
    canvas.configure(yscrollcommand=bar.set)
    canvas.pack(side="left", fill="both", expand=True)

    def layout(_=None):
        need, have = inner.winfo_reqheight(), canvas.winfo_height()
        canvas.itemconfigure(win, width=canvas.winfo_width(), height=max(need, have))
        canvas.configure(scrollregion=(0, 0, canvas.winfo_width(), max(need, have)))
        if need > have > 1:
            if not bar.winfo_ismapped():
                bar.pack(side="right", fill="y", padx=(6, 0))
        else:
            if bar.winfo_ismapped():
                bar.pack_forget()
            canvas.yview_moveto(0)

    canvas.bind("<Configure>", layout)
    inner.bind("<Configure>", layout)
    _LAYOUTS.append(layout)
    if not _SCROLLERS:
        root = parent.winfo_toplevel()
        root.bind_all("<MouseWheel>", _wheel, add="+")
        # a closed dropdown under the pointer scrolls the page instead of changing its value by accident
        root.bind_class("TCombobox", "<MouseWheel>", _wheel)
    _SCROLLERS.append((canvas, inner))
    inner.outer = outer
    return inner


def _round_rect(cv, x0, y0, x1, y1, r, **kw):
    pts = [x0 + r, y0, x1 - r, y0, x1, y0, x1, y0 + r, x1, y1 - r, x1, y1, x1 - r, y1, x0 + r, y1, x0, y1,
           x0, y1 - r, x0, y0 + r, x0, y0]
    return cv.create_polygon(pts, smooth=True, splinesteps=24, **kw)


def card(parent, padding=16):
    """A flat card: a 1-px border around a padded surface (rounded when the theme has a RADIUS). Returns the inner
    frame; place `inner.outer`."""
    if not RADIUS:
        outer = tk.Frame(parent, bg=C["border"], highlightthickness=0, bd=0)
        inner = ttk.Frame(outer, style="Card.TFrame", padding=padding)
        inner.pack(fill="both", expand=True, padx=1, pady=1)
        inner.outer = outer
        return inner
    # a canvas draws the rounded surface; the content sits inside it, clear of the corners
    bg = parent.cget("background") if isinstance(parent, tk.Frame) else C["bg"]
    try:
        bg = ttk.Style(parent).lookup(parent.cget("style") or "TFrame", "background") or bg
    except (tk.TclError, AttributeError):
        pass
    outer = tk.Canvas(parent, bg=bg, highlightthickness=0, bd=0, height=1)
    inset = max(4, RADIUS // 3)
    inner = ttk.Frame(outer, style="Card.TFrame", padding=padding)
    win = outer.create_window(inset, inset, window=inner, anchor="nw")
    state = {"w": 0, "h": 0}

    def redraw():
        w, h = outer.winfo_width(), outer.winfo_height()
        if w < 4 or h < 4 or (w, h) == (state["w"], state["h"]):
            return
        state["w"], state["h"] = w, h
        outer.delete("bg")
        _round_rect(outer, 0, 0, w - 1, h - 1, RADIUS, fill=C["border"], outline="", tags="bg")
        _round_rect(outer, 1, 1, w - 2, h - 2, RADIUS - 1, fill=C["card"], outline="", tags="bg")
        outer.tag_lower("bg")

    def on_outer(e):
        outer.itemconfigure(win, width=max(e.width - 2 * inset, 1))      # height: the content's own
        redraw()

    def on_inner(_):
        want_h = inner.winfo_reqheight() + 2 * inset
        want_w = inner.winfo_reqwidth() + 2 * inset
        if int(outer.cget("height")) != want_h or int(outer.cget("width")) != want_w:
            outer.configure(height=want_h, width=want_w)
            for lay in _LAYOUTS:              # the page around it may now need (or not need) its scroll bar
                outer.after_idle(lay)

    outer.bind("<Configure>", on_outer)
    inner.bind("<Configure>", on_inner, add="+")
    # first size: the content isn't mapped yet (so gets no Configure) and its children may still be laying out
    for ms in (0, 50, 200, 600):
        outer.after(ms, on_inner, None)
    inner.outer = outer
    return inner
