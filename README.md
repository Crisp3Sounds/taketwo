# Taketwo

A free and open source screen recording software

A simple Windows screen recorder. Records the full screen, a monitor, a window or a chosen area, with optional cursor, PC sound and microphone. Saves to MP4, MKV, MOV, WebM, AVI, WMV, GIF, WebP, MP3, M4A and WAV.

## Download

Get `Taketwo.zip` from [Releases](https://github.com/Crisp3Sounds/taketwo/releases/latest), unzip it and run `Taketwo.exe`. It needs 64-bit Windows 10 (2004 or later) or Windows 11. The app is not signed, so Windows may warn you the first time.

## Releasing an update

1. Raise `<Version>` in `Taketwo.csproj` (for example 1.2.0 to 1.2.1).
2. Push to `main`.

GitHub Actions builds the app and publishes a release named after that version. Installed copies offer it under **Check for updates**. Pushing without raising the version publishes nothing.

## Building

Needs the .NET 10 SDK. `dotnet publish -c Release -o out` makes `out/Taketwo.exe`.

- `Core`: video stream writer, colour conversion, sound timeline, export formats. Tests in `tests` (needs FFmpeg on the path).
- `Win`: screen and sound capture, encoder, tray icon, updater.
- `Assets/ffmpeg.br`: FFmpeg 9.0.2 for Windows (GPL, gyan.dev build), Brotli-compressed.

## License

Taketwo is licensed under the GNU General Public License, version 3 or later. See [LICENSE](LICENSE). It includes FFmpeg and other components under their own licenses, listed in [THIRD-PARTY.md](THIRD-PARTY.md).
