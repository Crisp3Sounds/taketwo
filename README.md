# Taketwo

A simple, free screen recorder for Windows 10 (2004 or later) and Windows 11, 64-bit. No installer, no account, no watermark.

## Features

- Command palette on `Ctrl+Space` with a blurred backdrop: search every setting and action, or use bangs like `!rec 30s 3440x1440 60fps`, `!save !clip = !rec 30s` and `!live`
- Built-in presets (`presets.json`): save any recording/live recipe as a reusable `!bang`
- Auto-stop recordings and streams after a chosen duration
- Live streaming to Twitch and Kick (RTMPS) or any RTMP(S) ingest (Rumble, custom) via FFmpeg FLV, with stream keys encrypted using Windows DPAPI, optional local MKV copy made from the same encode, bitrate/resolution/FPS controls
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
| `Ctrl+Space` | Open the command palette (settings, actions, bangs) |
| `Ctrl+Shift+F7` | Screenshot an area |
| `Ctrl+Shift+F8` | Pick an area to record |
| `Ctrl+Shift+F9` | Start or stop recording |
| `Ctrl+Shift+F10` | Pause or resume |

Closing the window hides Taketwo to the tray; use **Quit Taketwo** in the tray menu to exit.

## Command palette and bangs

Press `Ctrl+Space` to open the palette. Type to search settings and actions, or start with `!`:

| Bang | What it does |
| --- | --- |
| `!rec` | Record with current settings until stopped |
| `!rec 30s 3440x1440 60fps mp4 high` | Record for 30 s at 3440×1440, 60 fps (flags override settings for this run) |
| `!live` | Go live with the current stream settings |
| `!live twitch 6000k 1080p 60fps 2h` | Stream to Twitch at 6000 kbps, 1080p60, stop after 2 hours |
| `!save !clip = !rec 30s 3440x1440 60fps` | Save a preset `!clip` |
| `!save !quick` | Save current recording settings as a preset |
| `!key <stream key>` | Store the stream key encrypted for your Windows user |
| `!service twitch\|kick\|rumble\|custom` | Choose the streaming service |
| `!url rtmp://server/app` | Set the ingest URL for Rumble or a custom RTMP(S) server |
| `!bitrate 6000k` | Set stream bitrate |

Supported duration units are `s`, `m`, `h`; resolutions include `720p`, `1080p`, `1440p`, `4k` or `WxH`; countdown is `cd=3`. Presets live in `%LOCALAPPDATA%\Taketwo\presets.json`.

### Streaming notes

- Twitch: `rtmps://live.twitch.tv/app`
- Kick: `rtmps://fa723fc1b171.global-contribute.live-video.net/app`
- Rumble/custom: get the ingest URL from your dashboard and set it with `!url`, then set the service with `!service rumble` (or `custom`).
- The stream key is encrypted with Windows DPAPI (`stream_key_enc` in settings) and is never shown in palette previews.
- With "Save local copy while streaming" on, one encode is sent to both the stream and a local `.mkv` file (saved in your output folder) using FFmpeg's tee muxer.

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
