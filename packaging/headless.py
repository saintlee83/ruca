#!/usr/bin/env python3
"""Archive the Rust host tools or the complete non-app release for one target."""

import argparse
import json
import os
from pathlib import Path
import shutil
import stat
import subprocess
import tarfile
import tempfile
import zipfile

ROOT = Path(__file__).resolve().parents[1]
TOOLS = ("ruca", "ruca-host", "ruca-remote", "ruca-session")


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
    version = next(p["version"] for p in workspace["packages"] if p["name"] == "orca-host")
    tools = TOOLS
    label = "headless"
    if args.backend:
        label = "backend"
        excluded = {"orca-desktop", "orca-mobile", "orca-web"}
        tools = sorted(
            t["name"]
            for pkg in workspace["packages"] if pkg["name"] not in excluded
            for t in pkg["targets"] if "bin" in t["kind"]
        )
    name = f"ruca-{label}-{version}-{platforms[target]}"
    dist = Path(workspace["target_directory"]) / "dist"
    dist.mkdir(parents=True, exist_ok=True)
    files = [args.bin_dir / (tool + (".exe" if windows else "")) for tool in tools]
    files.append(ROOT / "LICENSE")
    archive = dist / (name + (".zip" if windows else ".tar.gz"))
    with tempfile.TemporaryDirectory(dir=dist) as stage:
        output = Path(stage) / archive.name
        if windows:
            with zipfile.ZipFile(output, "w", compression=zipfile.ZIP_DEFLATED) as package:
                for path in files:
                    info = zipfile.ZipInfo.from_file(path, f"{name}/{path.name}")
                    info.create_system = 3
                    info.external_attr = (stat.S_IFREG | (0o644 if path.name == "LICENSE" else 0o755)) << 16
                    info.compress_type = zipfile.ZIP_DEFLATED
                    with path.open("rb") as source, package.open(info, "w") as dest:
                        shutil.copyfileobj(source, dest)
        else:
            with tarfile.open(output, "w:gz") as package:
                for path in files:
                    info = package.gettarinfo(str(path), f"{name}/{path.name}")
                    info.uid = info.gid = 0
                    info.mode = 0o644 if path.name == "LICENSE" else 0o755
                    info.uname = info.gname = ""
                    with path.open("rb") as stream:
                        package.addfile(info, stream)
        output.chmod(0o644)
        os.replace(output, archive)
    print(archive)


if __name__ == "__main__":
    main()
