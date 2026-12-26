# Native release smoke checklist

Run this on macOS, Windows, and Linux using the actual release artifacts, not a
development build. Record the version, commit, artifact filename and SHA-256,
OS version, architecture, and pass/fail/not-run for each check. Test every
installer format and architecture you intend to publish.

For startup, resource and window-reuse comparisons on installed artifacts,
follow the [installed-app benchmark protocol](native-benchmark.md).

| Platform | Install and launch                                                                                                                                                             | Check before publishing                                                                                                                                                                    |
| -------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------ | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------ |
| macOS    | Mount the DMG, copy Viby to Applications, eject the DMG, and open Viby from Finder.                                                                                            | Verify the app and distributed DMG are signed as intended, the notarization ticket is stapled to the distributed artifact, and Gatekeeper accepts the downloaded copy without an override. |
| Windows  | Run the MSI and NSIS installers separately on clean snapshots. Launch Viby from the Start menu and check that the WebView loads.                                               | Verify Authenticode signatures and timestamps on both installers and the installed executable; confirm the expected publisher.                                                             |
| Linux    | Install the DEB and RPM with the package manager on their respective supported distributions. Launch from the app menu. Make the AppImage executable and launch it separately. | Check package metadata and dependencies, verify checksums and any published signatures, and confirm the AppImage runs without a development environment.                                   |

