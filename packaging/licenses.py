#!/usr/bin/env python3
"""Write the licenses of the software linked into the packages, or fail if one has no text.

Every package takes the file as it is made here, so it always fits Cargo.lock. It names what any
of the packages holds, whatever the system.
"""

import json
from pathlib import Path
import re
import subprocess
import sys
import tarfile

ROOT = Path(__file__).resolve().parents[1]
OWN_TEXTS = ROOT / "packaging/licenses"
TARGETS = (
    "aarch64-apple-darwin", "x86_64-apple-darwin", "aarch64-unknown-linux-gnu", "x86_64-unknown-linux-gnu",
    "x86_64-pc-windows-msvc", "x86_64-pc-windows-gnu",
)
NOT_PACKAGED = {"ruca-mobile", "ruca-web"}
NAMES = re.compile(r"licen[cs]e|copying|copyright|notice|(^|/)(ofl|ufl)|default_fonts/fonts/.*\.txt$", re.I)
# What a crate carries for tests, or for parts that this workspace does not build. The bundled
# parts of libgit2 have their texts in its COPYING.
UNUSED = re.compile(
    r"/(tests?|examples|scripts|contrib|sqlcipher|zlib-ng)/|^libdbus-sys/vendor/|^rquickjs-sys/vendor/"
    r"|^libgit2-sys/libgit2/deps/|\.(rs|toml|html|spdx|json|[ach]|css)$|license_template$"
)
# Crates without a text take the one of another crate by the same authors, or the text that
# packaging/licenses has under the name of their repository.
SAME_AS = {"alloc-stdlib": "alloc-no-stdlib", "clipboard-win": "error-code", "selectors": "cssparser"}
APACHE = ROOT / "crates/ruca-desktop/vendor/egui-winit/LICENSE-APACHE"
# Embedded, but not as a crate. The fonts have files of their own in every desktop package.
EMBEDDED = {
    "Lucide icons": "crates/ruca-desktop/assets/LUCIDE-LICENSE.txt",
    "GitHub themes": "crates/ruca-workspace/src/themes/github/LICENSE",
    "Visual Studio Code themes": "crates/ruca-workspace/src/themes/vscode/LICENSE",
}


def cargo(*args):
    return subprocess.check_output(("cargo", *args, "--locked"), cwd=ROOT, text=True, encoding="utf-8")


def texts_of(package):
    folder = Path(package["manifest_path"]).parent
    found = []
    for path in sorted(folder.rglob("*")):
        inside = f"{package['name']}/{path.relative_to(folder).as_posix()}"
        if NAMES.search(inside) and not UNUSED.search(inside) and path.is_file():
            found.append(path.read_text(encoding="utf-8", errors="replace"))
    if package["name"] == "libsodium-sys-stable":
        with tarfile.open(folder / "LATEST.tar.gz") as archive:
            found.append(archive.extractfile("libsodium-stable/LICENSE").read().decode())
    return found


def third_party():
    metadata = json.loads(cargo(
        "metadata", "--format-version=1", *(f"--filter-platform={target}" for target in TARGETS)
    ))
    members = set(metadata["workspace_members"])
    packages = {(p["name"], "v" + p["version"]): p for p in metadata["packages"]}
    roots = [f"--package={p['name']}" for p in metadata["packages"]
             if p["id"] in members and p["name"] not in NOT_PACKAGED]
    linked = set()
    for target in TARGETS:
        tree = cargo("tree", "--edges=normal,no-proc-macro", "--prefix=none", "--format={p}",
                     f"--target={target}", *roots)
        linked.update(tuple(line.split()[:2]) for line in tree.splitlines() if line)
    linked = sorted(key for key in linked if packages[key]["id"] not in members)
    found = {key: texts_of(packages[key]) for key in linked}
    named = {name: texts for (name, _), texts in found.items()}

    lines, uses, missing = ["Rust standard library: MIT OR Apache-2.0"], {}, []
    uses[APACHE.read_text(encoding="utf-8").strip()] = ["Rust standard library"]
    for name, path in EMBEDDED.items():
        lines.append(name)
        uses.setdefault((ROOT / path).read_text(encoding="utf-8").strip(), []).append(name)
    for key in linked:
        package, texts = packages[key], found[key]
        label = f"{package['name']} {package['version']}"
        # Shorter ones only point to a text.
        if not any(len(text) > 500 for text in texts):
            repository = re.sub(r"(\.git)?/?$", "", package["repository"] or "").rsplit("/", 1)[-1]
            own = OWN_TEXTS / f"{repository}.txt"
            if own.is_file():
                texts = texts + [own.read_text(encoding="utf-8")]
            elif named.get(SAME_AS.get(key[0])):
                texts = texts + named[SAME_AS[key[0]]]
            elif "Apache-2.0" in (package["license"] or ""):
                texts = texts + [APACHE.read_text(encoding="utf-8")]
            else:
                missing.append(f"{label} ({package['license']}, {package['repository']})")
        lines.append(f"{label}: {package['license'] or 'see its text'}, {package['repository'] or 'crates.io'}")
        for text in dict.fromkeys(text.replace("\r\n", "\n").strip() for text in texts):
            uses.setdefault(text, []).append(label)
    if missing:
        raise SystemExit("No license text for:\n  " + "\n  ".join(missing)
                         + "\nAdd it to packaging/licenses, named after the repository.")
    parts = ["Software in the packages of Ruca, and its licenses", "\n".join(lines)]
    for text, users in sorted(uses.items(), key=lambda use: use[1]):
        parts.append(f"{'=' * 78}\n{', '.join(users)}\n{'=' * 78}\n\n{text}")
    return "\n\n".join(parts) + "\n"


if __name__ == "__main__":
    with open(sys.argv[1], "w", encoding="utf-8", newline="\n") as out:
        out.write(third_party())
