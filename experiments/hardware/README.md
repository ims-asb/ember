# Hardware time: could Ember count bench work?

A demo, not a feature. It adds no time, sends nothing and changes nothing in Ember. Two ideas were tried: noticing a
board being plugged in, and a camera pointed at your hands.

**Answer: build neither as a way to count time.** The board misses most of the work, the camera can't tell a person from a
video, and a script can get a full night out of each.

## See it

Open [demo.html](demo.html) in Chrome, straight from the folder. It shows made-up bench days, and a camera part with
made-up pictures or your own camera. For a real board on Linux or macOS:

```sh
node experiments/hardware/watch.js        # says when a board is plugged in, unplugged or reset
node experiments/hardware/numbers.js      # prints the numbers below
node --test experiments/hardware/check.test.js
```

## What is real and what is made up

| Part | |
| --- | --- |
| Bench days | Made up. How long things take and how often someone touches the plug are guesses, so read the direction and not the figure |
| Camera pictures | Drawn by a script. No real hands were filmed, and how much movement is enough was set on these drawings |
| The camera code | Real. Ran in Chromium 158 with a drawn video as its camera: hands counted, a plain loop was noticed after about 30 s |
| The board watcher | Real code, tried on a made-up Linux USB folder. No real board. The macOS part was never run on a Mac |

## The board

300 made-up days, as a share of the time really spent at the bench:

| Idea | Missed | Counted for nothing | With the night after |
| --- | --- | --- | --- |
| It is plugged in | 47% | 30% | 397% |
| Hands on it: plug, unplug, reset, at most 2 minutes apart (rule 2) | 90% | 0% | 0% |

- **You unplug a board to solder it.** So the signal is off for the work that most needs counting. Touching the plug four
  times as often still misses 53%.
- **Plugged in says nothing about you.** One left in overnight is worth more than the day.
- **A reset isn't always a hand.** Uploading firmware resets the board too, also when an AI agent does the upload. USB
  doesn't say which, and agents must never earn time.
- **Easy to fake.** A cheap board can drop off USB and come back by itself, and what the computer sees is the same.
  In the demo that gets all 8 hours of a night.
- **Privacy:** small. It would know which makers' boards you have and when they are connected.

## The camera

| In the picture for 10 minutes | Really there? | Counted |
| --- | --- | --- |
| Hands soldering | yes | 10 min |
| Empty bench, also with the light changing | no | 0 |
| 3D printer running | no | 10 min |
| A photo of hands, swaying | no | 7 min |
| 20 second video, looped | no | 0.5 min |
| The same loop, shifted and slowed a little | no | 10 min |
| Yesterday's long video, played again | no | 10 min |

- **On an honest day it is good:** 3% missed. It gives 12% for nothing when something else moves in the picture.
- **Noticing repeats only stops the laziest fake.** Made less strict, it starts calling real work a repeat. A long
  recording played once has nothing to notice.
- **An AI that finds hands doesn't fix it.** It would leave the printer out, but in a quick try (MediaPipe, one real photo)
  it was 91 to 93% sure of both hands in a picture of a photo. A video has hands in it too.
- **Privacy: the highest price of anything Ember does.** A camera on for hours, in a bedroom or a school, with other people
  walking in. Pictures can stay on the computer, as here, but then nobody can check them, and the count is only the
  computer's word.

## Both together

A board event while the camera sees hands is harder to fake by accident, not on purpose: one script can play the video and
reset the board at the same moment. It also keeps the board's problem, since soldering has no board events.

## What is already there

Ember has the honest version: a person looks. `ember kindle record --camera` makes a timelapse of the bench on your own
computer, and a program's reviewer adds "manual (hardware)" hours with a link to the video
([docs/programs.md](../../docs/programs.md#hardware-hours)). KiCad and FreeCAD count as [art apps](../../docs/how-time-is-counted.md#art-apps).
If hardware gets more work, making that path easier is the better use of it: today the camera video has to be put online by
hand, because `ember kindle share` only takes the screen's.
