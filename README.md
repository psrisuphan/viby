<!-- Improved compatibility of back to top link: See: https://github.com/othneildrew/Best-README-Template/pull/73 -->
<a id="readme-top"></a>

<!-- PROJECT SHIELDS -->
<p align="center">
  <img src="https://img.shields.io/badge/Tauri-2.0-FFC107?style=for-the-badge&logo=tauri&logoColor=white" />
  <img src="https://img.shields.io/badge/React-19-61DAFB?style=for-the-badge&logo=react&logoColor=white" />
  <img src="https://img.shields.io/badge/Rust-2024-000000?style=for-the-badge&logo=rust&logoColor=white" />
  <img src="https://img.shields.io/badge/TypeScript-5.0-3178C6?style=for-the-badge&logo=typescript&logoColor=white" />
</p>

<p align="center">
  <img src="https://img.shields.io/badge/Platform-macOS%20%7C%20Windows%20%7C%20Linux-green?style=flat-square" />
  <img src="https://img.shields.io/badge/License-GPL--3.0-blue?style=flat-square" />
</p>

<!-- PROJECT LOGO -->
<br />
<div align="center">
  <a href="https://github.com/psrisuphan/viby">
    <img src="src-tauri/icons/icon.png" alt="Viby Logo" width="120" height="120">
  </a>

  <h3 align="center">Viby</h3>

  <p align="center">
    <i>VIBY: Viby is beyond your player</i>
  </p>

  <p align="center">
    A modern, high-performance, local-first music player built with Tauri 2, React, and Rust. Focused on speed, clean aesthetics, and offline privacy. Let's vibe!
    <br />
    <a href="https://github.com/psrisuphan/viby/releases"><strong>Download Releases »</strong></a>
    <br />
    <br />
    <a href="#getting-started">Getting Started</a>
    &middot;
    <a href="https://github.com/psrisuphan/viby/issues/new?labels=bug&template=bug-report.md">Report Bug</a>
    &middot;
    <a href="https://github.com/psrisuphan/viby/issues/new?labels=enhancement&template=feature-request.md">Request Feature</a>
  </p>
</div>

<!-- TABLE OF CONTENTS -->
<details>
  <summary>Table of Contents</summary>
  <ol>
    <li>
      <a href="#about-the-project">About The Project</a>
      <ul>
        <li><a href="#key-architectural-pillars">Key Architectural Pillars</a></li>
        <li><a href="#built-with">Built With</a></li>
      </ul>
    </li>
    <li><a href="#screenshots">Screenshots</a></li>
    <li>
      <a href="#features">Features</a>
      <ul>
        <li><a href="#playback--audio">Playback & Audio</a></li>
        <li><a href="#library--organization">Library & Organization</a></li>
        <li><a href="#ui--customization">UI & Customization</a></li>
      </ul>
    </li>
    <li>
      <a href="#getting-started">Getting Started</a>
      <ul>
        <li><a href="#prerequisites">Prerequisites</a></li>
        <li><a href="#platform-specific-backend-dependencies">Platform-Specific Backend Dependencies</a></li>
        <li><a href="#installation--development">Installation & Development</a></li>
      </ul>
    </li>
    <li><a href="#building--packaging">Building & Packaging</a></li>
    <li><a href="#testing">Testing</a></li>
    <li><a href="#contributing">Contributing</a></li>
    <li><a href="#project-structure">Project Structure</a></li>
    <li><a href="#local-data--logs">Local Data & Logs</a></li>
    <li><a href="#license">License</a></li>
    <li><a href="#acknowledgments">Acknowledgments</a></li>
  </ol>
</details>

---

<!-- ABOUT THE PROJECT -->
## About The Project

Viby is a local audio player with a React frontend, a multi-threaded Rust audio engine, a searchable music library, and a customizable interface.

### Key Architectural Pillars

