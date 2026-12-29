#!/usr/bin/env python3
"""Materialize one matched set. Never rebase an existing checkout."""
import hashlib
import json
import os
from pathlib import Path
import re
import subprocess
import sys
import tempfile

ROOT = Path(__file__).resolve().parents[1]


def git(folder, *args):
    return subprocess.check_output(["git", "-C", folder, *args], text=True).strip()


# Generic x86-64 package recipes select the actual source archives.
RECIPES = {
    "CB1": ("multimedia/cb1-engine", "PKG_VERSION"),
    "Kodi": ("mediacenter/kodi", "CB1_KODI_SOURCE_COMMIT"),
    "FFmpeg": ("multimedia/ffmpeg", "CB1_FFMPEG_SOURCE_COMMIT"),
    "libbluray": ("multimedia/libbluray", "CB1_BLURAY_SOURCE_COMMIT"),
    "libplacebo": ("addons/addon-depends/multimedia-tools-depends/libplacebo",
                   "CB1_PLACEBO_SOURCE_COMMIT"),
}


def pins(le, release):
    """Read one integration commit without checking out or executing its recipes."""
    if not re.fullmatch("[0-9a-f]{40}", release):
        raise SystemExit("Invalid LibreELEC revision")

    def read(name):
        return subprocess.check_output(["git", "-C", le, "show", f"{release}:{name}"])

    lock = json.loads(read("config/cb1-source-lock.json"))

    def checked(name):
        data = read(name)
        if hashlib.sha256(data).hexdigest() != lock["integration_files"].get(name):
            raise SystemExit(f"CB1 source lock mismatch for {name} at {release}")
        return data

    versions = json.loads(checked("config/cb1-versions.json"))
    for name, (directory, variable) in RECIPES.items():
        recipe = checked(f"packages/{directory}/package.mk").decode()
        commits = re.findall(rf'^ *{variable}="([0-9a-f]{{40}})" *$', recipe, re.M)
        field = "revision" if name == "CB1" else "source_revision"
        if commits != [versions[name][field]]:
            raise SystemExit(f"{name} recipe disagrees with cb1-versions.json at {release}")
    return versions


def components(versions):
    return {
        "CB1": versions["CB1"]["revision"],
        "xbmc": versions["Kodi"]["source_revision"],
        "FFmpeg": versions["FFmpeg"]["source_revision"],
        "libplacebo": versions["libplacebo"]["source_revision"],
        "libbluray-cb1": versions["libbluray"]["source_revision"],
    }


def patched_tree(kodi, revision, patches):
    """Compute a Git tree without changing the developer's checkout or index."""
    if not re.fullmatch("[0-9a-f]{40}", revision):
        raise SystemExit("Invalid Kodi revision")
    with tempfile.TemporaryDirectory(dir=ROOT / "target") as tmp:
        env = dict(os.environ, GIT_INDEX_FILE=str(Path(tmp) / "index"))

        def index(*args):
            return subprocess.check_output(
                ["git", "-C", kodi, *args], env=env, text=True
            ).strip()

        index("read-tree", revision)
        for patch in patches:
            if patch.stat().st_size:
                index("apply", "--cached", patch)
        return index("write-tree")


def verify_kodi(kodi, revision, build=None):
    expected = patched_tree(kodi, revision, sorted((ROOT / "patches").glob("*.patch")))
    if build is None:
        matches = not subprocess.run(
            ["git", "-C", kodi, "diff", "--quiet", expected, "--"]
        ).returncode
    else:
        recorded = (build / "kodi.rev").read_text().strip()
        matches = patched_tree(kodi, recorded, [build / "kodi-local.diff"]) == expected
    if not matches:
        subject = build or kodi
        raise SystemExit(f"{subject} differs from Kodi {revision} plus patches/. "
                         "Review the differences before building or switching.")


def verify_build(release):
    build = ROOT / "target" / release
    le = build / "src/libreelec-CB1"
    refs = components(pins(le, release))
    verify_kodi(ROOT.parent / "cb1-xbmc", refs.pop("xbmc"), build)
    for project, revision in {"libreelec-CB1": release, **refs}.items():
        if git(build / "src" / project, "rev-parse", "HEAD") != revision:
            raise SystemExit(f"Wrong {project} source for {release}")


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
    if project != "xbmc" and git(dst, "status", "--porcelain", "--untracked-files=no"):
        raise SystemExit(f"Local changes in pinned source {dst}. Review before building.")
    return dst


def main():
    release = sys.argv[1] if len(sys.argv) > 1 else (ROOT / "libreelec.rev").read_text().strip()
    le = checkout("libreelec-CB1", release)
    refs = {"libreelec-CB1": release, **components(pins(le, release))}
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
        if project == "xbmc":
            verify_kodi(src, revision)
        print(f"{project:18} {git(src, 'rev-parse', 'HEAD')}")


if __name__ == "__main__":
    main()
