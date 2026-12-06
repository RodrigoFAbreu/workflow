# workflow-pyast

A port of CPython 3.14.10's parser front end: `ast.parse(source, filename)` for a
`str` source, mode `exec`, default `feature_version`, `type_comments=False`.
`workflow_state.py`'s `_static_import_closure` needs it, and decision D-017 makes
it a port, not a call to `python3`. The crate is standard library only, has no
dependencies and contains no `unsafe` code. Its code and data are derived from
CPython under the PSF license (`LICENSE-PSF`, `NOTICE`); the Unicode tables are
under the Unicode License v3 (`LICENSE-UNICODE`).

The reference is CPython tag v3.14.10 (b703b2c). The local `python3` must be
that interpreter: it is the differential oracle of every test below.

## Slices

| PR | Content | State |
|---|---|---|
| A | tokenizer, token tables, Unicode data, token-level differential harness | this page |
| B | generated PEG parser (generator under `rust/codegen/`), AST and `walk` | planned |
| C | second (error) pass, `pegen_errors.c`, the depth limits, fuzzers | planned |
| D | parity shim ops `pyast.parse` / `pyast.walk`, cases | planned |

## Layout

| Path | What |
|---|---|
| `src/lexer.rs` | the C tokenizer (`Parser/lexer/`, `Parser/tokenizer/helpers.c`, `utf8_tokenizer.c`) |
| `src/errors.rs` | `SyntaxError` with `str()` exactly as `SyntaxError.__str__`, `PyErr`, `Warning` |
| `src/unicode.rs` | XID classes, printability, NFKC, `\N{...}` name lookup |
| `src/generated/` | generated tables, never edited by hand |
| `grammar/` | vendored CPython inputs, `PINS.sha256`, the alias list |
| `tools/oracle.py` | the differential oracle (CPython itself) |
| `tools/extract_parser_c_manifest.py` | one-off: `grammar/parser_c_rules.txt` from `Parser/parser.c` |

## The tokenizer

`Lexer::new(source, filename)` is `_PyTokenizer_FromUTF8(str, exec_input=1,
preserve_crlf=0)`, which is what `compile()` uses for a `str` (the
`PyCF_IGNORE_COOKIE` path: no coding-cookie or BOM handling, the text is
already Unicode). The caller refuses a source holding a NUL byte first, as
`compile()` does (`source code string cannot contain null bytes`).
`next_token()` is `_PyTokenizer_Get`. The input is newline translated first
(`\r\n` and `\r` become `\n`, a final newline is added), and
token offsets index that translated text (`Lexer::source`).

The state machine is a line-by-line transcription of `lexer.c`, with byte
offsets for the C pointers. It keeps:

- the indentation stacks: `TabError` (`Done::TabSpace`), `IndentationError` from
  `Done::Dedent`, and `Done::TooDeep` at `MAXINDENT` (100);
- the bracket stack (`MAXLEVEL` 200, `too many nested parentheses`) with the
  line and column of each opening bracket, which the parser's
  `'(' was never closed` error reads;
- numbers, with the `invalid ... literal` errors and the `SyntaxWarning` for a
  number glued to `and`, `else`, `for`, `if`, `in`, `is`, `not` and `or`;
- string prefixes, unterminated strings, f-strings and t-strings (the mode
  stack, `MAXFSTRINGLEVEL` 150, format specs, the `=` debug text and the
  t-string interpolation text in `Token::metadata`);
- PEP 3131 identifier checks and the non-printable-character error.

It leaves out what `ast.parse` never reaches: interactive input, type comments,
the `tokenize` module's extra tokens, and decoding (the input is valid UTF-8
without NUL; `compile()` refuses NUL before tokenizing).

