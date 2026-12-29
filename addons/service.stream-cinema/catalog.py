"""Presentation and navigation for one viewer. The worker owns provider state."""
from time import monotonic

import xbmc
import xbmcgui

from player import Playback
from slovak import ERRORS, TEXT, message, plain

TABS = ('movies', 'series', 'library', 'search')
VISIBLE = 6
SETTLE = 0.12


def position(control=312):
    value = xbmc.getInfoLabel(f'Container({control}).CurrentItem')
    return max(0, int(value) - 1) if value.isdigit() else 0


def card(entry, index):
    # Once displayed, artwork changes must go through Kodi's GUI lock.
    name = entry.get('name') or entry['title']
    item = xbmcgui.ListItem(label=plain(name), label2=plain(entry.get('details', '')))
    item.setProperty('summary', plain(entry.get('summary', '')))
    for key in ('code', 'runtime'):
        if entry.get(key):
            item.setProperty(key, plain(entry[key]))
    if 'key' in entry:
        item.setProperty('key', entry['key'])
    else:
        item.setProperty('index', str(index))
    if entry.get('poster'):
        item.setArt({'poster': entry['poster']})
    if entry.get('progress'):
        item.setProperty('progress', str(entry['progress']))
    for key in ('seen', 'saved', 'canBookmark'):
        if entry.get(key):
            item.setProperty(key, 'yes')
    return item


