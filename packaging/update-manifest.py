#!/usr/bin/env python3
# SPDX-License-Identifier: AGPL-3.0-only
"""Write update.json for a release: what the in-app updater reads.

    update-manifest.py DIST VERSION BUILD COMMIT NOTES_FILE

DIST holds the release's files (their SHA-256 and sizes go in); NOTES_FILE
is the release notes (plain text, may be empty). Writes DIST/update.json.
"""
import datetime
import hashlib
import json
import pathlib
import sys


def main() -> None:
    dist, version, build, commit, notes_file = sys.argv[1:6]
    dist = pathlib.Path(dist)
    files = []
    for p in sorted(dist.iterdir()):
        if not p.is_file() or p.name == "update.json":
            continue
        h = hashlib.sha256()
        with p.open("rb") as f:
            for chunk in iter(lambda: f.read(1 << 20), b""):
                h.update(chunk)
        files.append({"name": p.name, "sha256": h.hexdigest(), "size": p.stat().st_size})
    notes = pathlib.Path(notes_file).read_text(encoding="utf-8").strip()
    manifest = {
        "version": version,
        "build": int(build),
        "commit": commit,
        "published": datetime.datetime.now(datetime.timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ"),
        "notes": notes,
        "files": files,
    }
    (dist / "update.json").write_text(json.dumps(manifest, indent=2) + "\n", encoding="utf-8")
    print(f"update.json: {version} build {build}, {len(files)} files")


if __name__ == "__main__":
    main()
