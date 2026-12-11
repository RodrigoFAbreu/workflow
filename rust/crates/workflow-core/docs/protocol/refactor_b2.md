# Refactor B2: the shared files split per slice, and portable case paths

A refactor of the harness and its records. No Rust behaviour changes and no expected answer
changes: every case's `case.json`, `expected/` and `expected-rust/` bytes are the same, apart from
the stored names of the fixture paths below, and every case's verdict is the same. The tools are in
`rust/parity/tools/refactor_b2/`. The layout a new slice follows is in [index.md](index.md),
"Adding a slice".

**The wrappers.** `rust/parity/adapters/parity_wrappers.py` (5,065 lines, one section per slice)
became 41 slice modules `adapters/wrappers/<slice>.py` and `wrappers/_common.py`;
`parity_wrappers.py` is now the registry, one `from wrappers.<slice> import *` line per module in the
order the sections were written, so a case still calls `parity_wrappers.<name>`. Each section's text
moved unchanged. A module imports what its code names; the 34 private names that more than one
slice uses (the `setup` steps and their constants, the fixed temp root, the protocol call views,
the seams) moved to `_common.py`. Two sections were not split: steps 2a and 2b are one module,
`s2ab`, because `fp_after_mkdir` and `fp_after_mkfifo` reach any `fp_*` wrapper through `globals()`, and the three
parts of step 5g are one module, `s5g`. `p5d` imports P5b-2's two wrappers it reuses.
`wrapper_equivalence.py` imports the module from before the split and the registry and finds every
one of the 567 public wrappers there with the same code (the same instruction stream; a class body's
`__firstlineno__` aside), the same defaults and the same globals, followed recursively (each module
global the same module object, each helper the same code): 0 differences. `test_wrappers.py` holds
the 567 names as a frozen list and checks that each slice module is registered once, that no public
name is defined twice, that every name is a def and that only the registry star-imports.

`parity.py changed` reads the new layout as it read the single module: a change to a slice module
that only appends selects the function cases calling an appended name plus one canary case, any
other change every function case (the registry imports every module, so a module's top level runs
in every function case); a new slice module is read as appended to an empty module, and a registry
change that only registers new modules selects nothing itself (`wrapper_selection`,
`registry_selection`; `test_changed.py`, `WrapperModulesTest`).

**The defect register.** `rust/parity/defects.toml` became `rust/parity/defects/<slice>.toml`, 50
files. An entry whose cases come from several slices, and the four the brief names (DIV-FLOAT,
DIV-NESTING, DIV-LONE-SURROGATE, DIV-NONUTF8-ARGV), live in `_shared.toml` with no case of their
own: six entries and the example. Every other entry lives in the file of the slice that introduced
it. Each case is listed in the file of the slice whose pull request added it (the commit that
added its `case.json`), in an `[[extend]]` table when another file defines the entry. The harness
merges the files (`merge_register`) and refuses a case listed twice (under two ids, or twice under
one), an `[[extend]]` of an id no file defines or of an example entry, an id defined twice and any
other table. `judge_divergence` (through `check_defect`) and `run_mutants` (through `parity.py
check`) read the merged view, and `changed` compares the merged views of its two revisions. The
merged view of B2's files equals the register before the split, compared as data: 19 entries, 513
cases (`test_defects.py`, against `tools/refactor_b2/defects_pre_b2.toml`). DIV-NONUTF8-ARGV is in
`_shared.toml`, ready for slice A1's `[[extend]]`. The `register_pins.py` tools of slices 5j to 5q
and R1 write their slice's file.

**The records.** `PROTOCOL.md` became one document per slice in this directory, in the order of the
former sections, and `index.md`; `PROTOCOL.md` points here. Each section's text is byte-identical
apart from its headings, one level up: joined back with the headings restored, the documents are
the former file byte for byte. The former file had no intra-document link or anchor. Its citations
in code, tools and tests (`pure_state/mod.rs`, `tests/protocol_rows_p5b2.rs` and `_p5d.rs`, the
P5e to P9d tools, `rust/coverage/verdicts.toml`, `ARGPARSE.md`) now name the slice's document. The
narrative of the earlier slices is unchanged, so it still names `PROTOCOL.md` and `defects.toml`
where it describes what those slices did.

**The tables.** The row table was split per slice from slice P5a on (`protocol_rows_<slice>.rs`,
listed in `ROW_TABLES`), and slice P9a retired the pending-row tables that the slices used to
append to (`PENDING_ROWS`, and the oracles in `boundary_table.py` and `protocol_p6/common.py`). The
boundary table is one generated table, the frozen Python's whole catalogue walk, that no slice
appends to, so it is not split; `boundary_table.py --check` passes before and after.

