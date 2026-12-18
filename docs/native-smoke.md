# Native release smoke checklist

Run this on macOS, Windows, and Linux using the actual release artifacts, not a
development build. Record the version, commit, artifact filename and SHA-256,
OS version, architecture, and pass/fail/not-run for each check. Test every
installer format and architecture you intend to publish.

| Platform | Install and launch                                                                                                                                                             | Check before publishing                                                                                                                                                                    |
| -------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------ | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------ |
| macOS    | Mount the DMG, copy Viby to Applications, eject the DMG, and open Viby from Finder.                                                                                            | Verify the app and distributed DMG are signed as intended, the notarization ticket is stapled to the distributed artifact, and Gatekeeper accepts the downloaded copy without an override. |
| Windows  | Run the MSI and NSIS installers separately on clean snapshots. Launch Viby from the Start menu and check that the WebView loads.                                               | Verify Authenticode signatures and timestamps on both installers and the installed executable; confirm the expected publisher.                                                             |
| Linux    | Install the DEB and RPM with the package manager on their respective supported distributions. Launch from the app menu. Make the AppImage executable and launch it separately. | Check package metadata and dependencies, verify checksums and any published signatures, and confirm the AppImage runs without a development environment.                                   |

## Install, upgrade, and library

### Required offline startup, IPC, and shutdown gate

CI runs an automated contract test
(`app::lifecycle_tests::offline_startup_ipc_shutdown_round_trip`) in the Rust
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

Before publishing, recheck signatures and checksums against the exact files
being uploaded. Record any failure with reproduction steps and relevant logs;
hold the release if a required check fails or has not been run. See the
[release guide](releasing.md) for the publishing procedure.
