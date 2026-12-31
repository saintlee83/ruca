import loadRuca from "./ruca.mjs";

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

let fileTree, filePath = "", baseline, signature, originalNewlines, directoryCursor, fileRequest;
const dirty = () => baseline !== undefined && el("editor").value !== baseline;
function leaveFile() {
  return !dirty() || window.confirm("Discard unsaved changes to this file?");
}
function resetFile() {
  baseline = signature = fileTree = fileRequest = directoryCursor = undefined;
  filePath = "";
  el("editor").value = "";
  el("files").hidden = true;
  el("dir-entries").replaceChildren();
}
let terminalTree, terminalRows = [], terminal, terminalRequest, retryInput;
function close(message = "") {
  if (dirty()) {
    const draft=el("editor").value;
    el("recovery").value = el("offline-draft").hidden ? draft : el("recovery").value + "\n\n" + fileTree + "/" + filePath + "\n" + draft;
    el("offline-draft").hidden=false;
    message += " Your unsaved file is available below.";
  }
  resetFile();
  resetTerminal();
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
    row.append(
      item("strong", name),
      item("small", detail),
      item("code", path || "Full path unavailable"),
    );
    if (selection === "worktrees" && path) {
      const browse=item("button","Browse files");
      browse.onclick=()=>openFileTree(path);
      browse.dataset.worktree = path;
      const terminals=item("button","Browse terminals");
      terminals.dataset.worktree = path;
      terminals.onclick=()=>openTerminals(path);
      row.append(browse,terminals);
    }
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
  if (reply.file) showFile(reply.file);
  if (reply.terminal) showTerminal(reply.terminal);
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
    if (!leaveFile()) return;
    resetFile();
    resetTerminal();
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
  wasm = await loadRuca();
  el("submit").disabled = false;
  el("notice").textContent = "";
} catch {
  el("notice").textContent =
    "Open this client on localhost or HTTPS with WebAssembly enabled.";
}


function fileCall(action, path, extra = {}, tree = fileTree) {
  if (pending || !socket) return;
  fileRequest = {action, path, tree, append: Boolean(extra.after)};
  deadline();
  el("editor").readOnly = true;
  el("notice").textContent = action === "save" ? "Saving…" : "Reading from host…";
  try { apply(bridge(4, JSON.stringify({action, path, worktree: tree, ...extra}))); }
  catch { close("Could not complete the file request."); }
}
function openFileTree(path) {
  if (leaveFile()) fileCall("list", "", {}, path);
}
function showFile(result) {
  clearTimeout(timer);
  pending = false;
  const request = fileRequest;
  fileRequest = undefined;
  el("editor").readOnly = !signature;
  el("notice").textContent = result.message || "";
  if (result.message) return;
  fileTree = request.tree;
  filePath = request.path;
  el("files").hidden = false;
  el("file-location").textContent = fileTree + (filePath ? "/" + filePath : "");
  if (request.action === "save") {
    signature = result.signature;
    baseline = el("editor").value;
    el("notice").textContent = "Saved.";
    el("save-file").disabled = true;
    return;
  }
  const listing = request.action === "list";
  baseline = signature = undefined;
  el("editor-label").hidden = el("editor").hidden = el("save-file").hidden = listing;
  el("more-files").hidden = true;
  el("parent-dir").disabled = !filePath;
  if (!request.append) el("dir-entries").replaceChildren();
  if (listing) {
    el("editor").value = "";
    for (const entry of result.entries) {
      const row=item("li","");
      const button=item("button",entry.name + (entry.isDirectory ? "/" : ""));
      button.disabled=entry.isSymlink;
      const path = filePath ? filePath + "/" + entry.name : entry.name;
      button.onclick=()=>fileCall(entry.isDirectory ? "list" : "read",path);
      row.append(button); el("dir-entries").append(row);
    }
    directoryCursor=result.entries.at(-1);
    el("more-files").hidden=!result.hasMore || !directoryCursor;
    return;
  }
  const text=result.content;
  originalNewlines=text.includes("\r\n") ? "\r\n" : "\n";
  const mixed=/\r(?!\n)/.test(text) || (originalNewlines==="\r\n" && /(^|[^\r])\n/.test(text));
  signature = mixed || result.truncated ? undefined : result.signature;
  el("editor").value=text;
  baseline=el("editor").value;
  el("editor").readOnly=!signature;
  el("save-file").disabled=true;
  el("notice").textContent = result.truncated ? "Truncated preview." : signature ? "" : "Read-only preview.";
}
el("editor").oninput=()=>{el("save-file").disabled=!signature || !dirty();};
el("save-file").onclick=()=>{
  if (!signature || !dirty()) return;
  const content=el("editor").value.replaceAll("\n",originalNewlines);
  if (encoder.encode(content).length>128*1024 || content.includes("\0")) {
    el("notice").textContent="Save requires UTF-8 text of at most 128 KiB without NUL."; return;
  }
  fileCall("save",filePath,{content,signature});
};
el("parent-dir").onclick=()=>{if (leaveFile()) fileCall("list",filePath.split("/").slice(0,-1).join("/"));};
el("reload-file").onclick=()=>{if (leaveFile()) fileCall(baseline===undefined ? "list" : "read",filePath);};
el("more-files").onclick=()=>fileCall("list",filePath,{after:directoryCursor});
el("discard-recovery").onclick=()=>{el("recovery").value="";el("offline-draft").hidden=true;};
window.addEventListener("beforeunload",(event)=>{
  if (dirty() || !el("offline-draft").hidden) {event.preventDefault();event.returnValue="";}
});