**Portable case paths.** Over the 371,794 tracked paths under `rust/parity/` (40,255 cases) before
the change (`path_classes.py`; no case directory name falls in any class):

| Class | Paths | Cases |
| --- | --- | --- |
| a reserved name (CON, PRN, AUX, NUL, COM0-9, LPT0-9, any extension) | 0 | 0 |
| a trailing dot or space | 54 | 27 |
| one of `<>:"\|?*\` | 229 | 137 |
| a control byte (0x00-0x1f) | 87 | 53 |
| names that collide ignoring case, in one directory | 16 | 6 |
| names that collide ignoring Unicode normalization | 0 | 0 |
| a name that is not UTF-8 | 0 | 0 |
| longer than 260 characters from the repository root | 0 | 0 |
| longer than 260 characters after a 43-character Windows checkout prefix (`C:\Users\<20 characters>\src\workflow\`) | 5 | 4 |

213 cases hold at least one such path, all inside their fixture trees (`input/`,
`expected*/files/`). The scheme, decoding and the guard are in `rust/parity/README.md`, "Portable
case paths": a name Windows or macOS cannot hold is stored as `%%` plus `%XX` escapes of its unsafe
bytes and of `%`, and siblings that differ only in case escape their case-sensitive characters.
`reencode.py` rewrote the 213 cases' trees: 376 files renamed, no content changed. Case directory
names were all portable, so case ids are unchanged and nothing that cites them changed. The one
long path (222 characters, in `protocol-p9d-trwithdraw-s03-r9-reconcile-progress-w-publish-and-bind-plan-bundle`)
needs `core.longpaths` on Windows; `test_portable_paths.py` lists it and refuses any other.

`path_equality.py` materialises every case directory with the harness's materialiser and compares
the (path bytes, type, mode, content) list with the checkout before the change, and what
`read_expected` reads from each `expected*/`: 40,255 cases, 543,228 entries, 0 differences.

**Shared fixtures: not needed now.** `shared_fixtures.py` groups the trees by the content hash of
the materialised tree. The corpus is 371,446 files, 375.1 MB of content and 1,773.9 MB in 4 KiB
blocks on disk. The 8,114 `input/` trees that hold a file fall in 3,651 distinct trees; storing each once would save
9,533 files, 2.7 MB of content (0.7%) or 39.5 MB of blocks (2.2%); the largest group, 286 copies of
a 4-file tree of the P8 command-line cases, saves 4.7 MB of blocks. Only 8,194 of the 40,255 cases have
an `input/` tree: most build their fixture from `case.json` itself (a `repo` spec in 14,371, the
wrappers' setup steps in others), which shared trees would not reach. The recorded `expected*/files/` trees would save 31.4 MB of
content (8.4%), 247.5 MB of blocks (14.0%), but they are outputs, not fixtures. Both are far below
the 30% bar. Time is not a reason either: the CI checkout takes 20 to 28 seconds of a 42 to 70
minute parity shard, a local checkout of the whole tree 4.9 seconds, and materialising every
`input/` tree once 1.1 seconds.

**Evidence.**
- Parity, the whole corpus at the branch point and after, `both` and `check` (`--jobs 10`, the
  same binaries): 513 `DIVERGED`, 39,740 `PASS`, 2 `SKIP` and no `FAIL` or `ERROR` each time; the
  per-case verdicts of the two report files are identical (0 differences in 40,255 cases). Locally
  `both` took 947 and 988 seconds, `check` 83 and 84; importing the registry costs about 4 ms more
  per function case than the single module (160 against 164 ms).
- Mutants: `mutant_sample.py` builds 20 mutants of the slices' own lists (refactor B1 4,
  refactor A 3, P9d 4, P9c 2, P9b 2, P5f 3, the bundle id 2) and runs `check` with the harness
  before the split on the cases before it, and with B2's harness on B2's cases. The kill sets are
  identical for all 20 (0 to 1,720 cases each, 2,414 in all; eight of the mutants kill cases the
  register lists, 131 of them). Two of them, as in refactor B1, are killed only by the unit tests.
- `path_equality.py`: 0 differences over 40,255 cases; `wrapper_equivalence.py`: 0 differences
  over 567 wrappers; `boundary_table.py --check` and `ledger.py --check` pass. The ledger was
  regenerated: 42 rows now cite the slice documents instead of `PROTOCOL.md`; no verdict changed.
- `parity.py changed origin/main HEAD` selects every case (40,255): B2 changes `parity.py` and
  `.github/workflows/rust.yml`, which run every case. On slice B1's own change it selects the same
  497 cases as before the split.
- Size: the tree grows by 124 files and 0.24 MB (the split modules, documents and register files
  replace their single files; the 376 renamed fixture files keep their bytes; the tools, tests and
  the register snapshot are new).
