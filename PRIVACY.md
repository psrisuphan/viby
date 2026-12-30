# Viby privacy notice

Viby is a desktop player for local music. Playback, library scanning and
search, play history, and equalizer processing work offline and do not
require a Viby account. The desktop app does not include analytics or
automatic crash uploads. Optional network features and local desktop
integrations are described below.

## Data on your device

Viby reads audio and tags from files you open and from supported files in
folders you add to the library. It reads embedded or local cover art for
display and can analyze audio locally to calculate loudness information
for Sound Check. The library database indexes your music; it is not a
copy of your audio files.

| Data                       | What Viby stores and where                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                |
| -------------------------- | --------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| Library and search         | The local SQLite database, `viby.db`, stores folder and file paths, track IDs, tags (such as title, artist, album, genre and year), duration, file size and modification time, date added, artwork hashes, and loudness data when available. A local full-text index covers searchable tags.                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                              |
| Playlists and play history | The local database stores playlists, their ordered tracks and timestamps. Recently Played and Top Artists use up to 5,000 track starts. Listening history separately retains track ID, title, artist, album, genre, year, duration, start time and local UTC offset, time played and end reason until cleared.                                                                                                                                                                                                                                                                                                                                                                                                                                                                                            |
| Settings and EQ            | The database stores per-track EQ overrides. The embedded webview's local storage holds preferences such as theme, interface settings, EQ presets, Discord options, and the last automatic scan timestamp. Native files hold playback preferences (volume, mute, shuffle and repeat), GPU settings, and window state. Imported headphone measurements and target curves are stored as local files.                                                                                                                                                                                                                                                                                                                                                                                                         |
| Artwork and lookup caches  | Viby keeps raw and resized library artwork in a bounded in-memory session cache. When system media controls are active, Viby may save local cover images under `mpris-artwork/` on macOS, Windows, or Linux. Files are named by image content: a changed cover adds a new file, and the old one stays until it is pruned. New writes trigger best-effort pruning toward 96 files and 64 MiB, not a time-based expiry. Discord lookup results are stored separately in `discord_artwork_cache.json` with artist, album, country, timestamp and any matched URLs. The cache is bounded to 1,000 entries. Successful results have no time-based expiry; confirmed misses can be retried after 30 days and transient failures after 60 seconds. Expiry controls reuse, not when an entry is erased from disk. |
| Online EQ database         | Downloaded PEQHUB Squig-Rank curves and their manifest are stored in the webview's IndexedDB until cleared. Measurements imported from that database are stored separately from the download cache.                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                       |

The native application data directory is normally:

