#!/usr/bin/env python3
"""Render the fork's checked-in guides using the workspace Rust toolchain."""

from html import escape
from pathlib import Path
import json
import os
import re
import shutil
import subprocess
import tempfile
from urllib.parse import urlsplit
import zipfile

ROOT = Path(__file__).resolve().parents[1]
PAGES = [
    Path("README.md"),
    Path("BUILD.md"),
    Path("docs/remaining-features.md"),
    Path("docs/legacy-migration.md"),
    Path("deploy/gcp/relay-cell/README.md"),
    Path("packaging/linux-extra.md"),
    Path("crates/ruca-relay-edge/FENCE.md"),
    *sorted(p.relative_to(ROOT) for p in (ROOT / "crates").glob("*/README.md")),
]
ASSETS = (
    "Cargo.toml", "LICENSE", ".cargo/config.toml", "packaging/smoke-backend.py", "crates/ruca-desktop/assets/Geist-OFL.txt",
    "crates/ruca-desktop/assets/Geist.ttf", "docs/guide.css", "packaging/ruca.svg",
    *sorted(p.relative_to(ROOT).as_posix() for p in (ROOT / ".github/workflows").glob("*.yml")),
)


def page_path(path):
    return path.with_name("index.html") if path.name == "README.md" else path.with_suffix(".html")


def main():
    os.chdir(ROOT)
    workspace = json.loads(subprocess.check_output(["cargo", "metadata", "--no-deps", "--locked", "--format-version=1"]))
    target = Path(workspace["target_directory"])
    version = next(p["version"] for p in workspace["packages"] if p["name"] == "ruca-cli")
    site = target / "guide"
    site.mkdir(parents=True, exist_ok=True)
    for asset in ASSETS:
        dest = site / asset
        dest.parent.mkdir(parents=True, exist_ok=True)
        shutil.copyfile(ROOT / asset, dest)

    with tempfile.TemporaryDirectory() as temp:
        scratch = Path(temp)
        for source in PAGES:
            dest = site / page_path(source)
            dest.parent.mkdir(parents=True, exist_ok=True)
            markdown = source.read_text(encoding="utf-8")
            title, body = markdown.split("\n", 1)
            title = title.removeprefix("# ").strip()

            def link(match):
                url = urlsplit(match[1])
                if url.scheme or url.netloc or not url.path:
                    return match[0]
                path = (source.parent / url.path).resolve().relative_to(ROOT)
                if path in PAGES:
                    href = os.path.relpath(site / page_path(path), dest.parent)
                    return "](" + url._replace(path=Path(href).as_posix()).geturl() + ")"
                if path.as_posix() not in ASSETS:
                    raise ValueError(f"Missing offline link in {source}: {url.path}")
                return match[0]

            body = re.sub(r"\]\(([^)\s]+)\)", link, body)
            input_file = scratch / dest.with_suffix(".md").name
            input_file.write_text(f"% {title}\n{body}", encoding="utf-8")
            home = Path(os.path.relpath(site, dest.parent)).as_posix()
            nav = scratch / "navigation.html"
            nav.write_text(
                f'<nav><a href="{escape(home)}/index.html">ruca</a>'
                f'<a href="{escape(home)}/BUILD.html">빌드 가이드</a></nav>', encoding="utf-8"
            )
            subprocess.run([
                "rustdoc", "--edition", "2024", "--markdown-no-toc", "--markdown-css",
                f"{home}/docs/guide.css", "--html-before-content", str(nav),
                str(input_file), "-o", str(dest.parent),
            ], check=True)
            if re.search(r"[가-힣]", markdown):
                html = dest.read_text(encoding="utf-8")
                dest.write_text(html.replace('<html lang="en">', '<html lang="ko">', 1), encoding="utf-8")
    dist = target / "dist"
    dist.mkdir(exist_ok=True)
    with tempfile.TemporaryDirectory(dir=dist) as temp:
        archive = Path(temp) / f"ruca-guide-{version}.zip"
        with zipfile.ZipFile(archive, "w", compression=zipfile.ZIP_DEFLATED) as bundle:
            for path in [*ASSETS, *map(page_path, PAGES)]:
                bundle.write(site / path, path)
        archive.replace(dist / archive.name)
    print(site / "index.html")
    print(dist / archive.name)


if __name__ == "__main__":
    main()
