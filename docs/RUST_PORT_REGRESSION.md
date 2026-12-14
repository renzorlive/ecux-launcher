# Rust port: regression status (rust-test vs v3-testing)

This file tracks how the Rust port (`crates/`) compares with the Python launcher on `v3-testing`, which is the
reference. Anyone changing the definition build, the untrimmed packs or the stamps: read the status log first and add
an entry (date, time, commit, what changed, how it was checked).

Rule: **the Rust build must produce byte-identical definitions to the Python build for the same inputs.**
`crates/ocm-core/tests/parity_harness.rs` enforces this strictly (no tolerated differences). Behaviour changes go into
Python and Rust together, or not at all, because v3 and v4 installs read the same names and packs from `main`.

## Status log (newest first)

| When (EST) | Commit | What |
|---|---|---|
| 2026-12-14 14:22 | code: v3-testing 130f63f, rust-test 9d2413f; packs: main c16bf8c, rust-test 6f2d694 | One-function data tables are also named by the reference's **shape** (its single function names values of exactly the field's length; 59 layouts, 0 wrong vs BMW's own). References that agree on the name merge their presets. `parity_harness.rs` gives Python this repo's names and packs, so it compares code on identical inputs. Packs: +74 function, +1,426 value, +207 group names in 51 CAFD ids. |
| 2026-12-14 03:26 | code: v3-testing b9f8a2a, rust-test 12c1ca7; packs: main 511c497, rust-test edaec38 | **One-function data tables named from E-Sys Plus with value evidence** (Python and Rust together). realign names a one-function layout when every version of it shows a value the reference names (fields longer than one byte only, never SYSTEM names). Apply and the agent accept the name in a one-function group when the version at hand shows a named value. Checked against BMW's own names: 779 layouts, 0 wrong. Packs: +43 function, +1,051 value, +145 group names in 42 CAFD ids, nothing removed. Python and Rust give identical realign output (apart from Python's random value choice) and byte-identical definitions. |
| 2026-12-14 02:29 | v3-testing 945b664, rust-test c5b213c | **Stale definitions fixed in both.** New `workspace\definitions_by_series.json` records, per main series, what its DB and its on-demand definitions were made with (launcher, definitions version, whether the FA->FP mapping existed). `needs_refresh()` also checks it. Cause: Apply names relabels only the configured series' DB while `definitions_made_with.json` covers the whole workspace, so a DB of another series could keep old names for good. `definitions_made_with.json` keeps its two keys (3.0.1 compares it as a whole). When a series' FA->FP mapping appears, `FP_<series>.xml` and its on-demand definitions are remade. The export re-exports every definition already in its folder. Python 120 tests, Rust 132 tests pass. |
| 2026-12-14 02:02 | v3-testing 4fb2422, rust-test 26a2750 | `esys/decrypt.js` couldn't save `fafp_<series>.xml` in an install path containing a space (`StreamResult(File)` makes Xalan open a `file:` URI without decoding `%20`). Every launch spent ~19 s decrypting the mappings, and labels had no option codes. Now writes through a `FileOutputStream`. Not on `main` / `v2` yet. |
| 2026-12-14 01:52 | main 0dde7d2 (+ bot 2dc50f5), rust-test 7b31b3a | Removed 16 leaked test-fixture rows from `definitions/untrimmed/transferred/raw/byindex/00002458.tsv.gz` (reference `116_064_000`: `A_FLAG`, `SPEED_MIN`, ...). No shipped name changed. |
| 2026-12-14 01:47 | rust-test e67a464 | **Parity restored** (details below). Verified: G020 2,395/2,395 and F030 2,067/2,067 definition files (incl. FP) byte-identical, on-demand definitions identical, packs written by `vet`/`compat` byte-identical. |
| 2026-12-14 ~00:20 | rust-test 174a894 / 8b4048f vs v3-testing 137d912 | First regression run: findings H1, H2, M1, L1-L4 below. |

## Findings fixed in e67a464

