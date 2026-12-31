TAKETWO 1.4.0
A simple screen recorder for Windows 10 (version 2004 or later) and Windows 11, 64-bit.

Run Taketwo.exe. Nothing to install.
Windows may say "Windows protected your PC" because the app is not signed.
Choose More info, then Run anyway.

Ctrl+Space      open the command palette (settings, actions and !bang presets)
Ctrl+Shift+F7   screenshot an area
Ctrl+Shift+F8   pick an area to record
Ctrl+Shift+F9   start or stop recording
Ctrl+Shift+F10  pause or resume

Command palette examples:
  !rec 30s 3440x1440 60fps     record for 30 seconds at that size and frame rate
  !save !clip = !rec 30s       save that recipe as a preset
  !key <stream key>            save your stream key securely (encrypted)
  !live twitch 6000k 1080p 60fps
                               start streaming (Twitch and Kick built in,
                               Rumble/custom via !url)

Right-click the icon by the clock to record the full screen, a window or an area,
take a screenshot, change settings, check for updates, or quit.
The X button hides Taketwo there. Choose Quit in that menu to close it.

The main window lets you:
  - choose a source (area, all screens, a monitor, or a window)
  - turn the cursor, PC sound and microphone on or off
  - pick the format, quality, frame rate and countdown
  - copy finished recordings and screenshots to the clipboard automatically
  - open, copy or reveal recent files

While recording, a small bar at the bottom of the screen shows the time,
audio levels, and Pause/Stop buttons. You can drag it out of the way.

Terminal / PowerShell (run taketwo-cli.exe next to Taketwo.exe):
  taketwo-cli.exe --help
  taketwo-cli.exe status
  taketwo-cli.exe record 30s 3440x1440 60fps
  taketwo-cli.exe live --service twitch --bitrate 6000k
  taketwo-cli.exe screenshot --area
  taketwo-cli.exe stop
Commands are sent to the running Taketwo; if it is not running it starts
hidden in the tray, runs the command, and stays available.

Recordings and screenshots go to Videos\Taketwo unless you change the folder.
Screenshots are saved as PNG and also copied to the clipboard as an image.
If something goes wrong, details are in %LOCALAPPDATA%\Taketwo\log.txt

Taketwo is free software under the GNU General Public License, version 3 or
later. See LICENSE.txt, and THIRD-PARTY.txt for FFmpeg and the other parts.
Source code: https://github.com/Crisp3Sounds/taketwo
