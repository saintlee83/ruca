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
    Path("docs/readme/README.ko.md"),
    Path("docs/usage.md"),
    Path("BUILD.md"),
    Path("docs/orca-ui-plan.md"),
    Path("docs/backend-plan.md"),
    Path("docs/backend-operations.md"),
    Path("docs/rpc-batches.md"),
    Path("docs/remaining-features.md"),
    Path("docs/releasing.md"),
    Path("docs/legacy-migration.md"),
    Path("deploy/gcp/relay-cell/README.md"),
    Path("packaging/linux-extra.md"),
    Path("crates/ruca-relay-edge/FENCE.md"),
    *sorted(p.relative_to(ROOT) for p in (ROOT / "crates").glob("*/README.md")),
]
ASSETS = (
    "Cargo.toml", "LICENSE", ".cargo/config.toml", "packaging/smoke-backend.py", "packaging/Info.plist",
    "packaging/licenses.py", "crates/ruca-desktop/assets/Geist-OFL.txt",
    "crates/ruca-desktop/assets/Geist.ttf", "docs/guide.css",
    *sorted(p.relative_to(ROOT).as_posix() for p in (ROOT / "docs/assets/readme").glob("*")
            if p.suffix in {".png", ".svg", ".webp"}),
    *sorted(p.relative_to(ROOT).as_posix() for p in (ROOT / "crates/ruca-desktop/assets/agents").glob("*.png")),
    *sorted(p.relative_to(ROOT).as_posix() for p in (ROOT / ".github/workflows").glob("*.yml")),
)


def page_path(path):
    return path.with_name("index.html") if path.name == "README.md" else path.with_suffix(".html")


def check_desktop_progress(root):
    """Check both introductions against the task list, outside the older feature audit."""
    plan = (root / "docs/orca-ui-plan.md").read_text(encoding="utf-8")
    phases = plan.partition("## Implementation phases\n")[2].split("\n## ", 1)[0]
    marks = re.findall(r"^- (?:(✓|◐) )?\[[SML]\] ", phases, re.MULTILINE)
    if not marks:
        raise ValueError("No desktop UI tasks found in the implementation phases")
    done, total = marks.count("✓"), len(marks)
    summary = plan.partition("\n## ")[0]
    if not re.search(rf"\b{done}\s+of\s+{total}\b", summary):
        raise ValueError(f"Update the desktop plan summary to {done} of {total} tasks")
    for entry in ("README.md", "docs/readme/README.ko.md"):
        paragraphs = re.split(r"\n\s*\n", (root / entry).read_text(encoding="utf-8"))
        progress = (p for p in paragraphs if "orca-ui-plan.md)" in p)
        if not any(re.search(rf"(?<!\d){done}\s*/\s*{total}(?!\d)", p) for p in progress):
            raise ValueError(f"Update the desktop plan count in {entry} to {done}/{total}")


def main():
    os.chdir(ROOT)
    check_desktop_progress(ROOT)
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

            def link(match):
                url = urlsplit(match[2])
                if url.scheme or url.netloc or not url.path:
                    return match[0]
                path = (source.parent / url.path).resolve().relative_to(ROOT)
                if path in PAGES:
                    href = os.path.relpath(site / page_path(path), dest.parent)
                    return match[1] + url._replace(path=Path(href).as_posix()).geturl()
                if path.as_posix() not in ASSETS:
                    raise ValueError(f"Missing offline link in {source}: {url.path}")
                return match[0]

            # Check the HTML links and pictures in the feature table as well as Markdown.
            markdown = re.sub(r'(\]\(|\b(?:href|src|srcset)=")([^)\s"]+)(?=[)"])', link, markdown)
            title, body = markdown.split("\n", 1)
            # Rustdoc expects plain text even when the README starts with an HTML heading.
            title = re.sub(r"<[^>]+>", "", title.removeprefix("# ")).strip()
            input_file = scratch / dest.with_suffix(".md").name
            input_file.write_text(f"% {title}\n{body}", encoding="utf-8")
            home = Path(os.path.relpath(site, dest.parent)).as_posix()
            nav = scratch / "navigation.html"
            nav.write_text(
                f'<nav><a href="{escape(home)}/index.html">ruca</a>'
                f'<a href="{escape(home)}/BUILD.html">Build guide</a></nav>', encoding="utf-8"
            )
            subprocess.run([
                "rustdoc", "--edition", "2024", "--markdown-no-toc", "--markdown-css",
                f"{home}/docs/guide.css", "--html-before-content", str(nav),
                str(input_file), "-o", str(dest.parent),
            ], check=True)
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