| | Finding | Fix |
|---|---|---|
| H1 | 8b4048f let one-function groups take E-Sys Plus names without the "every value code named" check (realign, `apply_transferred`, `agent.js`) and re-packed 18 CAFD ids. Example: 000026F7 group 3004 is `0:0:11111111b` in every version, but holds 00/01 (049_008_008), 29 (049_009_007) and 2B/2D/2E (051); it got `MAX_MUX (?)` on all of them, and the compat pack for v2 / v3.0.0 got it unmarked. | Reverted. The 18 ids were restored byte for byte from 137d912. |
| H2 | `realign` kept each address's layouts in a hash-ordered `BTreeMap`; Python takes the first equally good layout in DB order. That dropped or moved names in 000017BC 3131, 0000570F 3091 and 000040F8 3001. | `IndexMap` (first-seen order). |
| M1 | XML attribute values weren't normalised (XML 1.0 §3.3.3: literal tab/CR/LF become spaces). A cheat sheet with tabs in `description` split rows of `names_cheats.tsv` and lost the `[source]` tag. | `xmlattr::value` everywhere attributes are read. |
| L1 | Function hints (`driven by ...`) broke ties in another order than Python (`Counter.update(set(...))` follows CPython's set order). | `cpython_set_order` emulates CPython's set table; checked against CPython 3.13 on 200,000 random lists. |
| L2 | Packs were compressed with another deflate implementation and without the gzip FNAME header, so a Rust re-pack changed every hash in `definitions.json`. | flate2 on zlib + FNAME: byte-identical to Python's `gzip`. |
| L3 | `cheat-import ""` was rejected; Python treats it as "no local folder". | Same as Python. |
| L4 | `parity_harness.rs` excused hint and transferred-name differences, so it couldn't catch H1. | Strict. |

Known, not a port bug: Python's `realign` chooses value names at random when two references agree on a function name
but not on its value names (`next(iter(set))`, depends on `PYTHONHASHSEED`). Rust takes the smallest in sorted order.

## Open decisions

- **One-function data tables**: done for fields longer than one byte whose versions all show a value the reference
  names (see the status log). Since then also by the reference's shape (000043AF 016_020_000 Lmm1 -> `Lmm1_Data`). Per-version evidence for flags and multi-value fields was
  measured and is worse than realign (91% / 97% vs 99.66%), so it isn't used.
- **Keep cheat-sheet comments when a transferred name replaces a placeholder** (8b4048f did this; reverted with H1 for
  parity). If wanted, change both implementations.
- **Placeholders use legacy group names** when the group name only comes from the untrimmed packs (e.g.
  `GeneralParameter_0_0_128` in group `LWR`). Same in v3.
- `decrypt.js` and the stale-definition fixes aren't on `main` (next v3 release) or `v2`.
- **Function shifts** (BMW inserting functions in the middle of a group): realign can't carry names past them. Reported for
  000017BE group 3070 from v083 (5 inserted functions) and 3072 from v071 in discussion #1.

## Would another E-Sys Plus scrape help?

Measured on the reads in `transferred/raw/byindex/` (320 CAFD ids, 6,688 loaded versions) and the Agent3353 dumps in
`transferred/raw/`. Background in [discussion #9](https://github.com/shamair28/OpenCAFDMap/discussions/9): E-Sys Plus
names functions by index, and its reference labels aren't real CAFD versions.

- **More loaded versions add nothing.** E-Sys Plus serves one list per CAFD id (sometimes one per layout era) whatever
  version is loaded, and the reads already cover every version in PSdZData 4.62.21 Lite.
- Lists per CAFD id: 314 ids have 1, 3 have 2, 2 have 3, 1 has 5. Where there are several, the loaded main version
  picks the list (17BE: main 005 -> 032_120_000, 042/052 -> 053_120_000, 062 -> 070_120_000, 071 -> 076_102_000,
  080-085 -> 088_022_000).
- Reference labels differ between machines for all 99 CAFD ids where both sources have one. Still, 2,006 of 2,125
  groups (94%) carry the same names under the other label, so another machine mostly yields the same list.
- **What the packing lost.** `raw/byindex` merges all loaded versions of a reference into one set of named and unnamed
  values; the loaded version isn't kept. Re-packing the original per-version reads with the version would let realign
  decide per version from what E-Sys Plus showed for that version. For example, 000026F7 3004 shows 00/01 unnamed in
  049_x but names 2B/2D in 051_x. That needs no new scrape.
- Only BMW's own data (untrimmed PSdZData up to 54.1) or tests on a car (`names/versioned/`) prove a name. G-series
  CAFDs postdate the trim.

## How the comparison is run

Build the same inputs with both implementations from clean roots (`git archive <rev> names definitions data`, plus
`ocm/` from v3-testing for Python or `OpenLauncher.exe` for Rust, and a `config.json`). Then:
`build_defdb` -> `cheat_import` -> `build_defdb --relabel` -> `export_defs --all`, and compare every exported
`CAFD_*.xml` / `FP_*.xml` byte for byte. Compare packs after decompression, then for byte identity. Run `realign` with the
same DBs on both sides. Classify each differing line (name, comment, value label, hint) rather than tolerating it.