Errors follow CPython: either an exception in `Lexer::err` (a `SyntaxError`
with CPython's message, line, character offsets and text) and `Done::Error`,
or a status in `Lexer::done` with no exception (`Eof` inside brackets,
`Dedent`, `TabSpace`, `TooDeep`, `LineCont`), which the parser (PR B/C) turns
into its `SyntaxError` as `_Pypegen_tokenizer_error` does.

Warnings are data: `Lexer::warnings` holds each `SyntaxWarning` in emission
order with its message and line. `ast.parse` prints them through the warnings
module; printing is the caller's job (slice 5g). With
`Lexer::warnings_as_errors` set, a warning becomes the `SyntaxError` CPython
raises under a `-W error` filter.

## Unicode data

`rust/codegen/gen_pyast_tables.py` generates everything in `src/generated/`
from the reference interpreter's `unicodedata` (Unicode 16.0.0) and from
`grammar/Tokens`:

| File | Size | Content |
|---|---|---|
| `tokens.rs` | 7 KB | token numbers and names, one/two/three-character operators |
| `unicode_tables.rs` | 53 KB | XID_Start, XID_Continue and printable ranges, name families, Hangul name parts |
| `unicode_norm.bin` | 97,548 bytes | combining classes, decompositions, primary composites (Hangul is algorithmic) |
| `unicode_names.bin` | 420,318 bytes | the explicit character names and the aliases, front-coded in blocks of 16 |

`\N{...}` resolution is `lookup_name`: ASCII case is ignored; a name is an
explicit name, an alias, a Hangul syllable (`HANGUL SYLLABLE <L><V><T>`), or a
member of an algorithmic family (`CJK UNIFIED IDEOGRAPH-4E00`, Tangut, Khitan,
Nushu, CJK compatibility, Egyptian hieroglyphs) written with `%04X` digits (so
`-04E00` is refused, as CPython refuses it); named sequences are refused. A
family's members are whatever `unicodedata.lookup` accepts for each code point,
so its extent is the interpreter's.

Name aliases cannot be listed from `unicodedata`. `grammar/name_aliases.txt`
holds them (477): `gen_pyast_tables.py --refresh-aliases` takes the candidates
from perl's `lib/unicore/Name.pl` (Unicode 17.0.0 where it was made; aliases are
stable, so a later version is a superset) and keeps those the reference
`unicodedata.lookup` accepts and that are not the character's own name. The
regular generation re-checks every alias the same way, so CI needs no perl.

Regenerate with `python3 rust/codegen/gen_pyast_tables.py --write`; `--check`
exits 1 when a generated file or a vendored file's SHA-256 pin differs.

## Verification

`cargo test -p workflow-pyast` runs, besides the unit tests:

- `tests/generated_fresh.rs`: `gen_pyast_tables.py --check`.
- `tests/unicode_python.rs`: NFKC of every code point and of 20,000 seeded mixed
  strings, and about 466,000 `\N{...}` lookups (every name, the aliases, family
  members in several spellings, case variants, junk), against `unicodedata`;
  the oracle also checks that `unicodedata.lookup` agrees with compiling
  `"\N{name}"` wherever the name can be written in a literal.
- `tests/tokenizer_python.rs`: the lexer against CPython's C tokenizer
  (`_tokenize.TokenizerIter(readline, extra_tokens=False)`): every token's type,
  text and line and column span, every warning, and the error (class, message,
  line, offsets) or tokenizer status. The default corpus is bounded and seeded:
  hand-written edge cases, 120 files of the interpreter's standard library and
  1,500 mutants (deletions, insertions and swaps), each source that warns once
  more under `-W error`; about 1,800 cases in under a second.

The three tests skip (with a message) when `python3` is not CPython 3.14 with
Unicode 16.0.0, and fail instead of skipping when `CI` is `true`.

The full tokenizer corpus is a local run:

```
PYAST_FULL=1 PYAST_CPYTHON_LIB=<cpython-3.14.10>/Lib \
PYAST_CORPUS_DIRS=<dir>:<dir> PYAST_SEED=0 \
  cargo test --release -p workflow-pyast --test tokenizer_python -- --nocapture
```

It adds every standard-library file, every `.py` file under `PYAST_CPYTHON_LIB`
and `PYAST_CORPUS_DIRS`, the string constants of CPython's syntax tests
(`test_syntax`, `test_exceptions`, `test_fstring`, `test_grammar`, ...), and
20,000 mutants of the seed `PYAST_SEED`.

The two differences between the oracle and the tokenizer `compile()` runs are
handled in the oracle: `TokenizerIter` reads lines through `readline`, so the
oracle splits lines at `\n` only (as the C tokenizer does, unlike
`str.splitlines`), and it yields no token at all for an empty source, so empty
sources are left to the unit tests and, from PR B, to the `ast.parse`
comparison. `TokenizerIter` reports columns from the token's text, so the Rust
side of the comparison does too; the C token's own column fields reach the
comparison through the AST positions in PR B.
