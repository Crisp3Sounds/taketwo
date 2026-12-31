# Changelog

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
