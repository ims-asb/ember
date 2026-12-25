<!-- Made by scripts/accuracy/run.py. Don't edit by hand. -->
# Accuracy results

How to read and rerun this: [README.md](README.md). Minutes, except the last tables.

## Your time, one situation at a time

| Situation | Tool | True | v0.1.1 | this version |
| --- | --- | --- | --- | --- |
| Ordinary turns | claude-code | 3.5 | 3.2 (-10%) | 3.2 (-10%) |
| Ordinary turns | codex | 3.5 | 3.2 (-10%) | 3.2 (-10%) |
| Ordinary turns | copilot | 3.5 | 3.2 (-10%) | 3.2 (-10%) |
| Ordinary turns | opencode | 3.5 | 3.2 (-10%) | 3.2 (-10%) |
| Ordinary turns | cursor | 3.5 | 3.2 (-10%) | 3.2 (-10%) |
| Ordinary turns | antigravity | 3.5 | 3.0 (-14%, 0.8 of it while you were away) | 3.2 (-10%) |
| The AI asks you something | claude-code | 7.9 | 3.2 (-60%) | 7.3 (-7%) |
| The AI asks you something | codex | 7.9 | 3.2 (-60%) | 7.3 (-7%) |
| The AI asks you something | copilot | 7.9 | 3.2 (-60%) | 7.3 (-7%) |
| The AI asks you something | gemini | 7.9 | 3.2 (-60%) | 7.3 (-7%) |
| The AI asks you something | qwen | 7.9 | 3.2 (-60%) | 7.3 (-7%) |
| The AI asks you something | opencode | 7.9 | 3.2 (-60%) | 7.3 (-7%) |
| The AI asks you something | kilo | 7.9 | 3.2 (-60%) | 7.3 (-7%) |
| The AI asks you something | cline | 7.9 | 3.2 (-60%) | 7.3 (-7%) |
| You interrupt it | claude-code | 6.7 | 4.6 (-31%) | 6.3 (-5%) |
| You interrupt it | codex | 6.7 | 4.6 (-31%) | 6.3 (-5%) |
| You interrupt it | copilot | 6.7 | 4.6 (-31%) | 6.3 (-5%) |
| You interrupt it | gemini | 6.7 | 4.6 (-31%) | 6.3 (-5%) |
| You interrupt it | qwen | 6.7 | 4.6 (-31%) | 6.3 (-5%) |
| You interrupt it | opencode | 6.7 | 6.3 (-5%) | 6.3 (-5%) |
| You interrupt it | cursor | 6.7 | 6.3 (-5%) | 6.3 (-5%) |
| You interrupt it | antigravity | 6.7 | 7.5 (+12%, 1.8 of it while you were away) | 6.3 (-5%) |
| A background job finishes | claude-code | 4.5 | 4.2 (-6%, 2.3 of it while you were away) | 4.9 (+8%, 0.9 of it while you were away) |
| A background job finishes | copilot | 4.5 | 4.3 (-5%, 2.4 of it while you were away) | 4.9 (+8%, 0.9 of it while you were away) |
| A background job finishes | kilo | 4.5 | 3.7 (-19%, 1.8 of it while you were away) | 4.9 (+8%, 0.9 of it while you were away) |
| It starts subagents | copilot | 4.7 | 4.8 (+2%, 2.2 of it while you were away) | 4.3 (-7%) |
| It starts subagents | opencode | 4.7 | 4.8 (+2%, 2.2 of it while you were away) | 4.3 (-7%) |
| It starts subagents | kilo | 4.7 | 4.8 (+2%, 2.2 of it while you were away) | 4.3 (-7%) |
| It starts subagents | antigravity | 4.7 | 5.8 (+23%, 3.2 of it while you were away) | 4.3 (-7%) |
| It waits for you to allow a command | claude-code | 4.7 | 3.4 (-27%) | 4.3 (-7%) |
| It waits for you to allow a command | qwen | 4.7 | 3.4 (-27%) | 4.3 (-7%) |
| You close the terminal while it works | claude-code | 7.7 | 3.8 (-50%) | 7.3 (-4%) |
| You close the terminal while it works | copilot | 7.7 | 3.8 (-50%) | 7.3 (-4%) |
| You close the terminal while it works | gemini | 7.7 | 3.8 (-50%) | 7.3 (-4%) |
| You close the terminal while it works | qwen | 7.7 | 3.8 (-50%) | 7.3 (-4%) |
| You close the terminal while it works | cursor | 7.7 | 3.8 (-50%) | 7.3 (-4%) |
| Two agents in one project | claude-code | 7.7 | 6.8 (-12%) | 7.2 (-7%) |
| Two agents in one project | codex | 7.7 | 6.8 (-12%) | 7.2 (-7%) |
| Two agents in one project | copilot | 7.7 | 6.8 (-12%) | 7.2 (-7%) |
| Two agents in one project | gemini | 7.7 | 6.8 (-12%) | 7.2 (-7%) |
| Two agents in one project | qwen | 7.7 | 6.8 (-12%) | 7.2 (-7%) |
| Two agents in one project | opencode | 7.7 | 6.8 (-12%) | 7.2 (-7%) |
| Two agents in one project | kilo | 7.7 | 6.8 (-12%) | 7.2 (-7%) |
| Two agents in one project | cline | 7.7 | 6.8 (-12%) | 7.2 (-7%) |
| Two agents in one project | cursor | 7.7 | 6.8 (-12%) | 7.2 (-7%) |
| Two agents in one project | antigravity | 7.7 | 7.0 (-9%, 1.2 of it while you were away) | 7.2 (-7%) |
| Two agents finish, you answer both | claude-code | 11.0 | 5.4 (-51%) | 9.3 (-15%) |
| Two agents finish, you answer both | codex | 11.0 | 5.4 (-51%) | 9.3 (-15%) |
| Two agents finish, you answer both | cursor | 11.0 | 5.4 (-51%) | 9.3 (-15%) |
| Two agents finish, you answer both | antigravity | 11.0 | 6.9 (-37%, 0.8 of it while you were away) | 9.3 (-15%) |
| Two different agents in one project | claude-code | 7.7 | 6.8 (-12%) | 7.2 (-7%) |
| Two agents, and only one commit | claude-code | 7.7 | 3.4 (-55%) | 7.2 (-7%) |
| You type ahead while it works | claude-code | 11.3 | 5.7 (-50%) | 11.2 (-1%) |
| It crashes or is killed | claude-code | 3.3 | 1.8 (-45%) | 3.0 (-10%) |
| It crashes or is killed | copilot | 3.3 | 1.8 (-45%) | 3.0 (-10%) |
| It crashes or is killed | gemini | 3.3 | 1.8 (-45%) | 3.0 (-10%) |
| It crashes or is killed | qwen | 3.3 | 1.8 (-45%) | 3.0 (-10%) |
| You read for 8 minutes at a time | claude-code | 25.0 | 0.0 (-100%) | 24.2 (-3%) |
| You code by hand for 20 minutes | claude-code | 23.5 | 2.0 (-91%) | 23.0 (-2%) |
| You go on from your phone | claude-code | 9.0 | 3.3 (-64%, 0.3 of it while you were away) | 8.3 (-8%, 0.3 of it while you were away) |

