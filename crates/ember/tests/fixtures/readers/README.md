# Reader fixtures

Test files for the readers that parse other tools' own data: Cline, Roo Code
and Kilo Code (`cline/`), Pi (`pi/`), Hermes Agent (`hermes/`), Freebuff
(`freebuff/`), and the hook payloads of Qwen Code, Amp and Antigravity
(`hooks/`).

They are run by `crates/ember/src/reader_fixtures.rs`, which calls each reader
with a fixed "now" of 2026-11-19 12:00 UTC, two hours after `T0`, the time the
fixtures are written around. `crates/ember/tests/readers_cli.rs` runs the real
binary instead (with clock-relative data, because the readers drop anything
older than 30 days).

What the files stand for, by theme (each file's name says which case it is):

- **empty, misshapen, junk**: zero bytes, `[]`, an object where a list belongs,
  entries of the wrong type, lines that are not JSON, bytes that are not UTF-8.
- **truncated**: a file or line cut off mid-write; the rest arrives later.
- **odd times**: zero, negative, `i64` limits, seconds where milliseconds are
  expected, years 2001 / 2100 / 9999, RFC 3339 variants, and the exact edges of
  the 30-day and 5-minute limits. A bad time must never hide later entries.
- **unicode**: Cyrillic, CJK, Arabic, emoji, combining marks, zero-width
  characters, NUL, CRLF, and a lone UTF-16 surrogate (`\ud83d`, which
  JavaScript writes when it cuts a string through an emoji).
- **duplicates**: Cline's `say` then `ask` for one completion, repeated
  Freebuff messages, conversations Hermes copied when it compacted them.
- **folders**: missing, empty, root, relative, with brackets, with a trailing
  slash, with `..`.

Very large inputs (thousands of turns, multi-megabyte messages and prompts) are
generated inside the tests rather than checked in.

The files were written by a one-off script; edit them by hand.
