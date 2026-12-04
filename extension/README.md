# Ember browser extension (localhost testing time)

Counts the time you spend testing your own project in the browser on
`localhost`, `127.0.0.1` or `[::1]`, as a `test_run` event from the tool
`browser`.

**Privacy.** Off until you tick the box in the popup. While on, every 30 seconds
it checks that the focused tab is a localhost page and that you were active in
the last minute, then sends one tick to the local `ember` program through
native messaging. The tick has no URL, page title, page text or port. The
extension has no network permission and never talks to a server. Pages other
than localhost are never looked at (the `tabs` permission is used only to read
the active tab's address and compare it to localhost).

## Install (Chrome, Chromium, Edge, Firefox; macOS and Linux)

1. `ember setup browser --write` (without `--write` it only shows what it would write).
2. Chrome/Edge/Chromium: open `chrome://extensions`, turn on Developer mode,
   Load unpacked, pick this `extension/` folder. Its ID will be
   `blnepbapkjfopcfcngdeiilbkcghdbop` (fixed by the `key` in `manifest.json`).
   Firefox: `about:debugging`, This Firefox, Load Temporary Add-on, pick `manifest.json`.
3. Click the Ember icon and tick "Count time on localhost pages".

Windows is not supported yet (it needs a registry entry for native messaging).
