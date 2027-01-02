"""Exercise the native mobile entry points using disposable loopback pairings."""

import argparse
import base64
import ctypes
import html
import json
import os
from pathlib import Path
import re
import subprocess
import sys
import tempfile
import time
from contextlib import contextmanager


ROOT = Path(__file__).resolve().parents[3]
BUILD = (ROOT / os.environ.get("CARGO_TARGET_DIR", "target") / "debug").resolve()


class Phone:
    """Stand in for the native container. Keep the test catalog only in memory."""

    def __init__(self):
        suffix = "dylib" if sys.platform == "darwin" else "so"
        lib = ctypes.CDLL(str(BUILD / f"libruca_mobile.{suffix}"))
        lib.orca_mobile_request.argtypes = [ctypes.c_char_p] * 3
        lib.orca_mobile_request.restype = ctypes.c_void_p
        lib.orca_mobile_page.argtypes = []
        lib.orca_mobile_page.restype = ctypes.c_void_p
        lib.orca_mobile_release.argtypes = [ctypes.c_void_p]
        lib.orca_mobile_release.restype = None
        self.lib = lib
        self.saved = ""
        self.page = self.take(lib.orca_mobile_page())
        assert self.page == (ROOT / "crates/ruca-mobile/assets/page.html").read_text(encoding="utf-8")

    def take(self, address):
        assert address
        try:
            return ctypes.string_at(address).decode()
        finally:
            self.lib.orca_mobile_release(address)

    def call(self, action, value=""):
        for _ in range(4):
            raw = self.lib.orca_mobile_request(action.encode(), value.encode(), self.saved.encode())
            response = json.loads(self.take(raw))
            if response["erase"]:
                self.saved = ""
            self.saved = response.get("save", self.saved)
            if "next" not in response:
                return response["view"]
            action = response["next"]
            value = ""
        raise AssertionError("Too many follow-up requests")


def selection(view, action):
    match = re.search(r'data-action="' + re.escape(action) + r'" data-value="([^"]+)"', view)
    assert match, f"Missing {action} control"
    return html.unescape(match[1])


@contextmanager
def host(env, name, address, *grants):
    home = Path(env["RUCA_HOME"])
    link = home / f"{name}.link"
    command = [
        BUILD / "ruca-host", "--identity-file", home / "identity",
        "--listen", address, "--pairing-file", link, *grants,
    ]
    with subprocess.Popen(command, env=env, cwd=home, stdout=subprocess.DEVNULL) as server:
        try:
            deadline = time.monotonic() + 45
            while not link.is_file() or (name == "first" and not (home / "mobile").is_file()):
                assert server.poll() is None and time.monotonic() < deadline, "Host did not start"
                time.sleep(0.02)
            code = link.read_text().strip().split("code=")[1]
            endpoint = json.loads(base64.urlsafe_b64decode(code + "==="))["endpoint"]
            assert endpoint.startswith("ws://127.0.0.1:")
            yield endpoint.removeprefix("ws://").rstrip("/")
        finally:
            if server.poll() is None:
                server.terminate()
            try:
                server.wait(timeout=10)
            except subprocess.TimeoutExpired:
                server.kill()
                server.wait()


