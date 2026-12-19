#!/usr/bin/env python3
"""Run the packaged command-line tools and a paired file round-trip on this OS."""

import argparse
import hashlib
import json
import os
from pathlib import Path
import platform
import shutil
import subprocess
import tarfile
import tempfile
import time
import zipfile
import uuid

TOOLS = (
    "ruca", "ruca-host", "ruca-remote", "ruca-session", "ruca-update",
    "ruca-relay-edge", "ruca-relay-ingress", "ruca-relay-fence-broker",
    "ruca-connector-wake", "ruca-push-gateway",
)


def unpack(archive, dest):
    windows = os.name == "nt"
    extension = ".zip" if windows else ".tar.gz"
    if not archive.name.startswith("ruca-backend-") or not archive.name.endswith(extension):
        raise ValueError(f"Expected a ruca backend {extension} for this platform")
    prefix = archive.name.removesuffix(extension) + "/"
    names = ["LICENSE", *(name + (".exe" if windows else "") for name in TOOLS)]
    with (zipfile.ZipFile(archive) if windows else tarfile.open(archive, "r:gz")) as package:
        members = package.namelist() if windows else package.getnames()
        if sorted(members) != sorted(prefix + name for name in names):
            raise ValueError("Unexpected contents in backend archive")
        for name in names:
            record = prefix + name
            if not windows and not package.getmember(record).isreg():
                raise ValueError(f"Expected a regular file for {name}")
            src = package.open(record) if windows else package.extractfile(record)
            with src, (dest / name).open("wb") as out:
                shutil.copyfileobj(src, out)
            if not windows and name != "LICENSE":
                mode = package.getmember(record).mode
                if not mode & 0o100:
                    raise ValueError(f"Missing executable mode for {name}")
                (dest / name).chmod(0o700)


def select_archive(path):
    if not path.is_dir():
        return path
    os_name = {"Darwin": "macos", "Linux": "linux", "Windows": "windows"}.get(platform.system())
    arch = {"x86_64": "x64", "amd64": "x64", "arm64": "arm64", "aarch64": "arm64"}.get(
        platform.machine().lower()
    )
    if not os_name or not arch:
        raise ValueError(f"Unsupported native platform {platform.system()} {platform.machine()}")
    extension = ".zip" if os_name == "windows" else ".tar.gz"
    matches = sorted(path.glob(f"ruca-backend-*-{os_name}-{arch}{extension}"))
    if len(matches) != 1:
        raise ValueError(f"Expected one native {os_name}-{arch} archive in {path}, found {len(matches)}. Supply the archive path.")
    return matches[0]


def verify_transfers(root, note, result):
    """Exercise replacement, interrupted upload and receipt replay using the shipped CLIs."""
    tree = note.parent
    initial = set(tree.iterdir())
    source = root / "input.dat"
    path = ["--worktree", str(tree), "--path", note.name]
    baseline = result("file-signature", *path)["diskSignature"]
    # Split a multi-byte scalar across the first 384 KiB chunk boundary.
    text = b"a" * (384 * 1024 - 1) + "한글\n".encode("utf-8")
    source.write_bytes(text)
    result("write-file", *path, "--expected-signature", baseline, "--input", str(source), "--staged")
    if note.read_bytes() != text:
        raise RuntimeError("Chunked UTF-8 save did not preserve the input")
    blob = tree / "payload.bin"
    original = bytes(range(256)) * 2048
    source.write_bytes(original)
    upload = ["upload-file", "--resumable", "--worktree", str(tree), "--path", blob.name, "--input", str(source)]
    partial = result(*upload, "--stage-bytes", "12345")
    if partial["bytesReceived"] != 12345 or blob.exists():
        raise RuntimeError("Incomplete upload was published or returned a different offset")
    completed = result(*upload)
    if completed["resumedFrom"] != 12345 or blob.read_bytes() != original:
        raise RuntimeError("Resumed binary upload did not match the original")
    replacement = b"\x00\xff" + original[::-1]
    source.write_bytes(replacement)
    replace = [*upload, "--replace-sha256", hashlib.sha256(original).hexdigest()]
    receipt = result(*replace)
    replay = result(*replace)
    digest = hashlib.sha256(replacement).hexdigest()
    if (receipt["sha256"] != digest or replay["sha256"] != digest
            or replay["resumedFrom"] != len(replacement) or blob.read_bytes() != replacement):
        raise RuntimeError("Guarded binary replacement or receipt replay failed")
    if set(tree.iterdir()) != initial | {blob}:
        raise RuntimeError("File transfers left unexpected staging files in the checkout")


