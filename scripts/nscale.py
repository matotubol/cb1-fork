"""Provision CroqueMr's public NScale v1.0 separately from LibreELEC's private bundle."""
import hashlib
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile

from sources import ROOT, checkout

REVISION = '9a8904a6e84a26f80559425485111af62c0df38d'


def provision(build):
    source = checkout('CB1-NScale', REVISION)
    base = build / 'nscale'
    folder = base / 'external-upscalers'

    def blob(name):
        # Read only committed assets, never an edited checkout or a cached .pyc.
        return subprocess.check_output(['git', '-C', source, 'show', f'{REVISION}:{name}'])

    def install(name, data):
        path = folder / name
        path.parent.mkdir(parents=True, exist_ok=True)
        if path.is_file() and not path.is_symlink() and path.read_bytes() == data:
            return
        with tempfile.NamedTemporaryFile(dir=path.parent, delete=False) as out:
            out.write(data)
        os.replace(out.name, path)

    manifest = blob('models/manifest.json')
    for model in json.loads(manifest)['models']:
        data = blob(model['shader'])
        if hashlib.sha256(data).hexdigest() != model['shader_sha256']:
            sys.exit('NScale shader checksum mismatch')
        install(model['shader'], data)
    install('models/manifest.json', manifest)
    for name in ('LICENSE', 'NOTICE.md', 'PORTING.md', 'nscale_geometry.py'):
        install(name, blob(name))
    install('specialize.py', (ROOT / 'platform/linux/kodi/specialize.py').read_bytes())
    slots = [dict(id=23, label='CB1 NScale', signals=[0, 1]),
             dict(id=24, label='CB1 NScale Fast', signals=[0, 1])]
    install('manifest.json', json.dumps(dict(api=1, slots=slots)).encode())


if __name__ == '__main__':
    os.umask(0o077)
    provision(Path(sys.argv[1]))
