// Added by Ember (https://github.com/ims-asb/ember). Safe to delete.
// Tells the local `ember` agent when you prompt opencode and when it works.
// Prompt text goes to your own machine's ember, which keeps only word and
// character counts and drops the text.
import { spawn } from "node:child_process"

const EMBER = __EMBER_EXE__

function send(event, cwd, session_id, prompt, waited) {
  try {
    const child = spawn(EMBER, ["hook", "opencode"], {
      stdio: ["pipe", "ignore", "ignore"],
      windowsHide: true,
    })
    child.on("error", () => {})
    child.stdin.on("error", () => {})
    child.stdin.end(JSON.stringify({ event, cwd, session_id, prompt, waited }))
  } catch {
    // Logging must never break opencode.
  }
}

// An answer quicker than this was given by a program, not a person.
const MIN_ANSWER_MS = 2000
// Work that starts again this soon after a stop is on a prompt typed ahead.
const TYPED_AHEAD_MS = 1000

export const EmberPlugin = async ({ directory, client }) => {
  const cwd = directory || process.cwd()
  // Sessions that stopped, and when.
  const stopped = new Map()
  const asked = new Map()
  // Commands waiting for your yes, per session, and since when.
  const waiting = new Map()
  // Whether a session is a subagent's. Its prompts come from the agent, not you.
  const children = new Map()
  const isChild = async (id) => {
    if (!children.has(id)) {
      let child = false
      try {
        const found = await client.session.get({ path: { id } })
        child = Boolean(found?.data?.parentID)
      } catch {
        // Not known: treat it as yours.
      }
      if (!children.has(id)) children.set(id, child)
    }
    return children.get(id)
  }
  return {
    "chat.message": async (input, output) => {
      const id = input?.sessionID
      stopped.delete(id)
      asked.delete(id)
      const parts = output?.parts ?? []
      // A finished background task or a timer: every part was made by opencode.
      const automatic = parts.length > 0 && parts.every((p) => p?.synthetic)
      const text = parts
        .filter((p) => p?.type === "text" && !p.synthetic)
        .map((p) => p.text ?? "")
        .join("\n")
      if (automatic || (await isChild(id))) send("tool", cwd, id)
      else send("prompt", cwd, id, text)
    },
    "tool.execute.after": async (input) => {
      if (!stopped.has(input?.sessionID)) send("tool", cwd, input?.sessionID)
    },
    event: async ({ event }) => {
      const props = event?.properties
      if (event?.type === "session.created" && props?.info?.id) {
        children.set(props.info.id, Boolean(props.info.parentID))
        return
      }
      const id = props?.sessionID
      // While it waits for your answer, the agent is not working.
      if (event?.type === "question.asked") {
        asked.set(id, Date.now())
        send("stop", cwd, id)
        return
      }
      if (event?.type === "question.replied") {
        const since = asked.get(id)
        asked.delete(id)
        const text = (props.answers ?? []).flat().join("\n")
        if (since && Date.now() - since >= MIN_ANSWER_MS && text.trim()) send("answer", cwd, id, text)
        return
      }
      if (event?.type === "permission.asked") {
        const wait = waiting.get(id) ?? { since: Date.now(), open: new Set() }
        wait.open.add(props.id)
        waiting.set(id, wait)
        return
      }
      if (event?.type === "permission.replied") {
        const wait = waiting.get(id)
        wait?.open.delete(props.requestID)
        if (!wait || wait.open.size > 0) return
        waiting.delete(id)
        const waited = Math.round((Date.now() - wait.since) / 1000)
        if (waited > 0 && !stopped.has(id)) send("tool", cwd, id, undefined, waited)
        return
      }
      if (event?.type === "session.status" && props?.status?.type === "busy") {
        // Kilo Code says it stopped, then goes straight on with what you typed ahead.
        if (Date.now() - (stopped.get(id) ?? -Infinity) >= TYPED_AHEAD_MS) return
        stopped.delete(id)
        // A little later, so it can't land before the stop.
        if (!children.get(id)) setTimeout(() => stopped.has(id) || send("tool", cwd, id), TYPED_AHEAD_MS)
        return
      }
      const idle =
        event?.type === "session.idle" ||
        (event?.type === "session.status" && props?.status?.type === "idle")
      if (idle && !stopped.has(id)) {
        stopped.set(id, Date.now())
        waiting.delete(id)
        if (!children.get(id)) send("stop", cwd, id)
      }
    },
  }
}
