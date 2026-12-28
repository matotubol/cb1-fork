#!/usr/bin/python3
"""Exit this build without depending on Kodi's input or modal dialog state."""
import os
from pathlib import Path
import signal
import sys


def find_player(binary):
    candidates = []
    for path in Path("/proc").glob("[0-9]*"):
        try:
            if path.stat().st_uid != os.getuid() or not (path / "exe").samefile(binary):
                continue
            fd = os.pidfd_open(int(path.name))
            if not (path / "exe").samefile(binary):
                os.close(fd)
                continue
            if any(item.startswith(b"KODI_DRM_LEASE_FD=")
                   for item in (path / "environ").read_bytes().split(b"\0")):
                return fd
            candidates.append(fd)
        except (FileNotFoundError, ProcessLookupError, PermissionError):
            continue
    if len(candidates) > 1:
        raise SystemExit("Multiple desktop instances are open. Close the intended window.")
    return candidates[0] if candidates else None


player = find_player(Path(sys.argv[1]))
if player is not None:
    try:
        signal.pidfd_send_signal(player, signal.SIGTERM)
    except ProcessLookupError:
        pass
    finally:
        os.close(player)
