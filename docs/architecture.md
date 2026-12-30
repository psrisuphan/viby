# Viby desktop architecture

## 1. Scope and system boundary

This document describes the desktop application built from this source tree.
It identifies who owns state, what crosses each boundary, and what callers
can rely on when an operation fails. It describes the implementation, not a
promise that a particular driver, codec, or installer has passed native QA.

Viby plays local files. A React webview handles interaction; a shared Rust
runtime owns the library, playback queue and audio output. The webview does
not need to stay visible for audio to continue. The core playback path does
not require a service account, remote music server, or Discord connection.

```text
Main / mini / theater webview               Tray, media keys, file launches
       | user actions                                  |
       v                                               v
Feature stores and hooks                        Native app adapters
       | typed command                                 |
       v                                               |
Tauri handlers ----------------------------------------+
       |                                               |
       v                                               v
Library and playlist operations <---------- Playback coordination
       |                                      |            |
       v                                      v            v
SQLite, music files, artwork             Audio runtime   History writer
                                              |            |
                                              v            v
                                         OS output       SQLite
```

Command results return to the caller. State, progress and queue events update
interested windows independently. The diagram shows responsibility, not a
one-to-one mapping of modules to OS processes.

## 2. Ownership and interfaces

| Responsibility                                         | Owner                                                                                                                            | Contract                                                                                                               |
| ------------------------------------------------------ | -------------------------------------------------------------------------------------------------------------------------------- | ---------------------------------------------------------------------------------------------------------------------- |
| Window composition, navigation, startup and visibility | [Application shell](../src/app/)                                                                                                 | Selects the player surface and coordinates initial reads. Navigation state is not the playback queue.                  |
| User actions and rendering                             | [Features](../src/features/) and [shared UI](../src/shared/)                                                                     | Feature stores hold view data. Shared interaction rules belong in reusable hooks or utilities.                         |
| Desktop interface                                      | [IPC adapter](../src/infrastructure/ipc/tauri.ts) and [listeners](../src/infrastructure/events/listeners.ts)                     | Wrap generated Viby commands and event payloads. Plugin calls have separate interfaces.                                |
| Native dispatch                                        | [Registry](../src-tauri/src/commands/registry.rs) and [bootstrap](../src-tauri/src/app/bootstrap.rs)                             | Register commands and events, set up managed state and route incoming requests.                                        |
| Durable records                                        | [Library](../src-tauri/src/library/)                                                                                             | SQLite holds indexed tracks, roots, playlists, history and track EQ overrides. Music files remain the source of audio. |
| Playback decisions                                     | [Playback services](../src-tauri/src/playback/)                                                                                  | Own play order, cursor, repeat, shuffle and transition ordering.                                                       |
| Playback execution                                     | [Audio](../src-tauri/src/audio/)                                                                                                 | Owns decoding, active session, signal processing, sink and device lifetime.                                            |
| Desktop and external services                          | [App adapters](../src-tauri/src/app/), [platform](../src-tauri/src/platform/) and [integrations](../src-tauri/src/integrations/) | Translate native actions and publish selected state without making an integration the playback authority.              |

The command registry also drives [TypeScript generation](../src/generated/bindings.ts).
Change Rust signatures and payloads at the source. Run
`npm run generate:ipc-bindings` and `npm run check:ipc-bindings`; never repair a
type mismatch by editing generated code. A matching type does not establish
that a path still exists, a track is still selected, or a response is current.
Those checks belong at the point of use.

## 3. Startup, window changes and exit

1. [Bootstrap](../src-tauri/src/app/bootstrap.rs) configures the process, installs
   the artwork protocol and single-instance handler, mounts events and prepares
   application data and the main window.
2. [Runtime initialization](../src-tauri/src/app/runtime.rs) opens and migrates
   the database, starts the history writer, loads playback preferences and
   creates the player and queue. The queue starts empty with the saved shuffle
   and repeat settings. Those settings do not reconstruct a previous queue.
3. Native adapters register file-open handling, media controls, presence and
   tray actions. Initial file arguments can request playback independently of
   React startup.
4. [The webview entry point](../src/app/main.tsx) selects the main, mini or
   theater root by window label. The main shell registers scan handling,
   signals readiness, then refreshes library data and
   [restores backend settings](../src/app/initialization/initializeBackend.ts)
   in parallel. Settings include Sound Check, EQ, Discord and background mode.
   Individual sync failures are reported separately.
