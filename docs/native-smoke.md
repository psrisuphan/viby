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

- [ ] **Clean install:** Use a fresh OS user or VM. Launch offline, confirm the
      window opens without errors and the library starts empty. Close and relaunch.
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
