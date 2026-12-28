# Working in CB1 Fork

- Read README.md and check both the workspace and xbmc Git status.
- Keep the home screen under addons/skin.videoengine. Inherit playback,
  subtitles, settings and the native CB1 information panels from Kodi.
- Keep navigation local. A future Rust service should own authentication,
  catalog caching and phone pairing. Never log signed playback URLs or
  credentials, and keep private data under local/.
- Use original streams. No server transcode, audio re-encoding or burned
  subtitles. Preserve the existing Kodi output checks.
- For updates, run ./update first. Explain the changed pins, review the
  actual code and test a separate candidate before switching. Keep Kodi
  changes in the xbmc repository and refresh the corresponding patches.
- Run ./check after changes. Keep generated files under target/ and never
  interrupt an active TV lease to run a test.
