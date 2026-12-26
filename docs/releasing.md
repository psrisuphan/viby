# Releasing Viby

CI builds candidates and, for a tag, prepares a draft release. It does not
publish the release, or sign the installers with a publisher certificate. A
draft is not approval to distribute.

No step below may be skipped because a build "looks right": a release is
publishable only after the approval gate, tag CI, signing (or an approved
unsigned release), hashing, and smoke checks have all passed on the exact files
that will be attached.

## Signing policy

The project has no Apple Developer ID or Windows code-signing certificate. The
release owner approved shipping 0.1.x **unsigned** on 2026-12-26. For an
unsigned release:

- Publish the tag run's CI artifacts byte for byte. Do not rebuild or modify
  them, and publish the `SHA256SUMS` CI made for them.
- Keep `bundle.macOS.signingIdentity` set to `-` in `tauri.conf.json`. This
  ad-hoc signature identifies no publisher and does not satisfy Gatekeeper, but
  without it a downloaded app can be reported as damaged on Apple silicon.
- Say in the release notes that the installers are unsigned and that the macOS
  build is for Apple silicon, and link to [the install guide](installing.md).
- Never tell users to turn off Gatekeeper, SmartScreen or Smart App Control.

All other gates still apply. A later minor version needs a new decision. If
certificates become available, use the signed path below.

## Prepare the release

1. Review [the changelog](../CHANGELOG.md) against the changes since the last
   release. Move the approved entries under a `## [X.Y.Z]` (or `## X.Y.Z`)
   heading dated with the release date. That section becomes the release notes.
2. Set the same stable `X.Y.Z` in `package.json`, both root version fields in
   `package-lock.json`, `src-tauri/Cargo.toml`, the Viby package in
   `src-tauri/Cargo.lock`, and `src-tauri/tauri.conf.json`. Update the newest
   `<release>` in `desktop/com.viby.app.metainfo.xml` to the same version and
   the release date (`YYYY-MM-DD`), matching the changelog heading. Regenerate
   lockfiles with their package managers and review the diff.
3. Run `node scripts/release-version.mjs vX.Y.Z` with the proposed tag. With a
   tag it additionally requires a changelog heading for that exact version
   whose date equals the AppStream release date; without a tag (development
   PRs) an Unreleased-only changelog is allowed. Request the full matrix with
   the `release-bundle` PR label. Wait for applicable checks and automation;
   reviews are optional, but address any actionable review comments before
   merging. This approval gate is what authorizes a tag: do not tag a commit
   whose checks are pending, failed, or unreviewed for known findings.
4. From a clean checkout of the approved main commit, verify the SHA and
   version again. Only with release approval, create and push a new annotated
   `vX.Y.Z` tag at that verified SHA. Never move, delete-and-recreate, or
   retarget an existing tag; if a tagged commit is wrong, fix forward with a
   new patch version (see "Stop and patch" below).

## Verify the candidates

A pushed `v*` tag must match the project version before the build starts: the
CI plan job runs `node scripts/release-version.mjs` and, on tags,
`node scripts/release-version.mjs "$GITHUB_REF_NAME"`, so a tag/build mismatch
or a missing changelog heading fails planning immediately.

Confirm, on the expected commit:

- the tag's CI run, all three packaging jobs (Ubuntu, Windows, macOS runners),
  and the CI gate passed;
- the tag's Security workflow passed with a non-skipped RustSec (`cargo audit`)
  job — RustSec is required on tag pushes; CodeQL intentionally does not run
  on tags (`if: github.ref_type != 'tag'`), so its absence there is expected,
  not a pass to claim;
- the CI Rust job's mock-runtime startup/IPC/shutdown persistence contract
  test passed. It does not launch the installed app or WebView, so it does not
  replace the native smoke gate.

### The draft release

After the CI gate and the tag's Security workflow pass, the `Draft release` job
in `ci.yml` checks the exact installer names and their checksums. It then creates
a draft with the installers, one `SHA256SUMS-<system>` file each for macOS,
Windows and Linux, and notes made from the changelog by
`scripts/release-draft.mjs`. The files are the tag run's CI artifacts, byte for
byte.

Below those notes, GitHub lists every pull request merged since the last
published release, grouped by label as set in `.github/release.yml`. Use the list
to check that the changelog covers every change users will notice.

The job stops if a release or draft for the tag already exists, so it never
overwrites edited notes. To recreate a draft, delete it and re-run the job
within seven days, before the artifacts expire.

The notes always say that the installers are unsigned. Change that text in the
script before the first signed release, which must replace the draft's files with
the signed ones.

### Check the files

Review audit warnings with the release owner and record their disposition.
Failed or unavailable checks, unresolved vulnerabilities, and missing native
evidence block publication. Download the draft's files into one directory.
Publish only artifacts from the tag's run. PR and `main` runs build with lighter
optimization (no full LTO) to save time, unless the PR carries the
`release-bundle` label.

