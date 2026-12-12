# Viby review instructions

- Review changes for correctness, regressions, and consistency with the existing React, Rust, and Tauri architecture. Prefer focused, minimal changes.
- Treat user data and local files as sensitive. Avoid exposing secrets, weakening permissions, or adding network access without a clear need and explicit user-facing behavior.
- Check concurrency and lifecycle safety, especially async work, shared state, audio playback, and Tauri commands. Prevent races, deadlocks, stale updates, and unsafe shutdown behavior.
- For SQLite changes, check transaction boundaries and migration rollback/recovery, and ensure overlapping scan roots do not duplicate or conflict during scans.
- Keep blocking filesystem or database I/O off Tauri IPC threads; use appropriate async or background work and preserve cancellation and error behavior.
- Keep artwork loading bounded in size, concurrency, and caching, and watch for React state or effect patterns that cause excessive rerenders.
- Check accessibility in UI changes: keyboard operation, focus behavior, accessible names, and clear status or error feedback.
- Respect reduced-motion preferences and verify behavior across supported platform differences rather than assuming identical APIs or UI behavior.
- When IPC commands or types change, verify generated IPC bindings are regenerated and remain in sync with Rust command definitions and frontend usage.
- Consider privacy in logging, telemetry, persistence, and external requests; do not collect or transmit more than necessary.
- Verify error handling and relevant tests. Do not claim checks passed unless they were run; note CI failures, skips, or pending checks accurately.
- Report actionable findings with file and line references. Distinguish confirmed bugs from risks or suggestions, and avoid style-only comments when they do not affect maintainability.