5. [Window mode changes](../src-tauri/src/platform/window_modes.rs) show or
   reuse native windows. Main and theater exchange window geometry. Mini has
   its own layout. Switching surfaces does not start a second playback engine.
   A newly attached view must request current state, not wait for the next song.
6. [Close handling](../src-tauri/src/app/window_lifecycle.rs) distinguishes
   closing to the tray from quitting. On application exit the runtime requests
   player shutdown, shuts down the history writer and flushes preferences.
   An abrupt process termination cannot rely on this sequence.

## 4. Library and persistence

### 4.1 Opening and upgrading a database

[Database::open](../src-tauri/src/library/database.rs) enables write-ahead
logging and foreign keys, runs migrations, then opens a separate query-only
connection for an on-disk library. Clones share synchronized connections.
The in-memory path uses the writer connection for reads.

[Migrations](../src-tauri/src/library/database/migrations.rs) reject a schema
newer than the application supports. Before upgrading an existing application
schema on disk, Viby takes a SQLite backup and checks its integrity and source
schema version. A required backup failure stops the upgrade. Each migration
commits its schema change and version together. A later failure does not undo
earlier committed migrations. A verified backup is a recovery point, not an
automatic restore or a backup of the user's audio files.

### 4.2 Scan and reconciliation

A user can add a folder or start a rescan. On startup the main shell records a
missing auto-scan timestamp or checks whether an existing timestamp is due.
This is not a continuous filesystem watcher.

1. The [library scan service](../src-tauri/src/library/scan/) (behind the
   thin [library commands](../src-tauri/src/commands/library.rs) adapter)
   acquires an owned scan guard. A competing scan returns a busy error without sending a second
   stream of progress events. Root mutations share the guard. The guard stays
   held through terminal events; if the command caller is cancelled,
   worker-held guard clones keep it until blocking SQLite work finishes.
2. The scanner walks configured roots recursively and follows symbolic links,
   retaining the lexical paths returned by the walk rather than canonical
   target paths. A traversal error fails that root as a whole. Exact lexical
   duplicates across overlapping roots are processed once, but each root keeps
   its full list for reconciliation. Directories with no supported audio
   beneath them are recorded as audio-empty subtrees. Root snapshots, alias
   reconciliation, batch upserts, pruning and play-history clearing run on
   blocking workers, not the async executor.
3. [Path identity](../src-tauri/src/library/path_identity.rs) keeps each stored
   lexical `file_path` as the track identity. Canonical targets are used only
   to recognize multiple spellings of one physical file when admitting new
   tracks and reconciling duplicate legacy rows; existing paths and IDs are
   never re-keyed. New aliases are collapsed to one occurrence, preferring a
   directly walked spelling over a symlink alias (otherwise lexical order).
   Legacy duplicate rows are merged in one transaction: the survivor keeps its
   path and ID, inherits metadata and normalization provenance, playlist
   entries, play history and the newer EQ override, and the EQ mirror cache is
   updated transactionally with the merge.
4. Duplicate-alias reconciliation publishes play-history aliases and rekeys
   live player and queue references under the transition lock through commit,
   reconciliation and publication. A failed history-alias install or merge
   rolls the aliases and playback references back before the lock is released.
5. File fingerprints identify unchanged tracks. Bounded tasks extract metadata
   for files requiring work; writes update the index, and the scan is not one
   all-or-nothing transaction. Committed upsert counts are still reported if
   pruning later fails.
6. Pruning requires sufficient evidence that a file disappeared. Failed
   traversals protect their unseen paths, but a completed successful non-empty
   descendant root proves missing paths within its own scope so those can be
   pruned. Audio-empty subtrees, empty roots and metadata-error roots protect
   tracks from pruning. Healthy roots can still reconcile. Explicitly removing
   a root preserves tracks covered by another configured root and removes only
   the remaining tracks and their cascaded rows transactionally.
7. The backend invalidates the artwork cache before terminal notification: it
   advances the cache epoch, bumps the cross-webview artwork revision and emits
   `artwork-cache-invalidated` to every window, including after partial scans.
   [Scan presentation](../src/features/library/scanOutcome.ts) translates
   progress and failures for the shell. A terminal event is not evidence that
   every folder succeeded; inspect the per-root outcomes and committed counts.

