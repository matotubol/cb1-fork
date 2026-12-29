"""Translate Kodi's external-upscaler request into a CB1 NScale geometry."""
from pathlib import Path
import runpy
import sys

method, signal, sw, sh, tw, th, x, y, w, h, texture, storage = map(int, sys.argv[1:])
geometry = runpy.run_path(str(Path(__file__).with_name('nscale_geometry.py')))
plan = geometry['select']({23: 'nscale', 24: 'nscale-fast'}[method],
                          {0: 'SDR', 1: 'HDR10'}[signal], (sw, sh), (tw, th),
                          crop=(x, y, w, h))
if plan is not None:
    plan.check_limits(texture, storage)
    sys.stdout.buffer.write(geometry['specialize'](plan))
