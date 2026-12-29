# Stream Cinema on Kodi CB1

Ubuntu development workspace for a Slovak TV interface on the
[LibreELEC CB1](https://github.com/CroqueMr/libreelec-CB1) player.
The native Kodi skin owns navigation and focus. A Kodi service starts one
Rust worker for authentication, local profiles, the catalog and its cache.
Playback, subtitles, settings and the enhanced CB1 panels remain native.
No VideoEngine or CB1 Studio checkout is needed to run it.

## Development folders

Keep the two repositories side by side. Run the commands in this guide
from `cb1-fork/`.

```text
CB1/
├── cb1-fork/
│   ├── addons/     Stream Cinema skin and Kodi service
│   ├── crates/     Rust worker and native output checks
│   ├── platform/   Display, remote and launcher integration
│   ├── patches/    Portable Kodi changes
│   ├── local/      Private profiles and downloaded sources (ignored)
│   └── target/     Builds, packages and tests (ignored)
└── cb1-xbmc/       Kodi C++ checkout
```

For UI work, edit `addons/skin.stream-cinema/` and restart with
`./kodi --windowed`. The launcher stages the skin on each start.
For Kodi changes, work in `../cb1-xbmc/` and rebuild with `./build-kodi`.

On a fresh setup, clone [cb1-xbmc](https://github.com/matotubol/cb1-xbmc)
beside this repository and add its upstream for update checks.

```bash
git clone https://github.com/matotubol/cb1-xbmc.git ../cb1-xbmc
git -C ../cb1-xbmc remote add upstream https://github.com/CroqueMr/xbmc.git
```

If the sibling folder is absent, `./build-kodi` can also create it from the
pinned upstream revision and apply the patches here.

## Launch

Run these commands from this directory. The GNOME application **Stream Cinema**
starts fullscreen on the LG with a remote on the HP. Right-click the
launcher for windowed development, SDR or Quit.

| Command | Mode |
| --- | --- |
| `./kodi` or `./kodi --lease` | Stream Cinema on the leased LG and remote on the HP |
| `./kodi --skin` | Compatibility alias for the default launch |
| `./kodi --windowed` | Stream Cinema in an Ubuntu window |
| `./kodi --skin --windowed` | Compatibility alias for `./kodi --windowed` |
| `./kodi --quit` | Request a clean exit from the active build |
| `./kodi --tv` | Fullscreen Wayland SDR fallback for the LG |
| `./kodi --gbm` | Standalone GBM session with direct access to input and display |

Append a local movie path to play it. Keep receiver volume low when
testing passthrough. The lease launcher expects the patched AMD kernel,
the LG TV SSCR2 on HDMI-1 and a second monitor in extended mode. It
temporarily removes the LG from GNOME. Focus the remote window to control
Kodi with arrows, Enter, Space, Backspace, O or X. Close that window or use **Ctrl+Q** in the remote
to restore the desktop. On Home, use the power icon or **S** and choose
**Ukončiť aplikáciu** to quit without powering off the computer. If a menu gets stuck, run `./kodi --quit`.
It signals the leased Kodi player first, or a single running desktop
instance of this build. Run `./platform/linux/check-output`
during playback to inspect HDMI metadata.

Each display mode keeps its Kodi settings in `local/kodi*`. The profile's
`temp/kodi.log` is private. The leased profile uses the loopback Kodi
event server on UDP 19777. The remote uses GTK 4 and the installed
build's Kodi event client.

## Flirc USB infrared remote

The receiver emulates a keyboard. For the LG MR23GA, keep the KPN Universal
Control profile selected on the PC's HDMI input. Point the remote at the
receiver. A camera flash confirms IR activity, but each button still needs
a distinct code that Flirc can learn.

| Remote | Keyboard | Kodi |
| --- | --- | --- |
| Arrows | Arrow keys | Navigate |
| Wheel click / OK | Return | Select or show playback controls |
| Back | Backspace | Native Back, or delete in the keyboard dialog |
| Play/Pause | Space | Pause or resume |
| Red | F1 | Stop |
| Green | F2 | CB1 Player Information |
| Yellow | F3 | Select a subtitle track |
| Blue | F4 | Kodi settings |

Run `./flirc` to see the mapping. With the receiver plugged into the PC,
close the Flirc app and run `./flirc --learn`. The command saves the
previous receiver configuration under `local/flirc/` before recording.
Use Enter on your physical keyboard at each prompt, then tap the requested
remote button once. Use **s** to skip unavailable buttons, or choose any
unused button that sends a distinct code. To train just the colors, run
`./flirc --learn red green yellow blue`. Leave TV power and volume alone.

On a fresh checkout, install [Flirc's Linux utility](https://flirc.tv/pages/flirc-usb-linux-downloads)
and follow its USB permissions instructions. The helper uses `flirc_util`
on PATH or the verified Linux x86-64 3.27.19 executable in
`target/flirc/flirc_util`. You can also use the Flirc GUI's full keyboard
layout and the table above. No programming utility runs during playback.

Keep the HP remote window focused during a TV lease. In windowed mode,
focus Stream Cinema itself. The launcher stages the [Kodi keymap](platform/linux/kodi/stream-cinema-flirc.xml)
automatically. For a separate LibreELEC CB1 installation, put that XML
in `/storage/.kodi/userdata/keymaps/` and restart Kodi. Learned buttons
travel with the receiver. Another remote or TV profile may need retraining.

## Kodi settings

Press **Up** from the top of the login form, the profile picker or any
catalog tab. Select the gear beside Power to open Kodi's native settings.
You can also press **Alt+S** or click **Nastavenia Kodi** on the HP remote.
Use **Player → CB1 Playback** for Dolby Vision, HDR and HDMI output
formats. **System → Audio** contains passthrough settings. Choose the
**Expert** level to see all available options. Back returns to Stream
Cinema. Configure the LG while using the leased TV session because the
windowed build uses a separate Kodi profile.

## Sign-in and browsing

Choose a profile or create one with **Pridať profil**. The first tab is
**Filmy**, followed by **Seriály** and **Knižnica**. Move left or right to
switch tabs. Press Down to enter the active row. Left and Right scroll
the posters through a fixed, wide selection frame. Up and Down move between
rows. Back returns through nested pages to the row, the tabs and the profile
picker. Your place in each row is remembered while that viewer is selected.

Movies and Series each have New, Popular and Trending rows. Continue Watching
appears above them once that viewer has saved progress. The Library uses one
row per saved collection. OK opens a show, season, page or list of original
sources. Select an original by its picture format, audio, languages and size.
Even a single source requires confirmation before playback. **Obnoviť**
refreshes the source list. Back closes it without resolving a source.

If the setup screen appears, use OK to edit each field on the TV keyboard.
Select **Hotovo** to confirm the field, then **Prihlásiť sa** to submit.
The HP remote sends navigation keys. Use the on-screen Shift and symbol
keys for mixed case and punctuation. **Skúsiť znova** resumes incomplete
authorization with the accepted session. **Odhlásiť sa** clears this
application's local approval for all viewers, keeping their libraries.

### Private state

Normal launches share `local/stream-cinema/` across display modes. The
launcher ignores a second launch for the same profile before creating
windows or requesting a TV lease. The HP remote is part of the leased
session. Use `--revision` for a separate candidate, or set
`VE_KODI_DATA` to an isolated local test directory. Both skip migration.

On the first normal launch only, if no destination database exists,
[the importer](crates/ve-stream-cinema/src/migration.rs) checks
`~/.local/share/videoengine/stream-cinema/stream-cinema.sqlite`. It waits
for a clean source by reporting a busy error if VideoEngine holds the
lock or a journal is present. Close VideoEngine cleanly before retrying.
The importer opens the original read-only, preserves the device ID, account
associations, session, token, update markers, retry deadlines, profiles and
libraries, and publishes a new owner-only database atomically. It leaves
settings files, passwords, phone grants, history and caches behind. Signing
out does not reimport the original. Do not delete the destination database
unless you intend to start over, including migration.

A ready session opens locally without a password request. The worker
validates subscriptions on explicit sign-in and as needed for online
catalog access. Kra expiry retains the approved token for that account.
Rejection by Stream Cinema requires reading the exact `sc.json` again from
the provider-assigned Kra server. Temporary failures keep accepted state.
The client honors persisted retry deadlines and attempts a token update
only once per add-on version, matching VideoEngine.

Backup creation is off by default. Only if you explicitly want to create
a missing backup, put `{"create_backup":true}` in the private
`local/stream-cinema/settings.json` and restart. An explicit sign-in or
setup retry may then create one after confirming absence. Startup never
creates a backup. Existing or malformed backups are never overwritten.
Do not place credentials in that file. Keep logs, account data and playback
links private.

### Caching and original playback

The [shelf loader](crates/ve-stream-cinema/src/kodi/shelves.rs) follows the
provider's returned folder links. It can display up to 100 titles plus Next
from a saved snapshot immediately. An expired row stays visible during
revalidation and on temporary failure. The original VideoEngine client
keeps the five-minute prepared menu window and the provider's own expiry.
Season and stream lists have a separate 30-second reuse limit, shortened by
an earlier provider expiry. Stream lists are session-only. Every confirmed
source selection resolves a fresh descriptor.

After 120 ms of settled focus, the [catalog bridge](addons/service.stream-cinema/catalog.py)
prioritizes the selected cover, the visible posters, a preview of the next
row and two nearby posters in the direction of travel. Rust stores compressed
covers under `local/stream-cinema/cache/posters/` by artwork key. The backdrop
reuses a softened 40 × 60 copy of the focused cover. Neither horizontal
scrolling nor previewing a row opens streams or resolves playback links.

The Rust [playback handoff](crates/ve-stream-cinema/src/handoff.rs) supports
direct Kra originals and opaque identifiers. The latter use VideoEngine's
pinned SC Helper 1.22.1 launcher. The first such selection requires network
access to fetch and verify the helper files under
`local/stream-cinema/sc-helper/`, x86-64 Python 3.14 and `bubblewrap`.
The sandbox has no access to the profile database. A temporary loopback
listener exposes the selected original to Kodi, passing through byte ranges
unchanged for seeking. It stops with playback. The provider URL stays inside
the worker. Kodi still performs decoding, CB1 rendering, subtitle selection
and audio output. Confirmed positions are saved per viewer at 15-second
changes and on stop. Natural completion marks a title watched.

## Edit and package

Start in [Home.xml](addons/skin.stream-cinema/xml/Home.xml) and
[SC_Catalog.xml](addons/skin.stream-cinema/xml/SC_Catalog.xml).
The [service](addons/service.stream-cinema/service.py) bridges native
controls to [typed commands](crates/ve-stream-cinema/src/kodi.rs) over
private child-process pipes. Responses carry display data, local artwork paths and, after an explicit
selection, a temporary loopback media address. A future paired phone can submit the
same login/retry commands after TV approval. Direct sign-in grants no phone
access. Slovak copy lives in the skin and `service.stream-cinema/slovak.py`.

`./kodi` stages the skin and service over a matching Kodi installation under
`target/<revision>/stream-home`, including a branding-free startup and a
restricted Home keymap. Restart after edits. `./skin` creates separate skin
and service ZIPs in the build directory and prints the skin ZIP path.
The bundled worker targets the development Linux host. Deployment will
require building it against the target runtime, preserving executable
permissions, and integrating the same system defaults in LibreELEC.

## Build and verify

The initial baseline uses Kodi 22 RC2, CB1 2.5 and FFmpeg 9.0.2.
The build targets Ubuntu 26.04 x86-64 with Python 3.14 and requires
Git, Rust 1.89 or newer with Cargo, GCC/G++ with C++20, CMake, Make, Ninja, Meson, pkg-config, NASM,
curl, unzip, hwdata, Wayland development tools, OpenGL ES, libdrm,
VAAPI, Python GI with GTK 4 and a working APT package index.
First builds download pinned source trees and build tools. Development
packages are extracted locally. The script does not install an OS,
kernel or system packages.

```bash
./build-kodi
./check
./platform/linux/kodi/install-launcher
```

`./check` runs the Rust protocol and migration tests, the Kodi output and
lease checks and both package checks. With Weston installed (or unpacked
in `target/qa/usr`), it also drives Kodi on a private software compositor
with synthetic credentials, offline menus and a persisted rate limit.
The test covers row navigation, focus restoration, seasonal folders, source
selection, the CB1 settings panel and clean exit.

Set `JOBS=6` for lower concurrency. Builds are stored under
`target/<LibreELEC commit>/`. The current checkout path is compiled into
native assets, so rebuild after moving the folder. The first launch
requires a build. The public source configuration excludes proprietary
NScale assets and LibreELEC system services. The Ubuntu integration
uses original streams, passthrough or local PCM, with audio encoders
excluded from FFmpeg. Image encoders support Kodi's thumbnails.

## Review and select updates

This repository tracks the UI, scripts, display broker, four portable
Kodi patches and [the selected LibreELEC commit](libreelec.rev).
`../cb1-xbmc/` is a separate local Git repository. The other sources live under
`local/src/`. Check both `git status` and `git -C ../cb1-xbmc status`.

1. Run `./update`. It fetches CroqueMr's integration and Kodi revisions,
   shows changed components and runs a Git trial merge of committed Kodi
   changes. The command leaves the active pin and source files alone.
2. Review the diffs with your coding assistant. Keep the current build
   if the changes are unsuitable. On a new branch in `../cb1-xbmc/`, merge the
   matching Kodi commit printed by the tool. Resolve conflicts there.
   On a fresh clone, commit the applied patches in that checkout
   before merging. Refresh the tracked patches against the new upstream
   Kodi base if they change. Verify the CB1, FFmpeg and libplacebo pins,
   kernel requirements and the skin API.
3. Build the chosen full LibreELEC commit with `./build-kodi COMMIT`.
   Run `./check COMMIT` and `./kodi --revision COMMIT --skin --windowed`. Candidate
   profiles live under `local/preview/`. Close active TV playback before
   trying `./kodi --revision COMMIT --lease`.
4. After testing, run `./update --use COMMIT`. It checks the binary
   and runs the checks before writing the pin. Commit the reviewed
   pin and any updated patches in this repository. Retain the old build
   and use the same command with the previous commit to roll back.

A clean Git clone rebuilds from the pinned upstream code and files under
`patches/`. The GitHub LibreELEC fork is separate from this Ubuntu
development repository. These commands do not push to GitHub or flash
the mini PC.

## Credits

The skin inherits Estuary by phil65 and Team Kodi, including its original
license files. Its artwork is CC BY-SA 4.0 and its code is GPL-2.0.
See [the Rust client credits](crates/ve-stream-cinema/README.md) for
VideoEngine provenance and [the skin notice](addons/skin.stream-cinema/NOTICE.txt)
for the original backdrop. The Wayland lease protocol and native helpers retain their source
notices. See [Kodi](https://github.com/CroqueMr/xbmc) and
[CB1](https://github.com/CroqueMr/CB1) for the upstream projects.