### 4.3 Search, playlists and artwork

- Global search sends the query to the native library search command. SQLite
  FTS5 matches prefixes in title, artist, album, album artist and genre.
  This differs from filtering a list already loaded in a view.
- A saved playlist stores ordered entries. An entry ID identifies one
  occurrence; a track ID identifies the recording in the library. Two entries
  can reference the same track, and playlist rows are read with their stable
  entry IDs so duplicate tracks remain distinct. [Playlist writes](../src-tauri/src/library/database/playlists.rs)
  use transactions for multi-step additions, removals and reordering.
  Playing a playlist creates a playback order. Editing the queue does not
  rewrite that playlist. Webview writes are serialized through one promise
  chain, and list refreshes carry a read token and mutation revision. A
  snapshot invalidated by a local mutation is retried; a superseded read
  cannot overwrite a newer snapshot. Created playlists are inserted in
  SQLite `NOCASE` order. Deleting an active playlist navigates away only if
  the active selection still refers to that playlist.
- [Artwork requests](../src/shared/hooks/useArtwork.ts) use a track ID, size
  (128, 384 or 768 pixels) and a webview cache revision. On Windows the
  webview fetches bytes through the typed IPC command; elsewhere the local
  `viby-artwork://` protocol returns image bytes, not a public URL. Both
  adapters call the [artwork service](../src-tauri/src/library/artwork/),
  which owns source selection, validated decode and resize. The protocol
  handler is asynchronous: it parses the request, runs the blocking work on
  a worker and answers through Tauri's responder, so protocol threads are
  not held during database, file or decode I/O. Both artwork adapters share
  a decode bound (parallelism clamped to 1-4, as in the scan runner) so a
  burst of cover requests cannot start unbounded image decodes. Missing artwork returns 404; read failures return 500.
  Responses specify `no-store`. The [native cache](../src-tauri/src/app/state.rs)
  limits both entry count and bytes and tracks two values: an epoch advanced on
  every clear (including memory-pressure clears when the main window hides)
  and an explicit revision advanced only by content invalidation (scan
  completion and Settings storage clearing). An older read carries its epoch
  and cannot refill the cache after a clear. Explicit invalidation emits
  `artwork-cache-invalidated` to every webview and returns the new revision;
  each webview clears its local URL/data-URL sets, refreshes mounted covers and
  reconciles the backend revision on startup, focus and visibility change.
  A backend clear failure is reported rather than masked by local clearing.
  Discord lookups use a separate cache.

## 5. Playback and concurrency

### 5.1 Starting a selection

Consider a user selecting B while A is still opening. Completion order must
not decide which track wins.

1. The webview calls `play_track` or `play_tracks`. Bootstrap assigns a
   [transition ticket](../src-tauri/src/playback/transition.rs) at IPC ingress,
   before scheduling the asynchronous handler. B receives the newer ticket.
2. [Playback preparation](../src-tauri/src/playback/start.rs) resolves track
   IDs, validates the requested selection and opens the selected source on
   a blocking worker outside the transition lock.
3. Under the transition lock the service checks that the ticket is still
   current and revalidates the selected path. A stale preparation yields;
   a changed path requires a retry. Already completed work is not reversed.
4. For a multi-track selection, the service hands the prepared track to the
   player before replacing the queue. An enqueue failure leaves the previous
   order intact. The requested index is selected in input order before
   shuffling upcoming entries. Acceptance by the player is not proof that
   the operating system has delivered audio.
5. An explicit play request only takes source ownership when its load commits.
   Cancellation, superseded preparation or a failed load leaves or restores
   the previous live source ownership. A failed load clears state only for its
   own load ID and advances the progress generation and sequence, so a stale
   failure cannot overwrite a newer load. Stop is a transport barrier that
   revokes source ownership. The runtime publishes the resulting state; a view
   must not set the active track merely because a command promise resolved:
   stale work can finish without changing playback.

[External file launches](../src-tauri/src/app/external_launch.rs) also take
a ticket before worker dispatch. The worker resolves supported paths, reuses
indexed tracks and can play files outside the library without registering a
new library root. Native transport controls do not require a click in React.

