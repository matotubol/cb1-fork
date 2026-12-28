#!/usr/bin/python3
"""Exclusive TV session on a patched GNOME/AMDGPU system."""
import fcntl
import os
from pathlib import Path
import signal
import socket
import subprocess
import sys
import time

# Isolated mode excludes the working directory. Load the sibling helper only.
sys.path.insert(0, str(Path(__file__).resolve().parent))
from hdr_session import Gio, GLib, SERVICE, PATH, snapshot, apply, plan

BROKER = Path(__file__).resolve().with_name("lease")


def configurations(state):
    serial, outputs, layout, props = state
    tvs = [name for name, (spec, _, _) in outputs.items()
           if name.startswith("HDMI-") and spec[1:3] == ("GSM", "LG TV SSCR2")]
    if len(tvs) != 1 or len(layout) != 2 or len(outputs) != 2:
        raise ValueError("Expected the LG and one separate control monitor")
    tv = tvs[0]
    control = next(name for name in outputs if name != tv)
    spec, _, settings = outputs[tv]
    restore = plan(state, tv, settings["color-mode"])
    if not restore:
        raise ValueError("Cannot preserve this desktop layout")
    _, logical, options = restore
    _, _, scale, transform, _, devices = next(m for m in logical if m[5][0][0] == control)
    lease = (serial, [(0, 0, scale, transform, True, devices)],
             {**options, "monitors-for-lease": GLib.Variant("a(ssss)", [spec])})
    return tv, control, lease, restore


def handoff():
    # The existing broker supervises this process until the renderer has
    # closed its scanout buffers. EOF also handles an unexpected player exit.
    with socket.socket(fileno=0) as channel:
        socket.send_fds(channel, [b"D"], [int(os.environ["VE_DRM_LEASE_FD"])])
        channel.recv(1)
    return 0


def run(bus, command):
    initial = snapshot(bus)
    tv, control, lease, restore = configurations(initial)
    if command[0] == "--auto":
        if command[1:] != [tv]:
            raise ValueError("Selected screen is not the Dolby Vision TV")
        command = [sys.executable, "-IB", __file__, "--handoff"]
    # Reject ordinary drivers before touching GNOME's layout.
    subprocess.run([BROKER, "--check", tv], check=True)
    env = dict(os.environ, VE_DISPLAY=control, VE_DESKTOP_HDR="manual")
    try:
        apply(bus, lease)
        return subprocess.run([BROKER, tv, *command], env=env).returncode
    finally:
        for pause in (0, .3, 1):
            time.sleep(pause)
            try:
                now = snapshot(bus)
                if now[2] == initial[2] and set(now[1]) == set(initial[1]):
                    break
                if control not in now[1] or now[1][control][0] != initial[1][control][0]:
                    raise ValueError("Control monitor changed. Check GNOME Displays.")
                apply(bus, (now[0], *restore[1:]))
                if snapshot(bus)[2] == initial[2]:
                    break
            except GLib.Error:
                continue
        else:
            raise ValueError("Could not verify display restoration. Check GNOME Displays.")


def main():
    if sys.argv[1:] == ["--handoff"]:
        return handoff()
    if len(sys.argv) < 2:
        raise ValueError("Launch via ./play --dolby")
    signal.signal(signal.SIGHUP, signal.SIG_IGN)
    signal.signal(signal.SIGTERM, signal.SIG_IGN)
    signal.signal(signal.SIGINT, signal.SIG_IGN)
    lock = Path(os.environ["XDG_RUNTIME_DIR"]) / "videoengine-hdr.lock"
    with lock.open("a") as stream:
        fcntl.flock(stream, fcntl.LOCK_EX | fcntl.LOCK_NB)
        bus = Gio.DBusProxy.new_for_bus_sync(Gio.BusType.SESSION,
            Gio.DBusProxyFlags.DO_NOT_AUTO_START, None, SERVICE, PATH, SERVICE, None)
        bus.set_default_timeout(3000)
        return run(bus, sys.argv[1:])


if __name__ == "__main__":
    try:
        sys.exit(main())
    except subprocess.CalledProcessError:
        sys.exit("TV-led Dolby Vision unavailable. Run ./platform/linux/check-output")
    except (OSError, GLib.Error, ValueError, KeyError) as error:
        sys.exit(str(error))
