"""Collect the exact x64 Windows desktop payload for both installers."""
import hashlib
import json
from pathlib import Path
import shutil
import subprocess
import sys

import licenses

PACKAGING = Path(__file__).resolve().parent
ROOT = PACKAGING.parent
PROGRAMS = ("ruca", "ruca-desktop", "ruca-host", "ruca-remote", "ruca-session", "ruca-update")
# SDK 1.0.3800.47. Review the package's redistribution notice when changing the DLL.
# https://www.nuget.org/packages/Microsoft.Web.WebView2/1.0.3800.47/License
LOADER_SHA256 = "86545b66cdb0603bc26b626fb9ad610cb6e71f28d468f5ea66df23b03dda96d5"


def webview_loader(binary_dir):
    loader = binary_dir / "WebView2Loader.dll"
    if not loader.is_file():
        metadata = json.loads(subprocess.check_output(
            ["cargo", "metadata", "--locked", "--format-version=1",
             "--filter-platform", "x86_64-pc-windows-msvc"], cwd=ROOT
        ))
        (package,) = [p for p in metadata["packages"] if p["name"] == "webview2-com-sys"]
        loader = Path(package["manifest_path"]).parent / "x64" / loader.name
    if hashlib.sha256(loader.read_bytes()).hexdigest() != LOADER_SHA256:
        raise SystemExit("WebView2Loader.dll differs from the reviewed Microsoft SDK; check its version and redistribution notice.")
    return loader


def stage_payload(binary_dir, stage):
    payload = stage / "bin"
    payload.mkdir()
    for app in PROGRAMS:
        shutil.copyfile(binary_dir / f"{app}.exe", payload / f"{app}.exe")
    loader = webview_loader(binary_dir)
    shutil.copyfile(loader, payload / loader.name)
    assets = ROOT / "crates/ruca-desktop/assets"
    for font in ("Geist", "JetBrainsMono", "SymbolsNerdFontMono"):
        notice = f"{font}-OFL.txt"
        shutil.copyfile(assets / notice, stage / notice)
    shutil.copyfile(assets / "README.md", stage / "FONT-NOTICES.txt")
    (stage / "THIRD-PARTY-LICENSES.txt").write_text(licenses.third_party(), encoding="utf-8")
    for path in (ROOT / "LICENSE", PACKAGING / "WebView2-LICENSE.txt", PACKAGING / "ruca.ico"):
        shutil.copyfile(path, stage / path.name)


if __name__ == "__main__":
    stage_payload(Path(sys.argv[1]), Path(sys.argv[2]))
