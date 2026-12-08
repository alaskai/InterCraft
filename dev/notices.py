# Writes THIRD-PARTY-NOTICES.txt into a release folder: who made what the program is built
# from, under which licence, with the licence texts for the Rust crates compiled into the
# program. Python 3.11, standard library only.
#   python dev/notices.py <release folder> <Cargo.toml>
# Needs the Rust crates' sources (any build has fetched them) and, in the release folder,
# the bundled Python's packages.

import hashlib
import json
import os
import subprocess
import sys
from email.parser import Parser

LICENCE_FILES = ("LICENSE", "LICENCE", "COPYING", "UNLICENSE", "NOTICE")


def rust_crates(manifest):
    """Every crate from crates.io that the workspace depends on."""
    out = subprocess.run(
        ["cargo", "metadata", "--format-version", "1", "--locked", "--manifest-path", manifest],
        check=True, capture_output=True, text=True,
    ).stdout
    packages = json.loads(out)["packages"]
    return sorted((p for p in packages if p.get("source")), key=lambda p: (p["name"], p["version"]))


def licence_texts(package):
    folder = os.path.dirname(package["manifest_path"])
    found = []
    for name in sorted(os.listdir(folder)):
        if name.upper().startswith(LICENCE_FILES) and os.path.isfile(os.path.join(folder, name)):
            with open(os.path.join(folder, name), encoding="utf-8", errors="replace") as f:
                found.append(f.read().strip())
    return found


def python_packages(release):
    site = os.path.join(release, "python", "Lib", "site-packages")
    rows = []
    for entry in sorted(os.listdir(site)):
        if not entry.endswith(".dist-info"):
            continue
        with open(os.path.join(site, entry, "METADATA"), encoding="utf-8", errors="replace") as f:
            meta = Parser().parsestr(f.read(), headersonly=True)
        licence = meta.get("License-Expression") or (meta.get("License") or "").strip().splitlines()[0:1] or ["see its dist-info folder"]
        licence = licence if isinstance(licence, str) else licence[0]
        rows.append((meta.get("Name", entry), meta.get("Version", ""), licence[:80]))
    return rows


def main(release, manifest):
    lines = [
        "InterCraft: third-party software",
        "=" * 34,
        "",
        "InterCraft itself is under the MIT licence (see LICENSE).",
        "",
        "It is built from the open source software below. Each part stays under its own",
        "licence. The licence texts of the Rust crates compiled into the programs follow",
        "the list. The Python packages in the python folder carry theirs in their own",
        "*.dist-info folders.",
        "",
        "OpenCascade (inside the OCP package) is licensed under the GNU LGPL 2.1 with an",
        "exception. It is used here as shared libraries, unchanged. To use a different",
        "version, install another cadquery-ocp wheel into python\Lib\site-packages.",
        "",
        "Python packages (python\Lib\site-packages)",
        "-" * 42,
    ]
    for name, version, licence in python_packages(release):
        lines.append(f"{name} {version}: {licence}")
    lines += ["", "Python itself: python\LICENSE.txt (the Python Software Foundation licence).", ""]

    crates = rust_crates(manifest)
    lines += ["Rust crates compiled into the programs", "-" * 38]
    for p in crates:
        lines.append(f"{p['name']} {p['version']}: {p.get('license') or 'see its repository'}")
    lines += ["", "Licence texts", "-" * 13]
    seen = {}
    for p in crates:
        for text in licence_texts(p):
            key = hashlib.sha256(text.encode()).hexdigest()
            seen.setdefault(key, (text, []))[1].append(p["name"])
    for text, users in sorted(seen.values(), key=lambda t: t[1][0]):
        shown = ", ".join(users[:6]) + (f" and {len(users) - 6} more" if len(users) > 6 else "")
        lines += ["", "=" * 70, f"Used by: {shown}", "=" * 70, "", text]
    with open(os.path.join(release, "THIRD-PARTY-NOTICES.txt"), "w", encoding="utf-8", newline="\n") as f:
        f.write("\n".join(lines) + "\n")
    print(f"wrote THIRD-PARTY-NOTICES.txt: {len(crates)} crates, {len(seen)} different licence texts")


if __name__ == "__main__":
    main(sys.argv[1], sys.argv[2])
