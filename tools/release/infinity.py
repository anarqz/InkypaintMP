#!/usr/bin/env python3
# SPDX-License-Identifier: AGPL-3.0-or-later
# Copyright (C) 2026 the InkypaintMP contributors. Part of InkypaintMP.
"""Writes infinity.json, which tells the Infinity Launcher which Inkypaint goes with the mod and how both are installed.

    python tools/release/infinity.py <Inkypaint's release zip> --tag <its tag> [--linux <its Linux AppImage>]

Run it when the mod goes with a new Inkypaint, and commit the result. What it says of the zip is read from the zip itself, and
how the game is set up and started from the recomplauncher.json in there. That one names the Windows zip's files; the Linux
AppImage, unpacked, has the same names at its top (links: inkypaint, nxnative/, toolchain/), but for its programs' names,
which for_every_system adds.
"""

import argparse
import hashlib
import json
from pathlib import Path
import zipfile

ROOT = Path(__file__).resolve().parents[2]
TOP = "Inkypaint/"


def for_every_system(recomp: dict) -> dict:
    """The recomplauncher.json of the Windows zip, for Linux too: each program's name there beside the Windows one, and
    the files setup leaves named with Infinity's {exe} (".exe" on Windows, nothing elsewhere)."""
    for step in (recomp.get("prepare"), recomp.get("start")):
        if not step:
            continue
        programs = step["program"]
        step["program"] = programs + [p[: -len(".exe")] + ("3" if p.endswith("python.exe") else "") for p in programs
                                      if p.endswith(".exe") and p[: -len(".exe")] not in programs]
    if recomp.get("prepare", {}).get("done"):
        recomp["prepare"]["done"] = [d[: -len(".exe")] + "{exe}" if d.endswith(".exe") else d for d in recomp["prepare"]["done"]]
    system = recomp.setdefault("system", {})
    if "windows" in system and "linux" not in system:
        system["linux"] = {k: v for k, v in system["windows"].items() if k != "version"}
    return recomp


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("zip", type=Path)
    parser.add_argument("--tag", required=True)
    parser.add_argument("--linux", type=Path, help="the release's Linux AppImage, Inkypaint-<version>-Linux-x86_64.AppImage")
    a = parser.parse_args()
    with zipfile.ZipFile(a.zip) as z:
        recomp = json.loads(z.read(TOP + "recomplauncher.json"))
        version = z.read(TOP + "VERSION").decode().strip()
    recomp.pop("$schema", None)
    recomp = for_every_system(recomp)
    with a.zip.open("rb") as f:
        digest = hashlib.file_digest(f, "sha256").hexdigest()
    packages = {
        "windows-x64": [{
            "repo": "anarqz/Inkypaint", "tag": a.tag, "name": a.zip.name, "size": a.zip.stat().st_size, "sha256": digest,
            "strip": TOP, "avx2": True,
        }],
    }
    if a.linux:
        with a.linux.open("rb") as f:
            linux = hashlib.file_digest(f, "sha256").hexdigest()
        packages["linux-x64"] = [{
            "repo": "anarqz/Inkypaint", "tag": a.tag, "name": a.linux.name, "size": a.linux.stat().st_size, "sha256": linux,
            "strip": "", "avx2": True,
        }]
    said = {
        "format": 1,
        "name": "Splatoon 3",
        "about": "InkypaintMP takes Inkypaint online: the plaza, the lobby and private battles with your friends on Infinity, "
                 "on the official server or on one that you run yourself.",
        "stage": "beta",
        "channel": "fork",
        "accent": "#e6ff3c",
        "tile_seed": "#5",
        "credits": "LinkSol Network and the contributors of Inkypaint",
        "repo": "anarqz/Inkypaint",
        "version": version,
        "version_file": "VERSION",
        "disk_bytes": 30 << 30,
        "memory_bytes": 16 << 30,
        "setup_minutes": 60,
        "update_rebuilds": False,  # the game as it was built keeps working with a new launcher and new scripts
        "packages": packages,
        # "Open Inkypaint", behind the arrow beside Play: its own launcher, on the same folder and settings file.
        "front_end": {"program": ["inkypaint.exe", "inkypaint"], "args": ["--library", "{data}", "--allow-mod", "inkypaintmp"]},
        "recomp": recomp,
        "mod": {
            "id": "inkypaintmp",
            "name": "InkypaintMP",
            "repo": "anarqz/InkypaintMP",
            "mods_dir": "{data}/mods",
            "launch_args": ["--plugin", "inkypaintmp"],
            "needs_rebuild": False,
            "online": {"settings": "{data}/mod-settings/inkypaintmp.ini", "server_key": "server", "identity_key": "",
                       "beholder_key": "", "name_key": ""},
        },
    }
    out = ROOT / "infinity.json"
    out.write_text(json.dumps(said, indent=2, ensure_ascii=False) + "\n", "utf-8", newline="\n")
    print(f"{out}: Inkypaint {version}, {a.zip.name}, SHA-256 {digest}")


if __name__ == "__main__":
    main()
