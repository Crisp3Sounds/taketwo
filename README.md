<p align="center">
  <img src="Assets/Taketwo.png" width="390" alt="Taketwo">
</p>

<h1 align="center">Taketwo for Windows</h1>

<p align="center">
  Record your screen, save an instant replay, or stream live.<br>
  Free and open source. No installer, account, or watermark for local recording.
</p>

<p align="center">
  <a href="https://github.com/Crisp3Sounds/taketwo/releases">Releases</a> ·
  <a href="#first-recording">Quick start</a> ·
  <a href="#choose-a-capture-mode">Compare modes</a> ·
  <a href="#build-from-source">Build from source</a>
</p>

Taketwo is a native Rust app for **64-bit Windows 10 (version 2004 or later) and Windows 11**. Capture a single window for a tutorial, combine sources into a scene, or keep the app in the system tray and control it with global shortcuts.

## Settings

While idle, click **Settings** at the bottom of the window. Choose **Recording**, **Audio**, or **Streaming**. Changes save automatically. Click **Done** or press **Esc** to return.

To set a stream key, open **Streaming**, click **Add key** or **Replace key**, paste with **Ctrl+V**, and press **Enter**. The key stays masked. **Ctrl+A** selects just the value in the key prompt.

In the command palette, click or drag to select text, use the mouse wheel to browse results, and click a result to run it.

## First recording

