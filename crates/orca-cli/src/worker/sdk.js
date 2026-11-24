(async (activate, { commands, events, capabilities, projects, workspaces, state, kind, name, args }) => {
  const handlers = new Map();
  const listeners = new Map();
  const data = new Map(Object.entries(state));
  const clone = value => JSON.parse(JSON.stringify(value));
  const requireAccess = cap => {
    if (!capabilities.includes(cap)) throw Error("Missing capability: " + cap);
  };
  const call = async (method, params = {}) => {
    if (method === "workspace.list" || method === "project.list") {
      requireAccess("workspace:read");
      if (params.includeStatus) throw Error("Workspace status is unavailable in the local worker");
      return clone(method === "project.list" ? projects : workspaces);
    }
    if (!method.startsWith("storage.")) throw Error("Unsupported worker method: " + method);
    requireAccess("storage:own");
    if (method === "storage.keys") return { keys: Array.from(data.keys()).sort() };
    const key = params.key;
    if (typeof key !== "string" || !key.length || key.length > 256 ||
        ["__proto__", "constructor", "prototype"].includes(key)) throw Error("Invalid storage key");
    switch (method) {
      case "storage.get": return { value: data.has(key) ? clone(data.get(key)) : null };
      case "storage.set": data.set(key, clone(params.value)); return { ok: true };
      case "storage.delete": data.delete(key); return { ok: true };
      default: throw Error("Unsupported worker method: " + method);
    }
  };
  const storage = {
    get: async key => (await call("storage.get", { key })).value,
    set: async (key, value) => { await call("storage.set", { key, value }); },
    delete: async key => { await call("storage.delete", { key }); },
    keys: async () => (await call("storage.keys")).keys
  };
  const sdk = {
    api: { major: 1, minor: 0 },
    commands: { register(id, handler) {
      if (!commands.includes(id) || handlers.has(id) || typeof handler !== "function") throw Error("Invalid command registration: " + id);
      handlers.set(id, handler);
      return { dispose: () => handlers.delete(id) };
    }},
    events: { on(event, handler) {
      if (!events.includes(event) || typeof handler !== "function") throw Error("Undeclared event: " + event);
      const list = listeners.get(event) ?? new Set();
      list.add(handler);
      listeners.set(event, list);
      return { dispose: () => list.delete(handler) };
    }},
    host: { call, has(method) {
      if (["storage.get", "storage.set", "storage.delete", "storage.keys"].includes(method)) return capabilities.includes("storage:own");
      return ["workspace.list", "project.list"].includes(method) && capabilities.includes("workspace:read");
    }}, storage
  };
  const logs = [];
  sdk.log = (...values) => { if (logs.length < 100) logs.push(values.map(String).join(" ").slice(0, 1024)); };
  await activate(sdk);
  let value = null;
  if (kind === "command") {
    const handler = handlers.get(name);
    if (!handler) throw Error("Command has no registered handler: " + name);
    value = await handler(args, { signal: { aborted: false } });
  } else {
    for (const handler of listeners.get(name) ?? []) await handler(args);
  }
  return JSON.stringify({ value: value ?? null, state: Object.fromEntries(data), logs });
})
