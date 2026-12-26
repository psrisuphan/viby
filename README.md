<p align="center">
  <a href="https://psrisuphan.github.io/viby/">
    <picture>
      <source media="(prefers-reduced-motion: reduce)" srcset="assets/readme/banner-still.webp" />
      <img src="assets/readme/banner.webp" alt="Viby. Play what you own. A translucent green vinyl record turns beside the headline." width="100%" />
    </picture>
  </a>
</p>

<p align="center">
  <b>A desktop player for the music files already on your computer.</b><br />
  Free and open source, for macOS, Windows and Linux.
</p>

<p align="center">
  <a href="https://psrisuphan.github.io/viby/"><b>See it in action</b></a>
  &nbsp;·&nbsp;
  <a href="#install">Install</a>
  &nbsp;·&nbsp;
  <a href="#getting-started">Build it</a>
  &nbsp;·&nbsp;
  <a href="https://github.com/psrisuphan/viby/issues/new?labels=bug&template=bug-report.md">Report a bug</a>
  &nbsp;·&nbsp;
  <a href="https://github.com/psrisuphan/viby/issues/new?labels=enhancement&template=feature-request.md">Request a feature</a>
</p>

<p align="center">
  <a href="https://github.com/psrisuphan/viby/actions/workflows/ci.yml"><img src="https://img.shields.io/github/actions/workflow/status/psrisuphan/viby/ci.yml?branch=main&style=flat-square&label=CI&labelColor=0e0f11&color=79ec83" alt="CI status" /></a>
  <a href="LICENSE"><img src="https://img.shields.io/badge/license-GPL--3.0-79ec83?style=flat-square&labelColor=0e0f11" alt="License: GPL-3.0" /></a>
  <img src="https://img.shields.io/badge/built_with-Rust_·_Tauri_2_·_React_19-79ec83?style=flat-square&labelColor=0e0f11" alt="Built with Rust, Tauri 2 and React 19" />
</p>

<br />

<p align="center">
  <img src="assets/readme/library.webp" alt="Viby's song library with cover art, playlists and the player bar, and the mini player floating in front." width="100%" />
</p>

## Your music stays home

Point Viby at your music folders and it reads the tags into a local library. Playback, search and the equalizer work offline, with no account and no analytics.

A few extras can use the network. They're optional, and [listed below](#optional-network-requests).

## The cover lights the room

Theater mode fills the screen with the album you're playing and takes its colors from the artwork. When you want less, the mini player keeps the controls in one small window.

<p align="center">
  <img src="assets/readme/theater.webp" alt="Theater mode with three different albums. Each background takes its colors from the cover." width="100%" />
</p>

## Shape the sound

Use the 10-band graphic equalizer for quick changes, or the parametric one to set frequency, gain and Q for each band. Songs can keep their own graphic EQ.

**AutoEQ** takes a measurement of your headphones and a target curve, then works out up to ten filters to get from one to the other. It runs on your machine, in Rust.

<p align="center">
  <img src="assets/readme/equalizer.webp" alt="The parametric equalizer, with eight filters and their combined frequency response." width="82%" />
</p>