* **Local-first playback:** You can index, search, and play your music offline. See [optional network requests](#optional-network-requests) for what leaves your device when you use online features.
* **Native webview:** Tauri runs the frontend in the operating system's webview.
* **Native audio pipeline:** Viby decodes and plays audio in Rust using Symphonia and Rodio, with a separate decoder for Opus.
* **Local search index:** An embedded SQLite database uses FTS5 to index track metadata.

<p align="right">(<a href="#readme-top">back to top</a>)</p>

### Built With

Viby is built using modern, fast technologies across the stack:

* **Framework:** [Tauri 2](https://v2.tauri.app/) — Cross-platform desktop shell
* **Frontend:** React 19 + TypeScript — UI components & state
* **Styling:** Vanilla CSS — Custom design system & CSS variables
* **State Management:** Zustand — Persistent client-side state
* **Audio Engine:** Rodio + Symphonia (Rust) — Audio decoding & playback
* **Metadata Parser:** Lofty (Rust) — Metadata tag extraction
* **Database:** SQLite + rusqlite (Rust) — Local library index with FTS5 search

<p align="right">(<a href="#readme-top">back to top</a>)</p>

---

<!-- SCREENSHOTS -->
## Screenshots

<p align="center">
  <img src="assets/screenshot-songs.png" alt="Main Songs Library" width="700" />
  <br />
  <sub><i>Main Songs Library View with accent highlights and track cards</i></sub>
</p>

<p align="center">
  <img src="assets/screenshot-player.png" alt="Theater Mode" width="700" />
  <br />
  <sub><i>Theater Mode / Immersive Full-Screen Player with blurred album artwork backdrop</i></sub>
</p>

<p align="center">
  <img src="assets/screenshot-equalizer.png" alt="Equalizer Controls" width="700" />
  <br />
  <sub><i>10-band Graphic Equalizer configuration & preamp control</i></sub>
</p>

<p align="center">
  <img src="assets/screenshot-settings.png" alt="Appearance Settings" width="700" />
  <br />
  <sub><i>Appearance customisation with theme picker and iOS-style window framing toggles</i></sub>
</p>

<p align="right">(<a href="#readme-top">back to top</a>)</p>

---

<!-- FEATURES -->
## Features

### Playback & Audio
* **Gapless Playback:** When a track ends naturally, Viby can hand off without restarting the output stream if the next queued track was successfully preloaded and its sample rate and channel count match the active output. Other transitions are not guaranteed to be gapless, and silence in the source files is not removed.
* **Format Support:** Plays supported MP3, FLAC, WAV, Ogg Vorbis, Ogg Opus (`.opus`/`.ogg`), AAC, M4A (AAC or ALAC), and AIFF files. Playback depends on the codec and container, not just the filename extension.
* **Sound Check:** Optional per-track loudness normalization uses ReplayGain track gain and peak tags when available. Viby can analyze tracks without a usable gain tag in the background.
* **Queue Control:** Interactive playback queue with support for shuffle, repeat configurations (off, single track, entire queue), and drag-and-drop reordering.
* **Built-in Equalizers:** 10-band Graphic Equalizer and 10-band Parametric Equalizer with custom presets support.
* **AutoEQ Optimization:** Integrated AutoEQ algorithm implemented natively in Rust to generate optimized filter bands for specific headphone models and target response curves.
* **Titlebar Music Visualizer:** Real-time visualizer EQ indicator embedded in the application titlebar, responsive to play/pause states.

### Library & Organization
* **Folder Scanning:** Adding a music folder starts a scan. Use **Music Folders → Scan Now** to rescan immediately. Viby also checks at startup whether at least 24 hours have passed since the last recorded automatic scan; it does not continuously watch folders.
* **Metadata Indexing:** Reads supported tags to populate the library, including title, artist, album, album artist, and genre.
* **Playlists:** Create and delete local playlists, add library tracks to them, then play, shuffle, or add the playlist to the queue. Queue reordering does not change the saved playlist.
* **Quick Search:** Open search with `Ctrl+K` / `Cmd+K`. SQLite FTS5 matches word prefixes in track title, artist, album, album artist, and genre—not file names or paths.
* **Discord Rich Presence:** Integrates Discord RPC to show your currently playing song status directly on your profile.

### UI & Customization
* **Adaptive Theme Picker:** A curated palette of theme colors designed to match modern dark-mode layouts.
* **Custom Window Frames:** Custom native window controls tailored specifically to look integrated on macOS, Windows, and Linux.
* **Toggleable Titlebar Components:** Custom toggles to show/hide the app name and visualizer to achieve a completely minimal look.
* **Typography:** Built-in typography supporting multi-script displays (Latin and Thai).

<p align="right">(<a href="#readme-top">back to top</a>)</p>

---

<!-- GETTING STARTED -->
## Getting Started

To get a local copy up and running, follow these steps.

### Prerequisites

Ensure you have the following installed on your system:
* **Node.js** (v22.12 or newer on the 22.x line for the frontend and CI tooling)
* **Rust compiler** (the pinned `1.100.1` toolchain in `rust-toolchain.toml`, with `clippy` and `rustfmt`; rustup selects it automatically)
* Platform-specific dependencies (such as C compilers and system toolchains). See the [Tauri Prerequisites Guide](https://tauri.app/start/prerequisites/) for your operating system.

### Platform-Specific Backend Dependencies

Developing the Rust backend on Linux requires specific system development libraries:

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

### Installation & Development

1. Clone the repository:
   ```bash
   git clone https://github.com/psrisuphan/viby.git
   cd viby
   ```

2. Install the frontend dependencies:
   ```bash
   npm ci
   ```

3. Launch the application in development mode (starts Vite server and the Tauri wrapper):
   ```bash
   npm run tauri dev
   ```

<p align="right">(<a href="#readme-top">back to top</a>)</p>

---

<!-- BUILDING -->
## Building & Packaging

To compile and pack the application for production, run:
```bash
npm run tauri build
```

This compiles both the React frontend and the Rust backend, bundling them into native installers depending on your platform:
* **macOS:** `.app` bundle, `.dmg` installer
* **Windows:** MSI (`.msi`) and NSIS (`.exe`) installers
* **Linux:** DEB (`.deb`), RPM (`.rpm`), and AppImage (`.AppImage`)

The generated installers will be located in: `src-tauri/target/release/bundle/`.

See the [release guide](docs/releasing.md) for the publishing workflow and the
[native smoke checklist](docs/native-smoke.md) for verifying release artifacts.
For installed-app startup, resource and window-reuse measurements, use the
[installed-app benchmark protocol](docs/native-benchmark.md).

<p align="right">(<a href="#readme-top">back to top</a>)</p>

---

<!-- TESTING -->
## Testing

Run the unit suites and dependency-free workflow/tooling checks from the
repository root:

```bash
# Frontend unit and component tests via Vitest
npm test

# Rust unit tests (includes the mock-runtime offline lifecycle contract test)
cargo test --manifest-path src-tauri/Cargo.toml --lib --locked

# Validate CI workflow wiring and run the tooling script tests
npm run check:workflow-triggers
```

The Rust tests use the pinned toolchain in `rust-toolchain.toml`. See
[CONTRIBUTING.md](CONTRIBUTING.md#local-checks) for the full local check list.

<p align="right">(<a href="#readme-top">back to top</a>)</p>

---

## Contributing

See [CONTRIBUTING.md](CONTRIBUTING.md) and the [Coding Standards](docs/coding-standards.md) before submitting changes.

<!-- PROJECT STRUCTURE -->
## Project Structure

See the [desktop architecture](docs/architecture.md) for state ownership,
command and event flows, playback ordering, and failure recovery.

For diagrams, annotated screenshots, and acceptance scenarios, see the
[System Design and Operations Specification (PDF, 62 pages)](<docs/System Design and Operations Specification.pdf>).

```text
viby/
├── assets/                  # README screenshots
├── desktop/                 # Linux desktop, AppStream, and search integration
├── tests/browser/           # Browser-only test routes and Tauri shims
├── src/                     # React frontend UI
│   ├── app/                 # Entry points, shell, initialization, and lifecycle
│   ├── features/            # Home, library, playback, playlist, EQ, search, and settings
│   ├── shared/              # Reusable UI, hooks, types, utilities, and styles
│   ├── infrastructure/      # Tauri IPC, event listeners, and storage adapters
│   └── generated/           # Generated TypeScript IPC contract
├── src-tauri/               # Native Rust application core
│   ├── src/
│   │   ├── app/             # Native startup, managed state, and lifecycle
│   │   ├── commands/        # Tauri handlers and typed IPC registration
│   │   ├── audio/           # Audio device, decoding, DSP, and streaming
│   │   ├── playback/        # Queue, ordering, transitions, and preferences
│   │   ├── library/         # Database, scanning, metadata, and play history
│   │   ├── integrations/    # Discord, remote artwork, and system media helpers
│   │   ├── platform/        # Desktop windows, background tasks, and OS adapters
│   │   ├── models/          # Shared data and event payloads
│   │   └── lib.rs           # Crate entry points and module declarations
│   └── Cargo.toml           # Rust dependency definitions
├── package.json             # Frontend package configurations and scripts
├── vite.config.ts           # Bundler options
└── tsconfig.json            # TypeScript compiler configuration
```

Keep feature decisions with the feature that owns them. Frontend actions call
the typed IPC adapter; Tauri handlers delegate to the Rust domain module that
owns the operation. For example, EQ export is formatted in `audio/eq_export.rs`,
and queue advancement is shared by the audio runtime and playback commands
through `playback/advance.rs`.

<p align="right">(<a href="#readme-top">back to top</a>)</p>

---

<!-- LOCAL DATA & LOGS -->
## Local Data & Logs

See the [privacy notice](PRIVACY.md) for data retention, desktop integrations,
optional network requests, and what the storage controls actually clear.
The native application data directory is normally:

* **macOS:** `~/Library/Application Support/com.viby.app/`
* **Windows:** `%APPDATA%\com.viby.app\` (resolves to `C:\Users\<Username>\AppData\Roaming\com.viby.app\`)
* **Linux:** `~/.local/share/com.viby.app/` or `$XDG_DATA_HOME/com.viby.app/`

Depending on the features used, this directory can contain:
* `viby.db` — SQLite library, playlists, play history, and per-track EQ overrides.
* `viby.db.pre-migration-<uuid>.bak` — Verified SQLite snapshots created beside the
  live database before upgrading an existing library schema; kept until removed
  manually.
* `playback-preferences.json` — Volume, mute, shuffle, and repeat preferences.
* `window_state.json` — Main window position and size, updated on move or resize.
* `gpu_settings.json` — Hardware rendering configuration file.
* `headphone-measurements/` — Imported and user-created headphone measurement
  files (`.txt` or `.csv`).
* `target-reference/` — Bundled target-curve files copied into this folder on
  startup when missing, plus user-imported target curves (`.txt` or `.csv`).
* `discord_artwork_cache.json` — Cached lookup file for Discord RPC rich presence artwork.
* `mpris-artwork/` — Local cover images exposed to system media controls on macOS, Windows, or Linux when those controls are active (best-effort pruning toward 96 files and 64 MiB).
* `viby_profiler.log` — Local diagnostics and panic reports.

### Optional network requests

* **Discord Rich Presence** is off by default. If enabled, Viby sends track title, artist, album, playing/paused status, and timing while playing to the local Discord client. You can optionally include audio quality. Discord may display this information on your profile.
* **Discord artwork and links:** With Rich Presence enabled, an uncached lookup can send artist and album names to Apple's iTunes Search API, even if the local Discord client is not connected. Viby caches results locally and can include the returned artwork URL and music links in your presence. It does not send audio files or embedded artwork for this lookup.
* **Online EQ measurements:** If you choose to download the database, Viby fetches the PEQHUB Squig-Rank measurements and manifest from GitHub (`raw.githubusercontent.com`). Searches and EQ calculations run locally; the download does not send your library or headphone search terms.

<p align="right">(<a href="#readme-top">back to top</a>)</p>

---

<!-- LICENSE -->
## License

This project is licensed under the GPL-3.0 License. See the [LICENSE](LICENSE) file for the full license text.

<p align="right">(<a href="#readme-top">back to top</a>)</p>

---

<!-- ACKNOWLEDGMENTS -->
## Acknowledgments

* Made with ❤️ by [psrisuphan](https://github.com/psrisuphan), [Bukutsu](https://github.com/Bukutsu), and other contributors.
* [Vinyl icons](https://www.flaticon.com/free-icons/vinyl) created by Those Icons - Flaticon.
* AutoEQ optimization logic referenced from the [autoeq-c](https://github.com/peqdb/autoeq-c/) library.
* Special thanks to the developers of [Tauri](https://tauri.app/), [Symphonia](https://github.com/pdeljanov/Symphonia), and [Rodio](https://github.com/RustAudio/rodio).

<p align="right">(<a href="#readme-top">back to top</a>)</p>
