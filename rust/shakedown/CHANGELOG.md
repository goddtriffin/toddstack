# Changelog

## 0.4.6

- Tests only: the hanging-page sweep test no longer fails on a busy machine. Nothing changes for users of the crate.

## 0.4.5

- Chrome is launched with `--disable-field-trial-config`, which turns off the field-trial testing config built into the
  Chrome binary. On macOS the pinned Chrome for Testing 149 that starts while the display is off never draws a frame,
  and stays that way after the display wakes; every shot then failed with `evaluate: Request timed out` (one sweep ran
  65 minutes and failed every shot). A user's test reported that Chrome draws with the flag; that is a report, not
  something proven here. **Projects with pixel references should re-check them**: rendering can differ in principle.
  On the crate's own kind of fixture (text, gradients, shadows, SVG, canvas, three devices, light and dark) the
  pictures are byte-identical with and without it.
- A frame check after every launch: a blank page of its own context must be created and draw two animation frames
  within 20 s together, or the run stops with `Chrome draws no frames` and says to wake the display. A Chrome command
  that times out in the check counts the same. (20 s, not 5: a healthy Chrome needs tens of milliseconds, a machine at
  very high load can stall a fresh process for seconds, and a false alarm aborts the run, while the broken case never
  recovers, so a longer wait costs nothing there.)
- When the first shots to finish (as many as the parallel workers, at least 8, and fewer than the whole run) all
  timed out, the frame check runs again on the run's browsers. If one draws no frames the run stops with the same
  error and advice; if all draw, the timeouts were the pages' (say, one page that never answers, listed first), the
  early stop is off for the rest of the run and the full report follows. Shots in flight or finished are kept and
  none run twice. One drawn shot, or one failure that is not a timeout, also turns the early stop off. A shorter
  run behaves as before.
- `SHAKEDOWN_SHOT_TIMEOUT=N` sets the limit in whole seconds for each step of a shot (sign-in, opening the page, drawing it;
  a retry starts afresh), so one shot can take longer than N. Default 60, also used for 0 or an invalid value.
- Progress on stderr, about twenty lines a run: `shakedown: 120/936 shots, 0 not drawn` (pages that draw but break a
  rule are not counted). Stdout and JSON are unchanged.

## 0.4.4

- `smoke.http` flags `localhost`, `127.0.0.1`, `0.0.0.0` and `[::1]` only in URL context (after `//`), no longer as a
  bare string, so hostname comparisons in vendored bundles (the Sentry browser SDK's `"localhost"===i`) pass. A real
  `http://localhost:3000/api` still fails.
- `[smoke].http_allow = ["<path glob>"]`: paths whose local-host URLs the scan skips (`*` matches any characters).

## 0.4.3

- `budgets sizes --skip-unbuilt` (also on `check`) and `[budgets].skip_unbuilt = true`: a budget whose artifact does
  not exist prints `skipped (not built) <label>: <file>` and does not fail. Off by default; an over-budget artifact and
  an artifact that cannot be measured still fail.
- `[budgets].file`: ceilings are read from one shared JSON file (`"sizes"`, as boggledygook's `scripts/budgets.json`
  has it). A numeric label is measured by the artifact `[budgets.files]` maps it to; an object entry is a full
  `[budgets.sizes]` table. Numbers with no mapping are another tool's and are ignored. Existing configs work unchanged.
- Sweep baselines are per operating system: `target/shakedown/sweep/baseline/<macos|linux|windows>/`. On macOS the
  old `baseline/<id>.png` is still read and is moved to the new path on the next run (a note says how many); other
  systems never read it, so a Mac baseline no longer produces false pixel changes on Linux.
- `[layout].text_tolerance_px` (off by default): clipped text that overflows its box by no more than this, and a
  layout shift in which no element moves more, are not findings. The collector now reports `clip_px` and `max_px`.

## 0.4.2

- `shakedown smoke`, the production-image smoke test (phase 4): starts the image through the repo's own `make`
  targets, checks it over HTTP, always stops it.
- Review fixes: teardown on every exit path, no false passes, and smoke runs use their own sweep directory so the dev
  sweep's baselines and pictures are left alone.

## 0.4.1

- The pinned Chrome installs on Linux x86_64 (`unzip` into `~/.cache/shakedown/chrome/`).

## 0.4.0

- One browser context per player, signed in once, with tabs per device and theme; act shots sign in fresh, with the
  player's cookies copied in; no state leaks between shots and tabs are always closed.
- A shot takes its player's turn before a shared slot; routes that open no capped connection can set `turn = false`.
- `SHAKEDOWN_SHUFFLE` order gate; the guard reports per page, prunes armed pages and drops pending arming on detach.
- The sweep baseline is written after the run; a retry resets the player; no cookies is an error and Chrome timeouts
  keep cookies.
- The viewer injects its collector after the doctype (standards mode stays), frame reports retry, and frames that never
  report show no report.
- Pack sheets are built and captured in parallel; shots are judged as they are drawn, and identical pictures skip the
  compare.
