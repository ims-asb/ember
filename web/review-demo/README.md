# Try Ember as a reviewer

A one-page demo for people who run Hack Club YSWS programs. It shows a sample
review queue of six Ember receipts, a reviewer-hours calculator, the steps to
accept Ember, its limits, and a message to post to participants.

Everything runs in the browser: no server, no sign-in, no tracking, no outside
requests. Open `index.html` through any static file server, for example:

    python3 -m http.server 8000

All people, projects and numbers are sample data. Receipt rows, hold and note
texts, the paste text and the approval rules follow Ember's code on main at
4002e16 (Dec 21, 2026), rechecked at 41fee64 (Dec 23): crates/ember-server/src/card.rs, api.rs, graphics.rs,
program_ui.rs and programs.rs.

Files: `index.html`, `assets/style.css`, `assets/app.js` (all behaviour) and
`assets/data.js` (the six sample submissions). The shared header, footer, fonts
and theme come from the site around it (see `../README.md`), so open it from
the built site, for example `python3 -m http.server` in `web/`.
