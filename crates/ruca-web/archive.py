"""Package only the site's build outputs. Unrelated files in the output directory stay local."""
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import zipfile

here = Path(__file__).resolve().parent
root = here.parent.parent
site = Path(sys.argv[1])
metadata = subprocess.check_output(
    ["cargo", "metadata", "--locked", "--no-deps", "--format-version=1"], cwd=root
)
workspace = json.loads(metadata)
version = next(p["version"] for p in workspace["packages"] if p["name"] == "ruca-web")
destination = Path(workspace["target_directory"]) / "dist" / f"ruca-web-{version}.zip"
destination.parent.mkdir(parents=True, exist_ok=True)
names = {"ruca.mjs", "ruca.wasm", "ruca.png", "Geist.ttf", "Geist-OFL.txt", "LICENSE"}
names.update(p.name for p in (here / "static").glob("*") if p.is_file() and not p.name.startswith("."))
with tempfile.NamedTemporaryFile(dir=destination.parent, suffix=".tmp", delete=False) as output:
    temporary = Path(output.name)
try:
    with zipfile.ZipFile(temporary, "w") as archive:
        for name in sorted(names):
            entry = zipfile.ZipInfo(name)
            entry.create_system = 3
            entry.external_attr = 0o100644 << 16
            archive.writestr(entry, (site / name).read_bytes(), zipfile.ZIP_DEFLATED, compresslevel=9)
    temporary.chmod(0o644)
    os.replace(temporary, destination)
finally:
    temporary.unlink(missing_ok=True)
print(destination)
