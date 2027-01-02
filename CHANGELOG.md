# Changelog

All notable changes to LoopNest will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

## [0.19.0] - 2027-01-02

### Changed

- The fingerprint and loudness caches now live in separate files (fingerprints.json and loudness.json) instead of one cache.json; existing caches are rebuilt silently
- The registered library and the window geometry now live in separate files (library.json and window.json) instead of one state.json; on first launch after upgrading, the library starts empty and the window position resets
- config.toml sections moved: [loudness] is now [audio.normalization], [font] is now [ui.font], ui.icon_style is now [ui.icon] style, and audio.resampling is now [audio.resampling] method; the old keys are reported as unknown and no longer apply

### Removed

- Migration of a version 1 tracks.json (the format before v0.2.0): it is now moved aside to tracks.json.bak instead of being read
- The state.json fallbacks for the last-folder library and the in-state caches from older builds

## [0.18.3] - 2027-01-02

### Changed

- Player and search icons now sit concentric with their pill ends, and all icons are slightly smaller
- The notice popup now sits flush with the bottom of the track list

### Fixed

- Releasing a seek drag no longer steps the shown position back a second when the drop point falls past a half second
- Startup no longer briefly overwrites the saved window position with 0,0 before restoring it
- Quitting the app on macOS (Cmd+Q) now saves the window geometry and any pending volume/pitch changes, not only closing the window

## [0.18.2] - 2026-12-31

### Changed

- Slightly reduced memory allocations during playback, search, and track registration
- FLAC tracks are now identified faster during registration

## [0.18.1] - 2026-12-30

### Fixed

- The app could crash on the first track selection when the audio callback ran before playback started, as it does on Linux with PipeWire
- On Linux, drag and drop and window position restore now work on Wayland desktops too, by running through XWayland when it is available
- On Linux, the app is no longer reported as not responding while a folder or file dialog is open
- On Linux, the desktop now shows the app's name and icon instead of an unknown application

## [0.18.0] - 2026-12-29

### Added

