#!/usr/bin/env python3
"""Run the packaged command-line tools and a paired file round-trip on this OS."""

import argparse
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
        link = root / "runtime.link"
        host = subprocess.Popen([exe("ruca-host"), "--listen", "127.0.0.1:0", "--pairing-file", str(link),
                                 "--edit-files", str(tree), "--create-files", str(tree)], cwd=root, env=env, stderr=subprocess.DEVNULL)
        try:
            until = time.monotonic() + 45
            while not (link.is_file() and link.stat().st_size):
                if host.poll() is not None or time.monotonic() > until:
                    raise RuntimeError("Packaged host failed to publish a pairing link")
                time.sleep(.05)
            def remote(*args, **kwargs):
                return run("ruca-remote", *args, "--pairing-file", link, **kwargs)
            repos = json.loads(remote("repositories").stdout)["result"]["repos"]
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
        finally:
            host.terminate()
            try:
                host.wait(timeout=5)
            except subprocess.TimeoutExpired:
                host.kill()
                host.wait()
    print(f"{archive.name}: 10 executables, worker settings, pairing, catalog, exclusive create, read, write and stale-write rejection passed")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("archive", type=Path, help="archive path or release directory containing the native archive")
    smoke(select_archive(parser.parse_args().archive))
