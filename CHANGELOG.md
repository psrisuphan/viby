# Changelog

## Unreleased

### Added

- Match my headphones: pick your headphones, pick how they should sound, and
  Viby sets the equalizer. You can use your own measurement and target files,
  compare before and after, try another sound, or undo it. Advanced keeps every parametric EQ and AutoEQ control.
- The graphic EQ is now a graph with points you can drag, for all music and
  for single tracks. You can also type an exact value or use the arrow keys.

### Changed

- Matching uses one headphone and one target at a time. If you had several
  selected, Viby uses the last one.
- Shelf filters in the parametric EQ now follow their Q setting. Before,
  playback treated every shelf as Q 0.71 whatever you set, so an existing EQ
  or preset with a shelf at another Q will sound different. It now matches
  the graph.
- An EQ now sounds nearly the same at every sample rate. Treble bands change
  the most on 88.2 kHz and higher files and with oversampling on.

### Fixed

- AutoEQ no longer suggests settings that Viby then refuses to apply.
- Importing an EQ file now recognises every shelf, low-pass and high-pass
  name instead of turning some into peak filters, and tells you when a file
  uses a filter Viby can't play.
- The online headphone window is laid out properly even if you haven't opened
  Search first. You can search it by source, it says when more than 50
  headphones match, and an imported headphone is selected for you.
- The main seek bar now follows playback smoothly and jumps straight to
  the current position when you change songs, skip or return to the window.
- Discord status now checks both the artist and album before showing a
  cover or Apple Music links. Viby searches your regional store first,
  then the US store if needed. It clears old artwork lookups automatically
  and no longer links song titles to the wrong track.

## [0.1.0] - 2026-12-26

The first packaged release of Viby, a desktop player for the music files
already on your computer.

### Installers

- DMG for Macs with Apple silicon, MSI and setup EXE for Windows, and DEB, RPM
  and AppImage for Linux.
- The installers are not signed, so your system will warn you the first time.
  See the [install guide](docs/installing.md).

### Library

- Scan your music folders into a local library, then browse songs, albums and
  artists, or filter songs by genre. Viby does not watch folders between scans.
- Search titles, artists, albums, album artists and genres from the sidebar or
  with Cmd/Ctrl+K.
- Select, sort and play songs straight from the list, and build playlists you
  can rename and reorder.

### Playback

- Play MP3, FLAC, WAV, AIFF, Ogg Vorbis, Ogg Opus, AAC and M4A (AAC or ALAC).
- Gapless handoff when the next track has preloaded and matches the current
  sample rate and channel count.
- A queue with shuffle, repeat and drag to reorder.
- Sound Check evens out loud and quiet tracks, using ReplayGain track tags or
  Viby's own analysis.

### Equalizer

- A 10-band graphic equalizer, a parametric equalizer and per-song graphic EQ.
- AutoEQ computes filters on your machine from a headphone measurement and a
  target curve.

### Interface

- A mini player, a full-screen theater mode and 26 themes.
- Keyboard shortcuts, and system media controls on macOS, Windows and Linux.

### Privacy

- No account and no analytics. Discord status is off by default, and the
  headphone measurement database is downloaded only when you ask for it. See
  the [privacy notice](PRIVACY.md).

See [GitHub Releases](https://github.com/psrisuphan/viby/releases) for
published versions and downloads.
