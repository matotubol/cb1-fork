# Working in CB1 Fork

- Read README.md and check both `git status` and `git -C ../cb1-xbmc status`.
- Keep the home screen under addons/skin.stream-cinema. Inherit playback,
  subtitles, settings and the native CB1 information panels from Kodi.
- Keep navigation local. The Rust service owns authentication,
  catalog caching and future phone pairing. Never log signed playback URLs or
  credentials, and keep private data under local/.
- Use original streams. No server transcode, audio re-encoding or burned
  subtitles. Preserve the existing Kodi output checks.
- Follow CroqueMr/libreelec-CB1 integration pins for all components,
  including Kodi. Never merge individual upstream branch tips by default.
- For updates, run ./update first. Explain the changed pins, review the
  actual code and test a separate candidate before switching. Keep Kodi
  changes in the sibling `../cb1-xbmc` repository and refresh the
  corresponding patches.
- Run ./check after changes. Keep generated files under target/ and never
  interrupt an active TV lease to run a test.

## Documentation

- Keep README.md a short quick start. Edit it only when setup, everyday
  commands, project entry points or required credits change.
- Keep implementation notes, prompts, test results and task summaries out
  of the README. Use Git history for changes and the reply for test results.