function resetTerminal() {
  terminalTree = terminal = terminalRequest = retryInput = undefined;
  terminalRows = [];
  el("terminals").hidden = el("terminal-details").hidden = el("terminal-form").hidden = true;
  el("terminal-select").replaceChildren();
  el("terminal-output").textContent = el("terminal-input").value = el("terminal-notice").textContent = "";
  el("terminal-enter").checked = true;
  el("terminal-view").value = "tail";
}
function terminalBusy(busy) {
  for (const button of document.querySelectorAll("#result li button")) button.disabled = busy;
  for (const id of ["terminal-select","terminal-list","terminal-view","terminal-refresh","terminal-input","terminal-enter","terminal-send"])
    el(id).disabled = busy;
}
function terminalCall(action, fields = {}) {
  if (pending || !socket || !terminalTree) return;
  terminalRequest = action;
  const request = {action, worktree:terminalTree, ...fields};
  if (action !== "list") {
    if (!terminal) return;
    request.terminal = terminal.handle;
  }
  terminalBusy(true);
  deadline();
  try { apply(bridge(5, JSON.stringify(request))); }
  catch { close("Could not complete the terminal request."); }
}
function openTerminals(worktree) {
  if (pending || !socket) return;
  resetTerminal();
  terminalTree = worktree;
  el("terminal-worktree").textContent = worktree;
  el("terminals").hidden = false;
  el("terminal-notice").textContent = "Reading shared terminals…";
  terminalCall("list");
}
function selectTerminal() {
  terminal = terminalRows.find(row => row.handle === el("terminal-select").value);
  retryInput = undefined;
  el("terminal-output").textContent = el("terminal-input").value = "";
  el("terminal-form").hidden = true;
  el("terminal-details").hidden = !terminal;
  if (terminal) terminalCall("read", {screen:el("terminal-view").value==="screen"});
}
function showTerminal(result) {
  const action = terminalRequest;
  terminalRequest = undefined;
  clearTimeout(timer);
  pending = false;
  terminalBusy(false);
  if (result.message) {
    el("terminal-notice").textContent = result.message;
    if (action === "send") {
      if (!result.retry) retryInput = undefined;
      if (!result.writable) el("terminal-form").hidden = true;
    } else {
      el("terminal-form").hidden = true;
    }
    return;
  }
  if (action === "list") {
    terminalRows = result.entries;
    const select = el("terminal-select");
    const placeholder = new Option(terminalRows.length ? "Select a terminal" : "No shared terminals", "");
    select.replaceChildren(placeholder);
    for (const row of terminalRows) {
      const state = row.connected ? (row.writable ? "input enabled" : "read-only") : "closed";
      select.add(new Option(`${row.title} · ${state} · ${row.handle.slice(0,8)}`,row.handle));
    }
    el("terminal-notice").textContent = result.truncated ? `Showing ${terminalRows.length} of ${result.total} terminals.` : "";
    return;
  }
  if (action === "send") {
    retryInput = undefined;
    el("terminal-input").value = "";
    el("terminal-notice").textContent = "Input delivered.";
    terminalCall("read", {screen:el("terminal-view").value==="screen"});
    return;
  }
  terminal.writable = result.writable;
  const output = el("terminal-output");
  output.textContent = result.tail.join("\n");
  output.dataset.source = result.source;
  output.scrollTop = output.scrollHeight;
  el("terminal-form").hidden = !result.writable;
  const state = result.running ? (result.writable ? "Input enabled." : "Read-only terminal.") : "Terminal is no longer running.";
  el("terminal-notice").textContent = state + (result.source === "screen-unavailable" ? " Screen unavailable." : result.limited ? " Showing retained output." : "");
}
el("terminal-list").onclick = () => openTerminals(terminalTree);
el("terminal-select").onchange = selectTerminal;
el("terminal-refresh").onclick = el("terminal-view").onchange = () => terminalCall("read", {screen:el("terminal-view").value==="screen"});
el("terminal-form").onsubmit = (event) => {
  event.preventDefault();
  if (pending || !terminal?.writable || el("terminal-form").hidden) return;
  const text = el("terminal-input").value;
  const enter = el("terminal-enter").checked;
  const size = encoder.encode(text).length + Number(enter);
  if (!size || size>4096 || /[\u0000-\u001f\u007f-\u009f]/u.test(text)) {
    el("terminal-notice").textContent = "Use a single line of terminal input up to 4096 bytes."; return;
  }
  if (!retryInput || retryInput.text!==text || retryInput.enter!==enter)
    retryInput = {text,enter,requestId:crypto.randomUUID()};
  terminalCall("send",retryInput);
};
