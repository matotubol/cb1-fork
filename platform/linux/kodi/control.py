#!/usr/bin/python3
"""Keep keyboard focus on GNOME while Kodi owns only the leased TV."""
import os
import signal
import socket
import subprocess
import sys

lease = int(os.environ.pop("VE_DRM_LEASE_FD"))
if lease < 3:
    raise SystemExit("Expected a display lease from the VideoEngine broker")
os.set_inheritable(lease, False)

import gi
gi.require_version("Gtk", "4.0")
gi.require_version("Gdk", "4.0")
from gi.repository import Gdk, GLib, GLibUnix, Gtk

sys.path.insert(0, os.environ["KODI_BIN_HOME"])
from xbmcclient import PacketBUTTON

REMOTE = ("127.0.0.1", 19777)


def main():
    if not Gdk.Display.get_default():
        raise SystemExit("GNOME control display unavailable")
    # Do not silently dispatch controls to another Kodi instance.
    with socket.socket(socket.AF_INET, socket.SOCK_DGRAM) as probe:
        probe.bind(REMOTE)
    GLib.set_prgname(os.environ["KODI_DESKTOP_ID"])
    GLib.set_application_name('Stream Cinema')
    window = Gtk.Window(title="Stream Cinema · LG TV")
    layout = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=12)
    for edge in ("top", "bottom", "start", "end"):
        getattr(layout, "set_margin_" + edge)(18)
    layout.append(Gtk.Label(label="Ovládanie televízora LG · šípky a Enter"))
    keys = Gtk.EventControllerKey()
    keys.set_propagation_phase(Gtk.PropagationPhase.CAPTURE)
    window.add_controller(keys)
    sock = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)

    def send(key):
        PacketBUTTON(repeat=0, down=1, queue=1, map_name="KB",
                     button_name=key).send(sock, REMOTE, uid=0)

    def key_pressed(controller, keyval, code, state):
        if keyval in (Gdk.KEY_q, Gdk.KEY_Q) and state & Gdk.ModifierType.CONTROL_MASK:
            return stop()
        if keyval in (Gdk.KEY_s, Gdk.KEY_S) and state & Gdk.ModifierType.ALT_MASK:
            send("setup")
            return True
        if state & (Gdk.ModifierType.ALT_MASK | Gdk.ModifierType.CONTROL_MASK |
                    Gdk.ModifierType.SUPER_MASK):
            return False
        key = (Gdk.keyval_name(keyval) or "").lower()
        key = {"return": "enter", "kp_enter": "enter", "page_up": "pageup",
               "page_down": "pagedown", "escape": "escape"}.get(key, key)
        if key and (len(key) == 1 or key in {
                "up", "down", "left", "right", "space", "enter", "backspace",
                "escape", "pageup", "pagedown", "tab", "home", "end", "delete",
                "f1", "f2", "f3", "f4"}):
            send(key)
            return True
        return False

    keys.connect("key-pressed", key_pressed)
    for row in [[("←", "left"), ("↑", "up"), ("OK", "enter"), ("↓", "down"), ("→", "right")],
                [("Späť", "backspace"), ("Prehrať / Pauza", "space")],
                [("Stop · F1", "f1"), ("Info · F2", "f2"), ("Titulky · F3", "f3"),
                 ("Nastavenia Kodi · F4", "f4")]]:
        buttons = Gtk.Box(spacing=6)
        for label, key in row:
            button = Gtk.Button(label=label, hexpand=True)
            button.connect("clicked", lambda _, k=key: send(k))
            buttons.append(button)
        layout.append(buttons)
    close = Gtk.Button(label="Ukončiť a vrátiť TV do GNOME  ·  Ctrl+Q")
    layout.append(close)
    window.set_child(layout)
    loop = GLib.MainLoop()
    env = os.environ.copy()
    for name in ("DISPLAY", "WAYLAND_DISPLAY", "WAYLAND_SOCKET"):
        env.pop(name, None)
    env["LD_LIBRARY_PATH"] = env.pop("VE_KODI_LIBS")
    env["KODI_DRM_LEASE_FD"] = str(lease)
    proc = subprocess.Popen([*sys.argv[1:], "--windowing=gbm", "--audio-backend=alsa", "-fs"],
                            pass_fds=(lease,), env=env)
    os.close(lease)

    def stop(*args):
        loop.quit()
        return True

    def poll():
        if proc.poll() is not None:
            loop.quit()
            return False
        return True

    try:
        window.connect("close-request", stop)
        close.connect("clicked", stop)
        for sig in (signal.SIGTERM, signal.SIGHUP, signal.SIGINT):
            GLibUnix.signal_add(GLib.PRIORITY_HIGH, sig, stop)
        GLib.timeout_add(200, poll)
        window.present()
        loop.run()
    finally:
        if proc.poll() is None:
            proc.terminate()
            try:
                proc.wait(timeout=4)
            except subprocess.TimeoutExpired:
                proc.kill()
                proc.wait()
        sock.close()
    # Both the remote and ./kodi --quit use SIGTERM, which Kodi reports
    # as EXITCODE_RESTARTAPP. The session ends when it releases the TV.
    return 0 if proc.returncode == 65 else proc.returncode


if __name__ == "__main__":
    sys.exit(main())
