# ruca for the web

Open a pinned runtime connection in a browser to read status, projects, worktrees, opt-in host activity shared files and shared terminals. Each tab owns a fresh encrypted session. Disconnecting or reloading clears its credential. The static site uses the Rust `ruca-transport` client handshake, libsodium session keys, transcript checks and RPC catalog shared with the native clients.

## Use

Serve the generated directory from localhost or HTTPS. In **Runtime access link**, paste a runtime link issued by your host or select its file, then click **Connect**. The first authenticated status reply must confirm the runtime scope. The host must enable `--share-activity` before it shares activity. [Host instructions](../ruca-host/README.md)

Under **Worktrees**, choose **Browse files** on a workspace shared with `--share-files` or `--edit-files`. Open a UTF-8 file, edit it, then choose **Save** on a workspace with edit permission. Saving checks the host’s disk signature and preserves CRLF. A concurrent change leaves your draft in the editor. **Reload** reads the current host copy. Truncated and mixed-line-ending previews are read-only. A disconnected tab keeps its draft in memory until it is closed or reloaded.

Under **Worktrees**, choose **Browse terminals** and select a session. The host must grant `--share-terminals WORKTREE` or `--control-terminals WORKTREE`. **Recent lines** shows up to 120 retained transcript lines. **Current screen** shows the last captured terminal screen. Choose **Refresh output** for an updated snapshot. The file editor stays open while you use a terminal.

A running, controllable session shows **Terminal input**. Type one line and choose **Send**. **Append Enter** is checked by default. Each operation has a separate receipt and is limited to 4,096 UTF-8 bytes including Enter. After a host reply indicating unconfirmed delivery, retry with the same unchanged input to check the original operation. Refresh the terminal output after reconnecting if a connection closed during delivery. Closing the web client leaves the host PTY running.

A localhost site can connect to a local host such as `ws://127.0.0.1`. For an HTTPS site, provide a reachable secure WebSocket endpoint with a certificate the browser trusts. The browser applies its own mixed-content and local-network rules. A mobile or relay invite belongs in the mobile app.

## Build

Install Rust 1.95, Emscripten 4.0.22 and the target below. Source the SDK environment so `emcc`, `emar`, `emranlib` and `emnm` are on the path. [Emscripten SDK](https://emscripten.org/docs/getting_started/downloads.html)

```sh
rustup target add wasm32-unknown-emscripten
crates/ruca-web/build.sh
python3 -m http.server --bind 127.0.0.1 --directory target/ruca-web 8787
```

Open `http://127.0.0.1:8787`. Pass an output directory to the script to override `target/ruca-web`. The build also writes a versioned archive under `target/dist`. It includes the project, font and libsodium licenses.

Emscripten links `libruca_web.a` and exposes `_orca_web_step` and `_orca_web_release` to the browser client.

## Verify

With Node 22+ and Chromium or Google Chrome installed, run from the workspace root:

```sh
cargo build --locked -p ruca-host -p ruca-cli -p ruca-sessions --bins
node crates/ruca-web/tests/browser.mjs
```

Set `CHROME` to a custom executable path, `RUCA_WEB_DIR` for a different static directory or `RUCA_BIN_DIR` for a different Rust binary directory. The browser test uses a temporary profile and a real fork host over loopback. It rejects a wrong host key and a relabeled mobile credential, queries every catalog, renders a Korean project name as text reads and sends to a disposable real PTY, checks read-only and unshared worktrees, preserves a conflicted file draft, and checks both disconnect and reload.
