#!/usr/bin/python3
"""Exercise display policy and state restoration with in-memory D-Bus replies."""
import importlib.util
import io
from pathlib import Path
import subprocess
import sys
import unittest
from unittest.mock import patch

here = Path(__file__).resolve().parent
sys.path.insert(0, str(here))
import hdr_session as hdr
spec = importlib.util.spec_from_file_location("direct", here / "direct-session.py")
direct = importlib.util.module_from_spec(spec)
spec.loader.exec_module(direct)


class Bus:
    def __init__(self):
        self.tv = ("HDMI-1", "GSM", "LG TV SSCR2", "123")
        self.monitor = ("DP-3", "HPN", "HP 25mx", "456")
        self.layout = [(0, 0, 1., 0, True, [self.tv], {}),
                       (3840, 0, 1., 0, False, [self.monitor], {})]
        self.colors = {self.tv[0]: 0, self.monitor[0]: 2}
        self.writes = []

    def GetCurrentState(self):
        def display(spec, mode):
            return (spec, [(mode, 0, 0, 0., 0., [], {"is-current": True})],
                    {"color-mode": self.colors[spec[0]], "rgb-range": 1,
                     "supported-color-modes": [0, 2, 1]})
        return (7, [display(self.tv, "3840x2160@60.000"),
                    display(self.monitor, "1920x1080@60.000")],
                self.layout, {"layout-mode": 1})

    def call_sync(self, name, params, *args):
        serial, method, layout, opts = params.unpack()
        assert name == "ApplyMonitorsConfig" and method in (0, 1)
        assert serial == 7 and opts["layout-mode"] == 1
        if method == 1:
            self.writes.append(layout)
            for monitor in layout:
                connector, _, options = monitor[-1][0]
                self.colors[connector] = options["color-mode"]


class Policy(unittest.TestCase):
    def setUp(self):
        self.bus = Bus()

    def test_one_switch_and_restore(self):
        stream = io.TextIOWrapper(io.BytesIO())
        with patch.object(sys, "stdin", stream):
            hdr.session(self.bus, "HDMI-1")
        self.assertEqual(len(self.bus.writes), 2)
        for i, layout in enumerate(self.bus.writes):
            self.assertEqual(layout[0][-1][0][2]["color-mode"], 1 - i)
            self.assertEqual(layout[1][-1][0][2]["color-mode"], 2)
            self.assertEqual(layout[1][:5], (3840, 0, 1., 0, False))

    def test_no_touch(self):
        hdr.session(self.bus, "DP-3")
        self.bus.colors["HDMI-1"] = 1
        hdr.session(self.bus, "HDMI-1")
        self.assertFalse(self.bus.writes)

    def test_missing_driver(self):
        with patch.object(subprocess, "run", side_effect=subprocess.CalledProcessError(1, [])):
            with self.assertRaises(subprocess.CalledProcessError):
                direct.run(self.bus, ["player"])
        self.assertFalse(self.bus.writes)

    def test_auto_handoff(self):
        with patch.object(subprocess, "run", return_value=subprocess.CompletedProcess([], 0)) as run:
            self.assertEqual(direct.run(self.bus, ["--auto", "HDMI-1"]), 0)
        self.assertEqual(run.call_args_list[0].args[0][1:], ["--check", "HDMI-1"])
        self.assertEqual(run.call_args.args[0][-1], "--handoff")
        self.assertEqual(len(self.bus.writes), 1)

    def test_auto_rejects_another_display(self):
        with self.assertRaises(ValueError):
            direct.run(self.bus, ["--auto", "DP-3"])
        self.assertFalse(self.bus.writes)

    def test_lease_configuration(self):
        tv, monitor, lease, restore = direct.configurations(hdr.snapshot(self.bus))
        self.assertEqual((tv, monitor), ("HDMI-1", "DP-3"))
        self.assertEqual(lease[1][0][:5], (0, 0, 1., 0, True))
        self.assertEqual(lease[2]["monitors-for-lease"].unpack(), [self.bus.tv])
        self.assertEqual(restore[1][1][:2], (3840, 0))


unittest.main()
