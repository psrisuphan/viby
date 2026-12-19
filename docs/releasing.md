# Releasing Viby

CI builds candidates. It does not sign, notarize, or publish them.
Release Drafter prepares notes, not approval to distribute.

## Prepare the release

1. Review [the changelog](../CHANGELOG.md) against the draft and changes since
   the last release. Move the approved entries under the new version and date.
2. Set the same stable `X.Y.Z` in `package.json`, both root version fields in
   `package-lock.json`, `src-tauri/Cargo.toml`, the Viby package in
   `src-tauri/Cargo.lock`, and `src-tauri/tauri.conf.json`. Update the newest
   `<release>` in `desktop/com.viby.app.metainfo.xml` to the same version and
   the release date (`YYYY-MM-DD`), matching the changelog. Regenerate
   lockfiles with their package managers and review the diff.
3. Run `node scripts/release-version.mjs vX.Y.Z` with the proposed tag.
   Request the full matrix with the `release-bundle` PR label. Wait for
   applicable checks and automation; reviews are optional, but address any
   actionable review comments before merging.
4. From a clean checkout of the approved main commit, verify the SHA and
   version again. Only with release approval, create and push a new annotated
   `vX.Y.Z` tag at that SHA. Never move a published tag.

## Verify the candidates

A pushed `v*` tag must match the project version before the build starts.
Confirm the tag's CI run, all three packaging jobs, and the tag's Security
workflow (including a non-skipped RustSec audit and only the intended tag
gate) passed on the expected commit. The CI Rust job also runs the
mock-runtime startup/IPC/shutdown persistence contract test; it does not launch
the installed app or WebView, so it does not replace the native smoke gate.
Review audit warnings with the release owner and record their disposition.
Failed or unavailable checks, unresolved vulnerabilities, and missing native
evidence block publication. Download the three artifacts from the CI run
within seven days, each into a separate directory.
Do not publish artifacts from PR runs.

| Runner  | Expected installers    |
| ------- | ---------------------- |
| macOS   | DMG                    |
| Windows | MSI and NSIS setup EXE |
| Linux   | DEB, RPM and AppImage  |

Check the filenames, versions and architectures against the intended release.
In each extracted directory, verify `SHA256SUMS` with `shasum -a 256 -c SHA256SUMS`
on macOS or `sha256sum --check SHA256SUMS` on Linux. On Windows compare
`Get-FileHash -Algorithm SHA256 *.exe,*.msi` with the manifest.
Checksums detect changed bytes; they do not prove publisher identity.

## Sign, test and publish manually

- Keep signing credentials off PR runners. Use a trusted release environment
  and the same reviewed tag to sign binaries before packaging, sign installers
  as required and notarize and staple the macOS distribution. Hold publication
  if credentials or platform verification are missing.
- Stage the final files from a fresh bundle tree with
  `node scripts/release-bundles.mjs <runner> <bundleRoot> <emptyOutputDir>`
  using the runner names above. Signing changes hashes: verify the new
  manifests and run [native smoke checks](native-smoke.md) on the exact
  deliverables. Use the [installed-app benchmark protocol](native-benchmark.md)
  when startup, resource-use or window-reuse measurements are part of the
  release comparison. Stop on failures or missing checks.
- Review the draft against the approved tag and SHA. Attach only the verified
  installers and uniquely named manifests (e.g. `SHA256SUMS-macOS`). Confirm
  release approval before publishing. Download the published files and verify
  their hashes again.
