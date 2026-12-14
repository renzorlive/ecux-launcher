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
