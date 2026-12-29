"""Presentation and navigation for one viewer. The worker owns provider state."""
from time import monotonic

import xbmc
import xbmcgui

from player import Playback
from slovak import ERRORS, TEXT, message, plain

TABS = ('movies', 'series', 'library')
VISIBLE = 6
SETTLE = 0.12


def position(control=312):
    value = xbmc.getInfoLabel(f'Container({control}).CurrentItem')
    return max(0, int(value) - 1) if value.isdigit() else 0


def card(entry, index):
    # Once displayed, artwork changes must go through Kodi's GUI lock.
    item = xbmcgui.ListItem(label=plain(entry['title']), label2=plain(entry['details']))
    item.setProperty('summary', plain(entry['summary']))
    if 'key' in entry:
        item.setProperty('key', entry['key'])
    else:
        item.setProperty('index', str(index))
    if entry.get('poster'):
        item.setArt({'poster': entry['poster']})
    if entry.get('progress'):
        item.setProperty('progress', str(entry['progress']))
    if entry.get('seen'):
        item.setProperty('seen', 'yes')
    return item


class Catalog:
    def __init__(self, home):
        self.home = home
        self.get, self.put = home.get, home.put
        self.request = home.worker.request
        self.listing = home.window.getControl(312)
        self.preview = home.window.getControl(314)
        self.sources = home.window.getControl(320)
        self.player = Playback()
        self.tab = ''
        self.row = 0
        self.rows = []
        self.entries = []
        self.positions = {}
        self.last_rows = {}
        self.nested = self.choosing = False
        self.target = None
        self.settle = 0

    def clear(self):
        for key in ('wash', 'sourcesOpen', 'next', 'previous', 'nested', 'busy', 'sourceTitle'):
            self.put(key)
        self.listing.reset()
        self.preview.reset()
        self.sources.setStaticContent([])

    def remember(self):
        if self.tab and not self.nested and self.entries:
            i = min(position(), len(self.entries) - 1)
            self.positions[self.tab, self.rows[self.row]] = self.entries[i]['key'], i

    def render(self, reply, *, restore=False, focus=False):
        if reply.get('screen') != 'catalog':
            self.home.show(reply)
            return
        self.put('sourcesOpen')
        self.choosing = False
        self.put('error', message(reply))
        self.rows, self.row = reply['rows'], reply['row']
        self.nested = reply['nested']
        self.last_rows[self.tab] = self.row
        self.entries = reply['items']
        self.stale = reply['stale'] and not reply.get('error')
        selected = reply['selected']
        saved = self.positions.get((self.tab, self.rows[self.row]))
        if restore and saved and self.entries:
            key, old = saved
            selected = next((i for i, e in enumerate(self.entries) if e['key'] == key),
                            min(old, len(self.entries) - 1))

        self.put('shelf', plain(reply['heading']))
        self.put('nested', 'yes' if self.nested else '')
        self.put('previous', 'yes' if self.row and not self.nested else '')
        self.need_preview = not self.nested and self.row + 1 < len(self.rows)
        self.put('next', plain(self.rows[self.row + 1]) if self.need_preview else '')
        self.preview.reset()
        self.preview_cards = []
        self.preview_missing = set()
        self.cards = [card(entry, i) for i, entry in enumerate(self.entries)]
        self.missing = {i for i, entry in enumerate(self.entries)
                        if not entry.get('poster') and not entry['next']}
        self.listing.reset()
        if self.cards:
            self.listing.addItems(self.cards)
            self.listing.selectItem(selected)
        self.put('hasitems', 'yes' if self.cards else '')
        self.put('tab', self.tab)
        self.put('busy')
        self.put('status')
        if not self.cards and not reply.get('error'):
            self.put('status', TEXT['noSaved'] if self.tab == 'library' else TEXT['empty'])
        self.art_focus = None
        self.washes = {}
        if not self.cards:
            self.put('wash')
        self.ready_at = monotonic()
        # A deferred SetFocus on a frame that already has focus can undo
        # the user's next Back/Up action after moving between two pages.
        target = 310 if self.cards else 311
        if (focus and self.get('wanted') == self.tab
                and not xbmc.getCondVisibility(f'Control.HasFocus({target})')):
            self.home.focus(target)

    def load(self, tab, row, refresh=False, focus=False):
        self.remember()
        self.put('busy', TEXT['fetching'])
        reply = self.request('load', tab=tab, row=row, refresh=refresh)
        if refresh:
            # Preserve the latest local cursor if the user moved during I/O.
            self.remember()
        if refresh and self.entries and reply.get('screen') == 'catalog' and reply.get('error'):
            self.stale = False
            self.put('busy')
            self.put('error', TEXT['cached'] + ' · ' + message(reply))
            return
        self.tab = tab
        self.render(reply, restore=True, focus=focus)

    def navigate(self, command, **fields):
        self.remember()
        self.put('busy', TEXT['starting' if command == 'play' else 'fetching'])
        reply = self.request(command, **fields)
        self.put('busy')
        if reply['screen'] == 'sources':
            if self.get('wanted') != self.tab:
                self.request('back')
                return
            self.put('error', message(reply))
            self.put('sourceTitle', plain(reply['heading']))
            self.sources.setStaticContent([card(e, i) for i, e in enumerate(reply['items'])])
            self.sources.selectItem(reply['selected'])
            self.choosing = True
            self.put('sourcesOpen', 'yes')
            self.home.focus(320)
        elif reply['screen'] == 'playback':
            self.put('sourcesOpen')
            self.choosing = False
            if self.get('action') == 'back':
                self.put('action')
                self.request('progress', position=0, duration=0, ended=False, stop=True)
                self.render(self.request('current'), focus=True)
                return
            self.put('busy', TEXT['starting'])
            self.player.start(reply)
        else:
            self.render(reply, focus=True)

    def tick(self, action):
        if self.player.active:
            self.player.tick(self.home.worker)
            if not self.player.active:
                self.render(self.request('current'), focus=True)
                if self.player.failed:
                    self.put('error', ERRORS['playback'])
            return
        if not xbmc.getCondVisibility('Window.IsActive(home)'):
            return
        if action == 'leave':
            self.home.account('leave')
            return
        wanted = self.get('wanted')
        if wanted not in TABS:
            return
        if wanted != self.tab:
            # Coalesce a fast traversal of the header before fetching any menus.
            if wanted != self.target:
                self.target, self.settle = wanted, monotonic() + SETTLE
            if monotonic() >= self.settle:
                self.load(wanted, self.last_rows.get(wanted, 0))
            return
        self.target = None
        if action == 'back' and (self.nested or self.choosing):
            self.navigate('back')
        elif action == 'refresh':
            if self.choosing or self.nested:
                self.navigate('refresh', index=position(320 if self.choosing else 312))
            else:
                self.load(self.tab, self.row, refresh=True, focus=True)
        elif self.choosing:
            if action.startswith('play.') and action[5:].isdigit():
                self.navigate('play', index=int(action[5:]))
        elif action in ('previous', 'next') and not self.nested:
            row = self.row + (1 if action == 'next' else -1)
            if 0 <= row < len(self.rows):
                self.load(self.tab, row, focus=True)
        elif action.startswith('open.'):
            # A stale shelf can change order while the OK press is queued.
            # Resolve the original highlighted key only in the current page.
            for index, entry in enumerate(self.entries):
                if entry['key'] == action[5:]:
                    self.navigate('open', index=index)
                    break
        elif monotonic() >= self.ready_at and not self.player.isPlaying():
            self.artwork()

    def artwork(self):
        # Re-evaluate the viewport after every operation. A long key repeat
        # must not enqueue downloads for every title crossed along the way.
        index = position()
        if self.art_focus != index:
            self.backward = self.art_focus is not None and index < self.art_focus
            self.art_focus = index
            if index in self.washes:
                self.put('wash', self.washes[index])
            self.ready_at = monotonic() + SETTLE
            return
        if self.stale:
            self.load(self.tab, self.row, refresh=True)
            return
        if index < len(self.cards) and index not in self.washes:
            self.fetch(index, wash=True)
            return
        for i in range(index, index + VISIBLE):
            if i in self.missing:
                self.fetch(i)
                return
        if self.need_preview:
            self.need_preview = False
            reply = self.request('preview')
            if 'screen' in reply:
                self.home.show(reply)
                return
            entries = reply['items']
            self.preview_cards = [card(e, i) for i, e in enumerate(entries)]
            self.preview_missing = {i for i, e in enumerate(entries) if not e.get('poster')}
            if self.preview_cards:
                self.preview.addItems(self.preview_cards)
            return
        ahead = (index - 1, index - 2) if self.backward else (index + VISIBLE, index + VISIBLE + 1)
        for i in ahead:
            if i in self.missing:
                self.fetch(i)
                return
        if self.preview_missing:
            self.fetch(min(self.preview_missing), preview=True)

    def fetch(self, index, preview=False, wash=False):
        missing = self.preview_missing if preview else self.missing
        cards = self.preview_cards if preview else self.cards
        missing.discard(index)
        reply = self.request('poster', index=index, preview=preview, wash=wash)
        if 'screen' in reply:
            self.home.show(reply)
            return
        if reply.get('poster'):
            cards[index].setArt({'poster': reply['poster']})
        if wash:
            self.washes[index] = reply.get('wash', '')
            if position() == index and self.get('wanted') == self.tab:
                self.put('wash', self.washes[index])
