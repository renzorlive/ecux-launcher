"""ECUX Launcher: the product's name and where its updates come from. ECUX is based on OpenCAFDMap
(https://github.com/shamair28/OpenCAFDMap, MIT licence, (c) the Open CAFD Map contributors).

Two update sources, fixed in code on purpose (not settings, so nothing in config.json can point an install at
someone else's repository):
  LAUNCHER_REPO  ECUX's own code: launcher releases, setup, git clones follow its main branch
  DEFS_REPO      the shared names and definitions (names/, definitions/, data/, definitions.json): taken straight
                 from OpenCAFDMap, so ECUX gets every name the community adds as soon as it's merged there

Everything ECUX-specific that a merge from OpenCAFDMap could touch is kept in this file and a few one-line hooks,
so pulling OpenCAFDMap's updates into ECUX stays conflict-free."""

APP_NAME = "ECUX Launcher"
SHORT_NAME = "ECUX"
LAUNCHER_REPO = "renzorlive/ecux-launcher"
DEFS_REPO = "shamair28/OpenCAFDMap"
DEFS_BRANCH = "main"
UPSTREAM_NAME = "OpenCAFDMap"
UPSTREAM_URL = f"https://github.com/{DEFS_REPO}"
ICON = "ecux"                       # assets/ecux.ico, ecux.png, ecux-40.png (assets/make_ecux_icon.py)
APP_ID = "ECUX.Launcher"            # Windows taskbar grouping

# ECUX's look (ocm/ui_theme.py takes these over OpenCAFDMap's colours): deep navy surfaces, electric-blue accent,
# the same accent as the Modern look in E-Sys (esys/theme.js).
THEME = {
    "bg": "#0b0f17", "side": "#080b12", "card": "#111827", "card2": "#1a2233", "border": "#222c3f",
    "text": "#e8edf5", "muted": "#94a1b5", "faint": "#5f6c82",
    "accent": "#3b82f6", "accent_hi": "#60a5fa", "accent_lo": "#1d4fb8",
    "ok": "#34d399", "warn": "#fbbf24", "bad": "#f87171", "log": "#070a10",
    "nav_hover": "#111827", "nav_on": "#14213d", "btn_hover": "#24304a",
    "chk_border": "#3b4760", "chk_dis_border": "#2a3346", "chk_on_dis": "#1f335c", "accent_dis_fg": "#a9c1ee",
}
RADIUS = 12                         # card corners
HOME = "ecux_home"                  # ECUX's own Home page (ocm/ecux_home.py)
SETTINGS = "ecux_settings"          # ECUX's own Settings page (ocm/ecux_settings.py)
BC_STYLE = "ecux_bc"                # ECUX look for the Backup Editor (ocm/ecux_bc.py)
