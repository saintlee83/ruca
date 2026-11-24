# ruca for the web

Open a pinned runtime connection in a browser to read status, projects, worktrees and opt-in host activity. Each tab owns a fresh encrypted session. Disconnecting or reloading clears its credential. The static site uses the Rust `orca-transport` client handshake, libsodium session keys, transcript checks and RPC catalog shared with the native clients.

## Use

Serve the generated directory from localhost or HTTPS. In **Runtime access link**, paste a runtime link issued by your host or select its file, then click **Connect**. The first authenticated status reply must confirm the runtime scope. The host must enable `--share-activity` before it shares activity. [Host instructions](../orca-host/README.md)

A localhost site can connect to a local host such as `ws://127.0.0.1`. For an HTTPS site, provide a reachable secure WebSocket endpoint with a certificate the browser trusts. The browser applies its own mixed-content and local-network rules. A mobile or relay invite belongs in the mobile app.

## Build

Install Rust 1.95, Emscripten 4.0.22 and the target below. Source the SDK environment so `emcc`, `emar`, `emranlib` and `emnm` are on the path. [Emscripten SDK](https://emscripten.org/docs/getting_started/downloads.html)

```sh
rustup target add wasm32-unknown-emscripten
crates/orca-web/build.sh
python3 -m http.server --bind 127.0.0.1 --directory target/ruca-web 8787
```

Open `http://127.0.0.1:8787`. Pass an output directory to the script to override `target/ruca-web`. The build also writes a versioned archive under `target/dist`. It includes the project, font and libsodium licenses.

## Verify

With Node 22+ and Chromium or Google Chrome installed, run from the workspace root:

```sh
cargo build --locked -p orca-host -p orca-cli -p orca-sessions --bins
node crates/orca-web/tests/browser.mjs
```

Set `CHROME` to a custom executable path, `RUCA_WEB_DIR` for a different static directory or `RUCA_BIN_DIR` for a different Rust binary directory. The browser test uses a temporary profile and a real fork host over loopback. It rejects a wrong host key and a relabeled mobile credential, queries every catalog, renders a Korean project name as text and checks both disconnect and reload.