def smoke(archive):
    with tempfile.TemporaryDirectory() as temp:
        root = Path(temp).resolve()
        unpack(archive, root)
        env = dict(os.environ, RUCA_HOME=str(root / "profile"))

        def exe(tool):
            return str(root / (tool + (".exe" if os.name == "nt" else "")))

        def run(tool, *args, data=None, check=True):
            return subprocess.run([exe(tool), *map(str, args)], cwd=root, env=env, input=data,
                                  stdout=subprocess.PIPE, check=check, timeout=60)

        tree = root / "checkout"
        tree.mkdir()
        note = tree / "note.txt"
        note.write_bytes(b"before\n")
        run("ruca", "repo", "add", "--kind", "folder", "--path", tree)
        for tool in ("ruca", "ruca-host", "ruca-remote", "ruca-session", "ruca-update"):
            version = run(tool, "--version").stdout.strip()
            if not version.startswith((tool + " ").encode("ascii")):
                raise RuntimeError(f"{tool} reported an unexpected version label: {version!r}")
        plugin = root / "preferences"
        plugin.mkdir()
        manifest = {
            "manifestVersion": 2, "execution": "trusted-worker", "pluginApi": 1,
            "id": "preferences", "name": "Preferences", "version": "1.0", "main": "main.mjs",
            "capabilities": [{"kind": "settings:own"}],
            "contributes": {
                "commands": [{"id": "read", "title": "Read"}],
                "settings": [{"key": "enabled", "title": "Enabled", "type": "boolean", "default": True}],
            },
        }
        (plugin / "orca-plugin.json").write_text(json.dumps(manifest), encoding="utf-8")
        (plugin / "main.mjs").write_text("export default s=>s.commands.register('read',()=>s.settings.get('enabled'))", encoding="utf-8")
        def worker(*args):
            return json.loads(run("ruca", "--json", "plugin", "worker", *args).stdout)["result"]["worker"]
        worker("install", "--path", plugin)
        worker("setting", "preferences", "enabled", "--value", "false")
        if worker("run", "preferences", "read")["value"] is not False:
            raise RuntimeError("Packaged worker did not read the saved setting")
        if worker("setting", "preferences", "enabled", "--reset") is not True:
            raise RuntimeError("Packaged worker setting did not return to its default")
        # Exercise the shipped updater, manifest parser, runtime selector and
        # native extraction together. The ephemeral signing key never reaches the host.
        public = root / "fixture.pub"
        private = root / "fixture.der"
        feed = root / "fixture.json"
        managed = root / "managed"
        shutil.copyfile(archive, root / archive.name)
        run("ruca-update", "keygen", "--private-key", private, "--public-key", public)
        system = {"Darwin": "macos", "Linux": "linux", "Windows": "windows"}[platform.system()]
        arch = "aarch64" if archive.name.endswith("-arm64.tar.gz") else "x86_64"
        release = run("ruca-update", "--version").stdout.decode().split()[1]
        run("ruca-update", "sign", "--release", release, "--private-key", private,
            "--output", feed, "--artifact", f"{system}-{arch}={root / archive.name}")
        private.unlink()
        chat = run("ruca-session", "chat", "new", "--provider", "codex", "--cwd", tree).stdout.decode().strip()
        uuid.UUID(chat)
        link = root / "runtime.link"
        host = subprocess.Popen([
            exe("ruca-host"), "--listen", "127.0.0.1:0", "--pairing-file", str(link),
            "--edit-files", str(tree), "--create-files", str(tree),
            "--resumable-upload-files", str(tree), "--replace-upload-files", str(tree),
            "--control-agent-chat", chat, "--chat-session-worker", exe("ruca-session"),
            "--share-plugin", "preferences", "--google-token-stdin", "--share-gmail-search", "alerts", "label:alerts",
            "--share-managed-runtime", str(managed), "--offer-managed-release", str(feed), str(public),
            "--allow-managed-action", "install",
        ], cwd=root, env=env, stdin=subprocess.PIPE, stderr=subprocess.DEVNULL)
        try:
            with host.stdin as stream:
                stream.write(b"synthetic-smoke-test-only\n")
            until = time.monotonic() + 45
            while not (link.is_file() and link.stat().st_size):
                if host.poll() is not None or time.monotonic() > until:
                    raise RuntimeError("Packaged host failed to publish a pairing link")
                time.sleep(.05)
            def remote(*args, **kwargs):
                return run("ruca-remote", *args, "--pairing-file", link, **kwargs)
            def result(*args):
                return json.loads(remote(*args).stdout)["result"]

            if result("google", "status")["searches"] != ["alerts"]:
                raise RuntimeError("Host lost the approved search alias")
            if result("plugin", "list")["plugins"][0]["pluginKey"] != "preferences":
                raise RuntimeError("Paired plugin list differs from the installed worker")
            result("chat", chat, "rename", "--title", "Package smoke", "--revision", "0")
            if result("chat", chat, "info")["title"] != "Package smoke":
                raise RuntimeError("Conversation title did not persist")
            request, edit = str(uuid.uuid4()), str(uuid.uuid4())
            enqueue = ["chat", chat, "enqueue", "--request-id", request, "--prompt", "original"]
            item = result(*enqueue)["id"]
            if result(*enqueue)["id"] != item:
                raise RuntimeError("Duplicate request produced a different queue entry")
            delivery = result("chat", chat, "queue")["delivery"]
            paused = result("chat", chat, "pause-queue", "--version", delivery["version"])
            if not paused["delivery"]["paused"]:
                raise RuntimeError("Queue did not pause")
            result("chat", chat, "hold", item, "acquire", "--revision", "1", "--edit-id", edit)
            resume = ["chat", chat, "resume-queue", "--version", paused["delivery"]["version"]]
            if not result(*resume)["resumed"] or not result(*resume)["replayed"]:
                raise RuntimeError("Queue did not resume exactly once")
            if not result("chat", chat, "queue")["holds"]:
                raise RuntimeError("Resuming removed an individual edit hold")
            result("chat", chat, "edit", item, "--revision", "1", "--edit-id", edit, "--prompt", "saved")
            queue = result("chat", chat, "queue")
            if queue["holds"] or len(queue["queue"]) != 1 or queue["queue"][0]["prompt"] != "saved":
                raise RuntimeError("Queue edit or hold release failed")
            if remote("chat", chat, "remove", item, "--revision", "1", check=False).returncode == 0:
                raise RuntimeError("Stale queue deletion succeeded")
            result("chat", chat, "remove", item, "--revision", "2")
            offer = result("managed-runtime", "check")
            approval = ["--approval", offer["approval"]]
            if not result("managed-runtime", "stage", *approval)["staged"]:
                raise RuntimeError("Signed backend staging failed")
            install = ["managed-runtime", "install", *approval]
            state = result(*install)
            if not state["healthy"] or state["active"] != release or state != result(*install):
                raise RuntimeError("Managed package installation or replay failed")
            if "activeDirectory" in state or state["restartRequested"]:
                raise RuntimeError("Managed selection exposed a private path or requested a restart")
            current = json.loads(run("ruca-update", "runtime", "--root", managed, "status").stdout)
            if current["archiveSha256"] != state["archiveSha256"]:
                raise RuntimeError("Local and paired runtime receipts differ")
            repos = result("repositories")["repos"]
            if len(repos) != 1:
                raise RuntimeError("Paired catalog did not return the registered project")
            new_file = ["create-file", "--worktree", str(tree), "--path", "nested/example.ipynb"]
            remote(*new_file)
            book = tree / "nested" / "example.ipynb"
            contents = book.read_bytes()
            if json.loads(contents)["nbformat"] != 4:
                raise RuntimeError("Packaged host returned an invalid notebook")
            collision = remote(*new_file, check=False)
            if collision.returncode == 0 or book.read_bytes() != contents:
                raise RuntimeError("Exclusive create replaced an existing notebook")
            if set(book.parent.iterdir()) != {book}:
                raise RuntimeError("Notebook creation left staging files in the checkout")
            path = ["--worktree", str(tree), "--path", note.name]
            read = json.loads(remote("read-file", *path).stdout)["result"]
            if read["content"] != "before\n":
                raise RuntimeError("Packaged host returned different file contents")
            write = ["write-file", *path, "--expected-signature", read["diskSignature"], "--input", "-"]
            remote(*write, data=b"updated\n")
            conflict = remote(*write, data=b"stale\n", check=False)
            if conflict.returncode == 0 or note.read_bytes() != b"updated\n":
                raise RuntimeError("Conflict check failed for the packaged remote editor")
            verify_transfers(root, note, result)
        finally:
            host.terminate()
            try:
                host.wait(timeout=5)
            except subprocess.TimeoutExpired:
                host.kill()
                host.wait()
    print(f"{archive.name}: 10 executables, signed backend install, pairing, plugin and Google grants, queue holds, titles, catalog, guarded text saves and resumable binary replacement passed")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("archive", type=Path, help="archive path or release directory containing the native archive")
    smoke(select_archive(parser.parse_args().archive))
