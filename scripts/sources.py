#!/usr/bin/env python3
"""Materialize one matched set. Never rebase an existing checkout."""
import json
from pathlib import Path
import re
import subprocess
import sys

ROOT = Path(__file__).resolve().parents[1]


def git(folder, *args):
    return subprocess.check_output(["git", "-C", folder, *args], text=True).strip()


def checkout(project, revision):
    if not re.fullmatch("[0-9a-f]{40}", revision):
        raise SystemExit(f"Invalid revision for {project}")
    dst = ROOT.parent / "cb1-xbmc" if project == "xbmc" else ROOT / "local/src" / project / revision
    if not (dst / ".git").exists():
        if dst.exists() and (not dst.is_dir() or any(dst.iterdir())):
            raise SystemExit(f"Cannot initialize a checkout in nonempty {dst}")
        dst.mkdir(parents=True, exist_ok=True)
        git(dst, "init", "-q")
        git(dst, "remote", "add", "upstream", f"https://github.com/CroqueMr/{project}.git")
    if not (dst / git(dst, "rev-parse", "--git-path", "index")).exists():
        git(dst, "fetch", "--depth=1", "upstream", revision)
        if project == "xbmc":
            git(dst, "checkout", "-q", "-b", "stream-cinema/local", revision)
        else:
            git(dst, "checkout", "-q", "--detach", revision)
    if git(dst, "rev-parse", "HEAD") != revision:
        if project != "xbmc" or subprocess.run(
            ["git", "-C", dst, "merge-base", "--is-ancestor", revision, "HEAD"]
        ).returncode:
            raise SystemExit(f"{dst} needs review. Expected base {revision}. No checkout was switched.")
    return dst


def main():
    release = sys.argv[1] if len(sys.argv) > 1 else (ROOT / "libreelec.rev").read_text().strip()
    le = checkout("libreelec-CB1", release)
    pins = json.loads((le / "config/cb1-versions.json").read_text())
    refs = {"libreelec-CB1": release, "CB1": pins["CB1"]["revision"]}
    for name, key in [("xbmc", "Kodi"), ("FFmpeg", "FFmpeg"),
                      ("libplacebo", "libplacebo"), ("libbluray-cb1", "libbluray")]:
        refs[name] = pins[key]["source_revision"]
    tree = ROOT / "target" / release / "src"
    tree.mkdir(parents=True, exist_ok=True)
    for project, revision in refs.items():
        src = checkout(project, revision)
        link = tree / project
        if not link.is_symlink() and not link.exists():
            link.symlink_to(src.relative_to(tree, walk_up=True), target_is_directory=True)
        if link.resolve() != src.resolve():
            raise SystemExit(f"Wrong source link: {link}")
        if project == "xbmc" and git(src, "rev-parse", "HEAD") == revision:
            for patch in sorted((ROOT / "patches").glob("*.patch")):
                args = ["git", "-C", src, "apply", "--check", "--reverse", patch]
                if subprocess.run(args, stderr=subprocess.DEVNULL).returncode:
                    git(src, "apply", "--check", patch)
                    git(src, "apply", patch)
        print(f"{project:18} {git(src, 'rev-parse', 'HEAD')}")


if __name__ == "__main__":
    main()
