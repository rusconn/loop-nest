# LoopNest

LoopNest is a music player for PC game soundtracks. Game music files often carry loop tags marking the section that is meant to repeat; LoopNest loops that section seamlessly and sample-accurately, the way it loops in the game itself, and tracks without loop tags simply loop as a whole.

A [web version](https://loop-nest.web.app/) is also available for trying LoopNest out or for use on mobile.

## Features

- **Precise seamless looping** — loops the `LOOPSTART` / `LOOPLENGTH` (or `LOOPEND`) section with no gap or click at the join; tracks without loop tags loop as a whole.
- **Smooth playback** — click-free seeks, pauses, and track changes.
- **Automatic loudness normalization** — each track's loudness is measured (BS.1770) and playback is leveled to a common target, so soundtracks from different games play at a consistent volume.
- **Volume and pitch adjustment** — from 50% to 150%, applied live while playing, with no click, gap, or stutter.
- **Automatic per-track memory** — volume and pitch are saved per track and restored the next time it plays.
- **Library search** — filter a large library down to what you want to hear.
- **OS media integration** — works with the media keys and the system's Now Playing controls.
- **No network access** — LoopNest never connects to the network; there are no accounts, no telemetry, and no update checks.
- **Lightweight** — a native app in a single binary of about 12 MB on macOS and Windows, using around 25 MB of memory while playing.

## Supported formats

- ogg (`LOOPSTART` + `LOOPLENGTH`/`LOOPEND` supported)
- flac (`LOOPSTART` + `LOOPLENGTH`/`LOOPEND` supported)
- wav (loop points in the `smpl` chunk supported)
- mp3
- m4a

## Requirements

- macOS 11 or later, Apple Silicon (arm64)
- Windows 10 or later, x86_64
- Linux x86_64 with glibc 2.35 or later (Ubuntu 22.04+, Debian 12+)

## Install

Download the archive for your platform from the [Releases](https://github.com/rusconn/loop-nest/releases) page.

### macOS

1. Unzip the archive and move `LoopNest.app` to your Applications folder.
2. The app is not notarized, so macOS blocks the first launch. Try to open it once, then go to **System Settings → Privacy & Security** and choose **Open Anyway**. Alternatively, run `xattr -dr com.apple.quarantine /Applications/LoopNest.app` in Terminal.

### Windows

1. Unzip the archive and put `loop-nest.exe` wherever you like.
2. The executable is not signed, so SmartScreen may block the first launch. Choose **More info**, then **Run anyway**.

On Windows, LoopNest creates a Start-menu shortcut on first launch so the media controls can show its name; the shortcut is recreated if deleted.

### Linux

Linux support is experimental. The build is verified on Debian 13 with GNOME in a virtual machine (through Rosetta on Apple Silicon); other desktops and native x86_64 hardware are untested, and reports are welcome.

1. Extract the tarball and put `loop-nest` wherever you like, for example `~/.local/bin/`.
2. It needs the ALSA, D-Bus, fontconfig, Wayland, X11, and libxkbcommon libraries at runtime, which most desktops already have. On Debian/Ubuntu: `sudo apt install libasound2 libdbus-1-3 libfontconfig1 libwayland-client0 libx11-6 libx11-xcb1 libxcb1 libxi6 libxcursor1 libxkbcommon0 libxkbcommon-x11-0`. On PipeWire systems, sound goes through the `pipewire-alsa` package. The open dialogs go through xdg-desktop-portal, so a portal backend (such as xdg-desktop-portal-gtk) must be installed.

On Linux, LoopNest installs a desktop entry and icon under `~/.local/share/` on first launch so the desktop can show its name and icon; they are refreshed if the binary moves.

## Usage

1. Register your music, in any of these ways:
   - Pick folders with the folder button
   - Pick files with the stacked-files button
   - Drag and drop folders or files onto the window
2. Click a track to play it.

Registering from folders **replaces** the library with the folders' contents, while registering files **adds** them to the current library. A drop that includes a folder replaces; a drop of files only adds. The library is remembered, so it is there again the next time you start LoopNest.

### Search

The search field at the top right searches the library by title, artist, album, file name, or folder name; separate words with spaces to require all of them. The filter stays applied until the field is emptied; `Enter` in the field plays the first match.

One way to organize a library: keep one folder per game under a common parent folder, open the parent folder, and narrow the list by searching a game folder's name. Search matches the folder a track sits in and the one above it, so the whole collection stays one search away. A track can belong to several folders at once through symbolic links: a link inside a registered folder is picked up under the link's own name, and its volume and pitch are shared with the original.

### Keyboard shortcuts

| Key                          | Action                                 |
| ---------------------------- | -------------------------------------- |
| `Cmd`/`Ctrl` + `O`           | Open folders                           |
| `Cmd`/`Ctrl` + `Shift` + `O` | Add files                              |
| `Space` or `p`               | Play / pause                           |
| `←` / `→`                    | Seek back / forward 5 seconds          |
| `Cmd`/`Ctrl` + `↑` / `↓`     | Volume ±5                              |
| `Shift` + `↑` / `↓`          | Pitch ±1%                              |
| `m`                          | Mute                                   |
| `Cmd`/`Ctrl` + `F`           | Search the library                     |
| `Esc` or `Ctrl` + `[`        | Leave the search field / close a popup |
| `Cmd`/`Ctrl` + `Q`           | Quit                                   |

## Settings files

Two files are yours to touch:

### config.toml

App-wide settings. Read at startup; restart LoopNest to apply changes. Write only the settings you want to change; anything left out keeps its default. LoopNest never creates the file, so create it yourself to change a setting.

| Platform      | Path                                                                  |
| ------------- | --------------------------------------------------------------------- |
| macOS / Linux | `$XDG_CONFIG_HOME/loop-nest/config.toml` (`~/.config/...` by default) |
| Windows       | `%APPDATA%\rusconn\loop-nest\config\config.toml`                      |

Default values:

```toml
[loudness]
enabled = true
target_lufs = -16.0 # clamped to [-24, -10]

[font]
# family = "Menlo" # macOS
# family = "Consolas" # Windows
# family = "DejaVu Sans Mono" # Linux
size = 12.0 # clamped to [10, 14]
weight = 600 # clamped to [100, 900]

[ui]
icon_style = "fill" # or "line" for outline icons

[audio]
resampling = "linear" # or "sinc" for higher quality at higher CPU cost
```

### tracks.json

Per-track volume and pitch. Entries are keyed by a fingerprint of the audio data itself, so a track keeps its settings when the file is moved, renamed, or retagged. Copy this file to another machine to carry your per-track settings over.

| Platform      | Path                                                                  |
| ------------- | --------------------------------------------------------------------- |
| macOS / Linux | `$XDG_CONFIG_HOME/loop-nest/tracks.json` (`~/.config/...` by default) |
| Windows       | `%APPDATA%\rusconn\loop-nest\config\tracks.json`                      |

## License

LoopNest is free software, distributed under the terms of the [GNU General Public License version 3](LICENSE) or (at your option) any later version. See the [LICENSE](LICENSE) file for the full text, and [THIRD-PARTY-NOTICES.md](THIRD-PARTY-NOTICES.md) for the licenses of the libraries it builds on.
