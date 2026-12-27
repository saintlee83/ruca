#!/bin/sh
# Launch the packaged GUI and load a loopback page on an isolated X11 display.
set -eu
bin=$(realpath "${1:?pass path to the release bin directory}")
tmp=$(mktemp -d)
cleanup_profile() {
    # The document portal can leave its private FUSE mount behind as the
    # session bus exits. Detach only this test's mount before walking the tree.
    if command -v fusermount3 >/dev/null 2>&1; then
        fusermount3 -uz "$tmp/runtime/doc" 2>/dev/null || true
    fi
    rm -rf "$tmp"
}
trap cleanup_profile EXIT
mkdir -m 700 "$tmp/work" "$tmp/runtime"
RUCA_HOME="$tmp/profile" "$bin/ruca" repo add --kind folder --path "$tmp/work" >/dev/null
cat > "$tmp/serve.py" <<'PY'
import http.server
import pathlib
import sys
import time

root = pathlib.Path(sys.argv[1])
class Handler(http.server.BaseHTTPRequestHandler):
    def do_GET(self):
        while self.path == "/slow" and not (root / "answer").exists():
            time.sleep(.1)
        self.send_response(200)
        self.send_header("Content-Type", "text/html; charset=utf-8")
        self.end_headers()
        self.wfile.write(b"<title>ruca local preview</title><p>ruca local preview</p>")
        if self.path == "/preview":
            (root / "loaded").touch()

server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), Handler)
(root / "port").write_text(str(server.server_port))
server.serve_forever()
PY
# The display belongs to Xvfb. Keep GTK and WebKit on the same software
# renderer even if the runner advertises a Wayland session or a render node.
unset WAYLAND_DISPLAY
export XDG_RUNTIME_DIR="$tmp/runtime" RUCA_HOME="$tmp/profile"
export GDK_BACKEND=x11 LIBGL_ALWAYS_SOFTWARE=1 WEBKIT_DISABLE_DMABUF_RENDERER=1
# Give GTK its own bus instead of waiting on the runner's desktop session.
# shellcheck disable=SC2016
xvfb-run -a -s '-screen 0 1280x800x24' dbus-run-session -- sh -eu -c '
    bin=$1
    work=$2
    "$bin/ruca-desktop" >"$work/desktop.log" 2>&1 &
    desktop=$!
    server=""; browser=""
    stage="waiting for the desktop window"
    cleanup() {
        status=$?
        if [ "$status" -ne 0 ]; then
            echo "Linux smoke test failed while $stage" >&2
            xdotool search --onlyvisible --name . getwindowname %@ >&2 || true
            for log in "$work"/*.log; do
                [ -f "$log" ] || continue
                echo "--- ${log##*/}" >&2
                tail -n 40 "$log" >&2 || true
            done
        fi
        for id in "$desktop" "$server" "$browser"; do
            if [ -n "$id" ]; then kill "$id" 2>/dev/null || true; fi
        done
        wait || true
    }
    trap cleanup EXIT
    for tick in $(seq 1 120); do
        if xdotool search --onlyvisible --name "^ruca$" >/dev/null 2>&1; then break; fi
        kill -0 "$desktop" 2>/dev/null || exit 1
        sleep .25
    done
    xdotool search --onlyvisible --name "^ruca$" >/dev/null
    stage="starting the loopback HTTP server"
    python3 "$work/serve.py" "$work" >"$work/server.log" 2>&1 &
    server=$!
    for tick in $(seq 1 50); do [ -s "$work/port" ] && break; sleep .1; done
    port=$(cat "$work/port")
    [ -n "$port" ]
    stage="loading /preview in the browser"
    printf "http://127.0.0.1:%s/preview\n" "$port" >"$work/url"
    "$bin/ruca-desktop" --workspace-browser <"$work/url" >"$work/browser.log" 2>&1 &
    browser=$!
    for tick in $(seq 1 360); do
        if [ -f "$work/loaded" ]; then break; fi
        kill -0 "$server" 2>/dev/null && kill -0 "$browser" 2>/dev/null || exit 1
        sleep .25
    done
    [ -f "$work/loaded" ]
    kill "$browser"
    wait "$browser" 2>/dev/null || true
    stage="waiting for the title of a page that does not answer"
    printf "http://127.0.0.1:%s/slow\n" "$port" >"$work/url"
    "$bin/ruca-desktop" --workspace-browser <"$work/url" >"$work/slow.log" 2>&1 &
    browser=$!
    titled() { xdotool search --onlyvisible --name ":$port$1\$" >/dev/null 2>&1; }
    late=" has not loaded yet"
    for tick in $(seq 1 360); do
        if titled "$late"; then break; fi
        kill -0 "$browser" 2>/dev/null || exit 1
        sleep .25
    done
    titled "$late"
    stage="waiting for the title once it answers"
    touch "$work/answer"
    for tick in $(seq 1 360); do
        kill -0 "$browser" 2>/dev/null || exit 1
        # The window has to be there still, with its name alone.
        if ! titled "$late" && titled ""; then exit 0; fi
        sleep .25
    done
    exit 1
' smoke "$bin" "$tmp"
echo 'Native desktop window and loopback browser preview passed.'
