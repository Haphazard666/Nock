# Nock Radio: tasks

Owner: PM. The Engineer does one task per prompt, in order, and stops.

| ID | Task | Pass | Status |
|---|---|---|---|
| T0 | Read-only machine check: Windows version, `git`, `rustup`/`cargo`/`rustc` (MSVC toolchain?), Visual Studio Build Tools C++ workload, PowerShell version. Install nothing. | `docs/results/T0.md` lists every version or "missing" | Next |
| T1 | Playback spike: play one hard-coded stream through WinRT `MediaPlayer` from a debug-only path, stop it, and check if it shows in Windows media controls and Nock's Media card. | Audio plays and stops; SMTC result reported; CPU/RAM while playing measured | Done (spike code kept on branch `eng/T1-playback-spike`, not merged) |
| T2 | Directory client and favorites store in `src/tuner.rs` and `store.rs`, with unit tests (line parsing, store round trip, hostile input). Also the clippy lint fix. No UI yet. | Spec criteria 8, 9 for this code | Done |
| T3 | Radio tab UI and wiring: Top, Search, Favorites, now-playing strip, `radio` config key, favorites `hls` field (spec v1.2). | Spec criteria 1 to 7, 9 to 11 | Done (criterion 7 redefined in v1.3) |
| T4 | Stall timeout, non-blocking Stop, tests T3 left open (AAC and HLS through the tab, pause from the flyout and the Media card, display scaling), criterion 7 re-measured, CHANGELOG and README entries. Live-stream duration in the Media card (v1.4). | All criteria 1 to 14 pass on the machine | Done except 12 (real drop) and 14 |
| T4b | Criterion 12a ("No network" from a network-change event) and criterion 14 (live stream shows no duration in the Media card), then install the build as Yuval's daily Nock with a backup. | Criteria 12 and 14 pass on the machine; full suite still green | Done (installed as daily Nock) |
| T4c | One automatic restart after a failed network recovery (spec v1.6, criterion 12a). | Wi-Fi off/on while playing: audio comes back with no click | Done (restart path unit-tested only; player recovered by itself live) |
| T6 | Play/pause on the collapsed pill (spec v1.8, criterion 15), then install. | Criterion 15 passes with hover_expand 0 and 1; full suite green | Done (installed) |
| T7 | Reorder Favorites by drag and drop (spec v1.9, criterion 16), then install. | Criterion 16 passes live; full suite green | Done (installed) |
| T8 | Radio tab as a text label; remember the last station and its list (spec v1.10), then install. | Text tab fits with the measured widths; last station restored live without auto-play; full suite green | Done (installed) |
| T9 | Bring the add-ons back after upstream 0.13.2 replaced them: merge upstream v0.13.2, stop the updater from installing upstream over the fork, keep add-on settings when a foreign build rewrites config.ini, then install. Brief: `docs/briefs/T9-U9.md`. | Add-ons back on Yuval's PC on top of 0.13.2; "Check for updates" can no longer replace the fork; settings-survival test green; full suite green | Done (PR #5, #6) |
| U9 | Capture the claude.ai session key automatically: a small Chrome/Edge extension hands the `sessionKey` cookie to Nock over native messaging; Nock stores it with the U7 code. After T9. Brief: `docs/briefs/T9-U9.md`. | Key saved with no clipboard step; a fresh sign-in updates it by itself; key never logged, stored in the extension or put on a command line | Done (PR #7) |
| U9b | Extension keeps the last-sent hash across browser restarts (no repeat "Session key saved"); CI green again on Windows and Linux; artifact retention 3 days. Brief: `docs/briefs/T9-U9.md`. | No notification on a browser restart with the same key; CI green; full suite green in debug and release | Next |
| T10 | Notch freezes after a display change: rebuild the notch's graphics on every display change and recreate any lost Direct2D render target, then install. Brief: `docs/briefs/T10.md`. | Monitor unplug/replug: notch clock keeps moving and opens on hover without a restart; full suite green | Next |
| T5 | First an issue to the author proposing the Radio tab; then, if welcome, an upstream-ready PR to Akhilesh-Varute/Nock (clean history, no fork docs). Only if Yuval decides to submit. | | |
