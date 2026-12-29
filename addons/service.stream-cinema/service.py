"""One private worker per Kodi process. Only presentation data reaches the skin."""
import json
import os
from pathlib import Path
import select
import subprocess

import xbmc
import xbmcaddon
import xbmcgui
import xbmcvfs

from catalog import Catalog
from slovak import ERRORS, TEXT, message, plain

# Keep the stable viewer colors from VideoEngine's setup screen.
AVATARS = ('FF2368CD', 'FF078677', 'FFBC405A', 'FF794ACB',
           'FFB35820', 'FF437A2E', 'FF9F438F', 'FF1779A0')


class Worker:
    """The service runs outside the GUI thread. Never queue a second login."""

    def __init__(self, monitor):
        self.monitor = monitor
        self.process = None

    def request(self, action, **fields):
        if self.process is None:
            base = Path(xbmcaddon.Addon().getAddonInfo('path'))
            data = os.getenv('SC_DATA') or xbmcvfs.translatePath(
                xbmcaddon.Addon().getAddonInfo('profile'))
            args = [base / 'bin/stream-cinema', data]
            if os.getenv('SC_LEGACY'):
                args.append(os.environ['SC_LEGACY'])
            self.process = subprocess.Popen(
                args, env=dict(os.environ, SC_DATA=data),
                stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                stderr=subprocess.DEVNULL, close_fds=True)
        proc = self.process
        proc.stdin.write(json.dumps(dict(action=action, **fields)).encode() + b'\n')
        proc.stdin.flush()
        # A long network operation must never hold up Quit or the DRM lease.
        while not self.monitor.abortRequested():
            if select.select([proc.stdout], [], [], 0.1)[0]:
                line = proc.stdout.readline()
                if not line:
                    raise BrokenPipeError()
                return json.loads(line)
        raise InterruptedError()

    def close(self):
        if self.process is not None:
            proc, self.process = self.process, None
            try:
                proc.stdin.close()
                proc.wait(timeout=0.25)
            except (OSError, subprocess.TimeoutExpired):
                proc.kill()
                proc.wait()
            proc.stdout.close()


class Home:
    def __init__(self, monitor, worker):
        self.monitor = monitor
        self.worker = worker
        self.window = xbmcgui.Window(10000)
        self.username = self.password = ''
        self.screen = ''
        self.catalog = None
        for key, text in TEXT.items():
            self.put(key, text)

    def put(self, key, value=''):
        self.window.setProperty('sc.' + key, value)

    def get(self, key):
        return self.window.getProperty('sc.' + key)

    def focus(self, control):
        # Let the skin apply visibility changes before Kodi resolves focus.
        if not self.monitor.waitForAbort(0.08):
            self.window.setFocusId(control)

    def edit(self, field):
        # Kodi announces initial keyboard values. Always open an empty editor.
        keyboard = xbmc.Keyboard('', TEXT[field], field == 'password')
        keyboard.doModal()
        if not keyboard.isConfirmed():
            return
        value = keyboard.getText()
        if field == 'name':
            self.account('add', name=value)
        elif field == 'username':
            self.username = value.strip()
            self.put('user', plain(self.username))
            self.focus(102)
        else:
            self.password = value
            self.put('mask', '••••••••' if value else '')
            self.focus(103)

    def account(self, action, **fields):
        self.put('error')
        self.put('screen', 'loading')
        self.put('mask')
        self.password = ''
        reply = self.worker.request(action, **fields)
        fields.clear()
        self.show(reply)

    def show(self, reply):
        self.screen = reply['screen']
        self.put('error', message(reply))
        self.put('action')
        self.put('tab')
        self.put('wanted')
        self.put('viewer')
        self.put('status')
        self.put('hasitems')
        if self.catalog:
            self.catalog.clear()
            self.catalog = None
        control = 110
        if self.screen == 'login':
            control = 102 if self.username else 101
        else:
            self.username = ''
            self.put('user')
        if self.screen == 'profiles':
            rows = []
            for index, profile in enumerate(reply['profiles']):
                name = plain(profile['name'])
                row = xbmcgui.ListItem(label=name, label2=name[:1].upper(), offscreen=True)
                row.setProperty('index', str(index))
                row.setProperty('tint', AVATARS[profile['color']])
                rows.append(row)
            self.put('hasprofiles', 'yes' if rows else '')
            # A static provider lets native list clicks run the skin's
            # onclick action. Its items contain no provider identifiers.
            self.window.getControl(200).setStaticContent(rows)
            control = 200 if rows else 201
        elif self.screen == 'login' and self.get('hasprofiles'):
            self.window.getControl(200).setStaticContent([])
            self.put('hasprofiles')
        elif self.screen == 'catalog':
            self.catalog = Catalog(self)
            self.put('viewer', plain(reply['viewer']))
            self.put('wanted', 'movies')
            control = 301
        self.put('screen', self.screen)
        self.focus(control)

    def handle(self, action):
        if self.screen == 'login':
            if action in ('username', 'password'):
                self.edit(action)
            elif action == 'login':
                if not self.username or not self.password:
                    self.put('error', ERRORS['credentials'])
                    self.focus(102 if self.username else 101)
                    return
                self.account('login', username=self.username, password=self.password)
        elif action == 'retry' and self.screen in ('retry', 'error'):
            self.account('start' if self.screen == 'error' else 'retry')
        elif action == 'logout' and self.screen in ('profiles', 'retry'):
            self.account('logout')
        elif self.screen == 'profiles':
            if action == 'add':
                self.edit('name')
            elif action.startswith('select.') and action[7:].isdigit():
                self.account('select', index=int(action[7:]))

    def run(self):
        self.put('action')
        self.put('user')
        self.put('mask')
        self.put('screen', 'loading')
        action = 'start'
        while not self.monitor.abortRequested():
            try:
                if action == 'start':
                    self.account('start')
                elif self.catalog:
                    self.catalog.tick(action)
                elif action:
                    self.handle(action)
            except (OSError, ValueError, KeyError, RuntimeError) as error:
                if self.monitor.abortRequested():
                    break
                # Do not log request data, server responses or exception text.
                xbmc.log('Stream Cinema service failure: ' + type(error).__name__, xbmc.LOGERROR)
                self.worker.close()
                self.show({'screen': 'error', 'error': 'service'})
            if self.monitor.waitForAbort(0.05):
                break
            action = self.get('action')
            if action:
                self.put('action')


def main():
    monitor = xbmc.Monitor()
    worker = Worker(monitor)
    try:
        # Kodi can start services before the home window has loaded its XML.
        while not xbmc.getCondVisibility('Window.IsActive(home)'):
            if monitor.waitForAbort(0.05):
                return
        Home(monitor, worker).run()
    finally:
        worker.close()


if __name__ == '__main__':
    main()
