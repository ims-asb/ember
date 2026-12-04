// Added by Ember (https://github.com/ims-asb/ember). Safe to delete.
// Tells the local `ember` agent when you prompt Amp and when it works.
// Prompt text goes to your own machine's ember, which keeps only word and
// character counts and drops the text.
import { spawn } from "node:child_process"

const EMBER = __EMBER_EXE__

function send(event, prompt) {
  try {
    const child = spawn(EMBER, ["hook", "amp"], {
      stdio: ["pipe", "ignore", "ignore"],
      windowsHide: true,
    })
    child.on("error", () => {})
    child.stdin.on("error", () => {})
    child.stdin.end(JSON.stringify({ event, cwd: process.cwd(), prompt }))
  } catch {
    // Logging must never break Amp.
  }
}

export default function (amp) {
  amp.on("agent.start", (event) => {
    send("prompt", typeof event?.message === "string" ? event.message : "")
  })
  amp.on("tool.result", () => {
    send("tool")
  })
  amp.on("agent.end", () => {
    send("stop")
  })
}