> **Hear it first:** the [website](https://psrisuphan.github.io/viby/#equalizer) has a playable copy of the graphic equalizer.

## Twenty-six ways to dress it

From Dracula and Nord to Rosé Pine Dawn and Gruvbox Light. You can also hide the app name and the visualizer in the title bar.

<p align="center">
  <img src="assets/readme/themes.webp" alt="One Viby window cut into diagonal slices, each in a different theme." width="100%" />
</p>

## Features

| Feature | What it does |
| :-- | :-- |
| **Formats** | MP3, FLAC, WAV, AIFF, Ogg Vorbis, Ogg Opus, AAC and M4A (AAC or ALAC). Support depends on the codec and container, not just the file extension. |
| **Gapless handoff** | Tracks run straight into each other when the next one has preloaded and matches the current sample rate and channel count. Silence inside your files is left alone. |
| **Sound Check** | Evens out loud and quiet tracks, using ReplayGain track tags or Viby's own background analysis. |
| **Queue** | Shuffle, repeat one or all, and drag to reorder. Saved playlists keep their own order. |
| **Playlists** | Create them, add songs, reorder them, then play, shuffle or queue the lot. |
| **Search** | Matches the start of any word in titles, artists, albums, album artists and genres. |
| **Folder scanning** | Scans when you add a folder or choose **Music Folders → Scan Now**, and at startup if the last automatic scan was over 24 hours ago. It doesn't watch folders in between. |
| **Discord status** | Shows what you're playing on your profile. Off by default. |

### Keyboard shortcuts

Use <kbd>⌘</kbd> on macOS and <kbd>Ctrl</kbd> on Windows and Linux.

| Keys | Action |
| :-- | :-- |
| <kbd>Space</kbd> | Play or pause |
| <kbd>⌘ / Ctrl</kbd> <kbd>K</kbd> | Search |
| <kbd>⌘ / Ctrl</kbd> <kbd>→</kbd> or <kbd>←</kbd> | Next track, or previous track / restart |
| <kbd>⌘ / Ctrl</kbd> <kbd>Shift</kbd> <kbd>→</kbd> or <kbd>←</kbd> | Skip 5 seconds forward or back |
| <kbd>⌘ / Ctrl</kbd> <kbd>↑</kbd> or <kbd>↓</kbd> | Volume up or down |

## Install

Download Viby from [GitHub Releases](https://github.com/psrisuphan/viby/releases/latest):

- **macOS** (Apple silicon): `.dmg`
- **Windows** (64-bit): `.exe` or `.msi`
- **Linux** (x86_64): `.deb`, `.rpm` or `.AppImage`

The installers aren't signed, so your system will warn you the first time you open Viby. The [install guide](docs/installing.md) shows what to do on each system.

## Getting started

To build Viby yourself, you need the following.

### Prerequisites

- **Node.js** 22.12 or newer on the 22.x line
- **Rust**, through [rustup](https://rustup.rs/). It picks up the version pinned in [`rust-toolchain.toml`](rust-toolchain.toml) for you.
- The [Tauri prerequisites](https://tauri.app/start/prerequisites/) for your operating system

<details>
<summary><b>Linux packages</b> (Debian, Ubuntu, Arch, Fedora)</summary>

#### Debian / Ubuntu

```bash
sudo apt update
sudo apt install -y build-essential curl wget file pkg-config libssl-dev libglib2.0-dev libgtk-3-dev libwebkit2gtk-4.1-dev libayatana-appindicator3-dev librsvg2-dev libasound2-dev libdbus-1-dev libsoup-3.0-dev libudev-dev libcairo2-dev libpango1.0-dev libatk1.0-dev libgdk-pixbuf-2.0-dev
```

#### Arch Linux

```bash
sudo pacman -Syu --needed base-devel curl wget file openssl glib2 webkit2gtk-4.1 gtk3 libayatana-appindicator librsvg alsa-lib dbus libsoup3 cairo pango atk gdk-pixbuf2
```

#### Fedora

```bash
sudo dnf5 group install -y development-tools
sudo dnf5 install -y curl wget file pkgconf-pkg-config openssl-devel glib2-devel gtk3-devel webkit2gtk4.1-devel libayatana-appindicator-gtk3-devel librsvg2-devel alsa-lib-devel dbus-devel libsoup3-devel libappstream-glib libudev-devel cairo-devel pango-devel atk-devel gdk-pixbuf2-devel
```

</details>

### Run it

```bash
git clone https://github.com/psrisuphan/viby.git
cd viby
npm ci
npm run tauri dev
```

### Package it

```bash
npm run tauri build
```

Installers for your platform land in `src-tauri/target/release/bundle/`: `.app` and `.dmg` on macOS, `.msi` and `.exe` on Windows, and `.deb`, `.rpm` and `.AppImage` on Linux.

For publishing and checking releases, see the [release guide](docs/releasing.md), the [native smoke checklist](docs/native-smoke.md) and the [installed-app benchmark protocol](docs/native-benchmark.md).

## Under the hood

| Part | Built with |
| :-- | :-- |
| Desktop shell | [Tauri 2](https://v2.tauri.app/), using the operating system's own webview |
| Interface | React 19, TypeScript, Zustand and plain CSS |
| Audio | [Symphonia](https://github.com/pdeljanov/Symphonia) and [Rodio](https://github.com/RustAudio/rodio) in Rust, with a separate decoder for Opus |
| Tags | Lofty |
| Library and search | SQLite with FTS5 |

The [architecture guide](docs/architecture.md) covers state ownership, playback ordering and failure recovery. The [system design specification](<docs/System Design and Operations Specification.pdf>) (PDF, 62 pages) adds diagrams and acceptance scenarios.

<details>
<summary><b>Project structure</b></summary>

```text
viby/
├── assets/                  # README images
├── desktop/                 # Linux desktop, AppStream, and search integration
├── site/                    # Landing page, published to GitHub Pages
├── tests/browser/           # Browser-only test routes and Tauri shims
├── src/                     # React frontend UI
│   ├── app/                 # Entry points, shell, initialization, and lifecycle
│   ├── features/            # Home, library, playback, playlist, EQ, search, and settings
│   ├── shared/              # Reusable UI, hooks, types, utilities, and styles
│   ├── infrastructure/      # Tauri IPC, event listeners, and storage adapters
│   └── generated/           # Generated TypeScript IPC contract
└── src-tauri/               # Native Rust application core
    └── src/
        ├── app/             # Native startup, managed state, and lifecycle
        ├── commands/        # Tauri handlers and typed IPC registration
        ├── audio/           # Audio device, decoding, DSP, and streaming
        ├── playback/        # Queue, ordering, transitions, and preferences
        ├── library/         # Database, scanning, metadata, and play history
        ├── integrations/    # Discord, remote artwork, and system media helpers
        ├── platform/        # Desktop windows, background tasks, and OS adapters
        └── models/          # Shared data and event payloads
```

Keep feature decisions with the feature that owns them. Frontend actions call the typed IPC adapter, and Tauri handlers delegate to the Rust module that owns the operation. For example, EQ export is formatted in `audio/eq_export.rs`, and the audio runtime and playback commands share queue advancement through `playback/advance.rs`.

</details>

## Testing

```bash
# Frontend unit and component tests
npm test

# Rust unit tests
cargo test --manifest-path src-tauri/Cargo.toml --lib --locked

# CI wiring and tooling scripts
npm run check:workflow-triggers
```

[CONTRIBUTING.md](CONTRIBUTING.md#local-checks) has the full list of local checks.

## Local data & logs

The [privacy notice](PRIVACY.md) covers what Viby keeps, for how long, and what each storage control clears. App data normally lives here:

| System | Folder |
| :-- | :-- |
| macOS | `~/Library/Application Support/com.viby.app/` |
| Windows | `%APPDATA%\com.viby.app\` |
| Linux | `$XDG_DATA_HOME/com.viby.app/`, or `~/.local/share/com.viby.app/` |

<details>
<summary><b>What's in that folder</b></summary>

Depending on the features you use:

- `viby.db`: SQLite library, playlists, play history, and per-track EQ overrides.
- `viby.db.pre-migration-<uuid>.bak`: verified snapshots made before upgrading an existing library. They stay until you remove them.
- `playback-preferences.json`: volume, mute, shuffle, and repeat.
- `window_state.json`: main window position and size.
- `gpu_settings.json`: hardware rendering setting.
- `headphone-measurements/`: imported and user-created measurements (`.txt` or `.csv`).
- `target-reference/`: bundled target curves, copied here at startup when missing, plus any you import (`.txt` or `.csv`).
- `discord_artwork_cache.json`: cached artwork lookups for Discord status.
- `mpris-artwork/`: cover images shown by system media controls. Pruned toward 96 files and 64 MiB on a best-effort basis.
- `viby_profiler.log`: local diagnostics and panic reports.

</details>

### Optional network requests

- **Discord Rich Presence** is off by default. When it's on, Viby sends the track title, artist, album, playing or paused status, and timing to the Discord app on your computer. You can choose to include audio quality. Discord may show this on your profile.
- **Discord artwork and links:** with Rich Presence on, Viby can send the album name, track or album artist, and store country code to Apple's iTunes Search API, even if Discord isn't connected. Viby checks your regional store first and tries the US store if needed. Your status shows the matched cover and any album and artist links, or the Viby logo without links if there's no match. Viby never sends audio files or embedded artwork to Apple.
- **Online EQ measurements:** if you choose to download the database, Viby fetches the PEQHUB Squig-Rank measurements from GitHub (`raw.githubusercontent.com`). Searching and EQ calculations then run locally, and your library and headphone searches aren't sent.

## Contributing

Bug reports, ideas and pull requests are welcome. Start with [CONTRIBUTING.md](CONTRIBUTING.md) and the [coding standards](docs/coding-standards.md), and report security problems [privately](SECURITY.md).

## License

Viby is licensed under the [GPL-3.0](LICENSE).

## Acknowledgments

- Made by [psrisuphan](https://github.com/psrisuphan), [Bukutsu](https://github.com/Bukutsu) and other contributors.
- AutoEQ builds on ideas from [autoeq-c](https://github.com/peqdb/autoeq-c/).
- [Vinyl icons](https://www.flaticon.com/free-icons/vinyl) by Those Icons, from Flaticon.
- Thanks to the developers of [Tauri](https://tauri.app/), [Symphonia](https://github.com/pdeljanov/Symphonia) and [Rodio](https://github.com/RustAudio/rodio).

<sub>The albums and artists in these images are made up.</sub>
