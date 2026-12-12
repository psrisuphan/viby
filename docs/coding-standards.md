# Coding Standards

Use these standards when writing or reviewing changes to Viby. Apply them to
the code in scope; a focused change does not require cleaning up unrelated
existing code.

## Code boundaries

1. **Keep testable business logic out of presentation components.** Components
   can keep local presentation decisions and interaction handling. Put domain
   decisions and transformations in a feature module or pure function so they
   can be tested without rendering the UI.
2. **Give each Tauri command a clear responsibility.** A command should expose
   one coherent use case, validate its inputs, and delegate domain or
   persistence logic when it can be tested independently.
3. **Use the generated IPC contract for Viby-owned commands.** Call the typed
   bindings from `src/generated/bindings.ts` rather than writing raw command strings or duplicating Rust
   payload types in TypeScript. When an IPC signature or type changes, regenerate
   the bindings with `npm run generate:ipc-bindings` and verify them with
   `npm run check:ipc-bindings`. Do not edit generated bindings by hand. For
   Tauri plugin APIs without generated bindings, keep raw calls in a shared
   wrapper rather than scattering command strings across components.
4. **Give shared behavior one implementation.** When multiple views or modes
   must obey the same rules, share the underlying function, hook, or module.
   Keep presentation and intentional differences local to each caller.
5. **Centralize domain IDs and cache keys.** Preserve stable identifiers and
   use a shared helper or type to construct and parse composite keys. Do not
   repeat formatting or parsing across callers. Add a dedicated type when it
   prevents meaningful mix-ups, not just to wrap every string.

## Async and performance

6. **Handle stale async mutation results.** If the target entity or active
   request can change while a mutation is in flight, verify the result still
   applies before updating the UI or shared state. Use stable IDs and
   cancellation, request tokens, or serialization as appropriate. Ignoring a
   stale response does not undo a stale write, so enforce
   ordering at the mutation boundary when the order of writes matters.
7. **Keep blocking I/O off latency-sensitive paths.** Filesystem scans, database
   work, and other operations that can block must not stall the UI, audio
   callbacks, or an async command executor. Use a worker or a blocking task
   where appropriate; making a function `async` does not make its I/O nonblocking.

## Verification

8. **Add a regression test for bug fixes.** Test the observable failure at the
   narrowest useful layer, and verify that the test fails without the fix when
   practical. If an automated test is not practical, explain why in the PR and
   provide reproducible manual verification steps.
9. **Do not raise lint baselines just to pass CI.** Fix new diagnostics in the
   change that introduced them. If a tooling upgrade changes how existing
   diagnostics are counted, justify any baseline adjustment separately and show
   that it does not mask new warnings.