## AI alone, one situation at a time

| Situation | Tool | True | v0.1.1 | this version |
| --- | --- | --- | --- | --- |
| Ordinary turns | claude-code | 9.0 | 9.0 (+0%) | 9.0 (+0%) |
| Ordinary turns | codex | 9.0 | 9.0 (+0%) | 9.0 (+0%) |
| Ordinary turns | copilot | 9.0 | 9.0 (+0%) | 9.0 (+0%) |
| Ordinary turns | opencode | 9.0 | 9.0 (+0%) | 9.0 (+0%) |
| Ordinary turns | cursor | 9.0 | 9.0 (+0%) | 9.0 (+0%) |
| Ordinary turns | antigravity | 9.0 | 6.8 (-25%) | 9.0 (+0%) |
| The AI asks you something | claude-code | 15.0 | 18.8 (+25%) | 15.0 (+0%) |
| The AI asks you something | codex | 15.0 | 18.8 (+25%) | 15.0 (+0%) |
| The AI asks you something | copilot | 15.0 | 18.8 (+25%) | 15.0 (+0%) |
| The AI asks you something | gemini | 15.0 | 18.8 (+25%) | 15.0 (+0%) |
| The AI asks you something | qwen | 15.0 | 18.8 (+25%) | 15.0 (+0%) |
| The AI asks you something | opencode | 15.0 | 18.8 (+25%) | 15.0 (+0%) |
| The AI asks you something | kilo | 15.0 | 18.8 (+25%) | 15.0 (+0%) |
| The AI asks you something | cline | 15.0 | 18.8 (+25%) | 15.0 (+0%) |
| You interrupt it | claude-code | 16.0 | 13.0 (-19%) | 16.0 (+0%) |
| You interrupt it | codex | 16.0 | 13.0 (-19%) | 16.0 (+0%) |
| You interrupt it | copilot | 16.0 | 13.0 (-19%) | 16.0 (+0%) |
| You interrupt it | gemini | 16.0 | 13.0 (-19%) | 16.0 (+0%) |
| You interrupt it | qwen | 16.0 | 13.0 (-19%) | 16.0 (+0%) |
| You interrupt it | opencode | 16.0 | 16.0 (+0%) | 16.0 (+0%) |
| You interrupt it | cursor | 16.0 | 16.0 (+0%) | 16.0 (+0%) |
| You interrupt it | antigravity | 16.0 | 10.8 (-33%) | 16.0 (+0%) |
| A background job finishes | claude-code | 7.7 | 7.7 (+0%) | 7.7 (+0%) |
| A background job finishes | copilot | 7.7 | 7.7 (+0%) | 7.7 (+0%) |
| A background job finishes | kilo | 7.7 | 7.7 (+0%) | 7.7 (+0%) |
| It starts subagents | copilot | 15.0 | 10.5 (-30%) | 15.0 (+0%) |
| It starts subagents | opencode | 15.0 | 10.5 (-30%) | 15.0 (+0%) |
| It starts subagents | kilo | 15.0 | 10.5 (-30%) | 15.0 (+0%) |
| It starts subagents | antigravity | 15.0 | 8.5 (-43%) | 15.0 (+0%) |
| It waits for you to allow a command | claude-code | 17.5 | 32.0 (+83%) | 17.5 (+0%) |
| It waits for you to allow a command | qwen | 17.5 | 32.0 (+83%) | 17.5 (+0%) |
| You close the terminal while it works | claude-code | 17.0 | 12.0 (-29%) | 17.0 (+0%) |
| You close the terminal while it works | copilot | 17.0 | 12.0 (-29%) | 17.0 (+0%) |
| You close the terminal while it works | gemini | 17.0 | 12.0 (-29%) | 17.0 (+0%) |
| You close the terminal while it works | qwen | 17.0 | 12.0 (-29%) | 17.0 (+0%) |
| You close the terminal while it works | cursor | 17.0 | 12.0 (-29%) | 17.0 (+0%) |
| Two agents in one project | claude-code | 23.8 | 22.1 (-7%) | 23.8 (+0%) |
| Two agents in one project | codex | 23.8 | 22.1 (-7%) | 23.8 (+0%) |
| Two agents in one project | copilot | 23.8 | 22.1 (-7%) | 23.8 (+0%) |
| Two agents in one project | gemini | 23.8 | 22.1 (-7%) | 23.8 (+0%) |
| Two agents in one project | qwen | 23.8 | 22.1 (-7%) | 23.8 (+0%) |
| Two agents in one project | opencode | 23.8 | 22.1 (-7%) | 23.8 (+0%) |
| Two agents in one project | kilo | 23.8 | 22.1 (-7%) | 23.8 (+0%) |
| Two agents in one project | cline | 23.8 | 22.1 (-7%) | 23.8 (+0%) |
| Two agents in one project | cursor | 23.8 | 22.1 (-7%) | 23.8 (+0%) |
| Two agents in one project | antigravity | 23.8 | 18.3 (-23%) | 23.8 (+0%) |
| Two agents finish, you answer both | claude-code | 15.0 | 7.2 (-52%) | 15.1 (+1%) |
| Two agents finish, you answer both | codex | 15.0 | 7.2 (-52%) | 15.1 (+1%) |
| Two agents finish, you answer both | cursor | 15.0 | 7.2 (-52%) | 15.1 (+1%) |
| Two agents finish, you answer both | antigravity | 15.0 | 5.0 (-67%) | 15.1 (+1%) |
| Two different agents in one project | claude-code | 23.8 | 22.1 (-7%) | 23.8 (+0%) |
| Two agents, and only one commit | claude-code | 23.8 | 22.1 (-7%) | 23.8 (+0%) |
| You type ahead while it works | claude-code | 14.0 | 1.3 (-90%) | 8.3 (-40%) |
| It crashes or is killed | claude-code | 7.7 | 6.0 (-22%) | 7.7 (+0%) |
| It crashes or is killed | copilot | 7.7 | 6.0 (-22%) | 7.7 (+0%) |
| It crashes or is killed | gemini | 7.7 | 6.0 (-22%) | 7.7 (+0%) |
| It crashes or is killed | qwen | 7.7 | 6.0 (-22%) | 7.7 (+0%) |
| You read for 8 minutes at a time | claude-code | 9.0 | 9.0 (+0%) | 9.0 (+0%) |
| You code by hand for 20 minutes | claude-code | 9.0 | 9.0 (+0%) | 9.0 (+0%) |
| You go on from your phone | claude-code | 24.0 | 24.0 (+0%) | 24.0 (+0%) |

