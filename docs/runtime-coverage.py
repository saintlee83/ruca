#!/usr/bin/env python3
"""Compare the reference RPC catalog with the literal method names in the Rust host dispatchers."""

import argparse
from collections import defaultdict
import json
from pathlib import Path
import re
import subprocess

ROOT = Path(__file__).resolve().parents[1]
UPSTREAM = "5340578cddee7aae140a9008ab41160cca1fd015"
CATALOG = "src/shared/rpc-contract/rpc-params-catalog.generated.ts"
DISPATCHERS = (
    "crates/orca-host/src/main.rs",
    "crates/orca-host/src/catalog.rs",
    "crates/orca-host/src/files/create.rs",
)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("reference_checkout", type=Path)
    args = parser.parse_args()
    catalog = subprocess.check_output(
        ["git", "-C", str(args.reference_checkout), "show", f"{UPSTREAM}:{CATALOG}"],
        text=True,
    )
    reference = set(re.findall(r"^  '([\w.]+)':", catalog, re.MULTILINE))
    if not reference:
        raise SystemExit("No RPC names found in the reference catalog")
    literals = set()
    for source in DISPATCHERS:
        literals.update(re.findall(r'"([\w.]+)"', (ROOT / source).read_text(encoding="utf-8")))
    recognized = reference.intersection(literals)
    remaining = defaultdict(list)
    for method in sorted(reference - recognized):
        remaining[method.split(".")[0]].append(method)
    report = {
        "upstream_commit": UPSTREAM,
        "catalog": CATALOG,
        "rust_dispatchers": list(DISPATCHERS),
        "scope": "Literal method names in the paired Rust host. Parameter, permission and behavioral compatibility require separate tests. Local CLI, cloud and app features are counted independently.",
        "upstream_methods": len(reference),
        "recognized_method_names": sorted(recognized),
        "unmatched_method_names": len(reference - recognized),
        "unmatched_by_namespace": remaining,
    }
    print(json.dumps(report, ensure_ascii=False, indent=2))


if __name__ == "__main__":
    main()
