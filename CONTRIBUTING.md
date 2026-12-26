# Contributing to Viby

Follow the [setup guide](README.md#prerequisites) and [coding standards](docs/coding-standards.md).
Use Node 22.12+ on the 22.x line and the Rust toolchain pinned to `1.101.0` in
`rust-toolchain.toml` (rustup selects it automatically, including `clippy` and
`rustfmt`), plus the [Tauri prerequisites](https://tauri.app/start/prerequisites/)
for your platform. Run `npm ci` and `npm run tauri dev` from the repository root.

## Proposing a change

- For a bug, include the OS, version, steps to reproduce, expected and actual
  behavior. Remove music paths, personal metadata and credentials from examples.
  Report suspected vulnerabilities [privately](SECURITY.md).
- Branch from current `main`. Keep one coherent review scope per PR and separate
  formatting from behavior changes. Group related fixes to avoid redundant builds.
- Include regression tests for fixes. For desktop behavior, list the platforms,
  devices and scenarios actually checked, and anything not verified.
- Use the PR template. Wait for applicable checks and automation. Reviews are
  optional; this repository does not assign required reviewers. If a review or
  comment is submitted, address actionable findings and unresolved threads.
  Maintainers can request all three packaging jobs, built with the full release
  optimization, with the `release-bundle` label.

## Local checks

While editing Rust, `cargo check --manifest-path src-tauri/Cargo.toml` is the
fastest feedback; build only when you need to run the app. Before pushing, run
`npm run verify:quick`. It covers workflow, style, Rust format, Clippy, binding
and frontend checks, which are the most common avoidable CI failures.

Run the relevant checks before submitting. The workflow planner and its
tooling tests run without installed npm dependencies; keep them dependency-free.
`npm run check:workflow-triggers` validates workflow wiring, pinned actions,
the Rust toolchain file and the tooling script tests.

```sh
npm run check:workflow-triggers
node scripts/release-version.mjs
npm run check:style
npm test
npm run build
npm run check:rust-format
npm run check:rust-lints
cargo test --manifest-path src-tauri/Cargo.toml --lib --locked
npm run test:opus-decoder
npm run check:ipc-bindings
```

Use `npm run dev:browser` for the browser harness only. Its mocked IPC does
not exercise the Rust backend. See [native smoke checks](docs/native-smoke.md),
the [installed-app benchmark protocol](docs/native-benchmark.md) and the
[release procedure](docs/releasing.md) for distribution and verification
changes.
