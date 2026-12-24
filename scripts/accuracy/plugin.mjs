// SPDX-License-Identifier: AGPL-3.0-only
// Plays one opencode or Kilo session through Ember's own plugin file. Time is
// set by hand, and `ember` is waited for, so the order never varies.
import child from "node:child_process"
import { readFileSync } from "node:fs"
import { syncBuiltinESMExports } from "node:module"

let now = 0
Date.now = () => now * 1000
const { spawnSync } = child
child.spawn = (exe, args) => ({
  on() {},
  stdin: {
    on() {},
    end(input) {
      const env = { ...process.env, EMBER_BENCH_NOW: String(now) }
      const done = spawnSync(exe, args, { input, env })
      if (done.status !== 0) throw new Error(`ember ${args}: ${done.stderr}`)
    },
  },
})
syncBuiltinESMExports()

const { EmberPlugin } = await import(process.argv[2])
const plugins = new Map()
const client = { session: { get: async () => ({ data: {} }) } }
for (const [t, step] of JSON.parse(readFileSync(process.argv[3], "utf8"))) {
  now = t
  if (step[0] === "ember") {
    child.spawn(process.argv[4], step[1]).stdin.end("")
    continue
  }
  const [, directory, what, arg, parts] = step
  if (!plugins.has(directory)) plugins.set(directory, await EmberPlugin({ directory, client }))
  const plugin = plugins.get(directory)
  if (what === "event") await plugin.event({ event: arg })
  else if (what === "chat.message") await plugin[what]({ sessionID: arg }, { parts })
  else await plugin[what]({ sessionID: arg })
}
