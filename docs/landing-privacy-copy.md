# Landing page: privacy section copy

Replacement for the `#privacy` section in `site/index.html` (not edited in this
PR). Matches the code on `deploy`. Plain, no promises the code doesn't keep.

## Heading

Your prompts never leave your computer.

## Lead

Ember sends hours per project per day. That's it.

## Sent

- Hours per project, per day
- Project name (your repo's folder name)
- How many prompts you sent, not what they said
- A receipt, only when you submit one: commit titles and timestamps

## Never sent

- Prompts or AI replies
- Your code
- File names or paths
- Keystrokes
- Screenshots, unless you share a timelapse yourself

## Controls

- `ember export` shows what a sync would send.
- `ember private on` hides a project's name on your profile.
- Turn off auto-sync with `EMBER_AUTO_SYNC=0`.
- Your profile and receipts are public. Read a receipt before you submit it.

## Before this goes live

- Don't add "delete your account" until it exists.
- Don't say a private project is fully hidden until the receipt JSON is fixed.
- Swap Google Fonts for a local copy first. See [data-map.md](data-map.md#open-items).