### 5.2 Audio execution and track boundaries

The [audio runtime](../src-tauri/src/audio/runtime.rs) consumes commands from
the player. While a load is pending, [load arbitration](../src-tauri/src/audio/runtime/load_queue.rs)
can replace its source with a newer load, retain pending pause/resume and
seek intent, and process volume changes. Stop and shutdown are barriers:
the drain stops before consuming commands that follow them. This protects a
different boundary from the IPC ticket, which governs preparation.

The [session](../src-tauri/src/audio/session.rs) assembles this signal path:

```text
File → decoder → normalization → EQ → Rodio sink (volume) → audio output
```

- Sound Check uses available loudness and peak data. Missing gain information
  can be analyzed separately from playback. Graphic and parametric EQ settings
  are applied through native parameters; an indexed track can have its own
  override. [DSP](../src-tauri/src/audio/dsp.rs) handles filtering, preamp
  gain and peak limiting. These stages are distinct from the volume control.
- A compatible preloaded occurrence can be appended for a natural transition.
  Its token captures the queue order revision and occurrence identity; queue
  edits that change order or identity invalidate it, while metadata-only
  refreshes preserve it. A pending explicit play holds or defers handoff; a
  failed or cancelled play restores source ownership and lets EOF retry. Stop
  revokes ownership. Gapless promotion commits the queue cursor, occurrence and
  active per-source EQ together under the transition lock and records history
  only for the committed occurrence. The sample rate and channel count must
  match. Preload failure, incompatible formats or silence encoded in a file can
  produce an audible boundary.
- [Queue advancement](../src-tauri/src/playback/advance.rs) coordinates the
  selected entry with playback. Natural completion uses its source's transport
  ownership instead of issuing a newer user request. Queue-only edits cannot
  revoke the live source or Stop; Stop or a newer transport request supersedes
  automatic advancement, and failed or cancelled explicit work restores
  ownership for an EOF retry. Explicit actions can supersede pending automatic
  work.

### 5.3 Returning state to the UI

[Player synchronization](../src/features/playback/usePlayerSync.ts) subscribes
to events and requests playback and queue snapshots on setup and resume.
[Ordering rules](../src/features/playback/playbackSyncOrder.ts) prevent a
late initial read from simply overwriting newer events.

| Update                 | Consumer behavior                                                                                                         |
| ---------------------- | ------------------------------------------------------------------------------------------------------------------------- |
| Playback state         | Apply accepted track and control snapshots, coalescing view updates by animation frame.                                   |
| Playback progress      | Compare generation and sequence before advancing the separate progress store. A seek may legitimately move time backward. |
| Queue changed          | Apply the tracks and cursor portions accepted by backend `revision`; a cursor-only acceptance keeps existing tracks.      |
| Queue position changed | If its backend `revision` is not older than the latest cursor revision, move the cursor without replacing the tracks.     |

Queue events and snapshots carry a backend `revision`. The webview keeps
independent latest accepted queue and cursor revisions, so a cursor-only event
can arrive before the first full queue snapshot without discarding tracks, and
a delayed response cannot overwrite a newer queue or cursor portion.

[Play history](../src-tauri/src/library/play_history.rs) follows a different
rule. The bounded writer processes accepted plays and clear requests in FIFO
order. A clear between two plays must not erase the later play. During
duplicate-alias reconciliation, alias mappings let already-queued records for a
merged duplicate ID land under the survivor and are rolled back if the merge
fails. Recording does not wait for a database write; saturation or shutdown
timeout can leave plays unrecorded. History is not a durable acknowledgment of
playback.

The same worker maintains independent `listens` rows for recaps. The
audio source counts interleaved samples after seek fallback and inside
the gapless gate. Recovery reuses the occurrence, while repeat creates
another. These counts measure content pulled by the output pipeline,
including any frames still buffered by the device. The worker checks
once a second and saves changes after ten more seconds of content or
when playback ends. An unclosed checkpoint reads as interrupted.
A stalled database or unavailable writer can extend the recovery window.
Clear History invalidates active meters and deletes both tables' contents
in a single transaction. Recording resumes on the next track.