| Runner  | Expected installers    |
| ------- | ---------------------- |
| macOS   | DMG                    |
| Windows | MSI and NSIS setup EXE |
| Linux   | DEB, RPM and AppImage  |

Check the filenames, versions and architectures against the intended release.
Verify each system's file with `shasum -a 256 -c SHA256SUMS-<system>` on macOS or
`sha256sum --check SHA256SUMS-<system>` on Linux. On Windows compare
`Get-FileHash -Algorithm SHA256 *.exe,*.msi` with the manifest.
Checksums detect changed bytes; they do not prove publisher identity.

## Sign if required, test and publish manually

- **Unsigned release:** skip signing and re-hashing, and follow the
  [signing policy](#signing-policy).
- **Signed release:** keep signing credentials off PR runners. Use a trusted
  release environment, separate from PR/CI runners, holding the credentials
  only there. Sign from the same reviewed tag and SHA: sign binaries before packaging, sign
  installers as required, and notarize and staple the macOS distribution.
  Hold publication if credentials or platform verification are missing.
- For a signed release, stage the final files from a fresh bundle tree with
  `node scripts/release-bundles.mjs <runner> <bundleRoot> <emptyOutputDir> --expected-version X.Y.Z`
  (or set `VIBY_EXPECTED_VERSION=X.Y.Z`) using the runner names above. With
  an expected version set, every staged installer's filename must contain
  that version — and macOS DMGs must carry a recognized `_arm64`/`_aarch64`/
  `_x64` suffix — so a stale bundle from an earlier build cannot slip into
  the release. Without an expected version the script only warns; do not
  rely on that for a release.
- For a signed release, hash **after** signing. Signing, notarization, and
  stapling change file bytes, so any `SHA256SUMS` made before signing is void. Regenerate the
  manifest with the staging step above on the signed files, verify it, and
  attach only the post-signing hashes. Never reuse a pre-signing manifest.
- Smoke the exact final artifacts, per format, before publishing: run
  [native smoke checks](native-smoke.md) on the macOS DMG, the Windows MSI
  and NSIS installers separately, and the Linux DEB, RPM, and AppImage. A
  format that was not smoked is not publishable; record it as not-run and
  hold the release. Use the [installed-app benchmark protocol](native-benchmark.md)
  when startup, resource-use or window-reuse measurements are part of the
  release comparison. Stop on failures or missing checks.
- Review the draft's notes and files against the approved tag and SHA. Confirm
  release approval, then publish the draft on GitHub. Download the published
  files and verify their hashes again.

## Evidence manifest

CI artifacts expire after seven days; the release record must not. For every
release, retain an evidence manifest outside CI artifact storage (for example
with the release record) for at least as long as the release is published.
Record:

- commit SHA and tag (`vX.Y.Z`) the artifacts were built from;
- target runner/platform for each artifact;
- toolchain: the pinned `rust-toolchain.toml` channel and the `rustc`/`cargo`
  versions actually used in the trusted signing/staging environment;
- installer filenames and their `SHA256SUMS` hashes (post-signing if signed);
- signature and notarization results per artifact, or "unsigned" with the
  approval date;
- smoke result per artifact format (pass/fail/not-run, with a reason);
- who checked the release ("checker") and the date of the check.

If any field is missing, the release is not yet publishable.

## Stop and patch

If a defect is found before publishing: stop. Do not publish, do not move the
tag, and do not reuse the affected artifacts. Fix on `main`, bump the patch
version, and repeat the full flow — changelog heading, version manifests,
annotated tag, tag CI and Security workflow, signing, post-signing hashing,
and smoke — for the new version.

If a defect is found after publishing: publish a new patch release the same
way and say in its notes that it supersedes the defective version. Never
silently replace assets under a published version, and never move its tag, or
users' checksums and update paths stop matching the release history.

### Database restore and downgrade caution

Do not advise a downgrade or database restore as a first resort. Before any
such advice: confirm a verified pre-migration backup
(`viby.db.pre-migration-*.bak`, see [architecture](architecture.md)) actually
exists next to the live database, and back up the current database first.

A verified backup is a recovery point, not an automatic restore, and it is
only taken before a schema upgrade. It does not cover deletions made later by
normal scans or reconciliation, so restoring it cannot bring back tracks a
scan removed afterwards — and it can lose playlists, settings, and play
history recorded after the backup was taken. Test any restore on a disposable
profile before recommending it on a real library.

### Diagnostics and personal data

Diagnostics stay on the user's machine and are not uploaded automatically
(see [PRIVACY.md](../PRIVACY.md)); treat sharing them as opt-in. Logs such as
`viby_profiler.log` can contain local paths and track information. Before
attaching diagnostics or smoke/benchmark evidence to an issue or release
record, remove track titles, file paths, folder names, search queries, and
usernames. Reproduce problems with a disposable offline fixture instead — a
fixed local test library on a disposable profile, per the
[native-benchmark.md](native-benchmark.md) protocol — rather than sharing a
real library's data.
