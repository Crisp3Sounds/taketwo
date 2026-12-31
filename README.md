# Taketwo

A simple, free screen recorder for Windows 10 (2004 or later) and Windows 11, 64-bit. No installer, no account, no watermark.

## Features

- Record all screens, one monitor, a single window, or an area you drag out
- Floating recording bar with elapsed time, pause/resume, stop, and live audio levels
- Optional countdown before recording starts (off, 3 or 5 seconds)
- Record PC sound and a microphone (mixed into one track), and show or hide the cursor
- Output to MP4, MKV, MOV, WebM, AVI, WMV, GIF, animated WebP, MP3, M4A or WAV
- Screenshots of the current source or a selected area, saved as PNG and copied to the clipboard as both an image and a file
- Recent recordings and screenshots with Open, Copy and Show in folder
- Tray menu for every source, setting and quick action
- Global hotkeys that work from full-screen games
- In-app updates from GitHub releases (checked over HTTPS, checksum verified before installing)
- Hardware H.264 encoding when available (NVENC / AMF / Quick Sync), with a CPU fallback if it fails

## Hotkeys

| Shortcut | Action |
| --- | --- |
| `Ctrl+Shift+F7` | Screenshot an area |
| `Ctrl+Shift+F8` | Pick an area to record |
| `Ctrl+Shift+F9` | Start or stop recording |
| `Ctrl+Shift+F10` | Pause or resume |

Closing the window hides Taketwo to the tray; use **Quit Taketwo** in the tray menu to exit.

## Where files go

- Recordings and screenshots: `Videos\Taketwo` by default (change it in the app)
- Settings: `%LOCALAPPDATA%\Taketwo\settings.json`
- Log: `%LOCALAPPDATA%\Taketwo\log.txt`
- FFmpeg is unpacked on first use into `%LOCALAPPDATA%\Taketwo\bin`

## Building

Requires a Rust toolchain (edition 2024, tested with Rust 1.101).

```powershell
cargo build --release
```

The executable is written to `target\release\Taketwo.exe`.

- On the `x86_64-pc-windows-msvc` toolchain the build uses `rc.exe` from Visual Studio Build Tools.
- On the `x86_64-pc-windows-gnu` toolchain, `native-tls` needs `dlltool.exe` from MSYS2 on `PATH` (for example `C:\msys64\ucrt64\bin`). FFmpeg is bundled in `Assets\ffmpeg.br`, so no separate FFmpeg install is needed.

Run the unit tests with:

```powershell
cargo test --lib
```

## License

Taketwo is free software under the GNU General Public License, version 3 or later. See `LICENSE.txt`. FFmpeg and other bundled parts are described in `THIRD-PARTY.txt`.
