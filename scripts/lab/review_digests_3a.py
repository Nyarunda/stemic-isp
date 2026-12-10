"""Offline reviewer utility: emit digest fields from an exact Git commit.

Run only in the trusted reviewed source checkout, not on the lab VM.
No approval files are read or written. Output is not authority.
This developer tool is not an installed runtime module.
"""
import argparse
import json
from pathlib import Path
import re
import subprocess

import closed_only_3a as lab
import launcher_3a as launcher


def reviewed_fields(commit):
    lab.require(isinstance(commit, str) and re.fullmatch(r"[0-9a-f]{40}", commit),
                "exact_reviewed_commit_required")
    root = Path(__file__).resolve().parents[2]
    blobs = {}
    for name, _ in launcher.INSTALL_MODULES:
        result = subprocess.run(
            ["git", "show", commit + ":scripts/lab/" + name],
            cwd=root, stdin=subprocess.DEVNULL, capture_output=True,
            timeout=10, check=True)
        lab.require(0 < len(result.stdout) <= 1024 * 1024, "invalid_reviewed_blob")
        blobs[name] = result.stdout
    units = {}
    for name, _ in launcher.UNIT_FILES:
        result = subprocess.run(
            ["git", "show", commit + ":deploy/lab/3a/systemd/" + name],
            cwd=root, stdin=subprocess.DEVNULL, capture_output=True,
            timeout=10, check=True)
        lab.require(0 < len(result.stdout) <= 65536, "invalid_reviewed_unit_blob")
        units[name] = result.stdout
    return {"reviewed_commit": commit, **launcher.review_digest_fields(blobs),
            **launcher.review_unit_digest_fields(units)}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("commit", help="exact reviewed 40-character Git commit")
    args = parser.parse_args()
    print(json.dumps(reviewed_fields(args.commit), sort_keys=True, indent=2))


if __name__ == "__main__":
    main()
