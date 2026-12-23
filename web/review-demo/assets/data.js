// Sample data. Every person, project, repo, receipt id and number below is
// made up for this demo. The fields mirror what Ember's server stores for a
// receipt (crates/ember-server/src/card.rs and crates/ember-core/src/receipt.rs
// on main at 4002e16, rechecked at 41fee64), and the hold and note texts are copied from that code.
//
// Times are in seconds, like Ember's own JSON.
window.EMBER_SAMPLE = {
  server: "https://ember.example",
  week: { from: "2026-12-14", to: "2026-12-20" },
  submissions: [
    {
      id: "4be1c0a97d2f4e8a9c13b5f06a7d2e91",
      user: "maya-r",
      project: "pocket-synth",
      kind: "honest",
      from: "2026-12-15", to: "2026-12-17",
      claimed: 13200, verified: 13200, supports: 13200, alone: 6900,
      chain: true, matches: 9, sealed: 2, witnessed: 13200,
      card: {
        human_events: 121, prompts: 38, hand_edits: 64, test_runs: 12, test_runs_with_evidence: 11,
        commit_events: 7, days: 2, headless_prompts: 0, rhythm_checked: true, rhythm_found: false,
        commit_sizes: { commits: 7, added: 612, removed: 140, files: 18 }, commit_check: "no_hold"
      },
      generic: 2, commits: 7,
      repo: "https://git.example/maya-r/pocket-synth",
      holds: [],
      notes: [],
      tools: [["claude-code", 10500], ["git", 2700]],
      commitList: [
        ["3f9a1c2", "Add the oscillator and a first waveform picker"],
        ["b81e04d", "Envelope sliders for attack and release"],
        ["0c7d5aa", "Fix clicks when a note stops"],
        ["e42b9f0", "Keyboard input for the bottom two octaves"],
        ["91aa6c3", "Save presets to local storage"],
        ["5d0f2e8", "Tests for the envelope math"],
        ["a7c3b19", "README with a demo gif"]
      ],
      strip: { label: "Thu 12-17", bars: [["15:30", "16:45", "claude-code"], ["16:45", "17:00", "git"], ["19:15", "20:00", "claude-code"]] },
      flagged: "Nothing.",
      why: "The chain is intact, the server's recount matches the claim, and 9 points in the log match syncs the server saw earlier. Prompts, hand edits, test runs and commits are spread over two days. The text for Airtable is ready to paste.",
      look: "Glance at the repo, then approve.",
      ask: "Hi maya-r, thanks for shipping pocket-synth! Quick one before I approve: is the preset saving in the build you submitted?"
    },
    {
      id: "c07e5b2286a94f13bd4e0a7c51f9d348",
      user: "theo-k",
      project: "bus-times-bot",
      kind: "honest",
      from: "2026-12-16", to: "2026-12-18",
      claimed: 7800, verified: 7800, supports: 7800, alone: 3000,
      chain: true, matches: 6, sealed: 1, witnessed: 7800,
      card: {
        human_events: 88, prompts: 29, hand_edits: 41, test_runs: 14, test_runs_with_evidence: 12,
        commit_events: 4, days: 2, headless_prompts: 0, rhythm_checked: true, rhythm_found: false,
        commit_sizes: { commits: 4, added: 388, removed: 61, files: 11 }, commit_check: "no_hold"
      },
      generic: 1, commits: 4,
      repo: "https://git.example/theo-k/bus-times-bot",
      holds: [],
      notes: [],
      tools: [["cursor", 4800], ["codex", 2100], ["git", 900]],
      commitList: [
        ["62d0e1f", "Slash command that asks for a stop number"],
        ["f3a9c70", "Parse the arrivals feed and sort by minutes"],
        ["1b8e4d2", "Handle stops with no buses tonight"],
        ["d95f7a3", "Tests for the feed parser"]
      ],
      strip: { label: "Fri 12-18", bars: [["18:00", "19:15", "cursor"], ["19:15", "19:45", "codex"], ["19:45", "20:00", "git"]] },
      flagged: "Nothing.",
      why: "Cursor, Codex and git time all add up to the claim. Ember reads Codex's own logs after the fact, and these arrived within 6 hours, so they count as verified. Test runs carry durations, so they are more than a button press.",
      look: "Approve.",
      ask: "Hi theo-k, nice bot! Which bus agency's feed does it use, so I can try it?"
    },
    {
      id: "7a3d9e10f58b42c6a1e7d0b94c2f6a85",
      user: "ines-w",
      project: "pixel-garden",
      kind: "note",
      from: "2026-12-14", to: "2026-12-17",
      claimed: 15120, verified: 15120, supports: 15120, alone: 2400,
      chain: true, matches: 11, sealed: 2, witnessed: 15120,
      card: {
        human_events: 155, prompts: 24, hand_edits: 96, test_runs: 31, test_runs_with_evidence: 28,
        commit_events: 4, days: 4, headless_prompts: 0, rhythm_checked: true, rhythm_found: false,
        commit_sizes: { commits: 4, added: 17, removed: 4, files: 9 }, commit_check: "note"
      },
      generic: 3, commits: 4,
      repo: "https://git.example/ines-w/pixel-garden",
      holds: [],
      notes: [
        "Many hours, few committed lines: 252 min of credit. The 4 commits show 21 changed lines in 9 files (from the submitter's git). Over 10 min of credit a line."
      ],
      tools: [["vscode", 10800], ["claude-code", 3900], ["git", 420]],
      commitList: [
        ["8c1f3e0", "Tileset for the garden, 16x16"],
        ["2e7b9d4", "Walk cycle and watering can sprites"],
        ["c4a0f61", "Hook the new sprites into the map"],
        ["7f52a8b", "Day and night palettes"]
      ],
      strip: { label: "Thu 12-17", bars: [["14:00", "15:30", "vscode"], ["15:30", "16:00", "claude-code"], ["20:00", "21:30", "vscode"], ["21:30", "21:45", "git"]] },
      flagged: "One note, no hold. The verified time stands.",
      why: "Over 4 hours of credit for 21 changed lines. Ember counts images and other binary files as 0 lines, and this is a pixel art game: 96 hand edits and 31 game runs fit someone drawing sprites and checking them in the game. A note never stops time. It tells you where to look.",
      look: "Open the repo and look for the sprite files, then approve. Ask only if the art isn't there.",
      ask: "Hi ines-w, pixel-garden looks lovely! Most of your time went into sprites, which Ember can't count as lines. Can you point me to the art files in the repo?"
    },
    {
      id: "e91f2c07b3d84a5e96c1a0f7d28b4c13",
      user: "sam-o",
      project: "weather-desk",
      kind: "clock",
      from: "2026-12-17", to: "2026-12-19",
      claimed: 9000, verified: 0, supports: 9000, alone: 4500,
      chain: true, matches: 5, sealed: 1, witnessed: 9000,
      card: {
        human_events: 97, prompts: 31, hand_edits: 52, test_runs: 9, test_runs_with_evidence: 9,
        commit_events: 5, days: 3, headless_prompts: 0, rhythm_checked: true, rhythm_found: false,
        commit_sizes: { commits: 5, added: 402, removed: 77, files: 14 }, commit_check: "no_hold"
      },
      generic: 2, commits: 5,
      repo: "https://git.example/sam-o/weather-desk",
      holds: [
        "Some entries are timestamped after the server had already received them: the clock was changed."
      ],
      notes: [],
      tools: [["claude-code", 7800], ["git", 1200]],
      commitList: [
        ["0d4e7a1", "Fetch the forecast and cache it for ten minutes"],
        ["a3c9f52", "Hourly chart for today"],
        ["6b1e8d0", "Big numbers mode for the kitchen screen"],
        ["f70a2c9", "Fix the wind arrow pointing the wrong way"],
        ["3e5d1b7", "Dark theme"]
      ],
      strip: null,
      flagged: "Held: the computer's clock.",
      why: "Some log entries carry times later than the moment the server received them, so the computer's clock was ahead. A clock set to the wrong time zone does this, and so does someone faking times, and Ember can't tell which. Everything else is clean: the chain is intact and the recount supports the 2h 30m claimed. Verified time is 0 while the hold stands, and a hold about the clock can't be released by anyone.",
      look: "Ask what happened to their clock. If the answer and the repo line up, approve with a written reason, because approving any hours above the verified 0 needs one.",
      ask: "Hi sam-o, your Ember receipt for weather-desk was held because some times in the log are later than when the server received them. Was your computer's clock or time zone set wrong this week?"
    },
    {
      id: "2d8b6f41a0c94e7fb35e9d1c07a6f2b8",
      user: "jules-p",
      project: "todo-cli",
      kind: "scripted",
      from: "2026-12-18", to: "2026-12-19",
      claimed: 7020, verified: 0, supports: 7020, alone: 600,
      chain: true, matches: 3, sealed: 0, witnessed: 7020,
      card: {
        human_events: 60, prompts: 29, hand_edits: 31, test_runs: 0, test_runs_with_evidence: 0,
        commit_events: 0, days: 1, headless_prompts: 0, rhythm_checked: true, rhythm_found: true,
        commit_sizes: null, commit_check: null
      },
      generic: 0, commits: 0,
      repo: "https://git.example/jules-p/todo-cli",
      holds: [
        "26 of 31 edits report the same diffstat down to the byte: real edits don't repeat exactly. Held out of verified time.",
        "Activity is unusually regular (60 events about 119 s apart): this looks scripted. Held out of verified time."
      ],
      notes: [
        "Over an hour of time with no commits in the window."
      ],
      tools: [["claude-code", 7020]],
      commitList: [],
      strip: { label: "Sat 12-19", bars: [["02:00", "04:15", "claude-code"]] },
      flagged: "Held twice: a scripted beat and copied edits.",
      why: "60 actions about 119 seconds apart, at 2 to 4 in the morning, and 26 of 31 edits that changed exactly the same number of lines and bytes. People don't work on an even beat and real edits don't repeat to the byte. There are no commits and no test runs either. Ember holds it and still lets you decide.",
      look: "Reject, or ask for the repo history first if you want to be sure.",
      ask: "Hi jules-p, your Ember receipt for todo-cli shows edits that repeat exactly and a very even rhythm overnight. Can you walk me through what you built and share the commits?"
    },
    {
      id: "95c4a7e2d1f04b8c8e3a6f9b20d7c1e4",
      user: "rin-a",
      project: "study-buddy-app",
      kind: "ai",
      from: "2026-12-19", to: "2026-12-20",
      claimed: 3900, verified: 3900, supports: 3900, alone: 24000,
      chain: true, matches: 4, sealed: 1, witnessed: 3900,
      card: {
        human_events: 27, prompts: 22, hand_edits: 0, test_runs: 3, test_runs_with_evidence: 2,
        commit_events: 2, days: 2, headless_prompts: 0, rhythm_checked: true, rhythm_found: false,
        commit_sizes: { commits: 2, added: 2140, removed: 35, files: 41 }, commit_check: "no_hold"
      },
      generic: 9, commits: 2,
      repo: "https://git.example/rin-a/study-buddy-app",
      holds: [],
      notes: [
        "9 of 22 prompts were generic (4 words or fewer, naming no file or code, like \"continue\" or \"make it better\").",
        "The AI ran alone more than 4x as long as the person worked.",
        "No hand edits logged."
      ],
      tools: [["claude-code", 3600], ["git", 300]],
      commitList: [
        ["c2f8a07", "Initial app"],
        ["9e1d4b3", "Flashcards and quiz mode"]
      ],
      strip: { label: "Sun 12-20", bars: [["10:00", "10:15", "claude-code"], ["11:30", "11:45", "claude-code"], ["13:00", "13:30", "claude-code"], ["16:45", "17:00", "git"]] },
      flagged: "Three notes, no hold.",
      why: "The agent ran on its own for 6h 40m. Ember shows that time and never counts it, so only the 1h 05m of prompting and testing is verified. Nine prompts were things like \"continue\", there are no hand edits, and 2,140 lines landed in two commits. Nothing here is against Ember's rules. Whether mostly-AI work counts is your program's call.",
      look: "Approve the 1h 05m if your program allows mostly-AI work. Ask or reject if it needs hand-written code.",
      ask: "Hi rin-a, Ember shows most of study-buddy-app was written by the agent while you weren't editing. Which parts did you write or change yourself?"
    }
  ]
};
