// Added by Stoke (https://github.com/ims-asb/stoke). Safe to delete.
// Tells the local `stoke` agent when you prompt opencode and when it works.
// Prompt text goes to your own machine's stoke, which keeps only word and
// character counts and drops the text.
import { spawn } from "node:child_process"

const STOKE = __STOKE_EXE__

function send(event, cwd, prompt) {
  try {
    const child = spawn(STOKE, ["hook", "opencode"], {
      stdio: ["pipe", "ignore", "ignore"],
      windowsHide: true,
    })
    child.on("error", () => {})
    child.stdin.on("error", () => {})
    child.stdin.end(JSON.stringify({ event, cwd, prompt }))
  } catch {
    // Logging must never break opencode.
  }
}

export const StokePlugin = async ({ directory }) => {
  const cwd = directory || process.cwd()
  const stopped = new Set()
  return {
    "chat.message": async (input, output) => {
      stopped.delete(input?.sessionID)
      const text = (output?.parts ?? [])
        .filter((p) => p?.type === "text" && !p.synthetic)
        .map((p) => p.text ?? "")
        .join("\n")
      send("prompt", cwd, text)
    },
    "tool.execute.after": async (input) => {
      if (!stopped.has(input?.sessionID)) send("tool", cwd)
    },
    event: async ({ event }) => {
      const idle =
        event?.type === "session.idle" ||
        (event?.type === "session.status" && event.properties?.status?.type === "idle")
      const id = event?.properties?.sessionID
      if (idle && !stopped.has(id)) {
        stopped.add(id)
        send("stop", cwd)
      }
    },
  }
}
