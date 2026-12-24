// Written by Ruca. OpenCode in one of Ruca's terminals loads this to say that it works, waits
// for you or is done. It passes nothing else on, and elsewhere it does nothing.
import { existsSync, writeFileSync } from "node:fs"

const { RUCA_HOME: home, RUCA_TERMINAL_HANDLE: handle } = process.env

async function tui(api) {
  // A server it only attached to also tells of the sessions in other terminals.
  if (!home || !/^[0-9a-fA-F-]+$/.test(handle ?? "") || process.argv[2] === "attach") return
  const folder = `${home}/sessions/${handle}`
  const busy = new Set()
  const asks = new Map()
  let said
  const tell = () => {
    const state = asks.size ? "waiting" : busy.size ? "working" : said ? "done" : "idle"
    // Turned off, or nothing new.
    if (state === said || !existsSync(`${home}/agent-hooks/opencode.js`)) return
    said = state
    try {
      writeFileSync(`${folder}/agent-report`, `${state} ${process.pid} opencode\n`, { mode: 0o600 })
    } catch {}
  }
  const on = (types, change) =>
    types.forEach((type) =>
      api.event.on(type, ({ properties }) => {
        change(properties)
        tell()
      }),
    )
  const rest = (session) => {
    busy.delete(session)
    asks.forEach((asker, id) => asker === session && asks.delete(id))
  }
  // A subagent is a session too: it works for the user, and they answer what it asks.
  on(["session.status"], ({ sessionID, status }) =>
    status.type === "idle" ? rest(sessionID) : busy.add(sessionID),
  )
  on(["session.deleted"], ({ info }) => rest(info.id))
  on(["permission.asked", "question.asked"], ({ id, sessionID }) => asks.set(id, sessionID))
  on(["permission.replied", "question.replied", "question.rejected"], ({ requestID }) =>
    asks.delete(requestID),
  )
  tell()
}

export default { id: "ruca-status", tui }
