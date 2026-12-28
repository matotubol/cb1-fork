# CB1 Fork

Ubuntu development workspace for a custom Kodi home screen and the
[LibreELEC CB1](https://github.com/CroqueMr/libreelec-CB1) player.
The desktop window, TV and skin preview each have their own settings. No VideoEngine or CB1 Studio checkout is needed to run it.

## Launch

Run these commands from this directory. The GNOME application **Kodi CB1**
starts fullscreen on the LG with a remote on the HP. Right-click the
launcher for windowed development, SDR or Quit.

| Command | Mode |
| --- | --- |
| `./kodi` or `./kodi --lease` | Stock Estuary on the leased LG and remote on the HP |
| `./kodi --skin` | VideoEngine home on the leased LG with the same remote |
| `./kodi --windowed` | Stock Estuary in an Ubuntu window |
| `./kodi --skin --windowed` | VideoEngine home preview in a desktop window |
| `./kodi --quit` | Request a clean exit from the active build |
| `./kodi --tv` | Fullscreen Wayland SDR fallback for the LG |
| `./kodi --gbm` | Standalone GBM session with direct access to input and display |

Append a local movie path to play it. Keep receiver volume low when
testing passthrough. The lease launcher expects the patched AMD kernel,
the LG TV SSCR2 on HDMI-1 and a second monitor in extended mode. It
temporarily removes the LG from GNOME. Focus the remote window to control
Kodi with arrows, Enter, Space, Backspace, O or X. Close that window or use **Ctrl+Q** in the remote
to restore the desktop. If a menu gets stuck, run `./kodi --quit`.
It signals the leased Kodi player first, or a single running desktop
instance of this build. Run `./platform/linux/check-output`
during playback to inspect HDMI metadata.

Profiles live in `local/kodi*` and `local/skin/kodi*`. The profile's
`temp/kodi.log` is private. The leased profile uses the loopback Kodi
event server on UDP 19777. The remote uses GTK 4 and the installed
build's Kodi event client.

## Edit the home screen

Start in [Home.xml](addons/skin.videoengine/xml/Home.xml). The preview
uses Kodi's local library, source browser, add-ons and settings. With a
movie library it shows recent titles and their artwork. The screen is a
starter. Stream Cinema sign-in, a Rust catalog service and phone pairing
are future integrations.

`./kodi --skin` layers the files under `addons/skin.videoengine/` over
the selected build's Estuary. It links the editable XML into the preview.
Use Kodi's ReloadSkin action or restart the preview after edits. Settings,
the full-screen player, tracks, subtitles, seek and the CB1 panels remain
native. Run `./skin` to package the skin and print its ZIP path.
Install that ZIP on a compatible Kodi 22 LibreELEC CB1 machine for
testing. Keep the hardware settings and login data local to each device.

## Build and verify

The initial baseline uses Kodi 22 RC2, CB1 2.5 and FFmpeg 9.0.2.
The build targets Ubuntu 26.04 x86-64 with Python 3.14 and requires
Git, GCC/G++ with C++20, CMake, Make, Ninja, Meson, pkg-config, NASM,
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

Set `JOBS=6` for lower concurrency. Builds are stored under
`target/<LibreELEC commit>/`. The current checkout path is compiled into
native assets, so rebuild after moving the folder. The first launch
requires a build. The public source configuration excludes proprietary
NScale assets and LibreELEC system services. The Ubuntu integration
uses original streams, passthrough or local PCM, with audio encoders
excluded from FFmpeg. Image encoders support Kodi's thumbnails.

## Review and select updates

This repository tracks the UI, scripts, display broker, two portable
Kodi patches and [the selected LibreELEC commit](libreelec.rev).
`xbmc/` is a separate local Git repository. The other sources live under
`local/src/`. Check both `git status` and `git -C xbmc status`.

1. Run `./update`. It fetches CroqueMr's integration and Kodi revisions,
   shows changed components and runs a Git trial merge of committed Kodi
   changes. The command leaves the active pin and source files alone.
2. Review the diffs with your coding assistant. Keep the current build
   if the changes are unsuitable. On a new branch in `xbmc/`, merge the
   matching Kodi commit printed by the tool. Resolve conflicts there.
   On a fresh clone, commit the two applied patches in that checkout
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
The custom home and the binary packaging scripts are local development
work. The Wayland lease protocol and native helpers retain their source
notices. See [Kodi](https://github.com/CroqueMr/xbmc) and
[CB1](https://github.com/CroqueMr/CB1) for the upstream projects.
