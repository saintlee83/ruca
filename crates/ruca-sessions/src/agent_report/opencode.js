// Written by Ruca. OpenCode in one of Ruca's terminals loads this to say that it works, waits
// for you or is done, and in which conversation. It passes nothing else on, and elsewhere it does
// nothing.
import { existsSync, writeFileSync } from "node:fs"

const { RUCA_HOME: home, RUCA_TERMINAL_HANDLE: handle } = process.env

async function tui(api) {
  // A server it only attached to also tells of the sessions in other terminals.
  if (!home || !/^[0-9a-fA-F-]+$/.test(handle ?? "") || process.argv[2] === "attach") return
  const folder = `${home}/sessions/${handle}`
  const busy = new Set()
  const asks = new Map()
  // The sessions that ended in an error, and the one that rested last: the user's, after its
  // subagents.
  const errors = new Set()
  let last
  let said
  const write = (name, text) => {
    try {
      writeFileSync(`${folder}/${name}`, `${text}\n`, { mode: 0o600 })
    } catch {}
  }
  const tell = () => {
    const began = said && said !== "idle"
    const rested = errors.has(last) ? "failed" : began ? "done" : "idle"
    const state = asks.size ? "waiting" : busy.size ? "working" : rested
    // Turned off, or nothing new.
    if (state === said || !existsSync(`${home}/agent-hooks/opencode.js`)) return
    said = state
    write("agent-report", `${state} ${process.pid} opencode`)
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
    last = session
    asks.forEach((asker, id) => asker === session && asks.delete(id))
  }
  // A subagent is a session too: it works for the user, and they answer what it asks.
  on(["session.status"], ({ sessionID, status }) => {
    if (status.type === "idle") return rest(sessionID)
    busy.add(sessionID)
    errors.delete(sessionID)
  })
  on(["session.error"], ({ sessionID }) => {
    // Of none, such as a skill OpenCode cannot read, it is no turn's end.
    if (!sessionID) return
    errors.add(sessionID)
    if (!busy.size) last = sessionID
  })
  on(["session.deleted"], ({ info }) => rest(info.id))
  on(["permission.asked", "question.asked"], ({ id, sessionID }) => asks.set(id, sessionID))
  on(["permission.replied", "question.replied", "question.rejected"], ({ requestID }) =>
    asks.delete(requestID),
  )
  // The session whose prompt gets the keys: none on another page, in a subagent's session, which
  // has no prompt, or below a menu or question, where Enter picks something.
  let open
  const look = () => {
    let now
    try {
      const { name, params } = api.route.current
      const session = name === "session" && !api.ui.dialog.open && api.state.session.get(params.sessionID)
      now = session && !session.parentID ? session.id : ""
    } catch {
      now = ""
    }
    if (now === open) return
    open = now
    write("agent-conversation", `${process.pid} ${now}`)
  }
  look()
  // No event tells of it.
  setInterval(look, 50).unref()
  tell()
}

export default { id: "ruca-status", tui }
