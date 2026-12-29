# Stream Cinema on Kodi CB1

A Slovak TV interface for [Kodi CB1](https://github.com/CroqueMr/libreelec-CB1).
The skin handles browsing. Kodi handles playback, subtitles and settings.

## Build and run

Use Ubuntu 26.04 x86-64 with Git, Rust 1.89+, Cargo, Python 3.14, GCC/G++,
CMake, Make, Ninja, Meson, pkg-config, NASM, curl, unzip and hwdata.
Keep the APT index current. The first build downloads pinned sources
and dependencies. The desktop remote also needs Python GI and GTK 4.

```sh
./build-kodi
./check
./kodi --windowed
```

For the dedicated TV setup, run `./kodi`. This requires the patched AMD
kernel and a second monitor for the remote. Press **Ctrl+Q** in the remote
or run `./kodi --quit` to return the TV to the desktop.

During playback, press **U** for Quick Switch and move right to **Upscalers**.
For a saved 720p preference, go to **Settings → Player → Videos → Upscalers**
and choose **By resolution → Below 1080p**.

## Development

- Edit [Home.xml](addons/skin.stream-cinema/xml/Home.xml) and
  [SC_Catalog.xml](addons/skin.stream-cinema/xml/SC_Catalog.xml) for the UI.
  Restart Kodi to see changes.
- Keep [cb1-xbmc](https://github.com/matotubol/cb1-xbmc) beside `cb1-fork`.
  The build creates `../cb1-xbmc/` from upstream and applies the patches
  if that folder is missing.
- Run `./update` to inspect upstream changes. Test a new revision with
  `./build-kodi COMMIT` and `./check COMMIT` before `./update --use COMMIT`.

Profiles and private data stay in `local/`. Build output goes in `target/`.

## Credits

The skin builds on Estuary by phil65 and Team Kodi (GPL-2.0 code,
CC BY-SA 4.0 artwork). See the [skin notice](addons/skin.stream-cinema/NOTICE.txt),
[client credits](crates/ve-stream-cinema/README.md) and
[test artwork attribution](fixtures/README.md).

[CB1 NScale and NScale Fast](https://github.com/CroqueMr/CB1-NScale/tree/v1.0)
were developed by CroqueMr (© 2026). The build fetches the
[CC BY-ND 4.0](https://creativecommons.org/licenses/by-nd/4.0/) shaders separately.
