# Changelog

## 1.4.1 - 2026-12-31

### Fixed

- Paste and replace stream keys with Ctrl+V while keeping the key masked.
- Select and edit palette text with the mouse or keyboard and scroll through all results.

### Added

- Open Settings from the main window to configure recording, audio and streaming.

## 1.4.0 — 2026-12-31

### Added

- Command palette (`Ctrl+Space`) centered over a blurred desktop backdrop: fuzzy search across actions and settings, with keyboard and mouse selection
- Bang commands and saved presets (`presets.json`): `!rec`, `!live`, inline options (`30s`, `3440x1440`, `60fps`, format, quality, countdown, bitrate, service), `!save name = !rec …`, `!key`, `!url`, `!service`, `!bitrate`
- Auto-stop recordings and streams after a preset duration
- Live streaming to Twitch and Kick over RTMPS, plus Rumble/custom RTMP(S) ingest URLs
- Stream keys encrypted with Windows DPAPI
- Streaming bitrate, optional resolution downscale, service and local-copy settings, also reachable as palette commands
- Optional local MKV copy written from the same encode while streaming (FFmpeg tee muxer)
- Go live / End live controls in the main window and tray menu
- Redesigned main window to match the original Taketwo look (portrait 500 px layout, Full screen/Monitor/Window/Area tabs, preview banner with source badge, toggle pills, dropdowns, copy checkbox, red record button, folder and update links)
- Throttled live source preview with an on/off toggle in the preview and in the palette (`Live preview`), captured at most every 750 ms while idle and visible
- Console companion `taketwo-cli.exe` and command-line interface of `Taketwo.exe`: `--help`, `--version`, `status` (JSON), `record`, `live`, `screenshot [--area]`, `area`, `start`, `stop`, `pause`, `resume`, `toggle`, `bang`, `presets`, `open`, `quit`; commands are forwarded over a local named pipe to the running instance, which auto-starts hidden in the tray when needed; `--background` starts hidden

### Changed

- Recording memory use cut sharply at high resolutions: the NV12 frame pool is capped at about 24 MB (previously up to 300 MB / 12 frames), the audio ring buffer is 4 s instead of 20 s, single-source Graphics Capture copies straight into the staging texture (no full-size canvas texture), and the pipe buffer is smaller

## 1.3.0 — 2026-12-30

First release of the complete Rust desktop app.

### Added

- Main window with source picker (area, all screens, monitor, window), recording controls, options, output folder and recent files
- Floating recording bar with elapsed time, pause/resume, stop and live audio-level meter; it stays available when the main window is minimized
- Countdown before recording (off, 3 s or 5 s)
- Screenshots of the current source or a selected area, saved as PNG and copied to the clipboard as both a file and a bitmap
- Area picker overlay with size readout and Esc/right-click cancel
- Recent recordings and screenshots with Open, Copy and Show in folder
- Full tray menu with sources, output format, quality, frame rate, countdown, audio options, update check and quit
- `Ctrl+Shift+F7` hotkey for area screenshots
- In-app update flow with progress display, checksum verification and install on restart

### Fixed

- Update checks failed because the HTTPS backend was never configured for ureq/native-tls
- Compilation against the `windows` 0.58 crate (pipe API feature, GDI/Win32 imports, icon casts)
- Minimized main window could spin in `WM_PAINT`, starving timers and background events

### Changed

- Version bumped to 1.3.0
- Added unit tests for format export commands, audio timeline mixing, NV12 conversion, scaling, Matroska live muxing and version parsing
