import loadOrca from "./orca.mjs";

const el = (id) => document.getElementById(id);
const tabs = [...document.querySelectorAll("[data-query]")];
const frameLimit = 6 * 1024 * 1024;
const encoder = new TextEncoder();
let wasm,
  socket,
  timer,
  messages = 0,
  selection = "status",
  pending = false;

function bridge(op, text = "") {
  const bytes = encoder.encode(text);
  if (bytes.length > frameLimit) throw Error("Frame exceeds the client limit.");
  const ptr = bytes.length ? wasm._malloc(bytes.length) : 0;
  if (bytes.length && !ptr) throw Error("Could not allocate a frame.");
  let reply = 0;
  try {
    if (bytes.length) wasm.HEAPU8.set(bytes, ptr);
    reply = wasm._orca_web_step(op, ptr, bytes.length);
    return JSON.parse(wasm.UTF8ToString(reply));
  } finally {
    bytes.fill(0);
    if (ptr) {
      wasm.HEAPU8.fill(0, ptr, ptr + bytes.length);
      wasm._free(ptr);
    }
    if (reply) wasm._orca_web_release(reply);
  }
}

function close(message = "") {
  clearTimeout(timer);
  const previous = socket;
  socket = undefined;
  if (previous) {
    previous.onopen =
      previous.onmessage =
      previous.onclose =
      previous.onerror =
        null;
    previous.close();
  }
  if (wasm) bridge(0);
  pending = false;
  el("host").hidden = true;
  el("pair").hidden = false;
  el("result").replaceChildren();
  el("file").value = "";
  el("link").value = "";
  el("submit").disabled = !wasm;
  el("notice").textContent = message;
}

function deadline() {
  clearTimeout(timer);
  messages = 0;
  pending = true;
  timer = setTimeout(
    () => close("The host timed out. Connect again to retry."),
    15000,
  );
}

function item(tag, text) {
  const node = document.createElement(tag);
  node.textContent = text;
  return node;
}

function show(report) {
  clearTimeout(timer);
  pending = false;
  el("pair").hidden = true;
  el("host").hidden = false;
  el("result").replaceChildren();
  el("notice").textContent = report.message || "";
  for (const tab of tabs) {
    tab.disabled = false;
    if (tab.dataset.query === selection)
      tab.setAttribute("aria-current", "page");
    else tab.removeAttribute("aria-current");
  }
  if (report.message) return;
  const result = el("result");
  result.append(item("h2", report.title));
  if (report.fields) {
    const dl = document.createElement("dl");
    for (const [name, value] of report.fields) {
      const row = document.createElement("div");
      row.append(item("dt", name), item("dd", value));
      dl.append(row);
    }
    result.append(dl);
    return;
  }
  if (report.partial)
    result.append(
      item("p", `Showing ${report.rows.length} of ${report.total} entries.`),
    );
  if (!report.rows.length)
    result.append(item("p", "No entries returned by this host."));
  const list = document.createElement("ul");
  for (const [name, detail, path] of report.rows) {
    const row = document.createElement("li");
    row.append(item("strong", name), item("small", detail), item("code", path));
    list.append(row);
  }
  result.append(list);
}

function apply(reply) {
  if (reply.error) {
    close(reply.error);
    return;
  }
  if (reply.send) {
    if (
      !socket ||
      socket.readyState !== WebSocket.OPEN ||
      socket.bufferedAmount > frameLimit
    )
      throw Error();
    socket.send(reply.send);
  }
  if (reply.report) show(reply.report);
}

el("connect").onsubmit = (event) => {
  event.preventDefault();
  if (pending || socket || !wasm) return;
  let start;
  try {
    start = bridge(1, el("link").value);
    el("link").value = "";
    el("file").value = "";
    if (start.error) {
      close(start.error);
      return;
    }
    socket = new WebSocket(start.endpoint);
    const current = socket;
    selection = "status";
    el("submit").disabled = true;
    el("notice").textContent = "Connecting to the pinned host…";
    deadline();
    current.onopen = () => {
      if (socket === current) {
        current.send(start.send);
        start = undefined;
      }
    };
    current.onmessage = ({ data }) => {
      if (socket !== current) return;
      if (
        ++messages > 64 ||
        typeof data !== "string" ||
        data.length > frameLimit
      ) {
        close("Unexpected host message.");
        return;
      }
      try {
        apply(bridge(2, data));
      } catch {
        close("Could not read the encrypted host response.");
      }
    };
    current.onerror = current.onclose = () => {
      if (socket === current)
        close(
          "Connection closed. Check the host address, certificate and access link.",
        );
    };
  } catch {
    close(
      "Could not connect from this browser. Check the host and access link.",
    );
  }
};

el("file").onchange = async () => {
  const file = el("file").files[0];
  if (!file) return;
  try {
    if (file.size > 132096) throw Error();
    const text = await file.text();
    if (el("file").files[0] === file && !socket) {
      el("link").value = text.trim();
      el("notice").textContent = "";
      el("submit").focus();
    }
  } catch {
    el("notice").textContent =
      "Choose a runtime access-link file smaller than 129 KiB.";
  }
};
for (const tab of tabs)
  tab.onclick = () => {
    if (pending || !socket) return;
    selection = tab.dataset.query;
    deadline();
    for (const option of tabs) option.disabled = true;
    el("notice").textContent = "Reading from the host…";
    try {
      apply(bridge(3, selection));
    } catch {
      close("Could not issue this catalog request.");
    }
  };
el("disconnect").onclick = () => close("Disconnected.");
window.addEventListener("pagehide", () => close());
try {
  if (!window.isSecureContext) throw Error();
  wasm = await loadOrca();
  el("submit").disabled = false;
  el("notice").textContent = "";
} catch {
  el("notice").textContent =
    "Open this client on localhost or HTTPS with WebAssembly enabled.";
}
