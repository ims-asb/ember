# Ember Wrapped

A year in review for [Ember](https://github.com/ims-asb/ember). Drop in an Ember
export and swipe through a short story of slides about your logged time, then
save a summary picture (square 1080 x 1080, or phone story 1080 x 1920).

Everything runs in the browser tab. The page makes no network requests: its
Content-Security-Policy sets `connect-src 'none'`, and it sets no cookies. The
only thing it stores is the site-wide light or dark choice, in your browser.

## Files it reads

- **Local export** (main input): `ember export --days 366 > ember-year.json`.
  This is `export_payload` in `crates/ember/src/cli.rs`: daily rows per project
  (`credited_secs`, `inferred_secs`, `agent_alone_secs`, `prompts`) plus session
  `blocks` with tool and kind, and `utc_offset_minutes`. The default `ember
  export` covers only 30 days, so the page tells people to pass `--days 366`.
- **Account export**: `ember account export --out file.json` (server
  `export_account`). Same daily rows, blocks use `start_ts`/`end_ts`. It has no
  time zone, so hours of the day use the browser's.
- Raw `ledger.jsonl`, receipts, lists, web pages, pictures and broken or cut-off
  JSON get a clear message instead.

## Slides

Intro, logged time, your time and AI time, top project, favorite AI tool,
busiest day, longest streak, late night vs morning, the year strip, summary.
Slides with nothing to show are left out (one day of data has no busiest day or
year strip; a streak needs two days in a row; files without session blocks have
no tool or hours slides). The summary lists anything the file didn't cover.

Limits from the export format:

- Tools and hours of the day come from session blocks. The local export keeps at
  most 5,000 blocks, so for heavy users they cover only the most recent weeks or
  months. The page says how many days they cover.
- Account exports hold only what was synced, and servers take days and blocks
  from at most about a month back per sync.

## Files

- `index.html`: page
- `assets/wrapped.js`: reads and adds up an export (also runs in Node)
- `assets/sample.js`: made-up sample data in the local export shape
- `assets/card.js`: draws the summary picture on a canvas
- `assets/app.js`: slides, navigation, saving
- `assets/style.css`. Fonts, the logo and light or dark come from the shared `../assets/`

Serve the folder with any static server (`python3 -m http.server`) and open it.
