# Installed-app benchmark

Use the same machine, OS, settings and offline test profile for the baseline and
candidate artifacts. Record build SHA and artifact hash, CPU/RAM, OS/WebView
version, mode, exact track/album counts and whether artwork is already cached.
Use a disposable profile and a fixed local fixture: scan it once and let
indexing settle before timing. Run both an empty profile and a representative
large library (e.g. 20,000–50,000 tracks). Do not publish private track paths.

- **Startup:** Record launch to the first usable library view, including a
  successful navigation click, with a screen recording at a known frame rate.
  Time the first launch after reboot separately from at least five clean quits
  and relaunches. Report median and range; label the cache conditions.
- **Resources:** After the library is idle and playback is stopped, sample a
  30-second interval. Record the main Viby process and identifiable
  app-owned WebView helpers separately; macOS helpers may not be descendants.
  List excluded/shared helpers. On macOS/Linux run
  `node scripts/sample-native-resources.mjs 30 <vibyPid> [<helperPid>...]`.
  The script samples roughly once per second across the interval and reports
  start, end and peak sampled RSS, plus mean and peak per-interval CPU as a
  percentage of one core. On Windows take repeated
  `Get-Process -Id <pid>,<helperPid> | Select-Object Id,CPU,WorkingSet64`
  samples (for example once per second for 30 seconds); compute start/end/peak
  working set and mean/peak interval CPU the same way. Peaks are maxima across
  samples, not true instantaneous peaks or private bytes; summing RSS or
  working set may double-count shared pages. Repeat if a PID changes during
  the interval.
- **Window reuse:** Record Main → Mini → Main and Main → Theater → Main on the
  installed build. Measure click to usable target view for the first switch
  separately from ten repeat cycles. Check that existing windows are reused,
  no unexpected copies remain, and state still matches. Record process memory
  before the first cycle and after the last cycle settles; use the same idle
  duration at both points. Report changes and any incorrect behavior.

Retain raw timings and measurements with the artifact record. The
`library_scale_benchmark` Rust test measures database operations only;
`scripts/measure-memory.mjs` measures a Chromium preview, not the installed
WebView. None of these measurements replaces [native acceptance](native-smoke.md).
