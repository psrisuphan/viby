# Contributing to Viby

Follow the [setup guide](README.md#prerequisites) and [coding standards](docs/coding-standards.md).
Use Node 22.12+ on the 22.x line to match CI, stable Rust, and the Tauri prerequisites
for your platform. Run `npm ci` and `npm run tauri dev` from the repository root.

## Proposing a change

- For a bug, include the OS, version, steps to reproduce, expected and actual
  behavior. Remove music paths, personal metadata and credentials from examples.
  Report suspected vulnerabilities [privately](SECURITY.md).
- Branch from current `main`. Keep one coherent review scope per PR and separate
  formatting from behavior changes. Group related fixes to avoid redundant builds.
- Include regression tests for fixes. For desktop behavior, list the platforms,
  devices and scenarios actually checked, and anything not verified.
- Use the PR template. Wait for applicable checks, automation and requested
  reviews; resolve actionable comments. Maintainers can request all three
  packaging jobs with the `release-bundle` label.

## Local checks

Run the relevant checks before submitting. The workflow planner runs without
installed npm dependencies; keep its tests dependency-free.

```sh
npm run check:workflow-triggers
node scripts/release-version.mjs
npm run check:style
npm test
npm run build
npm run check:rust-format
npm run check:rust-lints
cargo test --manifest-path src-tauri/Cargo.toml --lib --locked
npm run check:ipc-bindings
```

Use `npm run dev:browser` for the browser harness only. Its mocked IPC does
not exercise the Rust backend. See [native smoke checks](docs/native-smoke.md)
and the [release procedure](docs/releasing.md) for distribution changes.
