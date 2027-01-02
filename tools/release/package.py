#!/usr/bin/env python3
# SPDX-License-Identifier: AGPL-3.0-or-later
# Copyright (C) 2026 the InkypaintMP contributors. Part of InkypaintMP.
"""Makes dist/InkypaintMP-<version>.zip, the mod as a launcher installs it, and dist/SHA256SUMS.

    cargo build --release --locked --manifest-path rust/Cargo.toml -p inkypaintmp-mod
    python tools/release/package.py [--linux libinkypaintmp_mod.so]

The mod's plugin for Windows is the one just built; `--linux` adds the one built on Linux. Inkypaint's runtime loads the
one of its system from `plugin/` (a `.dll` on Windows, a `.so` on Linux), so one archive serves both. The licence texts
of all that is in the mod are gathered from the packages themselves.
"""

import argparse
import hashlib
import json
from pathlib import Path
import re
import subprocess
import sys
import zipfile

ROOT = Path(__file__).resolve().parents[2]
NAME = "InkypaintMP"
# The mod's folder: what the launcher, plugins.txt and the settings file call it.
MOD = "inkypaintmp"
TARGET = "x86_64-pc-windows-msvc"
LICENCE = re.compile(r"^(LICEN[CS]E|COPYING|COPYRIGHT|UNLICENSE|NOTICE)", re.I)


def cargo(*args: str) -> str:
    done = subprocess.run(["cargo", *args, "--locked", "--manifest-path", str(ROOT / "rust/Cargo.toml")],
                          capture_output=True, text=True, encoding="utf-8")
    if done.returncode:
        sys.exit(f"cargo {args[0]}: {done.stderr}")
    return done.stdout


def licences() -> str:
    """What each package in the mod says of its licence. Fails when one has no text."""
    packages = {(p["name"], p["version"]): p for p in json.loads(cargo("metadata", "--format-version", "1"))["packages"]}
    tree = cargo("tree", "-q", "-p", "inkypaintmp-mod", "--target", TARGET, "-e", "normal,no-proc-macro", "--prefix", "none", "-f", "{p}")
    inside = sorted({tuple(line.split()[:2]) for line in tree.splitlines() if line.strip()})
    out = ["The mod is made of these packages, each under a licence of its own. The mod's own is in LICENSE.txt and NOTICE.md.\n"]
    for name, version in inside:
        if name.startswith("inkypaintmp"):
            continue
        p = packages[(name, version.lstrip("v"))]
        folder = Path(p["manifest_path"]).parent
        # A package of a workspace often keeps its licence further up.
        for place in (folder, folder.parent, folder.parent.parent):
            files = sorted(f for f in place.iterdir() if f.is_file() and LICENCE.match(f.name))
            if files:
                break
        said = p["license"] or f"see {p['license_file']}"
        if not files:
            sys.exit(f"{name} {version} ({said}) has no licence text")
        out.append(f"{'=' * 100}\n{name} {version}: {said}\n{'=' * 100}\n")
        out += [f"--- {f.name}\n{f.read_text('utf-8', 'replace').strip()}\n" for f in files]
    return "\n".join(out)


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--linux", type=Path, help="the plugin built for Linux, libinkypaintmp_mod.so")
    args = parser.parse_args()
    version = (ROOT / "VERSION").read_text("utf-8").strip()
    if f'version = "{version}"' not in (ROOT / "rust/Cargo.toml").read_text("utf-8"):
        sys.exit(f"rust/Cargo.toml has another version than VERSION, {version}")
    library = ROOT / "rust/target/release/inkypaintmp_mod.dll"
    files = {
        "mod.json": (json.dumps({"id": MOD, "name": NAME, "version": version}) + "\n").encode(),
        "plugin/inkypaintmp_mod.dll": library.read_bytes(),
        "LICENSE.txt": (ROOT / "LICENSE").read_bytes(),
        "NOTICE.md": (ROOT / "NOTICE.md").read_bytes(),
        "LICENSES.txt": licences().encode(),
    }
    if args.linux:
        files["plugin/libinkypaintmp_mod.so"] = args.linux.read_bytes()
    dist = ROOT / "dist"
    dist.mkdir(exist_ok=True)
    target = dist / f"{NAME}-{version}.zip"
    with zipfile.ZipFile(target, "w", zipfile.ZIP_DEFLATED, compresslevel=9) as z:
        for name, data in files.items():
            info = zipfile.ZipInfo(f"{MOD}/{name}", (2026, 1, 1, 0, 0, 0))
            info.compress_type = zipfile.ZIP_DEFLATED
            info.create_system = 3  # Unix: unzip programs take the modes below only from such a zip
            info.external_attr = (0o755 if name.endswith(".so") else 0o644) << 16
            z.writestr(info, data)
    digest = hashlib.sha256(target.read_bytes()).hexdigest()
    (dist / "SHA256SUMS").write_text(f"{digest}  {target.name}\n", "utf-8", newline="\n")
    print(f"{target}: {target.stat().st_size} bytes, SHA-256 {digest}")


if __name__ == "__main__":
    main()