- **macOS:** `~/Library/Application Support/com.viby.app/`
- **Windows:** `%APPDATA%\com.viby.app\`
- **Linux:** `$XDG_DATA_HOME/com.viby.app/`, or
  `~/.local/share/com.viby.app/` if `XDG_DATA_HOME` is unset.

Webview storage is managed by the platform and should not be assumed to
be in that same directory on every system. Persistent library data and
preferences generally remain until changed or removed; closing Viby does
not clear them.

## Optional network activity

- **Discord Rich Presence is off by default.** If enabled in Settings,
  Viby sends the current track title, artist, album, playback status and
  timing while playing to the local Discord desktop client. Discord may
  display that information to others according to your Discord settings.
  **Show playback quality** is separately off by default; enabling it can
  add audio quality details such as bit depth and sample rate.
- **Apple artwork and links.** With Rich Presence enabled, Viby can search
  Apple's iTunes Search API (`itunes.apple.com`) for an album even if
  Discord is disconnected. Each request includes the album name, the
  track or album artist, and the store country code. Viby makes at most
  two requests per uncached lookup. It uses your system region to select
  a store and tries the US store if the region is unknown or unsupported
  or the regional search finds no match. Viby does not send Apple the
  track title, local file paths, audio files, or embedded artwork.
  Discord activity may include the matched album's artwork URL and links
  to the album and artist. Discord may load the artwork, and following a
  link opens a third-party page. Turning off Rich Presence prevents
  further requests, including a pending US search, and asks Discord to
  clear the activity. It cannot recall a request already started or data
  already shared, and it does not erase local lookup results.
- **Online EQ measurements.** Only when you choose **Download Database**
  does Viby fetch the public curves and manifest from
  `raw.githubusercontent.com`. The requests do not include your music
  library or headphone search terms. Searching the downloaded data and
  calculating EQ run locally.

Apple and GitHub can receive ordinary connection and request information,
such as an IP address. Third-party clients and websites handle their own
data, including when you follow repository, release or issue links.

## Desktop integrations and diagnostics

Where supported, Viby initializes local system media controls independently
of Discord. The OS can receive playback status and now-playing metadata
such as title, artist, album, duration and a local cover-art file URI
stored under `mpris-artwork/` in the app data directory. On Linux, MPRIS
exposes that metadata over the desktop session bus. On supported GNOME
sessions, desktop search can query the local index and show track titles,
artists and albums in search results. These are local integrations, but
information can be visible outside the Viby window. By default, closing
the window leaves Viby running in the background and can leave playback
and integrations active. Quit Viby to end the session, or change
**When closing Viby** to **Close**.

Viby can append timestamped diagnostic events and panic reports to
`viby_profiler.log` in the native data directory. Panics can include a
message, source location, and backtrace. Other diagnostics can appear in
terminal output or the webview console, and playback debug options can
increase detail. Depending on the error, logs can include local paths or
track information. The app does not rotate this log on a fixed schedule
or upload it automatically. Review and redact logs before sharing them.

## Clearing data and backups

- Recording is on by default. Turn it off in the one-time notice or in
  **Settings → Storage**. **Private Session** pauses both histories until
  you end it or quit Viby. Neither switch erases past listens or changes
  Discord, system media controls or diagnostics. Recording resumes on the
  next song. Short skips contribute time. A listen counts as a play at
  30 seconds or halfway through a shorter-than-one-minute track.
  Pauses and skipped audio are excluded. Legacy starts are excluded from recaps.
- Viby stores waveform peaks and bass, mid and treble levels locally in
  `waveforms.db`, keyed by track ID, file size and modification time.
  This cache contains no playback timestamps or audio files. It may persist
  after a track is removed. Clear it in **Settings → Storage**.
- In **Settings → Storage**, clear **Play history**, **Waveform cache** or **Artwork cache**
  individually. Clearing play history removes both histories from the live database. **Clear all** runs those three actions only. It does not
  remove music, library entries, playlists, logs, backups, system
  media-control artwork files under `mpris-artwork/`, or the Discord and
  EQ caches. History can begin accumulating again with playback, and
  artwork can be rebuilt from local files as needed.
- Removing a folder from the library does not delete its original audio
  files. Tracks still covered by another configured folder remain indexed.
  Removing indexed tracks can also
  remove their playlist entries, recent starts and per-track EQ overrides.
  Saved listens survive removal and rescans.
  Use playlist and EQ controls to remove individual items as needed.
- Use **Clear Cached Database** in the Online EQ database dialog to
  remove the downloaded dataset. This does not remove measurements
  already imported from it. Disabling Discord does not delete
  `discord_artwork_cache.json`.
- Some upgrades create verified SQLite snapshots named
  `viby.db.pre-migration-*.bak` next to the live database. A snapshot can
  contain library paths, metadata, playlists, and play history as they
  existed before the upgrade. Clearing the live database does not update
  or remove these backups. OS backups or copies you made can also retain
  older data.

For manual cleanup, quit Viby completely, including any tray instance.
Verify the exact app-specific location and remove only data you no longer
need, such as an old log, lookup cache or migration backup. Do not delete
SQLite sidecar files on their own to clear data: they may contain recent
committed changes. Removing the entire app data directory can discard
playlists, settings, EQ files, and recovery copies, and may leave separate
webview storage intact. In-app clearing and ordinary file deletion are
not secure erasure and cannot clear copies held by the OS, backup tools,
or third-party services.

See [Architecture](docs/architecture.md) for implementation details and
[Security](SECURITY.md) for private vulnerability reporting.