def exercise(root, phone):
    work = root / "project"
    work.mkdir()
    home = root / "host"
    home.mkdir(mode=0o700)
    env = dict(os.environ, HOME=str(root), RUCA_HOME=str(home),
               GIT_CONFIG_NOSYSTEM="1", GIT_CONFIG_GLOBAL=os.devnull)

    def run(*args):
        data = subprocess.check_output(args, cwd=work, env=env, timeout=45)
        return json.loads(data) if data.strip() else None

    def artifact(*args):
        return run(BUILD / "ruca", "--json", "artifact", "--worktree", work, *args)["result"]

    run(BUILD / "ruca", "--json", "repo", "add", "--kind", "folder", "--path", work)
    source = work / "brief.html"
    source.write_text("<article><h1>작업 메모</h1><script>ignored()</script>"
                      "<p>Next step &amp; review.</p></article>", encoding="utf-8")
    doc = artifact("publish", "--source-key", "notes", "--file", source.name,
                   "--title", "Shared notes")["artifact"]
    slug = doc["slug"]
    version = str(doc["revision"])
    link = artifact("share", slug, "--revision", version, "--origin",
                    "https://share.example.invalid", "--expires-in", "3600")["link"]
    source.write_text("private edit", encoding="utf-8")

    with host(env, "first", "127.0.0.1:0", "--mobile-pairing-file", home / "mobile") as address:
        invite = (home / "mobile").read_text().strip()
        assert "Pair with a host" in phone.call("home")
        assert "Runtime status" in phone.call("pair", invite)
        assert "unavailable for this phone" in phone.call("artifacts")
        assert "Docs lab" in phone.call("rename-host", "Docs lab")

    devices = run(BUILD / "ruca-host", "devices", "--identity-file", home / "identity")
    assert len(devices) == 1 and not devices[0]["ticket"]
    device = devices[0]["deviceId"]
    with host(env, "second", address, "--share-mobile-artifact", device, work, slug):
        listing = phone.call("artifacts")
        key = selection(listing, "artifact-preview")
        preview = phone.call("artifact-preview", key)
        for view in [listing, preview]:
            assert "Docs lab" in view
            assert all(value not in view for value in (
                "ignored()", "private edit", "share.example.invalid", str(work), invite, device
            ))
        assert "Next step &amp; review." in preview and "작업 메모" in preview
        assert "Read preview" in phone.call("artifact-page", selection(preview, "artifact-page"))
        assert "작업 메모" not in phone.saved and link["shareUrl"] not in phone.saved
        phone.call("rename-host", "Other display")
        assert "Select this host" in phone.call("artifact-preview", key)
        phone.call("rename-host", "Docs lab")
        artifact("unshare", slug, "--revision", version, "--share-id", link["shareId"])
        assert "Preview unavailable" in phone.call("artifact-preview", key)
        assert "No active links" in phone.call("artifacts")
        run(BUILD / "ruca-host", "revoke", device, "--identity-file", home / "identity")
        assert "Could not refresh" in phone.call("artifacts")
        confirm = phone.call("confirm-forget")
        assert "Docs lab" in confirm
        assert "Select and confirm" in phone.call("forget", "stale")
        assert "Pair with a host" in phone.call("forget", selection(confirm, "forget"))
        assert not phone.saved
    return listing, preview


def display(root, browser, page, listing, preview):
    """Run the actual page script without a WebView or external requests."""
    frames = json.dumps([listing, preview]).replace("<", "\\u003c")
    bridge = r"""
const [listing,preview] = FRAMES;
const view = document.getElementById("view");
const button = id => view.querySelector('button[data-action="'+id+'"]');
window.rucaNative = {send(action) {
  if (view.querySelector(".artifacts")) throw Error("Old data still present");
  window.rucaView(action === "artifact-preview" ? preview : listing);
}};
document.addEventListener("DOMContentLoaded", () => {
  button("artifact-preview").click();
  if (!view.querySelector(".preview") || view.querySelector("script,iframe,img,a")) return;
  if (document.documentElement.scrollWidth > innerWidth) return;
  button("artifact-page").click();
  if (!button("artifact-preview")) return;
  const dated = stamp => preview.replace(/data-expires="[^"]+"/,'data-expires="'+stamp+'"');
  window.rucaView(dated("invalid"));
  if (view.querySelector(".preview")) return;
  window.rucaView(dated(new Date(Date.now()+200).toISOString()));
  if (!view.querySelector(".preview")) return;
  setTimeout(() => {
    if (!view.querySelector(".preview") && view.textContent.includes("Link expired")) {
      document.body.dataset.expired = "yes";
    }
  }, 500);
});
""".replace("FRAMES", frames)
    marker = '<script nonce="ruca">'
    source = page.replace(marker, marker + bridge + "</script>" + marker, 1)
    path = root / "view.html"
    path.write_text(source, encoding="utf-8")
    command = [
        browser, "--headless", "--disable-background-networking", "--disable-component-update",
        "--disable-extensions", "--disable-sync", "--no-first-run", "--use-mock-keychain",
        "--host-resolver-rules=MAP * ~NOTFOUND", "--window-size=360,750",
        f"--user-data-dir={root / 'browser'}", "--virtual-time-budget=1500", "--dump-dom",
        path.as_uri(),
    ]
    output = subprocess.check_output(command, timeout=60)
    assert b'<body data-expired="yes">' in output, "Preview navigation or expiry failed"


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--browser", type=Path, help="Also run the page in headless Chromium")
    options = parser.parse_args()
    with tempfile.TemporaryDirectory() as directory:
        root = Path(directory).resolve()
        phone = Phone()
        listing, preview = exercise(root, phone)
        print("Mobile pairing, selected publication, preview and withdrawal passed")
        if options.browser:
            display(root, options.browser, phone.page, listing, preview)
            print("Mobile page navigation and expiry passed")


if __name__ == "__main__":
    main()