To measure incremental storage run
`cargo test --manifest-path src-tauri/Cargo.toml --lib simulated_listening_year -- --ignored --nocapture`.
With synthetic metadata, 18,250 listens (50 per day for 365 days)
added about 3.4 MiB of SQLite pages including indexes, excluding the
existing recent-start cache, temporary WAL and migration backups.

## 6. EQ and optional integrations

[Curve commands](../src-tauri/src/commands/curves.rs) read local measurements
and target curves, constrain input sizes and validate points. The optional
online database supplies measurements, not a remote optimization service.
[AutoEQ](../src-tauri/src/audio/autoeq/mod.rs) runs the optimizer on a
blocking worker and returns a proposed filter set. Calculation is separate
from changing the live EQ or saving a preset.

The global EQ profile is a live parameter block shared with the audio path;
each active or preloaded source has its own EQ view that inherits the global
profile, mode, topology and oversampling until a per-track override is
attached. Persisted overrides live in `track_eq_overrides` with a pre-resolved
in-memory mirror in [the database](../src-tauri/src/library/database.rs). The
mirror is kept matched to SQLite saves and deletes and is evicted when a track
is deleted, pruned, removed with a folder or merged as an alias. Save and
delete commands hold the database lock across persistence and runtime apply so
concurrent operations cannot commit persistence and audio updates in opposite
orders; runtime apply changes only the matching active or preloaded source.
Preview and clear are bound to the active track identity. The Track EQ modal is
keyed to the loaded track, serializes operations, and ignores stale responses
or failures that belong to a previous target. Gapless handoff promotes the
preloaded source's EQ together with the queue occurrence.

Playback state also drives tray status, system media controls and optional
[Discord presence](../src-tauri/src/app/presence.rs). Rich Presence publication
and artwork lookup are bound to a lifecycle state that tracks enabled state,
generation and publication revision. Enabling captures current playback at a
boundary so pre-enable queued events are rejected without dropping concurrent
newer state; disabling invalidates pending work and clears pending publication
once the RPC lock is available. Consent is rechecked before lookup attempts,
including the album fallback, and before publishing results. Presence events
go to a dedicated worker so slow Discord IPC cannot stall playback emission,
and stale failed/successful sends are reconciled against the actual remote
state. A failed remote lookup never affects local playback. For network
recipients and stored results see the [local data guide](../README.md#local-data--logs).

The [native metadata worker](../src-tauri/src/integrations/media.rs) is
registered before system media controls become available and after the
database and artwork cache are registered. Startup file playback is
submitted after setup registers all three. The worker prepares one item
at a time and retains only the latest pending request. It drops obsolete
metadata before calling the native backend, but it does not cancel a
read or file write already in progress. Title and cover are published
together, so a slow read can delay metadata (including a queued clear).
Cover preparation does not hold the media-controls lock. The final
native call still shares that lock with playback status updates; the
app-side bound does not cover work queued internally by the OS or backend.

Linux MPRIS forwards metadata to its service thread. macOS calls
Now Playing APIs and dispatches cover loading separately. Windows SMTC
can wait for a local thumbnail file inside the native call. This remains
a background-thread call, as it was on the audio command thread; static
inspection does not verify macOS thread affinity, Windows apartment
behavior, or how quickly the system UI displays or clears a cover.

## 7. Verification boundaries

| Change                 | Minimum evidence to collect                                                                                                                                                                                          |
| ---------------------- | -------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| Command or event shape | Regenerate and check bindings, build the frontend and exercise both the command result and subsequent events.                                                                                                        |
| Scan or migration      | Use a disposable database and fixtures for overlapping roots, symlink aliases, duplicate legacy rows, unreadable nested paths, partial writes and failed upgrades. Check preserved records, not only success counts. |
| Playback, queue and EQ | Test competing requests, failed preparation, preload/Stop races, duplicate entries, per-track EQ previews and stale snapshots. Verify device behavior in a native build.                                             |
| Window or integration  | Test visibility, restoration, cross-webview artwork refresh and exit on affected platforms. Check the disabled path and review any new data disclosure.                                                              |

The [browser harness](../tests/browser/) substitutes IPC and cannot validate
native permissions, audio hardware, desktop services or installation.
See [contributor checks](../CONTRIBUTING.md), [coding standards](coding-standards.md),
[native smoke checks](native-smoke.md), the [installed-app benchmark](native-benchmark.md)
and the [release procedure](releasing.md).
