# CI job timings

Baseline snapshot generated 2026-12-19 from the GitHub Actions API
for `psrisuphan/viby` (workflow `ci.yml`), via
`node scripts/ci-job-timings.mjs`. Durations are job wall-clock
(`completed_at - started_at`); skipped jobs are excluded.

Sample: 120 completed runs, 2026-12-18T06:46:38Z to 2026-12-19T20:29:54Z.

## Per-job durations

| Job                            | Samples | Median |     p95 |    Min |     Max | Median rust-cache step |
| ------------------------------ | ------: | -----: | ------: | -----: | ------: | ---------------------: |
| Plan CI                        |     120 |     9s |     15s |     5s |     20s |                      — |
| Frontend checks                |     104 |    34s |     46s |     8s |     48s |                      — |
| Rust checks                    |      96 | 2m 17s |  5m 22s |    33s | 16m 47s |                    31s |
| Tauri package (macos-latest)   |      57 | 7m 18s | 11m 06s | 3m 51s | 13m 43s |                    15s |
| Tauri package (ubuntu-22.04)   |      57 | 6m 25s | 10m 26s | 1m 23s | 10m 52s |                    10s |
| Tauri package (windows-latest) |      57 | 8m 34s | 14m 09s | 4m 33s | 14m 50s |                    24s |
| CI gate                        |     120 |     3s |      4s |     2s |      5s |                      — |

## Package jobs per pull request

- Completed pull_request runs sampled: 93
- PR runs with at least one Tauri package job: 30 (32%)
- Tauri package job instances in PR runs: 90
- Push runs sampled (all include the full package matrix): 27

## Cold vs warm cache

Not discernible from the jobs API: it exposes step timings but no
rust-cache hit/miss signal, so this snapshot does not label runs
cold or warm. The median rust-cache step duration above is context
only. Measure cache behaviour (hit rate, restore/save time) before
investing in further caching changes.

## Refresh

```sh
node scripts/ci-job-timings.mjs --limit 120 > docs/ci-timings.md && npx biome check --write docs/ci-timings.md
```
