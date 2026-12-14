# ECUX Launcher

**ECUX Launcher** starts BMW E-Sys with readable coding names and adds the tools E-Sys lacks: E-Sys 26 (Java 17) support, target auto-detect from the VIN, FA / SVT (IST and SOLL) backups named after the car, NCD compare, cheat sheets, FA Helper and DTC read / clear.

ECUX is based on [**OpenCAFDMap**](https://github.com/shamair28/OpenCAFDMap) by the Open CAFD Map contributors (MIT licence) and follows it closely:
- **Names and definitions** come straight from OpenCAFDMap: every name the community adds there reaches ECUX through **Check for updates**. Contribute names there ([CONTRIBUTING.md](CONTRIBUTING.md)).
- **OpenCAFDMap's code changes** are merged into ECUX every day (`.github/workflows/upstream-sync.yml`), tested in a pull request first.
- **ECUX's general fixes** are offered back to OpenCAFDMap as pull requests.

The rest of this README is OpenCAFDMap's documentation, which applies to ECUX too; where it says *OpenLauncher*, ECUX Launcher works the same way.

---

# Open CAFD Map + OpenLauncher

**OpenLauncher** is a free, open-source launcher for BMW E-Sys that brings readable coding names back to F- and G-chassis CAFDs, using your own psdzdata and a community-maintained list of names. **Open CAFD Map** is the name data behind it.

**Downloads:** [![stable](https://img.shields.io/github/v/release/shamair28/OpenCAFDMap?label=stable)](https://github.com/shamair28/OpenCAFDMap/releases/latest) [![v3 preview](https://img.shields.io/github/v/release/shamair28/OpenCAFDMap?filter=v3.*&include_prereleases&sort=semver&label=v3%20preview&color=e5383b)](https://github.com/shamair28/OpenCAFDMap/releases?q=prerelease%3Atrue&expanded=true) [![v2](https://img.shields.io/github/v/release/shamair28/OpenCAFDMap?filter=v2.*&sort=semver&label=v2&color=6e7781)](https://github.com/shamair28/OpenCAFDMap/releases?q=%22%28v2%29%22&expanded=true)

> **Documentation:** [shamair28.github.io/OpenCAFDMap-docs](https://shamair28.github.io/OpenCAFDMap-docs/)
>
> This README is an overview. See the docs site for more detailed documentation: setup, every OpenLauncher feature, the tools inside E-Sys, the BimmerCode Backup Editor, updating and contributing.

Current psdzdata ships CAFDs with every FDL name trimmed to `.`. E-Sys then shows a tree of dots. Open CAFD Map rebuilds what it can on your own machine:

- **Value labels from BMW's own coding rules.** Every value still carries the rule that selects it, and it's turned into readable text. For example `wert_02 [SA5AC]` means "value 2, coded when option 5AC is fitted". `[n/a here]` means the rule never applies to your reference vehicle class.
- **Names from the community.** `names\*.tsv` holds group, function and value names people have found: BimmerCode, screenshots, coding tables, backup diffs. Each name is keyed by CAFD id + datagroup + byte + mask, so it applies to every software version that has that function.
- **Contributed definition XMLs and cheat sheets.** `definitions\` holds definition files and cheat sheets people have shared, including the public community cheat sheets (GPL-3.0). `names\cheatsheet\` adds BMW names from a cheat sheet whose file can't be shipped. Their names are merged in the same way. A contributed definition is also used directly when your psdzdata doesn't have that CAFD version.
- **BMW's untrimmed names.** `definitions\untrimmed\bmw\` holds BMW's own group, function and value names (including the `aktiv` / `nicht_aktiv` labels of on/off options) from psdzdata old enough to still carry them: about 100,000 functions and 257,000 values across 249 CAFD ids. They're keyed by each datagroup's exact function layout, so they apply to every software version with that layout and never land where bits moved.
- **Names from E-Sys Plus's reference CAFDs.** E-Sys Plus shows names for newer, trimmed CAFD versions by looking them up by position in reference CAFDs of its own, so wherever BMW inserted a function, every later name lands on the wrong field. `definitions\untrimmed\transferred\` holds these names put back on the fields they belong to (`untrimmed.py realign`), for 317 CAFD ids: E-Sys 3.35.3 dumps plus Inspelning's E-Sys Plus 3.8.1 reads of every CAFD version ([discussion #9](https://github.com/shamair28/OpenCAFDMap/discussions/9)). A version gets one only where the field, all of its value codes and, for on/off flags, its coding rules and neighbouring fields match. Against BMW's own names, 99.5% agree. They're still always shown as unverified (see below).

  Both kinds are used twice: built into your definition DB (Backup Editor and E-Sys), and applied by the E-Sys agent at runtime, so even CAFD versions that were never exported get named when you open them.
- **Option titles.** FP criteria show the factory option's title (`SA5AC High-beam assistant`), from `data\sa_titles.tsv` or your own decrypted ISTA database.

- **BMW-style placeholders** for everything not named yet: `<Group>_<start>_<end>_<mask>`, e.g. `PfFesMaster_9_9_255`.

**A name ending in ` (?)` isn't proven for the CAFD version you have open: check it before coding.** It was found on another version, or E-Sys Plus transferred it, and the comment says which. Names without the mark are BMW's own for that layout, rows scoped to that version (`names\versioned\`, a definition made from that version), or your own `my_names.tsv`.

Everything above ships with the repo, so a fresh install sees every shared name. Only your private `my_names.tsv` and cheat sheets you add yourself stay local.

### Main series and E-Sys connection target

BMW gives every chassis two codes, and they often look alike. They come from different BMW data and go in
different places:

- **Main series** groups the CAFDs and vehicle profiles a chassis uses. Set it under **Main series** in
  OpenLauncher's Settings: value labels, the option codes behind each value (`wert_02 aktiv [SA5AC]`), are worked
  out for it. Names don't depend on it.
- **E-Sys connection target** is what you select in E-Sys when connecting. It's the first part of the car's I-step
  (`S18A-26-11-520` → `S18A`).

| Chassis | Main series (Settings) | E-Sys connection target |
|---|---|---|
| F82 (M4) | `F030` | `F020` (E-Sys lists it as `F20`) |
| F87 (M2) | `F020` | `F020` (`F20`) |
| G20 (3 Series) | `G020` | `S18A` |
| G80 (M3) | `G020` | `S18A` |
| G01 (X3) | `G001` | `S15A` |

The two codes differ for 78 of the 175 chassis psdzdata has connection data for. The **chassis lookup** in OpenLauncher's Settings shows both for yours.

With the wrong main series, E-Sys still shows the same names, but value labels lose their option codes or show
`[n/a ...]`: labelling one G20 CAFD as `F030` instead of `G020` kept all 3,056 names and changed 1,511 value labels
(`R_GANG_AKUSTIK_ENABLE`: `aktiv [SA807]` became `aktiv [n/a here]`).

### Coverage

The coverage bars below count CAFD ids by **main series**, not by E-Sys connection target: those with BMW's
own names, those with only E-Sys Plus's names (shown with ` (?)`, check before coding), and the rest, which
OpenLauncher names itself. A CAFD id counts when some of its functions are named, so this isn't the coverage of
every ECU or function on your car. For an F82's GHAS (`000007C3`), version 019.000.000 has names of its own
(`names\versioned\GHAS.tsv`).

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/images/coverage-dark.svg">
  <img src="docs/images/coverage-light.svg" alt="E-Sys connection targets by chassis, including F82 under F020, followed by CAFD name coverage by main series: G-chassis 36% of CAFD ids with BMW's own names plus 48% with E-Sys Plus names, F-chassis 68% plus 28%." width="760">
</picture>

Not in the chart: BMW i (I001), Rolls-Royce (RR01/RR11/RR21), Motorrad (K-series) and the other ranges in psdzdata, where 109 of 195 CAFD ids (56%) have BMW's own names and 43 more (22%) E-Sys Plus names.

OpenLauncher works with any main series ([above](#main-series-and-e-sys-connection-target)). Most current CAFD versions are newer than the last psdzdata that carried names, so across every G020 CAFD version only about 0.5% of functions carry BMW's own names; about 56% carry a name marked ` (?)` (mostly E-Sys Plus's reference names, realigned). OpenLauncher dynamically calculates the rest: functions are named from their group, byte and mask, and values are labelled with their coding rules. Untrimmed dumps of CAFDs your series doesn't share with those raise its bar the most ([CONTRIBUTING.md](CONTRIBUTING.md)).

### Before / after
The same BDC NCD (CAFD 00007083) in E-Sys's FDL-Editor, first in stock E-Sys, then in E-Sys started from OpenLauncher:

| Stock E-Sys | With Open CAFD Map |
|---|---|
| ![Stock E-Sys: every group, function and value is "."](docs/images/before.png) | ![With Open CAFD Map: groups, functions and values are named](docs/images/after.png) |

It also includes a **BimmerCode Backup Editor**: edit parameters inside BimmerCode backups (iOS and Android) and write them out as new backups to restore from the phone.

> Open CAFD Map is not affiliated with BMW. Contributed files in `definitions\` come from their contributors. Coding a car is at your own risk.

## Requirements
- Windows with **E-Sys** and its **psdzdata** (the psdzdata folder E-Sys is set up with)
- **Python 3.10+** with tkinter (the python.org installer includes it). No extra packages needed; setup can install Python for you.
- **E-Sys 26.x** (Java 15+) additionally needs the standalone Nashorn jars in `ocm\vendor\nashorn\`; see [E-Sys 26.x](#how-the-labels-get-into-esys-and-why-it-cant-conflict-with-other-launchers).

## Install
1. On the [**Releases**](https://github.com/shamair28/OpenCAFDMap/releases/latest) page, download **`OpenLauncher-Setup.bat`** and double-click it. Windows may warn about a downloaded file: choose *More info* → *Run anyway* if you trust it.
2. Setup:
   - asks for an install folder (default `%LOCALAPPDATA%\OpenCAFDMap`; no admin rights needed)
   - checks for Python and offers to install it with `winget` if it's missing
   - downloads the latest release, verifies its SHA-256 checksum and installs it
   - creates **OpenLauncher** shortcuts on your Desktop and in the Start menu

**Upgrading:** run setup again. Your `workspace\` and settings are kept.
**Manual install:** extract `OpenCAFDMap.zip` from the release (or clone the repo) anywhere and double-click `OpenLauncher.bat`. OpenLauncher's **Desktop shortcut** button adds the icon shortcut.
**Uninstall:** delete the install folder and the OpenLauncher shortcuts.

## Quick start
1. Open **OpenLauncher** (the shortcut, or `OpenLauncher.bat`).
2. Check the **E-Sys folder** (found automatically if it's in the usual place) and the **Main series** of your car (`F030` for an F82, not the E-Sys target; the dropdown lists the chassis in each). Leave psdzdata empty to use the one E-Sys is set up with. Press **Save settings**.
3. Pick your chassis in the **chassis lookup** in Settings to see its E-Sys connection target (`F020` for an F82, listed as `F20` in E-Sys). Press **Start E-Sys with Open CAFD Map**, select the target in E-Sys when connecting, and open a CAFD. The tree shows names and labels without a full build.
   - The first start reads your psdzdata's FA→FP mapping once (about 20 seconds) so option codes like `SA5AC` show up.
   - A CAFD opened for the first time shows BMW's untrimmed names straight away. Within a few seconds its full definition is built in the background (every shared name, value labels from the coding rules, your `my_names.tsv`) and the tree updates by itself. Later opens are instant.
4. You don't need **Build definitions**: E-Sys builds each CAFD's definition when you open it, and the **BimmerCode Backup Editor** builds definitions for just the CAFDs in your backups (usually under a minute). A full build (half an hour or more) is only for the command-line search tools.

Optional settings:

| Setting | Use |
|---|---|
| **BimmerCode backups** folder | Your car's exact CAFD versions are always exported, and the Backup Editor can import the backups. |
| **Reference vehicle** | Shortens labels to what matters for that vehicle class (series, market, LCI, engine). |
| **Cheat sheets** folder | Extra FDL cheat-sheet XMLs you have (the public community sheets are already included). Imported locally only, never shared. |
| **Export every CAFD version** | Exports all versions instead of the newest 3 plus the versions in your E-Sys SVT/CAF/NCD folders and your backups. |

After editing names, press **Apply names** (a few seconds), then reopen the CAFD in E-Sys.

## Updating definitions
New names and definition files are merged into the repo all the time; you don't need to reinstall to get them. OpenLauncher's **Definition updates** button:

- **Check for updates.** Also runs quietly when OpenLauncher opens. The label shows your installed definitions version and the latest available one.
- **Update now.**
  1. Downloads the latest `names\`, `definitions\` and `data\` from GitHub and verifies every file against the published checksums.
  2. Backs up any of your own edits to those folders (to `workspace\backups\`) and swaps the new files in.
  3. Re-applies names so E-Sys and the Backup Editor use them straight away.
- **Definitions up to date.** Nothing to do; clicking checks again.

Your workspace (DB, settings, `my_names.tsv`) is never touched.

**Launcher updates** (new OpenLauncher releases) are checked when OpenLauncher opens too. **Update launcher** downloads the latest release's `OpenLauncher-Setup.bat` and runs it for the folder OpenLauncher is installed in, even if that isn't the default folder. OpenLauncher closes, setup replaces the program files (keeping `workspace\` and `config.json`) and OpenLauncher starts again. Close E-Sys first. Any edits you made in `names\`, `definitions\` or `data\` are backed up to `workspace\backups\` first. If the release's definitions are older than the ones you had, OpenLauncher offers the newer definitions again right after.

**Git clones** follow `origin/main` instead of releases:
- **Update launcher** runs `git pull --ff-only`, then restarts OpenLauncher.
- **Force update** also works when a plain pull can't run (local edits or commits). It first saves everything, then moves `main` to `origin/main`:
  - uncommitted changes go to a git stash (`git stash list`);
  - local commits get a branch named `openlauncher-backup-<time>`.

  `workspace\` and `config.json` are git-ignored and never touched. A git clone is updated with `git pull --ff-only`. Command line: `python ocm\updater.py [--update]`.
- **Definition updates** in a clone also work when the pull can't run (your own commits, another branch): only `names\`, `definitions\`, `data\` and `definitions.json` are taken from `origin/main` (through git, checked against `definitions.json`), and your code and history stay as they are. Your edits to those files are backed up to `workspace\backups\` first.

The definitions version (`definitions.json`, e.g. `2026.11.09.1`) is bumped automatically on GitHub after every merged contribution.

## How the labels get into E-Sys (and why it can't conflict with other launchers)
Open CAFD Map **only runs inside an E-Sys it starts itself**: OpenLauncher's **Start E-Sys** button, or `Start-ESys-OpenCAFDMap.bat`.

- It starts a **new** E-Sys process from E-Sys's own JRE, classpath and VM options, read from your E-Sys version's own `E-Sys.bat` (only the classpath, working folder, `-X`/`-D` options, Java 9+ `--add-opens`/`--add-exports` and main class are taken; other additions such as `-javaagent` are left out). Java's built-in JavaScript runner is the entry point (or standalone Nashorn on Java 15+, below). [`esys/bootstrap.js`](esys/bootstrap.js) loads [`esys/agent.js`](esys/agent.js), then calls E-Sys's normal main class.
- **Nothing is installed into E-Sys**: no edited `.bat`, jar, config file, `-javaagent` hook or environment variable. The E-Sys folder is only read. E-Sys started any other way (`E-Sys.exe`, `E-Sys.bat`, another launcher) never sees our code.
- Both scripts **refuse to run** unless OpenLauncher's `-Docm.launcher=1` switch is present.
- The agent only **renames tree nodes in memory** (group, function and value names). It never changes coding data, NCDs or anything E-Sys sends to the car. The only files it writes in E-Sys's data folder are the FA / SVT backups (below). If it fails to load, E-Sys starts normally without labels.
- When you open a CAFD that has no definition file yet, the agent saves that CAFD as E-Sys loaded it to `workspace\runtime_cafd\` and runs [`ocm/runtime_defs.py`](ocm/runtime_defs.py) on it, the same labelling code as **Build definitions**. Everything stays on your machine. **Apply names** refreshes these definitions too.
- The agent also adds an **OpenLauncher** section to E-Sys's left navigation bar ([`esys/tools.js`](esys/tools.js), below). It's only in E-Sys started by OpenLauncher.

**E-Sys versions:** tested with E-Sys 25.10 (Java 11) and 3.35.3 (Java 8). Labels (including definitions built on demand) work on both: E-Sys 3.x keeps an open CAFD in its older CAF model, which the agent recognises separately, so 25.x is handled exactly as before. The OpenLauncher section (Compare NCD, Cheat Sheet) needs E-Sys 25.x's navigation bar.

**E-Sys 26.x (Java 15 or newer):** Java removed its JavaScript runner in Java 15, so these versions need a standalone one. Put `nashorn-core` and its ASM jars in `ocm\vendor\nashorn\` (the exact files and their licences are listed in [`ocm/vendor/nashorn/README.txt`](ocm/vendor/nashorn/README.txt)); OpenLauncher then starts E-Sys through `org.openjdk.nashorn.tools.Shell` and keeps the `--add-opens` its own `E-Sys.bat` passes. Without the jars it still refuses to start, with a message naming that folder. Verified on E-Sys 26.10.01 (Java 17): startup, labels and the OpenLauncher section work, and the FA/SVT backup is enabled there too (check `FABak`/`SVTBak` after your first read). The in-E-Sys tools are tried rather than guaranteed on 26.x, and Cheat Sheet **Apply** stays off until **Try anyway** is ticked. The jars are local, git-ignored and never used by an E-Sys started any other way.

**Other E-Sys versions** (for example 22-24) are tried rather than blocked. Labels, Compare NCD, the Cheat Sheet window and the FA/SVT backup run wherever E-Sys has what they need, and switch themselves off (with a line in `agent.log`) where it doesn't. Only Cheat Sheet **Apply**, which edits through E-Sys's FDL Editor, is held back on versions OpenLauncher wasn't tested with: tick **Try anyway** in OpenLauncher to allow it there.

**Logs** are in `workspace\logs\`: `esys.log` (E-Sys's own output for the latest start, previous one in `esys.prev.log`; attach it to bug reports), `agent.log` (labels and tools), `runtime_defs.log` and `decrypt.log`. If E-Sys fails while starting, it closes instead of leaving the splash screen up, and OpenLauncher shows the reason.

If you use a commercial launcher, keep using it as before. It runs its own E-Sys without Open CAFD Map; use OpenLauncher when you want the labels.

## Tools inside E-Sys
E-Sys started by OpenLauncher has an **OpenLauncher** section at the bottom of its left navigation bar.

**Compare NCD.** Two NCD files side by side, with the same names and value labels as the FDL editor.
- **NCD File 1** / **NCD File 2**: the file pickers open in E-Sys's CAF folder. **Compare** lines both files up function by function (group, byte, mask), so two versions of the same CAFD compare too.
- **NCD 1 is on the left and NCD 2 on the right.** Every function whose value differs is red on the right, and both sides scroll together. **Differences only** hides the identical rows.
- **Save diff** writes the differences as a tab-separated file (`NCD_diff_<cafd>_<v1>_vs_<v2>.tsv`). It opens in Excel or any editor: a `#` header with both files and CAFD versions, then one row per difference (`status`, `cafd_id`, `address`, `group`, `function`, `start`, `end`, `mask`, `hex1`, `value1`, `hex2`, `value2`).
- **Without a definition for that CAFD version**, the panel decrypts the CAFD with E-Sys's own PsdZ and builds the definition first (a few seconds, the same way as above).
- **Read-only:** Compare NCD never writes an NCD. To change coding, use the FDL editor as usual.

**Cheat Sheet.** E-Sys's own FDL Editor on the left, cheat sheets on the right.
- **The editor is E-Sys's real FDL Editor module:** load, edit, save and code exactly as usual. An NCD you opened with Coding's **Edit NCD** stays open when you switch to Cheat Sheet.
- **Sources:** the right pane lists every cheat sheet entry for the CAFD that's open: every FDL cheat sheet in `definitions\` (the community sheets and contributed ones) and the sheets in your **Cheat sheets** folder. Values can be value names (`aktiv`), hex (`07`) or byte lists for whole records (`04, 52, 44, ...`).
- **Each entry is checked against the open CAFD version:**
  - ✓ **compatible**: the function is at that group, byte and mask, and the value is one of its values. Values given by name, like `aktiv`, are matched through the labels.
  - ● **already set**: the open NCD already has that value.
  - ◐ **partly compatible**: only some steps fit this version.
  - ✎ **custom value**: a raw value that isn't one of the function's preset values, for example a modified light record. Its length is checked against the function.
  - ✗ **not for this version**: the function or value doesn't exist here.
- **Filters:** compatible entries only or all, one sheet or all of them, and a search box. Selecting an entry shows its steps: group, BMW function name, byte and mask, current value, target value and the sheet's comment.
- **Go to** selects the function in the FDL tree.
- **Apply** sets the entry's values in the FDL editor through E-Sys's own edit path. A preset value is picked from the value list; a custom value is entered in the raw value field (`Werte=`), and E-Sys's parsed result is checked byte for byte. Only the NCD open in the editor changes, and E-Sys marks it as modified. Saving and coding stay with you, as usual. Steps that don't fit are skipped and listed.

**FA Helper.** A vehicle order (FA / VO) editor: options (SALAPA), HO-words and E-words as tick lists with their titles, checked as you edit.

![FA Helper in E-Sys: a G20 FA with two conflicts flagged in red (two sound systems, two transmissions) and Check CAFDs listing the CAFDs this psdzdata doesn't have](docs/images/fa_helper.png)

- **Read from E-Sys** takes the FA open in Coding or the FA editor; **Open FA file...** loads one from disk. Your edits stay in the helper until you apply them.
- **Checked live:**
  - the type key and its build date;
  - each option against what's offered for that type key and when (standard / optional, with production windows);
  - two options from one class (for example 2TE and 2TB, two transmissions) are flagged as a conflict.
- **Check CAFDs (PsdZ)** calculates the target SVT for the edited FA at the chosen I-step and lists every CAFD your psdzdata doesn't have, with the option that brought it in.
- **Apply to E-Sys FA** hands the edited FA to E-Sys's FA editor, which marks it "updated, not saved". Saving it and writing it to the car stay in E-Sys, as usual. **Save FA as...** writes it to a file instead.
- **Data:** everything it needs ships with Open CAFD Map in `data\fa\` (8,456 type keys, built from ISTA and KIS) and updates through **Check for updates**, so it doesn't depend on how old your psdzdata is. The CAFD check uses your own psdzdata through E-Sys's PsdZ.

**DTC.** Read the car's fault codes (DTCs) in E-Sys, and clear them after coding. E-Sys doesn't clear faults after **Code**; BimmerCode does, and DTC does the same.

![DTC in E-Sys: faults per module with their code, status (stored, present, pending) and text; a module that refused the read and modules without faults below](docs/images/dtc.png)

- **Read faults:** connect E-Sys to the car as usual (**Open Connection**), open **DTC** in the OpenLauncher section and press **Read faults**. Every module that answers is listed:
  - **Module:** the module's name from E-Sys's SVT when you've read it, otherwise its usual name at that address; **Address:** its diagnostic address; **Fault code:** as the module reports it.
  - **Status:** **present** (the fault is there right now), **stored** (it was there and is remembered) or **pending** (seen, but not confirmed yet).
  - **Description:** the fault's text in English or German (follows E-Sys's language); `-` when there's no text for that code. Where ISTA has more than one text for a code at that address, the most common is shown and the others are in its tooltip.
  - Modules with faults come first, then modules that refused the request, then modules without faults (green).
- **Clear all faults...** asks first, then sends one "clear all faults" request to every module (`14 FF FF FF`), the same request BimmerCode sends after coding, and reads the faults again. A module that doesn't answer gets the request on its own.
  - Faults that are still there come back: clearing only removes what's stored. Fix the cause first.
  - **Also clear info memory** (off by default) also clears BMW's info memory (Infospeicher), which keeps notes that aren't faults.
  - Coding data, the FA and the SVT aren't touched.
- **Connection:** DTC uses the car E-Sys is connected to. A car's gateway takes one diagnostic connection at a time, so while E-Sys is connected, DTC borrows E-Sys's connection for a moment: it closes it, reads or clears, and opens it again with the same settings. If E-Sys's connection can't be opened again, DTC says so: use **Open Connection** in E-Sys.
  - The **Gateway** field shows the address DTC used. **From E-Sys** fills it from E-Sys's connection; you can also type an address, for example `tcp://169.254.0.8:6801`.
  - DTC doesn't start while E-Sys is busy (coding, flashing).
- **Fault texts** ship with Open CAFD Map in `data\dtc\`, built from ISTA, and update through **Check for updates**. Nothing from ISTA is needed on your PC.

**FA / SVT auto-backup.** Every FA and SVT that E-Sys reads from the vehicle, and every SVT target it calculates, is saved as a copy in E-Sys's data folder (`Path.Home`, for example `H:\Data`), with no button to press:
- **FA:** `FA\FABak\<series>_<VIN>_FA.xml`; **SVT actual:** `SVT\SVTBak\<series>_<VIN>_SVT_IST.xml`; **SVT target:** `SVT\SVTBak\<series>_<VIN>_SVT_SOLL.xml`, for example `G020_WBA12345670A12345_SVT_IST.xml`. The files are E-Sys's own FA / SVT XML, so **Load** opens them like any other.
- **Covered:** Vehicle Order **Read**, SVT Actual **Read (VCM)** / **Read (ECU)** and SVT Target **Calculate** in Coding, and the FA and SVT editors. Files you **Load** aren't copied. Changes you make to a calculated target by hand aren't copied either; calculate again for a new copy.
- **Save As names:** when you save an FA or SVT that has no file yet, E-Sys's file dialog suggests the same name (VIN, and `IST` / `SOLL` for an SVT). You can still change it. Only Save / Save As clicked with the mouse (button or menu) fills the name, not Ctrl+S.
- **FA Name / Kommentar:** an FA whose **Name** and **Kommentar** are empty (as E-Sys reads or loads them) gets them filled in, so the FA tree shows which car it is: Name `G20 318D (5V31) WBA12345670A12345`, Kommentar body, market, drive, engine, build date, paint, upholstery and the FA's date. This only changes E-Sys's FA list entry, not the vehicle order itself; it's saved when you save the FA.
- Backups made before this version are named `<series>_<last 7 of VIN>.xml`; they stay where they are.
- **Older backups are kept:** if the backup for that car already exists with different content, it's renamed to `<name>_<date-time>.xml` first. Reading an unchanged car again doesn't add a copy.
- **Log:** every backup is written to `agent.log`. Tested on E-Sys 25.x; on other versions it's tried too (see E-Sys versions above), so check the folders after your first read.

**Target auto-detect.** In E-Sys's **Connection** dialog, when you connect by **VIN** and E-Sys has found the car, the target that matches the car is selected for you:
- Characters 4-7 of the VIN are the car's type key (`WBA5V31...` → `5V31`, a G20). Open CAFD Map's type key table (`data\fa\typekeys.tsv.gz`) gives its target series, `S18A` here, and the newest gateway target of that series in your psdzdata is selected, for example `S18A_26_11_534_V_004_000_003`. If the main series filter hides it, the filter is switched to that series.
- A target of the right series that's already selected (yours, or E-Sys's last connection) is kept, and you can pick any other target before **Connect**. Nothing is written anywhere; `agent.log` says what was selected and why.
- With a wrong target, E-Sys can't reach some modules (for example `HU_MGU_63_ETHERNET ... doesn't map to an item [1694]` when a G20 is connected as `F001`).
- Off in OpenLauncher's launch options: **Target auto-detect**.

**Modern look.** E-Sys 25 and 26 already draw their window with FlatLaf; ECUX switches it to FlatLaf's newer light / dark theme (E-Sys's own dark mode setting is kept), with rounded buttons and panel frames, thin scroll bars and roomier trees and tables. Nothing is installed or written; off in the launch options: **Modern look**.

**Performance boost.** E-Sys's own launcher gives it 1 GB of memory. With this option E-Sys gets a quarter of the PC's memory, up to 4 GB (never less than its own), and Java's string deduplication: room for big SVT / TAL calculations without slowing down. It doesn't change how fast E-Sys starts: about 26 s of E-Sys 26's start-up is its own work (the KIS knowledge bases and PSdZ in psdzdata), ECUX adds about 1.5 s. Off in the launch options: **Performance boost**.

## BimmerCode Backup Editor
OpenLauncher → **BimmerCode Backup Editor**. Pick a backup, find a parameter by name, stage values, and **Write new backup**. Your original backups are never modified. Every new backup is a byte copy with only the edited coding bytes changed, verified after writing. Read [docs/BC_EDITOR.md](docs/BC_EDITOR.md) before restoring one.

![BimmerCode Backup Editor: backups on the left, the BDC_BODY3 parameters with BMW names in the middle, and the selected parameter's values (wert_01 aktiv, wert_02 nicht_aktiv) on the right](docs/images/bc_editor.png)

## Contributing names
The names are the heart of the project, and every name helps everyone with that ECU. See [CONTRIBUTING.md](CONTRIBUTING.md). In short:

1. Add a row to `names\<ECU>.tsv`, or a definition XML / cheat sheet to `definitions\`.
2. Say where the names come from.
3. Run **Check contributions**.
4. Open a pull request.

## Command line
```
python ocm\pipeline.py build | names | check     same as OpenLauncher's buttons
python ocm\esys.py launch                         start E-Sys with Open CAFD Map
python ocm\runtime_defs.py --all                  rebuild the definitions E-Sys made on demand
python ocm\defdb.py search 5AC --cafd 000043AF    query the definition DB
python ocm\bc_tool.py show latest:BDC_BODY3 --group 3221
python ocm\cod_import.py --sheet                  BimmerCode backup diffs -> a sheet to name
python ocm\check_names.py --db                    which names match your DB
```

## Layout
```
OpenLauncher.bat           OpenLauncher (openlauncher.py)
Start-ESys-OpenCAFDMap.bat E-Sys with labels, using the saved settings
names\                     community names (CC0)          <- contributions go here
  cheatsheet\              BMW names from a cheat sheet that can't be shipped
definitions\               contributed definition XMLs and cheat sheets   <- and here
  community-cheatsheets\   public community cheat sheets (GPL-3.0, unchanged)
definitions.json           definitions version + checksums (bumped by GitHub; used by the updater)
data\                      FP criteria labels, SA option titles, ECU names, reference vehicles (contexts)
esys\                      bootstrap.js + agent.js + tools.js + cheatsheet.js + backup.js (in E-Sys), decrypt.js (headless), test_agent.js
ocm\                       Python tools: build_defdb, export_defs, rules, defdb, bc_tool, bc_gui, ...
  vendor\nashorn\          optional standalone Nashorn jars for E-Sys on Java 15+ (git-ignored)
docs\                      Backup Editor guide, examples
assets\                    OpenLauncher icon (make_icon.py redraws it)
installer\                 OpenLauncher-Setup.bat + release builder (used by the release workflow)
workspace\                 (created locally, git-ignored) DB, decrypted cache, definitions, runtime_cafd, logs, backups
```

## Licence
Code: MIT ([LICENSE](LICENSE)). Names in `names\`: CC0 ([names/LICENSE](names/LICENSE)), so anyone can reuse them. Files in `definitions\` keep the licence stated in them; otherwise CC0.
