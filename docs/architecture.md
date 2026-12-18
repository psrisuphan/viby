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

1. [Library commands](../src-tauri/src/commands/library.rs) acquire the scan
   guard. A competing scan returns a busy error without sending a second
   stream of progress events. Root mutations share the guard.
2. The scanner walks configured roots. It retains each root's traversal
   outcome while deduplicating file work across overlapping roots.
3. File fingerprints help identify unchanged tracks. Bounded tasks extract
   metadata for files requiring work. Writes update the index; the entire
   scan is not a single all-or-nothing transaction.
4. Pruning requires sufficient evidence that a file disappeared. Failed
   traversals and metadata errors protect affected roots. An empty root or
   an existing subtree with no supported audio can indicate an unavailable
   mount. Old entries can therefore remain after the last file is removed.
   Healthy roots can still reconcile. Explicitly removing a root preserves
   tracks covered by another configured root.
5. The backend invalidates cached artwork before terminal notification.
   [Scan presentation](../src/features/library/scanOutcome.ts) translates
   progress and failures for the shell. A terminal event is not evidence that
   every folder succeeded; inspect the per-root outcomes and committed counts.

### 4.3 Search, playlists and artwork

- Global search sends the query to the native library search command. SQLite
  FTS5 matches prefixes in title, artist, album, album artist and genre.
  This differs from filtering a list already loaded in a view.
- A saved playlist stores ordered entries. An entry ID identifies one
  occurrence; a track ID identifies the recording in the library. Two entries
  can reference the same track. [Playlist writes](../src-tauri/src/library/database/playlists.rs)
  use transactions for multi-step additions, removals and reordering.
  Playing a playlist creates a playback order. Editing the queue does not
  rewrite that playlist.
- [Artwork requests](../src/shared/hooks/useArtwork.ts) use a track ID, size
  (128, 384 or 768 pixels) and revision. The local Tauri protocol resolves
  the source and returns image bytes, not a public URL. Missing artwork
  returns 404; read failures return 500. Responses specify `no-store`.
  The [native cache](../src-tauri/src/app/state.rs) limits both entry count
  and bytes. Clearing it increments an epoch, so an older read cannot refill
  the cache after invalidation. Discord lookups use a separate cache.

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
5. The runtime publishes the resulting state. A view must not set the active
   track merely because a command promise resolved: stale work can finish
   without changing playback.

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
- A compatible preloaded source can be appended for a natural transition.
  The sample rate and channel count must match. Preload failure, incompatible
  formats or silence encoded in a file can produce an audible boundary.
- [Queue advancement](../src-tauri/src/playback/advance.rs) coordinates the
  selected entry with playback. Natural completion observes the current
  ticket instead of issuing a newer user request. Explicit actions can
  supersede pending automatic work.

### 5.3 Returning state to the UI

[Player synchronization](../src/features/playback/usePlayerSync.ts) subscribes
to events and requests playback and queue snapshots on setup and resume.
[Ordering rules](../src/features/playback/playbackSyncOrder.ts) prevent a
late initial read from simply overwriting newer events.

| Update                 | Consumer behavior                                                                                                         |
| ---------------------- | ------------------------------------------------------------------------------------------------------------------------- |
| Playback state         | Apply accepted track and control snapshots, coalescing view updates by animation frame.                                   |
| Playback progress      | Compare generation and sequence before advancing the separate progress store. A seek may legitimately move time backward. |
| Queue changed          | Replace ordered tracks and cursor together.                                                                               |
| Queue position changed | Move the cursor without transferring every track again.                                                                   |

[Play history](../src-tauri/src/library/play_history.rs) follows a different
rule. The bounded writer processes accepted plays and clear requests in FIFO
order. A clear between two plays must not erase the later play. Recording
does not wait for a database write; saturation or shutdown timeout can
leave plays unrecorded. History is not a durable acknowledgment of playback.

## 6. EQ and optional integrations

[Curve commands](../src-tauri/src/commands/curves.rs) read local measurements
and target curves, constrain input sizes and validate points. The optional
online database supplies measurements, not a remote optimization service.
[AutoEQ](../src-tauri/src/audio/autoeq/mod.rs) runs the optimizer on a
blocking worker and returns a proposed filter set. Calculation is separate
from changing the live EQ or saving a preset.

Playback state also drives tray status, system media controls and optional
[Discord presence](../src-tauri/src/app/presence.rs). The latter can request
public artwork and links independently of the local artwork protocol.
A failed remote lookup is not a reason to reject a local playback request.
Presence events are handed to a dedicated worker so slow Discord IPC cannot
stall playback emission; publication checks lifecycle authorization without
holding its lock across the native send, and disabling presence clears pending
state once the RPC lock is available. For network recipients and stored
results see the [local data guide](../README.md#local-data--logs).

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

| Change                 | Minimum evidence to collect                                                                                                                                           |
| ---------------------- | --------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| Command or event shape | Regenerate and check bindings, build the frontend and exercise both the command result and subsequent events.                                                         |
| Scan or migration      | Use a disposable database and fixtures for overlapping roots, unreadable paths, partial writes and failed upgrades. Check preserved records, not only success counts. |
| Playback or queue      | Test competing requests, failed preparation, duplicate entries, stop during load and stale snapshots. Verify device behavior in a native build.                       |
| Window or integration  | Test visibility, restoration and exit on affected platforms. Check the disabled path and review any new data disclosure.                                              |

The [browser harness](../tests/browser/) substitutes IPC and cannot validate
native permissions, audio hardware, desktop services or installation.
See [contributor checks](../CONTRIBUTING.md), [coding standards](coding-standards.md),
[native smoke checks](native-smoke.md) and the [release procedure](releasing.md).
