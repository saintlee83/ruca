// Build the Rust binaries and static site first. Only temporary credentials,
// profiles and loopback listeners are used. Requires Node 22+ and Chromium.
import assert from "node:assert/strict";
import { spawn, execFileSync } from "node:child_process";
import { once } from "node:events";
import { createServer } from "node:http";
import { existsSync } from "node:fs";
import { mkdtemp, mkdir, readFile, rm } from "node:fs/promises";
import { tmpdir } from "node:os";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { setTimeout as sleep } from "node:timers/promises";

const root = fileURLToPath(new URL("../../../", import.meta.url));
const targetDir = path.resolve(root, process.env.CARGO_TARGET_DIR || "target");
const debug = process.env.RUCA_BIN_DIR || process.env.ORCA_BIN_DIR || path.join(targetDir, "debug");
const site = process.env.RUCA_WEB_DIR || process.env.ORCA_WEB_DIR || path.join(targetDir, "ruca-web");
const chrome =
  process.env.CHROME ||
  [
    "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome",
    "/usr/bin/google-chrome",
    "/usr/bin/chromium",
  ].find(existsSync);
assert(chrome, "Set CHROME to a Chromium executable.");
const temp = await mkdtemp(path.join(tmpdir(), "ruca-web-test-"));
const env = { ...process.env, RUCA_HOME: path.join(temp, "data"), ORCA_RUST_HOME: path.join(temp, "data") };
const children = [];
let server, cdp;
function launch(exe, args, env) {
  const child = spawn(exe, args, { env, stdio: "ignore" });
  children.push(child);
  return child;
}
async function waitFor(fn, message) {
  const deadline = Date.now() + 45000;
  while (Date.now() < deadline) {
    if (await fn()) return;
    await sleep(100);
  }
  throw Error(message);
}
try {
  const name = "한글 프로젝트 <unsafe>";
  const project = path.join(temp, name);
  await mkdir(project);
  execFileSync(
    path.join(debug, "ruca"),
    ["repo", "add", "--kind", "folder", "--path", project],
    { env, stdio: "ignore" },
  );
  execFileSync(
    path.join(debug, "ruca-session"),
    ["chat", "new", "--cwd", project, "--provider", "codex"],
    { env, stdio: "ignore" },
  );
  const linkPath = path.join(temp, "runtime.link");
  const mobilePath = path.join(temp, "mobile.link");
  const host = launch(
    path.join(debug, "ruca-host"),
    [
      "--listen",
      "127.0.0.1:0",
      "--identity-file",
      path.join(temp, "host.db"),
      "--pairing-file",
      linkPath,
      "--mobile-pairing-file",
      mobilePath,
      "--share-activity",
    ],
    env,
  );
  await waitFor(() => {
    assert.equal(host.exitCode, null, "Host exited during startup");
    return existsSync(linkPath) && existsSync(mobilePath);
  }, "Host did not issue an access link");
  const link = (await readFile(linkPath, "utf8")).trim();
  function decode(link) {
    const url = new URL(link);
    return JSON.parse(
      Buffer.from(
        url.searchParams.get("code") || url.hash.slice(1),
        "base64url",
      ),
    );
  }
  const encode = (value) =>
    "ruca://pair?code=" +
    Buffer.from(JSON.stringify(value)).toString("base64url");
  assert.equal(new URL(link).protocol, "ruca:");
  const offer = decode(link);
  const wrong = encode({
    ...offer,
    publicKeyB64: Buffer.alloc(32, 42).toString("base64"),
  });
  const mobile = decode((await readFile(mobilePath, "utf8")).trim());
  const relabeled = encode({ ...mobile, scope: "runtime" });
  const types = {
    "index.html": "text/html",
    "app.css": "text/css",
    "app.js": "text/javascript",
    "ruca.mjs": "text/javascript",
    "ruca.wasm": "application/wasm",
    "Geist.ttf": "font/ttf",
  };
  server = createServer(async (req, res) => {
    const file = req.url === "/" ? "index.html" : req.url.slice(1);
    if (!Object.hasOwn(types, file)) {
      res.writeHead(404);
      res.end();
      return;
    }
    try {
      const data = await readFile(path.join(site, file));
      res.writeHead(200, { "Content-Type": types[file] });
      res.end(data);
    } catch {
      res.writeHead(500);
      res.end();
    }
  });
  server.listen(0, "127.0.0.1");
  await once(server, "listening");
  const url = "http://127.0.0.1:" + server.address().port + "/";
  const chromeDir = path.join(temp, "chromium");
  const active = path.join(chromeDir, "DevToolsActivePort");
  const browser = launch(
    chrome,
    [
      "--headless",
      "--disable-gpu",
      "--disable-sync",
      "--disable-background-networking",
      "--no-first-run",
      "--remote-debugging-port=0",
      "--user-data-dir=" + chromeDir,
      url,
    ],
    process.env,
  );
  await waitFor(() => {
    assert.equal(browser.exitCode, null, "Chromium exited during startup");
    return existsSync(active);
  }, "Missing CDP port");
  const port = (await readFile(active, "utf8")).split("\n")[0];
  const pages = await (
    await fetch("http://127.0.0.1:" + port + "/json/list")
  ).json();
  cdp = new WebSocket(
    pages.find((page) => page.type === "page").webSocketDebuggerUrl,
  );
  await new Promise((resolve) =>
    cdp.addEventListener("open", resolve, { once: true }),
  );
  let seq = 0;
  const requests = new Map();
  cdp.addEventListener("message", ({ data }) => {
    const value = JSON.parse(data);
    requests.get(value.id)?.(value);
    requests.delete(value.id);
  });
  async function call(method, params = {}) {
    const id = ++seq;
    const reply = new Promise((resolve) => requests.set(id, resolve));
    cdp.send(JSON.stringify({ id, method, params }));
    return await reply;
  }
  async function evaluate(expression) {
    const { result } = await call("Runtime.evaluate", {
      expression,
      returnByValue: true,
    });
    if (result?.exceptionDetails) throw Error("Page expression failed");
    return result?.result?.value;
  }
  const waitPage = (expression, message) =>
    waitFor(() => evaluate(expression), message);
  const paste = (code) =>
    evaluate(
      'document.querySelector("#link").value=' +
        JSON.stringify(code) +
        ';document.querySelector("#submit").click()',
    );
  const textIn = (s) =>
    "document.body.innerText.includes(" + JSON.stringify(s) + ")";
  await waitPage(
    'document.getElementById("submit")?.disabled===false',
    "Wasm client did not initialize",
  );
  assert.equal(await evaluate("document.title"), "ruca — Remote runtime");
  assert.equal(await evaluate('document.querySelector(".wordmark").textContent'), "ruca");
  await paste(wrong);
  await waitPage(
    'document.querySelector("#submit").disabled===false && document.querySelector("#notice").textContent!==""',
    "Mismatched host key was not rejected",
  );
  assert(
    await evaluate('document.querySelector("#host").hidden'),
    "Incorrect pin opened the catalog",
  );
  await paste(relabeled);
  await waitPage(
    textIn("runtime-scoped access link"),
    "Relabeled mobile credential was not rejected",
  );
  assert(
    await evaluate('document.querySelector("#host").hidden'),
    "Mobile scope opened the runtime catalog",
  );
  await paste(link);
  await waitPage(textIn("Runtime status"), "Pinned status query failed");
  for (const [query, expected] of [
    ["projects", name],
    ["worktrees", name],
    ["activity", "conversation"],
  ]) {
    await evaluate(
      'document.querySelector("[data-query=' + query + ']").click()',
    );
    await waitPage(
      '!document.querySelector("[data-query=' +
        query +
        ']").disabled && ' +
        textIn(expected),
      "Catalog query failed: " + query,
    );
  }
  assert(
    await evaluate(
      '!document.querySelector("unsafe") && !document.querySelector("#link").value && !localStorage.length && !sessionStorage.length && !document.cookie',
    ),
  );
  assert(
    !(await evaluate(textIn(offer.deviceToken))),
    "Page exposed a device token",
  );
  await evaluate('document.querySelector("#disconnect").click()');
  await waitPage(textIn("Disconnected."), "Disconnect failed");
  await paste(link.replace(/^ruca:/, "orca:"));
  await waitPage(
    textIn("Runtime status"),
    "Could not reconnect using a legacy pairing link",
  );
  await call("Page.reload", { ignoreCache: true });
  await waitPage(
    'document.querySelector("#submit")?.disabled===false && document.querySelector("#host").hidden',
    "Reload retained credentials",
  );
  console.log(
    "Real host and headless Chromium passed pin/scope rejection, encrypted status, projects, worktrees, scoped activity, disconnect and reload.",
  );
} finally {
  cdp?.close();
  server?.closeAllConnections();
  server?.close();
  await Promise.all(
    children.map(async (child) => {
      if (child.exitCode !== null || child.signalCode) return;
      const exited = once(child, "exit");
      child.kill("SIGTERM");
      const timeout = setTimeout(() => child.kill("SIGKILL"), 5000);
      try {
        await exited;
      } finally {
        clearTimeout(timeout);
      }
    }),
  );
  await rm(temp, {
    recursive: true,
    force: true,
    maxRetries: 3,
    retryDelay: 200,
  });
}
