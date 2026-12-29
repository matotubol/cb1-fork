"""Drive the native player and report only confirmed progress for this selection."""
import re
import time

import xbmc
import xbmcgui


class Playback(xbmc.Player):
    def __init__(self):
        super().__init__()
        self.active = False

    def start(self, reply):
        # The provider URL remains in Rust. Never give it to the player,
        # its history, an action or an exception.
        path = reply['url']
        if not re.fullmatch(r'http://127\.0\.0\.1:[0-9]+/original\.(mkv|mp4)', path):
            raise ValueError()
        title = reply['title']
        item = xbmcgui.ListItem(label=title, offscreen=True)
        item.getVideoInfoTag().setTitle(title)
        item.setContentLookup(False)
        if reply.get('resume', 0) > 0:
            item.setProperty('StartOffset', str(reply['resume']))
        self.path = path
        self.position = self.duration = self.saved = 0
        self.next_sample = self.started_at = time.monotonic()
        self.started = self.finished = self.ended = self.failed = False
        self.active = True
        self.play(path, item)

    def onAVStarted(self):
        if self.active:
            self.started = self.ours()

    def onPlayBackStopped(self):
        if self.active:
            self.finished = True

    def onPlayBackEnded(self):
        if self.active:
            self.ended = self.started
            self.finished = True

    def onPlayBackError(self):
        if self.active:
            self.failed = self.finished = True

    def ours(self):
        try:
            return self.isPlayingVideo() and self.getPlayingFile() == self.path
        except RuntimeError:
            return False

    def tick(self, worker):
        now = time.monotonic()
        if not self.finished and now >= self.next_sample:
            self.next_sample = now + 0.5
            if self.started and self.ours():
                try:
                    self.position = int(self.getTime())
                    self.duration = int(self.getTotalTime())
                except RuntimeError:
                    return
            elif self.started or now - self.started_at > 60:
                self.finished = True
                self.failed = not self.started
        if self.finished or (self.duration > 0 and abs(self.position - self.saved) >= 15):
            worker.request('progress', position=max(0, self.position), duration=max(0, self.duration),
                           ended=self.ended, stop=self.finished)
            self.saved = self.position
            self.active = not self.finished