For a release approved as unsigned under the
[signing policy](releasing.md#signing-policy), replace the signature checks
above with these, and record the artifact as unsigned:

- [ ] **All systems:** Download the file through a browser so the system marks
      it as downloaded, verify its checksum, then follow the
      [install guide](installing.md) exactly. Every step must match what the
      system shows.
- [ ] **macOS:** `codesign --verify --deep --strict` passes on the installed
      app and `codesign -dv` reports `Signature=adhoc`. The app opens through
      **Open Anyway** and is never reported as damaged.
- [ ] **Windows:** SmartScreen offers **Run anyway** for both the MSI and the
      setup EXE.

## Install, upgrade, and library

### Required offline startup, IPC, and shutdown gate

CI runs an automated contract test
(`app::tests::lifecycle::offline_startup_ipc_shutdown_round_trip`) in the Rust
job. It opens a fresh profile, invokes the real playlist command handlers
through Tauri's mock runtime, flushes persistence on the simulated exit path,
and relaunches against the same profile to verify create and delete
persistence. It does not launch the native app, WebView, tray, audio device, or
an OS process, so it cannot verify window rendering, installer behavior,
process exit timing, or helper cleanup. The manual gate below remains required.

Use a fresh, disposable OS user or VM and the installed artifact identified
above. Disconnect networking before launch and keep it disconnected through
the entire check. Do not run a dev server. Use the same profile for both
launches, and a separate profile for upgrade acceptance.

- [ ] **Startup:** Launch via Finder, Start menu, or the desktop app menu
      (launch the AppImage directly). Within 30 seconds on a supported test
      machine, the main window must render, accept input, and show an empty
      library without an error or a stuck loading state. Record the startup time.
- [ ] **IPC:** Create a playlist named `Offline Smoke` and open it from the
      sidebar. Verify that the name appears and the playlist has no
      tracks. This exercises native writes and reads without relying on network
      metadata or audio devices.
- [ ] **Shutdown:** Use Viby's **Quit** command, not the window close button.
      Record the main process ID and verify it exits within 10 seconds without
      force-killing it, a crash dialog, or a lingering Viby-owned helper. Do not
      count unrelated or shared WebView host processes as Viby processes.
- [ ] **Relaunch:** Still offline, reopen the same installed app. Verify that
      `Offline Smoke` opens, delete it, and quit again. Confirm the
      process exits. A failed round trip is a release blocker even if the window
      appeared successfully.

Record timings, any crash or console logs, and the result per artifact. Exceeding
a timeout requires investigation and a rerun, not a pass. CI validates bundle
production and the mock-runtime persistence contract; it does not launch the
installed app and does not satisfy this gate.

### Upgrade and library checks

- [ ] **In-place upgrade:** On a separate profile, install the previous
      published version. Add a music folder, create a playlist, change a setting,
      and play a track. Quit fully and back up the app data. Upgrade without
      clearing that data. Verify the folder, tracks, playlist, and settings still
      appear, and playback works after a second launch. If there is no prior
      release for that format, record the upgrade check as not applicable.
- [ ] **Scan and search:** Add a folder of disposable tagged tracks. Search for
      terms unique to title, artist, album, album artist, and genre. Copy in
      another file, select **Music Folders → Scan Now**, and confirm it appears without
      duplicating existing tracks. Create a playlist, add tracks, play it, then
      delete the playlist and confirm the source files remain.
- [ ] **Aliases and failed roots:** With a disposable library, register a root
      and a symlink alias to a file inside it; rescan and confirm one track is
      shown and that playlist entries, history and EQ survive. If a legacy
      duplicate exists, confirm reconciliation keeps one survivor. On a profile
      with a nested folder temporarily unreadable, rescan and confirm tracks
      under the failed nested folder are retained while stale tracks under a
      completed successful nested root are removed.
- [ ] **Playlist mutation ordering:** While a playlist list refresh is slow,
      create, add to and delete playlists from both the sidebar and playlist
      view. Confirm writes complete in order, a stale list response cannot
      restore a deleted playlist, duplicate-track entries stay distinct, and
      deleting the active playlist leaves the app on a usable view.

## Playback and safety

- [ ] Start with headphones off or speakers muted, OS and app volume low, and
      EQ and Sound Check off. Start a known quiet track, verify the output and
      mute/volume controls, then raise the level gradually. Repeat the low-volume
      check before re-enabling DSP or switching outputs.
- [ ] Play a FLAC, an MP3, and an Ogg Opus file. Pause, resume, seek, and skip
      in both directions. Confirm audible output and that the displayed track and
      position match. Exercise queue reordering and the OS play/pause control.
- [ ] With shuffle and repeat off, queue a continuous recording split into
      two files that match the active output's sample rate and channel count.
      Let the first finish naturally; listen for a gap or click and verify that
      the UI advances once. Then try a track with a different sample rate; check
      that it plays at the right speed and pitch without a stall or volume jump.
- [ ] At low volume, toggle EQ and Sound Check with a known tagged track and
      an untagged track. Check for no unexpected level spikes, clipping, or loss of
      playback. Switch or reconnect the output, then confirm playback and volume
      controls still work. Stop if there is a loud transient or stuck audio.
- [ ] **Queue and preload boundaries:** Play track A with B queued and let A
      finish naturally. Before the transition, edit or clear the queue and
      confirm a stale preload cannot play; repeat with Stop during preload and
      confirm playback ends and the next track does not promote. Attempt an
      explicit play of an unreadable or missing track while A is playing;
      confirm A continues and later natural EOF still advances.
- [ ] **Per-track EQ and modal lifecycle:** Open the Track EQ modal for the
      active track, preview changes, switch tracks or let a gapless handoff
      occur, and close/cancel. Confirm previews do not leak into the new track,
      cancel/save restore the expected saved override, and an inactive or
      preloaded track's override still persists without altering the wrong
      source's sound.
- [ ] **Cross-window artwork:** With main, mini and theater windows open, change
      artwork for a playing album and run **Scan Now** (and separately clear
      **Settings → Storage → Artwork cache**). Confirm mounted covers refresh in
      every webview, including a visible unfocused window, and that a failed
      backend clear is reported as a failure rather than success.
- [ ] **Returning to the window:** With a library loaded, cover Viby with another
      window and uncover it. Confirm the interface is still there without
      reloading. On macOS, switch to another desktop and back, once directly and
      once after clicking another app there. Confirm Viby is still in front. Then
      close Viby to the tray, switch desktops and reopen it; confirm it opens on
      the current desktop.
- [ ] **Discord consent and metadata worker:** With Rich Presence enabled and a
      playback artwork lookup pending (including an album fallback), disable
      Rich Presence. Confirm no further lookup or activity publication occurs,
      Discord is asked to clear the activity when its RPC is available, and the
      cache is not deleted. Rapidly switch tracks and clear playback; confirm
      system media controls do not show stale metadata/cover and that any
      `mpris-artwork/` files present on this platform are bounded by the
      documented pruning limits.

Before publishing, recheck any signatures and the checksums against the exact files
being uploaded. Record any failure with reproduction steps and relevant logs;
hold the release if a required check fails or has not been run. See the
[release guide](releasing.md) for the publishing procedure.
