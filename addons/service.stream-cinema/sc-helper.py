"""VideoEngine SC Helper launcher, adapted to the local Kodi service."""
import hashlib
import os
from pathlib import Path
import platform
import signal
import sys
import tempfile
import urllib.request
import zipfile

BASE = "https://cder.sk/addons/k19/"
ADDON = "service.sc.helper"
MODULE = "_core-1.22.1-cp314-linux_x86_64.dat"
FILES = {
    "helper.zip": (f"{ADDON}/{ADDON}-1.22.1.zip",
                   "d921c281eb7012d67cf0789ae8074ba20859d5c5e2059d4fb3ad7475e568aab7"),
    MODULE: (f"dat/{MODULE}",
             "75a9fc0c8d1a46e18bc4f09a7ec3191b31c02ceaac750b50dda0cc49388c2ddb"),
}


def verify(root):
    for name, (_, digest) in FILES.items():
        if hashlib.sha256((root / name).read_bytes()).hexdigest() != digest:
            raise SystemExit("SC Helper package failed verification")


def install(root):
    root.mkdir(mode=0o700, parents=True, exist_ok=True)
    for name, (path, digest) in FILES.items():
        dest = root / name
        if dest.exists() and hashlib.sha256(dest.read_bytes()).hexdigest() == digest:
            continue
        req = urllib.request.Request(BASE + path, headers={"User-Agent": "Kodi/service.sc.helper"})
        with urllib.request.urlopen(req, timeout=15) as response:
            data = response.read(2**20)
        if hashlib.sha256(data).hexdigest() != digest:
            raise SystemExit("SC Helper download does not match the pinned release")
        with tempfile.NamedTemporaryFile(dir=root, delete=False) as tmp:
            tmp.write(data)
        os.replace(tmp.name, dest)
    verify(root)


def serve():
    signal.alarm(12)
    root = Path("/package")
    verify(root)
    work = Path("/tmp/helper")
    lib = work / "resources/lib"
    lib.mkdir(parents=True)
    with zipfile.ZipFile(root / "helper.zip") as archive:
        for name in ("addon.xml", "service.py", "resources/lib/__init__.py"):
            (work / name).write_bytes(archive.read(f"{ADDON}/{name}"))
    (lib / MODULE).write_bytes((root / MODULE).read_bytes())
    # Only the readiness port may be written to the parent pipe.
    ready = os.dup(1)
    os.dup2(2, 1)
    os.chdir(work)
    sys.path.insert(0, str(work))

    def local_only(event, args):
        if event == "urllib.Request":
            raise RuntimeError("Unexpected fallback download during import")

    # The upstream loader can download an alternate module on import failure.
    # Require the verified native module and stop if it cannot load.
    loading = True
    sys.addaudithook(lambda event, args: local_only(event, args) if loading else None)
    import service
    loading = False
    server, manager = service.start_server(port=0)
    try:
        host, port = server.server_address
        if host != "127.0.0.1" or not 0 < port <= 65535:
            raise SystemExit("Expected loopback listener")
        os.write(ready, f"{port}\n".encode("ascii"))
        os.close(ready)
        signal.alarm(0)
        sys.stdin.buffer.read(1)
    finally:
        service._teardown(server, manager)


def main():
    os.umask(0o077)
    if sys.version_info[:2] != (3, 14) or platform.machine() != "x86_64":
        raise SystemExit("SC Helper requires x86-64 Python 3.14")
    if sys.argv[1:] == ["--serve"]:
        serve()
        return
    script = Path(__file__).resolve()
    # Keep provider code separate from the profile and never mount the latter.
    root = Path(os.environ["SC_DATA"]) / "sc-helper"
    if not root.is_absolute() or root.is_symlink():
        raise SystemExit("Expected a private Stream Cinema directory")
    # Bound a stalled download before the sandbox's own startup timer.
    signal.alarm(45)
    if not all((root / name).exists() for name in FILES):
        install(root)
    verify(root)
    signal.alarm(0)
    os.execv("/usr/bin/bwrap", [
        "bwrap", "--die-with-parent", "--unshare-pid", "--unshare-ipc",
        "--unshare-uts", "--new-session", "--clearenv", "--cap-drop", "ALL",
        "--ro-bind", "/usr", "/usr", "--symlink", "usr/lib", "/lib",
        "--symlink", "usr/lib64", "/lib64", "--proc", "/proc", "--dev", "/dev",
        "--tmpfs", "/tmp", "--setenv", "HOME", "/tmp",
        "--ro-bind", "/etc/resolv.conf", "/etc/resolv.conf",
        "--ro-bind", "/etc/hosts", "/etc/hosts",
        "--ro-bind", "/etc/ssl/certs", "/etc/ssl/certs",
        "--dir", "/package",
        "--ro-bind", str(root / "helper.zip"), "/package/helper.zip",
        "--ro-bind", str(root / MODULE), f"/package/{MODULE}",
        "--ro-bind", str(script), "/launch.py",
        "--chdir", "/tmp", "/usr/bin/python3", "-IB", "/launch.py", "--serve",
    ])


if __name__ == "__main__":
    main()