## 60 mixed sessions

Average miss: how far a session's number is from the truth, as a share of the truth, whichever way it is off. Total: all sessions added up, against the truth. Counted while you were away: how much of what it counted was wrong.

**Your time**

| Tool | Version | Average miss | Worst session | Total | Counted while you were away |
| --- | --- | --- | --- | --- | --- |
| claude-code | v0.1.1 | 41% | 72% | -42% | 20% |
| claude-code | this version | 6% | 23% | +6% | 8% |
| codex | v0.1.1 | 34% | 67% | -35% | 15% |
| codex | this version | 8% | 23% | +7% | 10% |
| copilot | v0.1.1 | 39% | 76% | -38% | 25% |
| copilot | this version | 8% | 20% | +7% | 9% |
| opencode | v0.1.1 | 28% | 55% | -28% | 17% |
| opencode | this version | 6% | 16% | +5% | 8% |
| gemini | v0.1.1 | 46% | 75% | -49% | 16% |
| gemini | this version | 9% | 23% | +9% | 11% |
| qwen | v0.1.1 | 39% | 70% | -39% | 10% |
| qwen | this version | 5% | 16% | +4% | 7% |
| all | v0.1.1 | 38% | 76% | -39% | 17% |
| all | this version | 7% | 23% | +6% | 9% |

**AI alone**

| Tool | Version | Average miss | Worst session | Total |
| --- | --- | --- | --- | --- |
| claude-code | v0.1.1 | 19% | 51% | +18% |
| claude-code | this version | 2% | 4% | -2% |
| codex | v0.1.1 | 5% | 15% | -2% |
| codex | this version | 1% | 5% | -1% |
| copilot | v0.1.1 | 22% | 31% | -15% |
| copilot | this version | 2% | 6% | -1% |
| opencode | v0.1.1 | 15% | 41% | -7% |
| opencode | this version | 1% | 4% | -1% |
| gemini | v0.1.1 | 15% | 30% | -8% |
| gemini | this version | 6% | 44% | +4% |
| qwen | v0.1.1 | 21% | 38% | +20% |
| qwen | this version | 1% | 2% | -1% |
| all | v0.1.1 | 16% | 51% | +2% |
| all | this version | 2% | 44% | -0% |