class Catalog:
    def __init__(self, home):
        self.home = home
        self.get, self.put = home.get, home.put
        self.request = home.worker.request
        self.listing = home.window.getControl(312)
        self.preview = home.window.getControl(314)
        self.sources = home.window.getControl(320)
        self.seasons = home.window.getControl(330)
        self.episodes = home.window.getControl(331)
        self.history = home.window.getControl(343)
        self.query, self.series, self.recent = '', False, []
        self.split = False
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
        for key in ('wash', 'sourcesOpen', 'next', 'previous', 'nested', 'busy',
                    'sourceTitle', 'shelf'):
            self.put(key)
        self.listing.reset()
        self.preview.reset()
        self.sources.setStaticContent([])
        self.reset_series()
        self.set_search({})

    def remember(self):
        if self.tab and not self.nested and self.entries:
            i = min(position(), len(self.entries) - 1)
            self.positions[self.tab, self.rows[self.row]] = self.entries[i]['key'], i

    def set_search(self, reply):
        self.query = reply.get('query', '')
        self.series = reply.get('series', False)
        self.put('query', plain(self.query))
        self.put('searchSeries', 'yes' if self.series else '')
        recent = reply.get('recent', [])
        if recent != self.recent:
            self.recent = recent
            self.history.setStaticContent([card({'title': title}, i)
                                           for i, title in enumerate(recent)])
        self.put('recent', 'yes' if recent else '')

    def search(self, action):
        query, series = self.query, self.series
        if action == 'search':
            keyboard = xbmc.Keyboard('', TEXT['searchTitle'], False)
            keyboard.doModal()
            if not keyboard.isConfirmed():
                return
            query = keyboard.getText().strip()
            if len(query) > 100:
                self.put('error', ERRORS['query'])
                return
        elif action in ('movies', 'series'):
            series = action == 'series'
            if series == self.series:
                return
        elif action.startswith('recent.') and action[7:].isdigit():
            index = int(action[7:])
            if index >= len(self.recent):
                return
            query = self.recent[index]
        else:
            return
        self.put('busy', TEXT['fetching'])
        reply = self.request('search', query=query, series=series)
        self.put('busy')
        if reply.get('screen') == 'catalog' and reply.get('error'):
            self.put('error', message(reply))
            return
        self.render(reply, focus=bool(query))

    def set_show(self, show):
        self.show = show
        self.put('showSaved', 'yes' if show.get('saved') else '')
        self.put('canSaveShow', 'yes' if show.get('canBookmark') else '')

    def bookmark(self, target):
        if self.split and target == 'show':
            entry = self.show
        elif not self.split:
            index = position()
            if index >= len(self.entries) or self.entries[index]['key'] != target:
                return
            entry = self.entries[index]
        else:
            return
        if not entry.get('canBookmark'):
            return
        key = entry['key']
        menu = self.request('collections', key=key)
        if menu['screen'] != 'collections':
            if menu['screen'] in ('catalog', 'series'):
                self.put('error', message(menu))
            else:
                self.home.show(menu)
            return
        choices = [
            TEXT['removeSaved' if saved else 'addSaved'].format(name=plain(name))
            for name, saved in zip(menu['names'], menu['membership'])
        ]
        choices.append(TEXT['addCollection'])
        index = xbmcgui.Dialog().select(plain(menu['title']), choices)
        if index < 0:
            return
        if index == len(choices) - 1:
            keyboard = xbmc.Keyboard('', TEXT['collectionTitle'], False)
            keyboard.doModal()
            if not keyboard.isConfirmed():
                return
            choice = {'name': keyboard.getText().strip()}
        else:
            choice = {'index': index}
        if self.get('wanted') != self.tab or self.get('action'):
            return
        reply = self.request('bookmark', key=key, revision=menu['revision'], **choice)
        if reply.get('error') and reply['screen'] in ('series', 'catalog'):
            self.put('error', message(reply))
        elif reply['screen'] == 'series':
            # Keeping both native lists intact preserves the episode cursor.
            self.put('error')
            self.set_show(reply['show'])
            if self.get('wanted') == self.tab and not self.get('action'):
                self.home.focus(330)
        else:
            self.render(reply, focus=not self.get('action'))

    def reset_series(self):
        self.split = False
        self.set_show({})
        for key in ('split', 'season', 'seasonIndex', 'showTitle', 'showPoster',
                    'showDetails', 'showSummary'):
            self.put(key)
        self.seasons.setStaticContent([])
        self.episodes.setStaticContent([])

    def render_series(self, reply, *, focus=False, requested=None):
        first = not self.split
        self.nested = self.split = True
        self.put('nested', 'yes')
        self.put('previous')
        self.put('next')
        self.put('status')
        self.put('shelf', plain(reply['heading']))
        self.set_show(reply['show'])
        if first:
            self.cursors = {}
            self.season_rows = []
            self.show_art = True
            show = reply['show']
            self.put('showTitle', plain(reply['heading']))
            self.put('showPoster', show.get('poster', ''))
            self.put('showDetails', plain(show['details']))
            self.put('showSummary', plain(show['summary']))
        self.season = reply['season']
        self.highlight = None
        self.put('seasonIndex', str(self.season))
        self.put('season', plain(reply['seasons'][self.season]['title']))
        highlight = position(330) if requested is not None else self.season
        if self.season_rows != reply['seasons']:
            # New counts can arrive after another key press. Keep the latest
            # cursor instead of snapping it back to the just-loaded season.
            cursor = self.season
            if requested is not None and highlight != requested:
                cursor = min(highlight, len(reply['seasons']) - 1)
            self.season_rows = reply['seasons']
            self.seasons.setStaticContent([card(e, i) for i, e in enumerate(self.season_rows)])
            self.seasons.selectItem(cursor)
        elif requested != self.season and highlight == requested:
            # Failed fetch. Do not retry until the viewer changes the selection.
            self.seasons.selectItem(self.season)
        self.entries = reply['items']
        self.episodes.setStaticContent([card(e, i) for i, e in enumerate(self.entries)])
        self.put('hasitems', 'yes' if self.entries else '')
        if self.entries:
            selected = reply['selected']
            if requested is not None:
                saved = self.cursors.get(self.season)
                selected = next((i for i, e in enumerate(self.entries) if e['key'] == saved),
                                selected)
            self.episodes.selectItem(selected)
        elif not reply.get('error'):
            self.put('status', TEXT['emptyEpisodes'])
        self.put('split', 'yes')
        if focus and self.get('wanted') == self.tab:
            self.home.focus(330 if first or not self.entries else 331)

    def switch_season(self, index, enter):
        if not 0 <= index < len(self.season_rows):
            return
        if index != self.season:
            current = position(331)
            if current < len(self.entries):
                self.cursors[self.season] = self.entries[current]['key']
            self.put('busy', TEXT['fetching'])
            reply = self.request('season', index=index)
            self.put('busy')
            if reply['screen'] != 'series':
                self.render(reply, focus=True)
                return
            self.put('error', message(reply))
            enter = enter and position(330) == index
            self.render_series(reply, requested=index)
        if (enter and index == self.season and self.entries
                and self.get('wanted') == self.tab and not self.get('action')):
            self.home.focus(331)

    def update_series(self):
        # Wait for the cursor to settle before fetching a season. A fast
        # key repeat should jump across the list without loading every row.
        index = position(330)
        if index != self.season and xbmc.getCondVisibility('Control.HasFocus(330)'):
            if self.highlight != index:
                self.highlight, self.settle = index, monotonic() + SETTLE
            elif monotonic() >= self.settle:
                self.switch_season(index, False)
            return
        self.highlight = None
        if self.show_art:
            self.show_art = False
            reply = self.request('show_poster')
            if 'screen' in reply:
                self.home.show(reply)
                return
            if reply.get('poster'):
                self.put('showPoster', reply['poster'])
            self.put('wash', reply.get('wash', ''))

    def render(self, reply, *, restore=False, focus=False):
        if reply.get('screen') not in ('catalog', 'series'):
            self.home.show(reply)
            return
        self.put('sourcesOpen')
        self.choosing = False
        self.put('error', message(reply))
        if reply['screen'] == 'series':
            self.render_series(reply, focus=focus)
            return
        if self.split:
            self.reset_series()
        self.set_search(reply)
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
            if self.tab == 'search' and not self.nested:
                self.put('status', TEXT['noResults'] if self.query else '')
            else:
                self.put('status', TEXT['noSaved'] if self.tab == 'library' else TEXT['empty'])
        self.art_focus = None
        self.washes = {}
        if not self.cards:
            self.put('wash')
        self.ready_at = monotonic()
        # A deferred SetFocus on a frame that already has focus can undo
        # the user's next Back/Up action after moving between two pages.
        target = 310 if self.cards else 311
        if not self.cards and self.tab == 'search' and not self.nested:
            target = 340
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
        if wanted == 'search' and self.tab != wanted and action == 'search':
            # OK can arrive before the tab hover has settled.
            self.load(wanted, 0)
            if self.home.catalog is not self:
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
                control = 320 if self.choosing else (331 if self.split else 312)
                self.navigate('refresh', index=position(control))
            else:
                self.load(self.tab, self.row, refresh=True, focus=True)
        elif self.choosing:
            if action.startswith('play.') and action[5:].isdigit():
                self.navigate('play', index=int(action[5:]))
        elif action.startswith('save.'):
            self.bookmark(action[5:])
        elif self.split and action.startswith('season.') and action[7:].isdigit():
            self.switch_season(int(action[7:]), True)
        elif self.tab == 'search' and not self.nested and (
                action in ('search', 'movies', 'series') or action.startswith('recent.')):
            self.search(action)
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
        elif self.split:
            self.update_series()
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
