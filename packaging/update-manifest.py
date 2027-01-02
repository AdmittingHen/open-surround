#!/usr/bin/env python3
# SPDX-License-Identifier: AGPL-3.0-only
"""Write update.json for a release: what the in-app updater reads.

    update-manifest.py DIST VERSION BUILD COMMIT NOTES_FILE [PREVIOUS_JSON]

DIST holds the release's files (their SHA-256 and sizes go in); NOTES_FILE
is the release notes (plain text, may be empty). PREVIOUS_JSON is the
update.json this release replaces: its history is carried on, so someone a
few releases behind sees every change since their version. Writes
DIST/update.json.
"""
import datetime
import hashlib
import json
import pathlib
import sys


def main() -> None:
    dist, version, build, commit, notes_file = sys.argv[1:6]
    previous = {}
    if len(sys.argv) > 6:
        try:
            previous = json.loads(pathlib.Path(sys.argv[6]).read_text(encoding="utf-8"))
        except (OSError, ValueError):
            previous = {}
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
    published = datetime.datetime.now(datetime.timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ")
    # Newest first; a rebuild of the same build replaces its own entry.
    history = [{"version": version, "build": int(build), "commit": commit, "published": published, "notes": notes}]
    for h in previous.get("history", []):
        if h.get("build") != int(build) and len(history) < 40:
            history.append(h)
    manifest = {
        "version": version,
        "build": int(build),
        "commit": commit,
        "published": published,
        "notes": notes,
        "history": history,
        "files": files,
    }
    (dist / "update.json").write_text(json.dumps(manifest, indent=2) + "\n", encoding="utf-8")
    print(f"update.json: {version} build {build}, {len(files)} files")


if __name__ == "__main__":
    main()
