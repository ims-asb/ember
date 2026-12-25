# Ember Replay (demo)

Press play and watch a project get built in about a minute.

Open [`demo.html`](demo.html) in a browser. It is one file and loads nothing from outside. The project in it, `snail-mail`, is a sample: the person, the game and the events are made up, and the page says so. The hours are not typed in. Ember's own rules worked them out from the made-up events.

This is a demo to look at. Nothing in Ember uses it yet.

## What feeds each thing on screen

Everything comes from a receipt's public JSON (`/api/submissions/<id>`) or from what the server already stores when it checks one. The two `_intervals` fields are stored but not in the public JSON today.

| On screen | Field |
| --- | --- |
| Big clock, orange band | `verified_intervals`: the time the server accepted |
| "AI alone", blue band | The stretches behind `agent_alone_secs` |
| "Held", stripes | `held_intervals`, for a receipt whose review has any hold (`flags`) |
| Why it's held | The words in `flags`, as they are |
| A chat bubble and its blank blocks | A `prompt` event: `ts` and `words`. One block a word, sizes made up |
| Blue bar in the chat | From the `prompt` to its `agent_stop`, `ts` only |
| Blue bricks | `agent_tool` events: `diff.added + diff.removed` |
| Orange bricks | `human_edit` events: `diff.added + diff.removed` |
| Yellow line, "test run" | A `test_run` event: `ts`. Ember doesn't record pass or fail, so it isn't shown |
| A bar in the tower, its title and +/− | `commits[]`: `time`, `subject`, `stat.added`, `stat.removed` |
| Orange and blue in that bar | The `human_edit` and `agent_tool` lines logged since the commit before it |
| Day, date and time | `ts` of the events |
| The printed receipt | Counted or held time, summed for each day |
| When the timelapse window shows | `timelapse.from` and `timelapse.to` |
| The picture inside that window | **Nothing yet.** It is drawn for the demo. Ember never uploads timelapse pictures |

It never shows prompts, code or file names. Prompt text isn't in the sample either, not even made-up text.

## Rules the replay keeps

- The big clock only moves for time the receipt counts, so it always ends on the receipt's number.
- Time the AI ran alone is blue. From 10 minutes up, the clock also goes grey and says it stopped.
- If a receipt is held, all of it is striped: bricks, commits, the time band and the day on the printed receipt.
- One second is always the same amount of work. Only the time between sessions is cut, and the page says so.

## Changing it

| File | What it is |
| --- | --- |
| `replay.js` | Works out the timeline and draws any moment of it |
| `player.js` | Buttons, scrubber, keys, sound, the picture |
| `page.html` | The page |
| `sample.json` | Made by `crates/ember-core/examples/replay_sample.rs` |
| `demo.html` | The four above and the font in one file. Don't edit it |

```sh
cargo run -p ember-core --example replay_sample > replay/sample.json
python3 replay/build.py
```
