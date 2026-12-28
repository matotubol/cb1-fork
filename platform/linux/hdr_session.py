#!/usr/bin/python3
"""Temporarily use BT.2100 on the selected LG while the player holds stdin."""
import fcntl
import os
import signal
import sys
import time
from gi.repository import Gio, GLib

SERVICE = "org.gnome.Mutter.DisplayConfig"
PATH = "/org/gnome/Mutter/DisplayConfig"


def snapshot(bus):
    serial, monitors, layout, properties = bus.GetCurrentState()
    outputs = {}
    for spec, modes, props in monitors:
        active = next((mode[0] for mode in modes if mode[-1].get("is-current")), None)
        if active:
            outputs[spec[0]] = (tuple(spec), active, props)
    return serial, outputs, layout, properties


def plan(state, name, color):
    serial, outputs, layout, properties = state
    if properties.get("monitors-for-lease") or not outputs.get(name):
        return None
    spec, _, props = outputs[name]
    if spec[1:3] != ("GSM", "LG TV SSCR2") or 1 not in props.get("supported-color-modes", ()):
        return None
    logical = []
    for x, y, scale, transform, primary, monitors, _ in layout:
        if len(monitors) != 1:
            return None
        connector = monitors[0][0]
        _, mode, settings = outputs[connector]
        if settings.get("is-underscanning"):
            return None
        options = {key: GLib.Variant("u", settings[key]) for key in
                   ("color-mode", "rgb-range") if key in settings}
        if connector == name:
            options["color-mode"] = GLib.Variant("u", color)
        logical.append((x, y, scale, transform, primary, [(connector, mode, options)]))
    opts = {"layout-mode": GLib.Variant("u", properties["layout-mode"])}
    return serial, logical, opts


def apply(bus, config):
    serial, monitors, options = config
    for method in (0, 1):  # Verify, then TEMPORARY. Never write monitors.xml.
        params = GLib.Variant("(uua(iiduba(ssa{sv}))a{sv})", (serial, method, monitors, options))
        bus.call_sync("ApplyMonitorsConfig", params, Gio.DBusCallFlags.NONE, 3000, None)


def session(bus, name):
    state = snapshot(bus)
    config = plan(state, name, 1)
    if not config:
        return
    spec, _, props = state[1][name]
    previous = props.get("color-mode")
    if previous not in (0, 2):
        return
    try:
        apply(bus, config)
        print("VideoEngine: temporary BT.2100 on", name, file=sys.stderr, flush=True)
        sys.stdin.buffer.read(1)
    finally:
        # Preserve subsequent user layout changes. Never touch a replacement TV
        # on the same connector or overwrite a mode the user already changed.
        for delay in (0, .2, .5):
            time.sleep(delay)
            try:
                current = snapshot(bus)
                output = current[1].get(name)
                if not output or output[0] != spec or output[2].get("color-mode") != 1:
                    return
                restore = plan(current, name, previous)
                if not restore:
                    break
                apply(bus, restore)
                if snapshot(bus)[1][name][2].get("color-mode") == previous:
                    print("VideoEngine: restored", name, file=sys.stderr, flush=True)
                    return
            except GLib.Error:
                continue
        print("VideoEngine: could not verify display restoration", file=sys.stderr)


def main():
    if len(sys.argv) != 2 or not sys.argv[1].startswith("HDMI-"):
        return
    signal.signal(signal.SIGHUP, signal.SIG_IGN)
    signal.signal(signal.SIGTERM, signal.SIG_IGN)
    signal.signal(signal.SIGINT, signal.SIG_IGN)
    with open(os.path.join(os.environ["XDG_RUNTIME_DIR"], "videoengine-hdr.lock"), "a") as lock:
        try:
            fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
        except BlockingIOError:
            return
        bus = Gio.DBusProxy.new_for_bus_sync(Gio.BusType.SESSION,
            Gio.DBusProxyFlags.DO_NOT_AUTO_START, None, SERVICE, PATH, SERVICE, None)
        bus.set_default_timeout(3000)
        if bus.get_name_owner():
            session(bus, sys.argv[1])


if __name__ == "__main__":
    try:
        main()
    except (GLib.Error, OSError, KeyError):
        print("VideoEngine: desktop HDR switch unavailable", file=sys.stderr)
