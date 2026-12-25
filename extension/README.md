# Ember browser extension

Counts the time you spend in the browser on your project:

| Page | Logged as | Default |
| --- | --- | --- |
| `localhost`, `127.0.0.1`, `[::1]`, `*.localhost` | `browser` | off |
| `chatgpt.com` | `chatgpt-web` | off |
| `claude.ai` | `claude-web` | off |

Chats need a project picked in the popup. The icon shows **on** while a chat is
being counted: change or clear the project when you move to something else.

Time is never counted twice: ticks go in the same log as your other tools, and
the [credit rules](../docs/how-time-is-counted.md) split one timeline.

**Privacy.** Every 30 seconds the extension checks whether the focused tab is a
page you turned on and whether you were active in the last minute, then sends one
tick to the local `ember` program through native messaging. The tick has no URL,
title, chat text or port. No script runs on any page, and the extension never
contacts a server.

**Permissions.** `nativeMessaging`, `alarms`, `idle`, `storage`, and access to
localhost addresses. ChatGPT and Claude access is asked for only when you tick
that box. It does not ask for your tabs or history.

## Install (Chrome, Chromium, Edge, Firefox 128+; macOS, Linux and Windows)

1. `ember setup browser --write` (without `--write` it only shows what it would write).
2. Chrome/Edge/Chromium: open `chrome://extensions`, turn on Developer mode,
   Load unpacked, pick this `extension/` folder. Its ID will be
   `blnepbapkjfopcfcngdeiilbkcghdbop` (fixed by the `key` in `manifest.json`).
   Firefox: `about:debugging`, This Firefox, Load Temporary Add-on, pick `manifest.json`.
3. Click the Ember icon and tick what to count.

If `ember` is already installed, update it before using the chat boxes: an older
one logs chat ticks as localhost time.

On Windows, step 1 writes a manifest in your `.ember` folder and a registry key
for each browser you have, under `HKEY_CURRENT_USER` (no administrator rights).
The key points the browser at `ember.exe`, so run step 1 again if you move it.

To undo step 1: `ember setup browser --remove --write`.