- Ctrl-[ closes the volume and pitch popups, as Esc does

### Fixed

- Quitting while a track is playing no longer clicks: playback fades out before the window closes
- The transport could briefly show paused for a track selected right after replacing the library, while a loudness measurement for the previous library was still running
- A file whose audio packets all fail to decode could make playback spin instead of ending, and a read error midway could give a track an identity hashed from only part of the file
- A malformed field in state.json no longer discards the whole file, and a tracks.json whose tracks are not an object is moved aside instead of being overwritten as empty

## [0.17.0] - 2026-12-29

### Added

- Keyboard shortcuts to open folders (`Cmd`/`Ctrl` + `O`) and add files (`Cmd`/`Ctrl` + `Shift` + `O`)

### Changed

- Release archives are now built with fat LTO, making the binaries smaller

### Fixed

- A volume in tracks.json that is not a multiple of 5 is now snapped to the nearest multiple when read, matching the slider and keyboard steps

## [0.16.0] - 2026-12-28

### Added

- Clearing the search filter now restores the scroll position from before the search, or keeps the track played from the results in view

### Changed

- Applying a search filter now scrolls to the top of the results
- Reduced memory use during playback on Windows

## [0.15.1] - 2026-12-28

### Changed

- Reduced memory use

### Fixed

- Windows media controls showing LoopNest as an unknown application

## [0.15.0] - 2026-12-27

### Removed

- ADPCM WAV decoding support

## [0.14.0] - 2026-12-27

### Added

- Icon style setting (`icon_style = "line"` in config.toml for outline icons)

## [0.13.6] - 2026-12-27

### Changed

- Unified icon sizes and styles across the toolbar and player
- Reduced the default font size from 13 to 12 and capped it at 14

## [0.13.5] - 2026-12-26

### Changed

- Reduced memory use during playback

## [0.13.4] - 2026-12-26

### Changed

- Adjust player width
- Made the seekbar progress more consistent
- Track switching is now handled inside a single output stream, so the previous track can no longer bleed into the next track's head

### Fixed

- Ogg files whose final page lacks the end-of-stream flag no longer show a duration of 0:00

## [0.13.3] - 2026-12-25

### Fixed

- Muting while paused no longer lets a brief burst of sound through on resume

### Changed

- The toolbar and player were redesigned for a cleaner look: grouped import buttons, an always-visible search field, and a wider seek bar that shows the time in a bubble on hover instead of at rest

## [0.13.2] - 2026-12-24

### Changed

- The default loudness normalization target is now -16 LUFS instead of -18, closer to the level other apps play at
- `target_lufs` in `config.toml` is now clamped to [-24, -10]

## [0.13.1] - 2026-12-23

### Fixed

- A setting with a value of the wrong type in `config.toml` (such as `weight = 600.0`) now falls back to its default with a notice naming the key, instead of discarding every setting
- Idle CPU use is much lower: media-control events wake the app instead of being polled every 10 ms
- CPU use while playing with the window visible is lower: the seek bar and time readout repaint only when their display actually changes

## [0.13.0] - 2026-12-22

### Added

- The resampling used for pitch adjustment and sample-rate conversion can be set to `"sinc"` in `config.toml` for higher quality at higher CPU cost (see Settings files in the README)

### Changed

- Pitch adjustment and sample-rate conversion now use linear interpolation instead of a sinc resampler, roughly halving CPU use while resampling
- A notice stays on screen while the pointer hovers over it, so it can be read at leisure

## [0.12.0] - 2026-12-22

### Added

- The UI font family, size and weight can be set in `config.toml` (see Settings files in the README)

## [0.11.0] - 2026-12-22

### Added

- Loudness normalization can be turned off or given a different target loudness in `config.toml` (see Settings files in the README)

## [0.10.0] - 2026-12-20

### Added

- Symlinked track files inside a registered folder are picked up under the link's own name, so one file can be shared between folders

### Changed

- The pitch icon sits slightly lower, at its optical center

## [0.9.0] - 2026-12-19

### Changed

- Library search now also matches the names of the two folders above each track, so a folder used as a playlist can be searched by name

## [0.8.0] - 2026-12-19

### Added

- Loop tags in FLAC files (LOOPSTART / LOOPLENGTH / LOOPEND) and loop points in WAV files (the smpl chunk) are now honored, like Ogg Vorbis

## [0.7.0] - 2026-12-19

### Changed

- Registering tracks no longer blocks the UI: the list fills in as tracks finish loading, at startup and when opening folders or files
- The folder button now accepts multiple folders at once
- Dropping a folder and files together now registers all of them in drop order, instead of the folder wiping out files dropped before it

## [0.6.1] - 2026-12-18

### Fixed

- Track titles, durations, and the time readout are vertically centered regardless of the platform font
- Hovering the track list's right edge brings the scrollbar back after it fades out
- The seek bar's loop region no longer extends past the bar when the loop tags point beyond the track end
- Mono tracks now play (duplicated to stereo) instead of failing to open the output

## [0.6.0] - 2026-12-16

### Changed

- Volume now ranges from 50 to 150 (default 100), so a track that still sounds quiet after loudness normalization can be raised; silence is the mute's job

## [0.5.0] - 2026-12-15

### Added

- Automatic loudness normalization: tracks are measured on first play and leveled to a common loudness, so soundtracks from different games play at a consistent volume

## [0.4.4] - 2026-12-15

### Changed

- On macOS, the app now uses less memory: the bundle enables libmalloc's space-efficient mode

## [0.4.3] - 2026-12-14

### Changed

- Some UI colors changed slightly

### Fixed

- Match the slider popup's speech-bubble tail color to the popup background

## [0.4.2] - 2026-12-13

### Changed

- Now Playing no longer shows the app icon as cover artwork; the system placeholder is shown instead

## [0.4.1] - 2026-12-11

### Fixed

- The playback time readout now changes seconds evenly at any pitch; before, a fixed refresh interval made the displayed second stretch and shrink while the pitch was changed

## [0.4.0] - 2026-12-11

### Added

- Windows support (x86_64): a portable executable with OS media controls; the media controls show it as an unknown application, as Windows names apps there from their installed identity, which a portable executable does not have
- Linux support (x86_64, glibc 2.35 or later): a portable binary with MPRIS media controls. This build is untested on a real Linux desktop yet, so it may have rough edges; reports are welcome

### Changed

- The pitch icon now turns blue while the current track's pitch differs from the default (100), matching the search button's tint while a filter is active
- On macOS, the title bar now matches the app background color instead of the system dark gray

## [0.3.0] - 2026-12-10

### Added

- Search the library: filter the track list by title, artist, album or file name, with space-separated AND terms matched regardless of case, character width or kana script; the field opens from the search button or Cmd+F, the filter stays in effect after the field closes, and next / previous move within the filtered list

### Fixed

- The Add Files dialog only offered Ogg files; it now offers every supported format

## [0.2.0] - 2026-12-10

### Added

- Play MP3, WAV, M4A and FLAC files, with whole-track looping; precise loop tags remain an Ogg Vorbis feature

### Changed

- Reduce buttons area height
- Rename the tempo control to pitch, with a tuning-fork icon; `tracks.json` moves to format version 2 and version 1 files migrate automatically

### Fixed

- Match the slider popup's speech-bubble tail color to the popup background

## [0.1.0] - 2026-12-09

Initial release.

### Added

- Precise seamless looping of the `LOOPSTART` / `LOOPLENGTH` (or `LOOPEND`) section of Ogg Vorbis tracks, sample-accurate with no gap or click at the join; tracks without loop tags loop as a whole
- Smooth, click-free playback: seeks, pauses, and track changes
- Volume and tempo adjustment, with tempo from 50% to 150% applied live while playing
- Per-track volume and tempo, saved automatically and restored on the next play
- macOS media integration: media keys, Control Center, and AirPods controls
- A track library loaded from a folder (replacing the library) or individual files (added to it), via the buttons or drag and drop
- Keyboard shortcuts for seeking, volume, tempo, play / pause, and mute
