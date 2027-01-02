# Real tools lab: results

What this is and how to run it: [README.md](README.md). Played on 2026-12-29 on Linux: once with Ember as it was
on main (`34411e1`), once with the fixes that came out of the first round. Each cell is before → after.

**These scenes are short and full of the hard cases, so the percentages are far worse than on a normal day.** Two minutes
too many is over 100% here and 1% of a day of three hours. [scripts/accuracy](../accuracy/results.md) is for whole days.
"Average miss" is how far a sitting is off, "total" is all sittings added up, where misses in both directions cancel out.

The fixes were made with these same scenes in view, so "after" is a best case. The days that nothing was tuned on are in
[scripts/accuracy](../accuracy/README.md). Kilo's type_ahead and two_sessions and Hermes's subagents and background were played
again after the last two fixes, which only touch those tools (and opencode's plugin).

Tools: Claude Code 2.1.358, Codex 0.180.0, Copilot CLI 1.0.129, opencode 1.19.6, Gemini CLI 0.74.1, Qwen Code 0.34.0, Kilo CLI 7.11.3, Pi 0.73.1, Cline CLI 3.0.77, Hermes 0.19.0.

## By tool

| Tool | Sittings | Your time, average miss | Your time, total | Counted while you were away | AI alone, average miss | AI alone, total |
| --- | --- | --- | --- | --- | --- | --- |
| claude-code | 13 | 85% → 57% | +64% → +40% | 56% → 48% | 28% → 11% | -24% → -8% |
| codex | 13 | 71% → 43% | +65% → +35% | 56% → 49% | 39% → 12% | -29% → -11% |
| copilot | 13 | 91% → 59% | +75% → +43% | 58% → 48% | 40% → 10% | -25% → -9% |
| opencode | 12 | 84% → 52% | +64% → +34% | 55% → 46% | 35% → 10% | -18% → -7% |
| gemini | 13 | 81% → 58% | +65% → +40% | 55% → 48% | 47% → 13% | -20% → -10% |
| qwen | 12 | 85% → 56% | +71% → +41% | 56% → 49% | 38% → 11% | -35% → -9% |
| kilo | 12 | 78% → 44% | +64% → +30% | 55% → 43% | 43% → 12% | -26% → -10% |
| pi | 9 | 56% → 45% | +35% → +24% | 48% → 44% | 21% → 5% | -14% → -4% |
| cline | 10 | 71% → 45% | +51% → +28% | 53% → 44% | 29% → 9% | -23% → -6% |
| hermes | 13 | 69% → 46% | +54% → +30% | 56% → 46% | 31% → 11% | -28% → -7% |
| all | 120 | 78% → 51% | +62% → +35% | 55% → 47% | 35% → 11% | -24% → -8% |

## By scene, all tools

| Scene | Sittings | Your time, average miss | Your time, total | Counted while you were away | AI alone, average miss | AI alone, total |
| --- | --- | --- | --- | --- | --- | --- |
| chat: Three ordinary turns: type, wait, read what it did | 10 | 26% → 6% | +19% → -6% | 23% → 3% | 29% → 1% | -28% → -0% |
| long_run: A long AI run. You read along for a bit, leave, and come back after it finished | 10 | 83% → 48% | +83% → +48% | 55% → 46% | 10% → 0% | -10% → +0% |
| walk_away: It finishes quickly while you are out of the room, twice | 10 | 178% → 175% | +178% → +175% | 74% → 74% | 22% → 18% | -22% → -16% |
| interrupt: You see it going wrong and press Esc. Once you go on, once you leave | 10 | 126% → 77% | +126% → +77% | 67% → 59% | 44% → 2% | -44% → -2% |
| question: It asks you something. You answer quickly once, and after a while once | 9 | 91% → 8% | +86% → -7% | 63% → 25% | 55% → 1% | -54% → -0% |
| permission: It wants your yes for a command that then runs for 40 seconds | 8 | 38% → 38% | -31% → -38% | 13% → 4% | 50% → 10% | +49% → -6% |
| subagents: It hands work to a subagent, waits for it, and answers | 7 | 21% → 19% | +1% → -8% | 37% → 31% | 26% → 7% | -22% → -3% |
| background: It leaves a build running and stops. You leave too. When the build is done it goes on by itself | 6 | 120% → 122% | +120% → +122% | 69% → 70% | 28% → 32% | -27% → -33% |
| type_ahead: You write the next prompt while it still works on the last one | 10 | 46% → 26% | +29% → +8% | 40% → 29% | 42% → 19% | -36% → -15% |
| two_sessions: Two windows with the same tool in the same project, and you go back and forth | 10 | 49% → 28% | +49% → +28% | 40% → 30% | 43% → 27% | -43% → -27% |
| killed: It dies in the middle of a run while you are out. You start it again and go on | 10 | 108% → 87% | +108% → +86% | 66% → 63% | 70% → 20% | -53% → -20% |
| closed: You close the window in the middle of a run, and leave for two minutes | 10 | 96% → 33% | +95% → +33% | 67% → 54% | 24% → 8% | -22% → -8% |
| midnight: Ordinary turns while the date changes, with the AI working at twelve | 10 | 21% → 7% | +14% → -7% | 67% → 58% | 17% → 1% | -17% → -0% |

## Over SSH

Three tools played the same scenes with `--terminal-only`: Ember can't see the keyboard, the mouse or the windows there, so
reading and typing only count when a prompt follows.

| Tool | Sittings | Your time, average miss | Your time, total | Counted while you were away | AI alone, average miss | AI alone, total |
| --- | --- | --- | --- | --- | --- | --- |
| claude-code | 13 | 54% → 55% | +11% → +10% | 52% → 52% | 13% → 7% | -10% → -1% |
| codex | 13 | 46% → 46% | +11% → +11% | 52% → 52% | 29% → 8% | -14% → -4% |
| copilot | 13 | 54% → 53% | +11% → +10% | 52% → 52% | 20% → 6% | -4% → -1% |
| all | 39 | 51% → 51% | +11% → +11% | 52% → 52% | 21% → 7% | -9% → -2% |

## What is still off, and why

- **You leave, and nobody touches the computer until your next prompt** (walk_away, background, killed, interrupt, long_run). A prompt after
  the AI finished gets reading time, up to about 2 minutes by its length, even when Ember saw that nobody was there.
  That is most of what is counted while you were away. Changing it would take time from people who read with their hands off.
- **Saying yes to a command** (permission) isn't counted as yours: Ember only knows that the wait is over.
- **The first prompt** has nothing before it, so typing it isn't counted.
- **A window that is closed or killed** (closed, killed): what the AI did after the last thing Ember saw isn't known.
- **Two sessions, typing ahead** (two_sessions, type_ahead): while the AI works, typing counts for 15 to 60 seconds by the
  length of the prompt, and the time that counts as yours is never the AI alone too.
- **Codex's subagents** work on after Codex has answered. What they do counts as the AI working, but the time you read still starts at the answer.
  Changed after this round: it starts when the last subagent is done. That was not played again.
- **Gemini doesn't say when you said yes**, so the command that ran after it is left out of the AI's time too.
- **Hermes and Cline don't write down that they waited for a yes**, so that wait counts as the AI working.

## What it couldn't test

- Cursor and Antigravity: they need an account.
- macOS and Windows, and the tools' editor extensions, desktop apps and cloud agents.
- Real models: the answers come from a program with a script.

## Every sitting

Seconds. "True" differs a little between two runs, so each count has its own.

| Tool | Scene | Your time: before (true) | after (true) | AI alone: before (true) | after (true) |
| --- | --- | --- | --- | --- | --- |
| claude-code | chat | 170 (147) | 141 (147) | 100 (130) | 129 (130) |
| claude-code | long_run | 154 (82) | 124 (82) | 241 (270) | 271 (270) |
| claude-code | walk_away | 248 (87) | 247 (85) | 39 (60) | 40 (60) |
| claude-code | interrupt | 218 (86) | 154 (86) | 35 (100) | 100 (100) |
| claude-code | question | 164 (79) | 76 (80) | 50 (141) | 139 (140) |
| claude-code | permission | 46 (80) | 47 (80) | 154 (160) | 153 (160) |
| claude-code | subagents | 67 (87) | 67 (88) | 157 (137) | 157 (136) |
| claude-code | background | 220 (106) | 220 (105) | 75 (86) | 72 (86) |
| claude-code | type_ahead | 126 (104) | 125 (103) | 123 (184) | 140 (184) |
| claude-code | two_sessions | 168 (130) | 167 (129) | 133 (183) | 133 (183) |
| claude-code | killed | 178 (62) | 149 (60) | 66 (110) | 95 (110) |
| claude-code | closed | 82 (37) | 53 (38) | 219 (273) | 248 (271) |
| claude-code | midnight | 150 (127) | 121 (126) | 130 (160) | 159 (160) |
| codex | chat | 129 (145) | 130 (144) | 130 (130) | 128 (130) |
| codex | long_run | 155 (82) | 109 (82) | 240 (271) | 270 (270) |
| codex | walk_away | 219 (85) | 221 (87) | 60 (60) | 58 (60) |
| codex | interrupt | 218 (86) | 156 (87) | 35 (101) | 99 (101) |
| codex | question | 164 (80) | 77 (81) | 49 (140) | 138 (140) |
| codex | permission | 104 (79) | 53 (80) | 222 (148) | 142 (147) |
| codex | subagents | 121 (87) | 120 (88) | 36 (186) | 133 (186) |
| codex | background | 242 (107) | 241 (106) | 34 (46) | 34 (46) |
| codex | type_ahead | 185 (104) | 137 (104) | 44 (150) | 107 (150) |
| codex | two_sessions | 164 (129) | 165 (129) | 135 (182) | 134 (182) |
| codex | killed | 102 (61) | 60 (59) | 20 (110) | 79 (110) |
| codex | closed | 44 (37) | 44 (38) | 257 (272) | 257 (271) |
| codex | midnight | 150 (127) | 120 (126) | 130 (160) | 160 (160) |
| copilot | chat | 210 (146) | 139 (146) | 61 (130) | 130 (130) |
| copilot | long_run | 155 (82) | 126 (83) | 243 (272) | 271 (271) |
| copilot | walk_away | 248 (85) | 228 (86) | 41 (60) | 61 (60) |
| copilot | interrupt | 183 (86) | 153 (87) | 70 (98) | 101 (100) |
| copilot | question | 167 (81) | 75 (79) | 51 (142) | 140 (140) |
| copilot | permission | 48 (81) | 47 (81) | 288 (161) | 154 (160) |
| copilot | subagents | 77 (87) | 77 (88) | 208 (208) | 206 (208) |
| copilot | background | 221 (106) | 241 (105) | 75 (86) | 60 (86) |
| copilot | type_ahead | 172 (104) | 138 (104) | 52 (156) | 111 (155) |
| copilot | two_sessions | 221 (129) | 166 (131) | 82 (187) | 134 (183) |
| copilot | killed | 180 (60) | 169 (61) | 20 (109) | 75 (110) |
| copilot | closed | 82 (37) | 55 (38) | 221 (274) | 247 (272) |
| copilot | midnight | 151 (126) | 120 (125) | 131 (161) | 160 (161) |
| opencode | chat | 169 (146) | 140 (145) | 106 (132) | 132 (131) |
| opencode | long_run | 155 (82) | 126 (82) | 252 (276) | 274 (273) |
| opencode | walk_away | 247 (86) | 247 (85) | 45 (60) | 42 (60) |
| opencode | interrupt | 183 (86) | 153 (86) | 70 (93) | 100 (99) |
| opencode | question | 168 (79) | 75 (79) | 57 (143) | 143 (142) |
| opencode | permission | 47 (79) | 47 (79) | 295 (162) | 162 (161) |
| opencode | subagents | 76 (87) | 76 (87) | 217 (213) | 212 (209) |
| opencode | type_ahead | 125 (104) | 124 (104) | 130 (186) | 145 (184) |
| opencode | two_sessions | 221 (129) | 168 (129) | 88 (192) | 136 (187) |
| opencode | killed | 181 (60) | 147 (61) | 25 (110) | 84 (110) |
| opencode | closed | 85 (38) | 52 (36) | 226 (278) | 253 (275) |
| opencode | midnight | 151 (127) | 121 (125) | 136 (161) | 161 (160) |
| gemini | chat | 210 (146) | 140 (146) | 60 (130) | 129 (130) |
| gemini | long_run | 154 (81) | 127 (83) | 240 (271) | 270 (270) |
| gemini | walk_away | 249 (86) | 247 (85) | 39 (60) | 40 (60) |
| gemini | interrupt | 183 (86) | 155 (86) | 70 (99) | 99 (101) |
| gemini | question | 192 (80) | 77 (79) | 26 (142) | 139 (140) |
| gemini | permission | 46 (81) | 47 (78) | 295 (160) | 80 (161) |
| gemini | subagents | 76 (86) | 77 (87) | 207 (207) | 206 (207) |
| gemini | background | 275 (107) | 251 (106) | 21 (46) | 32 (46) |
| gemini | type_ahead | 82 (104) | 80 (104) | 225 (224) | 227 (224) |
| gemini | two_sessions | 221 (130) | 168 (131) | 81 (184) | 133 (182) |
| gemini | killed | 85 (62) | 151 (62) | 202 (110) | 93 (110) |
| gemini | closed | 83 (38) | 53 (37) | 0 (196) | 247 (272) |
| gemini | midnight | 152 (128) | 121 (125) | 132 (161) | 159 (160) |
| qwen | chat | 213 (147) | 138 (147) | 46 (115) | 132 (130) |
| qwen | long_run | 156 (83) | 124 (83) | 141 (168) | 243 (242) |
| qwen | walk_away | 249 (88) | 226 (87) | 42 (60) | 64 (60) |
| qwen | interrupt | 184 (87) | 154 (87) | 69 (96) | 100 (100) |
| qwen | question | 140 (81) | 83 (80) | 34 (90) | 132 (132) |
| qwen | permission | 48 (81) | 47 (81) | 137 (142) | 147 (152) |
| qwen | background | 224 (108) | 220 (107) | 36 (86) | 37 (86) |
| qwen | type_ahead | 125 (104) | 126 (104) | 90 (166) | 128 (170) |
| qwen | two_sessions | 171 (132) | 162 (131) | 55 (108) | 140 (185) |
| qwen | killed | 183 (63) | 148 (61) | 69 (111) | 99 (110) |
| qwen | closed | 71 (39) | 52 (39) | 170 (199) | 238 (258) |
| qwen | midnight | 184 (127) | 120 (127) | 71 (131) | 163 (160) |
| kilo | chat | 212 (145) | 141 (145) | 63 (131) | 131 (131) |
| kilo | long_run | 156 (83) | 126 (83) | 252 (281) | 275 (275) |
| kilo | walk_away | 250 (86) | 247 (85) | 41 (60) | 41 (60) |
| kilo | interrupt | 185 (87) | 156 (86) | 71 (98) | 98 (100) |
| kilo | question | 169 (79) | 77 (80) | 57 (145) | 142 (143) |
| kilo | permission | 47 (81) | 47 (80) | 293 (163) | 160 (161) |
| kilo | subagents | 76 (87) | 77 (88) | 215 (214) | 209 (209) |
| kilo | type_ahead | 171 (104) | 127 (104) | 38 (186) | 138 (184) |
| kilo | two_sessions | 221 (131) | 166 (129) | 84 (187) | 135 (184) |
| kilo | killed | 103 (62) | 95 (61) | 22 (109) | 59 (110) |
| kilo | closed | 82 (38) | 51 (38) | 225 (277) | 253 (275) |
| kilo | midnight | 149 (125) | 121 (126) | 132 (161) | 160 (161) |
| pi | chat | 128 (147) | 129 (145) | 130 (129) | 130 (129) |
| pi | long_run | 109 (83) | 109 (83) | 270 (270) | 269 (270) |
| pi | walk_away | 220 (86) | 219 (85) | 59 (59) | 60 (60) |
| pi | interrupt | 219 (87) | 154 (86) | 35 (99) | 100 (100) |
| pi | type_ahead | 73 (104) | 64 (104) | 193 (183) | 200 (184) |
| pi | two_sessions | 165 (129) | 165 (129) | 134 (182) | 134 (182) |
| pi | killed | 102 (62) | 74 (60) | 20 (111) | 108 (111) |
| pi | closed | 43 (38) | 44 (37) | 258 (271) | 256 (271) |
| pi | midnight | 103 (125) | 104 (127) | 159 (160) | 158 (160) |
| cline | chat | 168 (145) | 140 (146) | 100 (130) | 128 (130) |
| cline | long_run | 155 (83) | 126 (82) | 241 (270) | 270 (270) |
| cline | walk_away | 247 (85) | 249 (87) | 40 (60) | 39 (60) |
| cline | interrupt | 165 (86) | 150 (86) | 60 (101) | 90 (100) |
| cline | question | 62 (79) | 62 (79) | 139 (140) | 139 (139) |
| cline | type_ahead | 69 (104) | 76 (103) | 236 (224) | 230 (224) |
| cline | two_sessions | 219 (130) | 166 (130) | 81 (182) | 134 (182) |
| cline | killed | 101 (61) | 58 (62) | 20 (110) | 110 (110) |
| cline | closed | 82 (38) | 52 (36) | 219 (271) | 248 (273) |
| cline | midnight | 151 (127) | 121 (126) | 129 (160) | 158 (160) |
| hermes | chat | 130 (145) | 130 (146) | 129 (130) | 129 (130) |
| hermes | long_run | 154 (81) | 124 (82) | 243 (272) | 272 (272) |
| hermes | walk_away | 220 (87) | 219 (84) | 59 (60) | 60 (60) |
| hermes | interrupt | 218 (87) | 145 (86) | 35 (100) | 99 (101) |
| hermes | question | 107 (79) | 62 (80) | 95 (142) | 140 (141) |
| hermes | permission | 59 (80) | 59 (80) | 188 (160) | 186 (161) |
| hermes | subagents | 120 (88) | 68 (87) | 37 (207) | 197 (207) |
| hermes | background | 228 (106) | 242 (107) | 47 (45) | 32 (46) |
| hermes | type_ahead | 214 (103) | 128 (104) | 31 (149) | 116 (150) |
| hermes | two_sessions | 167 (129) | 167 (130) | 134 (185) | 134 (183) |
| hermes | killed | 59 (60) | 74 (59) | 50 (110) | 80 (110) |
| hermes | closed | 81 (36) | 43 (38) | 222 (279) | 259 (278) |
| hermes | midnight | 104 (127) | 104 (125) | 160 (159) | 160 (161) |
