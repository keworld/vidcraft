#!/usr/bin/env python3
"""Generate the signed-release manifest `dist/latest.json` (Python 3.11+).

Usage:
    python3 scripts/make_manifest.py X.Y.Z [--dist dist] [--notes notes.md]

The version must be X.Y.Z and must match Cargo.toml, the Inno Setup script and
the release tag. All three fixed package names must exist in `dist`; the manifest
never carries a path from an untrusted source.
"""

import argparse
import hashlib
import json
import re
import sys
from pathlib import Path

ASSETS = {
    "windows": "vidcraft-setup.exe",
    "deb": "vidcraft.deb",
    "arch": "vidcraft.pkg.tar.zst",
}


def describe(path: Path) -> dict:
    with path.open("rb") as file:
        digest = hashlib.file_digest(file, "sha256").hexdigest()
    return {"size": path.stat().st_size, "sha256": digest}


def build_manifest(version: str, dist: Path, notes: str) -> dict:
    if not re.fullmatch(r"\d+\.\d+\.\d+", version):
        sys.exit("version phải có dạng X.Y.Z")
    missing = [name for name in ASSETS.values() if not (dist / name).is_file()]
    if missing:
        sys.exit(f"thiếu gói trong {dist}: {', '.join(missing)}")
    return {
        "version": version,
        "notes": notes,
        "assets": {key: describe(dist / name) for key, name in ASSETS.items()},
    }


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("version", help="stable release version X.Y.Z")
    parser.add_argument("--dist", type=Path, default=Path("dist"))
    parser.add_argument("--notes", type=Path, default=Path("notes.md"))
    args = parser.parse_args()
    notes = args.notes.read_text(encoding="utf-8") if args.notes.is_file() else ""
    manifest = build_manifest(args.version, args.dist, notes)
    (args.dist / "latest.json").write_text(
        json.dumps(manifest, ensure_ascii=False, indent=2) + "\n", encoding="utf-8"
    )


if __name__ == "__main__":
    main()
