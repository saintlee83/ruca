(async (activate, { commands, events, capabilities, projects, workspaces, state, defaults, overrides, kind, name, args }, acceptsSetting) => {
  const handlers = new Map();
  const listeners = new Map();
  const data = new Map(Object.entries(state));
  const settings = new Map(Object.entries(overrides));
  const listenersByArea = { storage: new Set(), settings: new Set() };
  const subscribe = (area, listener) => {
    if (typeof listener !== "function") throw Error("Expected a change listener");
    listenersByArea[area].add(listener);
    return { dispose: () => listenersByArea[area].delete(listener) };
  };
  const changed = (area, key) => {
    for (const fn of listenersByArea[area]) Promise.resolve().then(() => fn({ key })).catch(() => {});
    return { ok: true };
  };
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
    const area = method.startsWith("settings.") ? "settings" : "storage";
    if (!method.startsWith(area + ".")) throw Error("Unsupported worker method: " + method);
    requireAccess(area + ":own");
    if (method === "settings.get") return { settings: clone({ ...defaults, ...Object.fromEntries(settings) }) };
    if (method === "storage.keys") return { keys: Array.from(data.keys()).sort() };
    const key = params.key;
    if (typeof key !== "string" || !key.length || key.length > 256 ||
        ["__proto__", "constructor", "prototype"].includes(key)) throw Error("Invalid storage key");
    switch (method) {
      case "storage.get": return { value: data.has(key) ? clone(data.get(key)) : null };
      case "storage.set": data.set(key, clone(params.value)); return changed(area, key);
      case "storage.delete": data.delete(key); return changed(area, key);
      case "settings.set": {
        const raw = JSON.stringify(params.value);
        if (typeof raw !== "string" || !acceptsSetting(key, raw)) throw Error("Invalid value for setting " + key);
        settings.set(key, JSON.parse(raw));
        return changed(area, key);
      }
      default: throw Error("Unsupported worker method: " + method);
    }
  };
  const storage = {
    get: async key => (await call("storage.get", { key })).value,
    set: async (key, value) => { await call("storage.set", { key, value }); },
    delete: async key => { await call("storage.delete", { key }); },
    keys: async () => (await call("storage.keys")).keys,
    onDidChange: listener => subscribe("storage", listener)
  };
  const sdk = {
    api: { major: 1, minor: 0 },
    grantedCapabilities: Object.freeze([...capabilities]),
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
      if (["settings.get", "settings.set"].includes(method)) return capabilities.includes("settings:own");
      return ["workspace.list", "project.list"].includes(method) && capabilities.includes("workspace:read");
    }}, storage,
    settings: {
      get: async key => {
        const { settings } = await call("settings.get");
        return key === undefined ? settings : Object.getOwnPropertyDescriptor(settings, key)?.value;
      },
      set: async (key, value) => { await call("settings.set", { key, value }); },
      onDidChange: listener => subscribe("settings", listener)
    }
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
  return JSON.stringify({ value: value ?? null, state: Object.fromEntries(data), overrides: Object.fromEntries(settings), logs });
})
