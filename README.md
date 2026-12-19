# LoopNest

LoopNest is a music player for PC game soundtracks. Game music files often carry loop tags marking the section that is meant to repeat; LoopNest loops that section seamlessly and sample-accurately, the way it loops in the game itself, and tracks without loop tags simply loop as a whole.

A [web version](https://loop-nest.web.app/) is also available for trying LoopNest out or for use on mobile.

## Features

- **Precise seamless looping** — loops the `LOOPSTART` / `LOOPLENGTH` (or `LOOPEND`) section with no gap or click at the join; tracks without loop tags loop as a whole.
- **Smooth playback** — click-free seeks, pauses, and track changes.
- **Automatic loudness normalization** — each track's loudness is measured (BS.1770) and playback is leveled to a common target, so soundtracks from different games play at a consistent volume.
- **Volume and pitch adjustment** — from 50% to 150%, applied live while playing, with no click, gap, or stutter.
- **Automatic per-track memory** — volume and pitch are saved per track and restored the next time it plays.
- **Library search** — filter by title, artist, album, file name, or folder name, for libraries that hold many games' soundtracks at once.
- **OS media integration** — works with the media keys and the system's Now Playing controls.
- **Lightweight** — a native app in a single ~15 MB binary, using roughly ~25 MB of memory while playing.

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

The Windows media controls show LoopNest as an unknown application: Windows names the app there from its installed identity, which a portable executable does not have.

### Linux

Note: the Linux build is untested on a real Linux desktop yet, as the author has no Linux machine. It may have rough edges; reports are welcome.

1. Extract the tarball and put `loop-nest` wherever you like, for example `~/.local/bin/`.
2. It needs the ALSA, D-Bus, fontconfig, and libxkbcommon-x11 libraries at runtime, which most desktops already have. On Debian/Ubuntu: `sudo apt install libasound2 libdbus-1-3 libfontconfig1 libxkbcommon-x11-0`. The open dialogs go through xdg-desktop-portal, so a portal backend (such as xdg-desktop-portal-gtk) must be installed.

## Usage

- The round buttons above the track list load music: the folder button **replaces** the library with a folder's contents; the stacked-files button **adds** individual files to the current library.
- Drag and drop works the same way: dropping a folder replaces the library, dropping files adds them.
- The magnifier button searches the library. The filter stays applied after the search field closes; `Enter` in the field plays the first match.
- Click a track to play it.

### Keyboard shortcuts

| Key                      | Action                        |
| ------------------------ | ----------------------------- |
| `←` / `→`                | Seek back / forward 5 seconds |
| `Cmd`/`Ctrl` + `↑` / `↓` | Volume ±5                     |
| `Shift` + `↑` / `↓`      | Pitch ±1%                     |
| `Space` or `p`           | Play / pause                  |
| `m`                      | Mute                          |
| `Cmd`/`Ctrl` + `F`       | Search the library            |
| `Esc`                    | Close the search field        |

## Supported formats

- ogg (`LOOPSTART` + `LOOPLENGTH`/`LOOPEND` supported)
- flac (`LOOPSTART` + `LOOPLENGTH`/`LOOPEND` supported)
- wav (loop points in the `smpl` chunk supported)
- mp3
- m4a

## License

LoopNest is free software, distributed under the terms of the [GNU General Public License version 3](LICENSE) or (at your option) any later version. See the [LICENSE](LICENSE) file for the full text, and [THIRD-PARTY-NOTICES.md](THIRD-PARTY-NOTICES.md) for the licenses of the libraries it builds on.
