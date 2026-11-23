#!/bin/sh
# Launch the packaged GUI and load a loopback page on an isolated X11 display.
set -eu
bin=$(realpath "${1:?pass path to the release bin directory}")
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
mkdir "$tmp/work"
ORCA_RUST_HOME="$tmp/profile" "$bin/orca" repo add --kind folder --path "$tmp/work" >/dev/null
cat > "$tmp/serve.py" <<'PY'
import http.server
import pathlib
import sys

root = pathlib.Path(sys.argv[1])
class Handler(http.server.BaseHTTPRequestHandler):
    def do_GET(self):
        self.send_response(200)
        self.send_header("Content-Type", "text/html; charset=utf-8")
        self.end_headers()
        self.wfile.write(b"<title>Orca local preview</title><p>Orca local preview</p>")
        if self.path == "/preview":
            (root / "loaded").touch()

server = http.server.HTTPServer(("127.0.0.1", 0), Handler)
(root / "port").write_text(str(server.server_port))
server.serve_forever()
PY
export ORCA_RUST_HOME="$tmp/profile" LIBGL_ALWAYS_SOFTWARE=1
xvfb-run -a -s '-screen 0 1280x800x24' sh -eu -c '
    bin=$1
    work=$2
    "$bin/orca-desktop" >"$work/desktop.log" 2>&1 &
    desktop=$!
    server=""; browser=""
    cleanup() {
        for id in "$desktop" "$server" "$browser"; do
            if [ -n "$id" ]; then kill "$id" 2>/dev/null || true; fi
        done
        wait || true
    }
    trap cleanup EXIT
    for tick in $(seq 1 120); do
        if xdotool search --onlyvisible --name "^Orca Rust$" >/dev/null 2>&1; then break; fi
        kill -0 "$desktop" 2>/dev/null || { cat "$work/desktop.log" >&2; exit 1; }
        sleep .25
    done
    xdotool search --onlyvisible --name "^Orca Rust$" >/dev/null
    python3 "$work/serve.py" "$work" >"$work/server.log" 2>&1 &
    server=$!
    for tick in $(seq 1 50); do [ -s "$work/port" ] && break; sleep .1; done
    printf "http://127.0.0.1:%s/preview\n" "$(cat "$work/port")" | "$bin/orca-desktop" --workspace-browser >"$work/browser.log" 2>&1 &
    browser=$!
    for tick in $(seq 1 120); do
        if [ -f "$work/loaded" ]; then exit 0; fi
        kill -0 "$browser" 2>/dev/null || break
        sleep .25
    done
    cat "$work/browser.log" >&2
    exit 1
' smoke "$bin" "$tmp"
echo 'Native desktop window and loopback browser preview passed.'
