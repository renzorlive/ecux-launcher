# OpenLauncher Rust Port (`rust-test` / v4)

This branch hosts the native Rust rewrite of OpenLauncher (replacing the Python application in `openlauncher.py` and `ocm/` with a single self-contained Windows binary `OpenLauncher.exe` backed by `ocm-core`).

## Workspace Structure

- `crates/ocm-core` — Pure-Rust core library (no GUI dependencies): config, version ranges, chassis/target lookup, XPath 1.0 coding-rule parser + Quine-McCluskey minimizer, bundled SQLite definition DB build/relabel/export, untrimmed packing/realign/vet/compat, contribution checker, E-Sys launcher + standalone Nashorn 15.7 manager, BimmerCode iOS `.cod` & Android `.dat` byte-exact editor, and definitions/launcher updater.
- `crates/openlauncher` — Unified native Windows executable (`OpenLauncher.exe`):
  - No arguments → OpenLauncher `eframe`/`egui` dark-theme GUI (`Home`, `Settings`, `Activity`, and the interactive **OpenLauncher Updater** window with **Stable**, **Pre-Release**, and **Source (`rust-test`)** tabs).
  - `backup-editor` → BimmerCode Backup Editor 3-pane `eframe`/`egui` GUI.
  - `runtime-defs <cafd.xml.gz>... | --all | --prepare` → On-demand definition builder invoked by `esys/agent.js` and `esys/tools.js`.
  - Full CLI subcommands: `pipeline`, `esys`, `build-defdb`, `export-defs`, `cheat-import`, `check-names`, `defs-manifest`, `updater`, `untrimmed`, `bc-tool`, `cod-import`, `defdb`.
- `ocm/fa_tables.py` & `ocm/dtc_tables.py` — Standalone maintainer-only ISTA/KIS table generators (retained in Python for now; guarded by `tests/test_dtc_tables.py`).

## Building & Running from the Root Directory

No `.bat` launcher wrapper is required — use `build.ps1` (supports `-Test`, `-Run`, `-DebugBuild`, `-Clean`):

```powershell
.\build.ps1          # builds target\release\OpenLauncher.exe and copies it to .\OpenLauncher.exe
.\build.ps1 -Test    # runs cargo test --workspace before building
.\build.ps1 -Run     # builds and launches .\OpenLauncher.exe
```

Or run Cargo directly:

```powershell
cargo build --release
Copy-Item target\release\OpenLauncher.exe .\OpenLauncher.exe
.\OpenLauncher.exe
```

`OpenLauncher.exe` automatically detects the repository/install root from its own executable path (both when run directly from `<root>\OpenLauncher.exe` and when run from `target\release\OpenLauncher.exe`).

## E-Sys Agent Integration

All JVM-side Nashorn scripts (`esys/*.js`) remain JavaScript. OpenLauncher passes two additional JVM properties alongside the existing `-Docm.*` set:

- `-Docm.exe=<path\to\OpenLauncher.exe>` — Used by `esys/agent.js` and `esys/tools.js` to invoke `OpenLauncher.exe runtime-defs ...` (falling back to `-Docm.python` + `-Docm.tools` when absent).
- `-Docm.root=<install root>` — Used by `esys/tools.js` to locate `data\fa\` and `data\dtc\`.

## Branch & Updater Notes

- While under development on `rust-test`, the updater in `crates/ocm-core/src/updater.rs` is temporarily decoupled from `main` and `v3-testing` and linked solely to `rust-test` for source-checkout syncs, while the **OpenLauncher Updater** window lets you browse and download **Stable** or **Pre-Release** GitHub Releases directly.

## Regression status

The Rust build must produce byte-identical definitions to the Python launcher on `v3-testing`. Status log, findings,
fixes (with commits) and open decisions: [RUST_PORT_REGRESSION.md](RUST_PORT_REGRESSION.md). Add an entry there when
you change the definition build, the packs or the refresh stamps.
