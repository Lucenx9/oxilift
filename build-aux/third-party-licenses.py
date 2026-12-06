#!/usr/bin/env python3
"""Copies the license notices of the crates linked into Oxilift to DIR.

Usage: build-aux/third-party-licenses.py DIR

Writes DIR/<crate>-<version>/ with each crate's license files, nested ones at
their path inside the crate (such as regex-syntax's Unicode notice), and DIR/README
listing every crate with its license and source. A crate that ships no
license file uses the upstream copy in build-aux/licenses/<crate>/; with
neither, the script fails, so a release never goes out without a notice.
"""
import json
import pathlib
import re
import shutil
import subprocess
import sys

VENDORED = pathlib.Path(__file__).parent / "licenses"
NOTICE = re.compile(r"^(LICEN[CS]E|COPYING|COPYRIGHT|NOTICE|UNLICENSE)([-_.][\w.-]*)?$", re.I)
SOURCE = {".rs", ".toml", ".json", ".py", ".sh"}


def cargo(*args):
    return subprocess.run(["cargo", *args, "--locked"], check=True, capture_output=True, text=True).stdout


def linked_crates():
    tree = cargo("tree", "-p", "oxilift-gtk", "-e", "normal", "--prefix", "none",
                 "--target", "x86_64-unknown-linux-gnu", "--format", "{p}")
    crates = set()
    for line in tree.splitlines():
        name, version, *rest = line.split()
        if not any(r.startswith("(/") for r in rest):  # skip the workspace crates
            crates.add((name, version.lstrip("v")))
    return crates


def notice_files(name, source):  # (file, path inside the crate)
    files = sorted((f, f.relative_to(source)) for f in source.rglob("*")
                   if f.is_file() and NOTICE.match(f.name) and f.suffix not in SOURCE)
    return files or [(f, f.relative_to(VENDORED / name)) for f in sorted((VENDORED / name).glob("*"))]


def main(out):
    packages = {(p["name"], p["version"]): p for p in json.loads(cargo("metadata", "--format-version", "1"))["packages"]}
    out.mkdir(parents=True, exist_ok=True)
    lines, missing = [], []
    for name, version in sorted(linked_crates()):
        package = packages[(name, version)]
        files = notice_files(name, pathlib.Path(package["manifest_path"]).parent)
        if not files:
            missing.append(f"{name} {version}")
            continue
        for f, relative in files:
            target = out / f"{name}-{version}" / relative
            target.parent.mkdir(parents=True, exist_ok=True)
            shutil.copyfile(f, target)
        lines.append(f"{name} {version}: {package['license'] or 'see files'} ({package['repository'] or 'crates.io'})")
    if missing:
        sys.exit("crates without a license file: " + ", ".join(missing))
    (out / "README").write_text(
        "Oxilift links these Rust crates. Each folder holds the crate's license notices.\n\n"
        + "\n".join(lines) + "\n")


if __name__ == "__main__":
    main(pathlib.Path(sys.argv[1]))
