# U9b results: quiet restarts and green CI

**Summary: the extension keeps the hash of the last key it sent in `chrome.storage.local`, so a browser restart with the same key sends nothing and Nock shows no "Session key saved" note. *Send now* still forces a send. The release tests compile and pass: 189 passed, 14 ignored, the same as in debug. One test failed only in release and was a real test bug, now fixed (below). The Linux build compiles again. The one break was in `store.rs`, not in keyhost or app code as the brief guessed. It is fixed by moving two pure helpers, not by gating them. Every `upload-artifact` step keeps its files for 3 days. CI on this PR is green: [run #11](https://github.com/Haphazard666/Nock/actions/runs/49295459725).**

Branch `eng/U9b-quiet-ci` from `main` at `2748afb` (PR #7 and #8 merged).

## Changes

### 1. No "Session key saved" on every browser start (`extension/nock-key/background.js`)

- `lastHash` (the SHA-256 of the last key sent) moved from `chrome.storage.session` to `chrome.storage.local`. It survives a browser restart, so on `onStartup` an unchanged key is not resent.
- Only the hash goes into `storage.local`. The key is never stored. The popup's status and time stay in `storage.session`, as before.
- One knock-on fix: after a restart the session status is empty, so the popup would have said "No key sent yet" for a key that was sent. When the hash matches and there is no session status, the extension now records `sent`.
- *Send now* still calls `readAndSend(true)` and skips the hash check.
- No host-side change. Nock never decrypts `session.bin` to compare.

**Test `keyhost::tests::the_extension_never_logs_or_stores_the_key`, updated:**
- Neither file uses `storage.sync`, `console.`, `fetch(` or `XMLHttpRequest`.
- `popup.js` doesn't use `storage.local`.
- In `background.js`, every code line that uses `storage.local` must be `storage.local.get("lastHash")` or `storage.local.set({ lastHash: h })`. Comment lines are skipped. At least one such line must exist.
- No `storage.` call line contains `value` or `sessionKey`. This now covers every storage call, not only `storage.session.set`.
- `readAndSend(true)` and the `!force` guard are still present.

### 2. CI red on main

**`build` (Windows, `cargo test --release`)**
- `usage::fixture` was `#[cfg(debug_assertions)]`, so the tests that call it didn't compile in release. It is now `#[cfg(any(debug_assertions, test))]`. The release binary still has no fixture: the `NOCK_USAGE_FIXTURE` hook in `app.rs` stays debug-only.
- Once the tests compiled, `usage::tests::reset_times_follow_israel_daylight_saving` failed in release only, with "Windows doesn't know the zone Israel Standard Time".
  - Cause: the test helper `zone()` read `TimeZoneKeyName`, a fixed 128-char buffer, and only trimmed trailing NULs. `EnumDynamicTimeZoneInformation` writes the name and a NUL but leaves the rest of the buffer as it was. In release that tail held leftover bytes, so no name ever matched.
  - Fix: cut the name at the first NUL. This changes test code only. No other code trims Windows UTF-16 buffers this way (grep for `trim_end_matches('\0')`: none left).
- No test was dropped, skipped or marked `#[ignore]`. The 14 ignored tests are the same 14 as on main (live and screen checks).

**`linux`**
- `cargo check --target x86_64-unknown-linux-gnu --all-targets` on main gives exactly two errors. Both are in `src/store.rs` (`apply_setting`), which calls `crate::usage::clean_org` and `clean_plan`, and `usage` is `#[cfg(windows)]`.
- `keyhost` and `app` were already Windows-only modules.
- First try (CI run 10): gate the two match arms and keep the values unchecked on Linux. CI's Linux tests caught that this was wrong: `store::tab_config_tests::tab_config_defaults_round_trip_and_radio_sync` expects the org lowercased on every platform.
- Fix: `clean_org` and `clean_plan` are pure string checks, so they moved into `store.rs`, which builds everywhere. `usage` re-exports them (`pub use crate::store::{clean_org, clean_plan}`), so every caller and test is unchanged, and config cleans the same way on Windows and Linux. No `cfg` gate was needed.

### 3. Actions limits (`.github/workflows/ci.yml`, `release.yml`)

- `retention-days: 3` on all four `upload-artifact` steps: `nock-windows` and `nock-linux` in CI, `nock-exe-unsigned` and `nock-setup-unsigned` in Release.
- No jobs were added and the job count is unchanged.
- **Beyond the brief, from Yuval's standing rules for any workflow edit:**
  - `concurrency` with `cancel-in-progress: true` on both workflows, grouped per ref. A newer push to the same branch or PR cancels the older run. Release tags each get their own group.
  - `paths-ignore: ["docs/**", "**/*.md"]` on CI's `push` and `pull_request`, so docs-only commits (briefs, results) skip the Windows and Linux builds.
  - If the PM wants either removed, it is a two-line revert.
  - Note: the paths filter means a docs-only PR shows no CI check at all. That's fine unless branch protection ever requires the CI check.

## What ran (Windows 11, locally)

| Command | Result |
|---|---|
| `cargo build --release` | ok |
| `cargo test` | 189 passed, 0 failed, 14 ignored |
| `cargo test --release` | 189 passed, 0 failed, 14 ignored (on main it didn't compile) |
| `cargo clippy --all-targets` | no errors. 25 bin and 26 test warnings, the same counts as on main, all from before this task |
| `cargo check --target x86_64-unknown-linux-gnu --all-targets` | ok (on main: 2 errors, in `store.rs`) |
| `cargo clippy --target x86_64-unknown-linux-gnu --all-targets` | no errors |

## CI runs

| Run | Commit | build (Windows) | linux | Notes |
|---|---|---|---|---|
| [CI #11](https://github.com/Haphazard666/Nock/actions/runs/49295459725) | `d650f26` | ✅ 2m 21s | ✅ 4m 27s | **Green.** Artifacts: nock-windows 2.77 MB, nock-linux 3.44 MB, kept 3 days |
| [CI #10](https://github.com/Haphazard666/Nock/actions/runs/49294275325) | `6c77a36` | ✅ 3m 30s | ❌ | First push. Windows already green. Linux compiled but `tab_config_defaults_round_trip_and_radio_sync` failed (raw org on Linux, see above) |

Before this PR, CI runs #1 to #9 all failed.

**Cost per CI run (from #11):**
- Billed minutes, rounded up per job: Windows 3 × 2 + Linux 5 ≈ **11 minutes**, about 180 runs a month inside the 2,000-minute allowance.
- Storage: **about 6.2 MB**, gone after 3 days.
- A docs-only PR, or a docs-only push to `main`, runs no CI. A docs commit on a PR that also changes code still runs CI, because GitHub checks the filter against the whole PR diff. The commit adding these links started run #12, and the next push cancelled it through the concurrency group.

Both jobs show a GitHub notice that `actions/checkout@v4` and `upload-artifact@v4` target Node 20 and are forced onto Node 24. It's a warning only, not part of this task.

## Untested

- **The restart case live:** I didn't restart Chrome with the extension loaded and watch for no note. The logic is a one-word storage change covered by the source test. Check after reloading the extension at chrome://extensions (Nock key › reload): sign in to claude.ai, quit and reopen Chrome, and no "Session key saved" note should appear.
- **First run after this update:** the old hash lived only in `storage.session`, so the first browser start after reloading sends the key once more (one note). Restarts after that are quiet.
- **Linux tests:** the Linux tests and the package smoke test weren't run locally (no Linux box). They run in CI.
- **Measurement:** no binary behaviour changed, so nothing was measured and nothing installed.