1. Open `Taketwo.exe` from a [release](https://github.com/Crisp3Sounds/taketwo/releases) or [build it locally](#build-from-source). FFmpeg comes bundled.
2. Choose **Full screen** for all displays, **Monitor** for one display, **Window** for one app, or **Area** to draw a rectangle. Check the preview before you start.
3. Choose whether to include the cursor, PC sound, and microphone. Pick a format, quality, and frame rate. MP4 is a good starting point for sharing.
4. Press **Ctrl+Shift+F9** to start. Press it again to stop. Find your file in the `Videos\Taketwo` folder or open it from the recent captures list.

Closing the window keeps Taketwo in the system tray. Choose **Quit Taketwo** from the tray menu to exit.

## Choose a capture mode

| Mode | When to use it | How to start | What you get |
| --- | --- | --- | --- |
| Recording | You know when the action starts | **Ctrl+Shift+F9** | A file covering the session, with optional pause and auto-stop |
| Instant replay | You want to keep only the highlights | Run `!replay start` before the action, then `!replay 30` | A clip of the last 30 seconds available |
| Live stream | You want an audience to watch in real time | Configure a destination, then run `!live` | An RTMP(S) stream with an optional local MKV copy |
| Screenshot | You need a still image or text from the screen | **Ctrl+Shift+F7** to select an area | A PNG on disk and a copy on the clipboard |

Open the command palette with **Ctrl+Space** to run commands beginning with `!`.

**Replay uses disk space.** It writes a continuous background recording until you run `!replay stop`. Start it while idle and check it with `!replay status`. To trim the newest completed recording instead, use `!clip 30` to extract its last 30 seconds.

## Capture and sound

- **Recording controls.** Set a 3- or 5-second countdown. The floating bar shows elapsed time and audio levels, with controls to pause, resume, or stop.
- **Audio mixer.** Adjust PC and microphone volume independently, correct timing offsets, and enable microphone cleanup. Both sources mix into one audio track.
- **Encoding.** Taketwo can use NVIDIA NVENC, AMD AMF, or Intel Quick Sync for H.264, with a CPU fallback. For demanding captures such as 4K at 60 fps, prefer a single source. Scenes use software compositing.
- **Screenshots and text.** Search the palette for `OCR` to read the current source or the last screenshot. Windows OCR needs an installed recognition language. The last-screenshot action copies the text and saves a `.txt` file beside the PNG.

| Output | Formats |
| --- | --- |
| Video | MP4, MKV, MOV, WebM, AVI, WMV |
| Animation | GIF, animated WebP |
| Audio only | MP3, M4A, WAV |
| Screenshot | PNG |

## Keyboard shortcuts

| Shortcut | Action |
| --- | --- |
| **Ctrl+Space** | Search settings, actions, and presets |
| **Ctrl+Shift+F7** | Screenshot a selected area |
| **Ctrl+Shift+F8** | Pick an area to record |
| **Ctrl+Shift+F9** | Start or stop recording |
| **Ctrl+Shift+F10** | Pause or resume recording |

## Command palette

Press **Ctrl+Space**, type a command, and press Enter. For example, run `!save !demo = !rec 30s 1080p 60fps mp4 high` once. Then enter `!demo` whenever you need a 30-second demo with those settings.

| Command | Result |
| --- | --- |
| `!rec 2m 1920x1080 30fps cd=3` | Start a two-minute recording after a three-second countdown |
| `!save !quick` | Save current recording settings as a shortcut |
| `!profile save Studio` | Save a settings profile without secrets or the output folder |
| `!profile load Studio` | Restore the profile while idle |
| `!profiles` | List saved profiles |
| `!devices` | List detected webcams and capture cards without starting capture |

Durations accept `s`, `m`, or `h`. Use `720p`, `1080p`, `1440p`, `4k`, or an explicit size such as `3440x1440`.

### Live streaming

1. Choose a service with `!service twitch`, `!service kick`, `!service rumble`, or `!service custom`. For Rumble or a custom server, enter the ingest address from your dashboard with `!url <ingest-url>`.
2. Enter `!key <stream-key>` in the app palette to keep the key out of shell history. Taketwo encrypts it for your Windows user with DPAPI.
3. Set a bitrate with `!bitrate 6000k`. Enable **Save local copy while streaming** if you also want an MKV from the same encode.
4. Run `!live` to start. For a timed Twitch stream, use `!live twitch 6000k 1080p 60fps 2h`.

### Scenes

A scene combines layers on one canvas. Run these commands one at a time to add a title over a monitor capture, then select the scene for recording or streaming.

```text
!scene add Tutorial 1920 1080
!scene source Tutorial monitor 0 0 1920 1080 1
!scene source Tutorial text 60 60 900 80 48 "Getting started"
!scene Tutorial
```

Use `!scenes` to list scenes. The **Scene** tab previews the composition. The palette lets you choose a cut or fade transition.

<details>
<summary>Layer examples and optional integrations</summary>

Source coordinates follow the order `x y width height`. Replace the example image path with a local PNG.

```text
!scene source Tutorial image 40 180 300 300 "C:\logo.png"
!scene source Tutorial area 0 0 640 360 100 100 640 360
!scene layer Tutorial 2 opacity 0.8
!scene layer Tutorial 2 move 10 20
!scene layer Tutorial 2 resize 640 360
!scene layer Tutorial 2 hide
!scene layer Tutorial 2 show
```

- **Discord and Fluxer.** Use `!presence <client-id> [pipe-path]` to enable Rich Presence over local IPC. Check status with `!presence` or disable it with `!presence off`.
- **OpenSubsonic.** Connect through the palette with `!subsonic <server-url> <username> <password>`. Search and queue tracks with `!music play <query>`. Use `!music pause`, `!music resume`, `!music next`, or `!music volume 60`. Playback goes to the default output device and can be heard in recordings and streams when PC sound is enabled.

</details>

## Command line

Run these examples in PowerShell from the folder containing both executables. The console companion starts Taketwo in the tray if needed, sends commands through a local named pipe, and returns a nonzero exit code on error.

```powershell
.\taketwo-cli.exe --help
.\taketwo-cli.exe status                       # JSON for scripts
.\taketwo-cli.exe record --duration 2m --size 1080p --format mkv --quality high
.\taketwo-cli.exe pause
.\taketwo-cli.exe resume
.\taketwo-cli.exe stop
.\taketwo-cli.exe screenshot --area
.\taketwo-cli.exe ocr screen
.\taketwo-cli.exe ocr "C:\path\shot.png"
.\taketwo-cli.exe bang "!profiles"
```

Use `Taketwo.exe --background` to start directly in the tray.

## Files and settings

Recordings and screenshots go to `Videos\Taketwo` by default. Change the output folder in the app. Open `%LOCALAPPDATA%\Taketwo` in File Explorer to find these files.

| Path | Contents |
| --- | --- |
| `settings.json` | App preferences and encrypted credentials |
| `presets.json` | Saved palette shortcuts |
| `scenes.json` | Scene layouts |
| `log.txt` | Diagnostic log |
| `bin\` | FFmpeg unpacked on first use |

## Build from source

Use 64-bit Windows and a Rust toolchain supporting edition 2024. Choose the tools that match your Rust target.

| Target | Build tools |
| --- | --- |
| `x86_64-pc-windows-msvc` | Visual Studio Build Tools with the Windows SDK and `rc.exe` |
| `x86_64-pc-windows-gnu` | MSYS2 with `dlltool.exe` and `windres.exe` on PATH, for example in `C:\msys64\ucrt64\bin` |

From the repository root, run the tests and build both executables.

```powershell
cargo test --locked
cargo build --release --locked
.\target\release\Taketwo.exe
```

The console companion is written to `target\release\taketwo-cli.exe`. The build uses the bundled `Assets/ffmpeg.br`.

## License

Taketwo is free software under the [GNU General Public License v3.0 or later](LICENSE.txt). See [third-party notices](THIRD-PARTY.txt) for FFmpeg and other bundled components.
