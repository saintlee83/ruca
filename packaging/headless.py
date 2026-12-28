#!/usr/bin/env python3
"""Archive the Rust host tools or the complete non-app release for one target."""

import argparse
from contextlib import contextmanager
import json
import os
from pathlib import Path
import shutil
import stat
import subprocess
import tarfile
import tempfile
import zipfile

import licenses

ROOT = Path(__file__).resolve().parents[1]
TOOLS = ("ruca", "ruca-host", "ruca-remote", "ruca-session")


def executable_platform(stream):
    header = stream.read(64)
    if len(header) < 64:
        return None
    if header.startswith(b"\x7fELF\x02\x01") and int.from_bytes(header[16:18], "little") in (2, 3):
        return {62: "linux-x64", 183: "linux-arm64"}.get(int.from_bytes(header[18:20], "little"))
    if header.startswith(b"\xcf\xfa\xed\xfe") and int.from_bytes(header[12:16], "little") == 2:
        return {0x1000007: "macos-x64", 0x100000C: "macos-arm64"}.get(int.from_bytes(header[4:8], "little"))
    if header.startswith(b"MZ"):
        stream.seek(int.from_bytes(header[60:64], "little"))
        pe = stream.read(26)
        flags = int.from_bytes(pe[22:24], "little")
        if pe.startswith(b"PE\0\0\x64\x86") and pe[24:26] == b"\x0b\x02" and flags & 0x2002 == 0x0002:
            return "windows-x64"
    return None


@contextmanager
def package_input(path, expected):
    with path.open("rb") as stream:
        if path.name != "LICENSE":
            platform = executable_platform(stream)
            if platform != expected:
                raise SystemExit(f"{path}: expected {expected} executable, found {platform or 'unknown format'}")
            stream.seek(0)
        yield stream


def main():
    args = argparse.ArgumentParser(description=__doc__)
    args.add_argument("bin_dir", type=Path, help="Cargo release directory")
    args.add_argument("--backend", action="store_true", help="include cloud services and the update CLI")
    args.add_argument("--target", help="Rust target triple of the binaries")
    args = args.parse_args()
    host = subprocess.check_output(["rustc", "-vV"], text=True)
    target = args.target or next(line[6:] for line in host.splitlines() if line.startswith("host: "))
    platforms = {
        "x86_64-apple-darwin": "macos-x64",
        "aarch64-apple-darwin": "macos-arm64",
        "x86_64-unknown-linux-gnu": "linux-x64",
        "aarch64-unknown-linux-gnu": "linux-arm64",
        "x86_64-pc-windows-msvc": "windows-x64",
        "x86_64-pc-windows-gnu": "windows-x64",
    }
    if target not in platforms:
        raise SystemExit(f"Unsupported packaging target {target}")
    windows = platforms[target].startswith("windows")
    metadata = subprocess.check_output(
        ["cargo", "metadata", "--no-deps", "--format-version=1", "--locked"], cwd=ROOT
    )
    workspace = json.loads(metadata)
    version = next(p["version"] for p in workspace["packages"] if p["name"] == "ruca-host")
    tools = TOOLS
    label = "headless"
    if args.backend:
        label = "backend"
        excluded = {"ruca-desktop", "ruca-mobile", "ruca-web"}
        tools = sorted(
            t["name"]
            for pkg in workspace["packages"] if pkg["name"] not in excluded
            for t in pkg["targets"] if "bin" in t["kind"]
        )
    name = f"ruca-{label}-{version}-{platforms[target]}"
    dist = Path(workspace["target_directory"]) / "dist"
    dist.mkdir(parents=True, exist_ok=True)
    files = [args.bin_dir / (tool + (".exe" if windows else "")) for tool in tools]
    archive = dist / (name + (".zip" if windows else ".tar.gz"))
    with tempfile.TemporaryDirectory(dir=dist) as stage:
        output = Path(stage) / archive.name
        # One file for all of them: the updater accepts only the names it knows in a backend package.
        notices = Path(stage) / "LICENSE"
        notices.write_text(f"{(ROOT / 'LICENSE').read_text(encoding='utf-8')}\n\n{licenses.third_party()}", encoding="utf-8")
        files.append(notices)
        if windows:
            with zipfile.ZipFile(output, "w", compression=zipfile.ZIP_DEFLATED) as package:
                for path in files:
                    info = zipfile.ZipInfo.from_file(path, f"{name}/{path.name}")
                    info.create_system = 3
                    info.external_attr = (stat.S_IFREG | (0o644 if path.name == "LICENSE" else 0o755)) << 16
                    info.compress_type = zipfile.ZIP_DEFLATED
                    with package_input(path, platforms[target]) as source, package.open(info, "w") as dest:
                        shutil.copyfileobj(source, dest)
        else:
            with tarfile.open(output, "w:gz", dereference=True) as package:
                for path in files:
                    with package_input(path, platforms[target]) as stream:
                        info = package.gettarinfo(arcname=f"{name}/{path.name}", fileobj=stream)
                        info.uid = info.gid = 0
                        info.mode = 0o644 if path.name == "LICENSE" else 0o755
                        info.uname = info.gname = ""
                        package.addfile(info, stream)
        output.chmod(0o644)
        os.replace(output, archive)
    print(archive)


if __name__ == "__main__":
    main()
