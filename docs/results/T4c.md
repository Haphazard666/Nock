# T4c: one automatic restart after a failed network recovery

Date: 2026-11-28. Branch `eng/T4c-auto-restart`, from `main` at 6d52bc4 (spec v1.6, checked: the file starts with "spec v1.6"). Windows 11 (build 26300), Rust release build.

**Summary: the restart rule is built and unit tested, and the gate is green. The live Wi-Fi test passes: the audio came back with no click, 3.6 s after Wi-Fi returned. The player recovered by itself this time, so the automatic restart did not need to run live. Criteria 6 and 7 re-measured: pass. The new build is installed as Yuval's daily Nock, and the 0.13 backup is untouched.**

## Changes

| File | What | Why |
|---|---|---|
| `src/app.rs` | New `RStatus::Reconnecting`. New field `RadioUi::restart`: the current player is the automatic restart and has not opened yet. New pure `resume_check()` returns `Fine`, `Restart` or `Lost` and replaces the inline check in `on_radio_resume_check`. A stuck stream now gets `radio_restart()`, which runs the normal `radio_play` path (new player, 10 s connect timer, click count) and then sets the strip to "Reconnecting...". `radio_step()` and `radio_net()` take `restart`. While it is set, MediaFailed or Ended before open show "Connection lost" (not the player's own reason), and a network return says "Reconnecting..." again. In `on_radio_timeout`, the connect timeout shows "Connection lost" for a restart. `radio_apply` clears `restart` once the player opens, and `radio_drop_player` clears it too (Stop, failure, a new play). The strip toggle logic moved into the pure `radio_toggle()` so it can be tested. | Criterion 12a (spec v1.6) |
| `src/ui.rs` | The strip shows "Reconnecting..." with the same waiting glyph as "Connecting..." and "Buffering...". | |

No new crates, timers, threads, window messages or `windows` features.

### Rules as built

- **One restart per drop.** A restart can only come from the 15 s check, which starts only when the network returns after "No network", and only for a player that opened. The restart player has not opened, so it never gets that check: if it fails, it fails by the normal play rules (10 s connect timeout, MediaFailed, Ended) to "Connection lost". `resume_check` also returns `Lost` if `restart` is set, so this path can never restart twice.
- **A new drop during the restart** (Wi-Fi flaps while "Reconnecting..."): "No network", the player is kept and its connect timer stops. When the network returns: "Reconnecting..." with a fresh 10 s connect timer. This is the same rule a first play gets, and it does not earn a second restart. If that player then fails: "Connection lost".
- **A restart that played, then a new drop:** that is a new drop, and its own 15 s check may restart once.
- **Stop during "Reconnecting...":** the strip button and clicking the station both stop it. The player is dropped, all three timers are killed and `restart` is cleared. Late events from the dropped player are ignored by their generation.
- The restart sends the click count again (it reuses the play path), as the brief allows.

## Gate

| Check | Result |
|---|---|
| `cargo build --release` | Pass, 0 warnings |
| `cargo test` | **79 passed**, 0 failed, 7 ignored (T4b: 75) |
| `cargo clippy` | 25 warnings, the same count as `main`, and the same four sites in `app.rs` and `ui.rs` (line numbers shifted). None in new code |
| `preview::render_pages` (ignored test) | Pass. New render `radio_reconnecting` checked by eye: "Reconnecting..." in the strip, with the Stop button |

New tests in `radio_tests`:
- `a_stuck_stream_after_the_network_returns_is_restarted_once`
- `a_failed_restart_is_connection_lost_and_there_is_no_second_one`
- `stop_during_reconnecting_cancels_the_restart`
- `a_new_drop_during_the_restart`

## Live test: Wi-Fi off and on while playing

Test build with `NOCK_RADIO_TRACE` and a scratch copy of the profile (`stats=0`, `buddy=0`, `scenes=0`, `eq_animation=0`, as in T3 and T4). Glglz (MP3) played from Favorites. Yuval switched Wi-Fi off, waited, then switched it back on. He did not click anything in Nock.

| Time (trace) | Event |
|---|---|
| 756.6 s | Windows: network down. The strip shows **"No network"** in the same millisecond (Yuval's screenshot shows it) |
| 827.8 s | Windows: network up (drop **71.3 s**). The player still said `Playing`. The strip shows "Playing" and the 15 s check starts. A second "up" event 0.8 s later changed nothing |
| 831.4 s | The player went Buffering → Playing by itself. **Audio back, 3.6 s after Wi-Fi returned.** The Playing event called off the 15 s check, so no restart was needed |

**Result: pass** ("Yes, came back"). The audio returned with no click, well within about 30 s.

**Not seen live:** the restart itself ("Reconnecting...", then audio). In this drop the player recovered on its own. In T4b's 48 s drop it stayed stuck. Whether it gets stuck varies from drop to drop, and I could not force it. The restart path is covered by the unit tests only. It is the existing play path (criterion 3, used live in this task) under a new label, started from the existing 15 s check (live in T4b).

## Criteria 6 and 7 (re-measured; last measured in T4)

Same method as T4: CPU is process time over wall time, as % of one core; private bytes are `PrivateMemorySize64`; "our" threads are those whose Win32 start address lies inside nock.exe. Panel closed, 60 s windows, scratch profile with `stats=0`, `buddy=0`, `scenes=0`, `eq_animation=0`.

| | CPU (% of one core) | Private bytes | Threads (ours) |
|---|---|---|---|
| Before first play, Radio tab opened and list loaded (fresh process) | 0.94, 0.65 | 131.2 MB | 46 (6) |
| Playing Glglz | 1.46, 1.15 | 146.9, 147.2 MB | 77, 59 (7) |
| After Stop (first process, 30 s after Stop) | 0.47, 0.81 | 148.6 MB | 49 (6) |
| Before first play, panel never opened (first process) | 0.49, 0.81 | 118.1 MB | 48 (6) |

- **Criterion 6: pass.** After Stop, CPU is the same as before any play: Nock's own clock tick, as in T3 and T4. No player: it was "closed off the UI thread in 364 ms" (trace). Our threads: 6 before, 7 playing, **6 after Stop**. The extra total threads and memory after Stop belong to Media Foundation, which the spec accepts.
- **Criterion 7: pass.** **+16.0 MB** private bytes (131.2 → 147.2). Nock in total uses 1.15–1.46% of one core while playing, against 0.65–0.94% before, so the radio itself costs about 0.5%. T4 measured +14.3 MB and 1.08 → 1.49%.
- **Method note:** my first baseline was taken before the panel had ever opened (118.1 MB). Against that baseline the delta is +26 MB, but that includes the panel's first draw and the station list load, not the player. So I restarted Nock, opened the Radio tab, let the list load without playing, and measured again. That is the 131.2 MB row, in line with T4's 129.7 MB baseline. The spec says "versus Nock before the first play" but does not say whether the tab was opened first. The PM may want to pin that down.

## Criteria 1 to 14

Unchanged code paths for 1 to 11, 12b, 13 and 14. Their unit tests all pass (79 in total). Live on this build: play from Favorites (3), Stop silences it (3, 13: no hitch reported), "No network" on a real drop and recovery (12a), and 6 and 7 as above. On the installed build Yuval confirmed that a station plays and Stop silences it.

## Install

- Stopped the test build. The daily Nock (T4b build) had already been stopped for the test.
- Copied `target\release\nock.exe` over `%LOCALAPPDATA%\Programs\Nock\nock.exe`: 1,315,840 bytes, SHA-256 starts **886D765E04B1**, matching the build. The T4b build that was installed (3EA18EC44486) is replaced. No backup of it was kept; it can be rebuilt from `main`.
- **`nock.exe.bak-0.13` untouched:** 1,224,704 bytes, SHA-256 starts 95F312D24B4A, the same before and after.
- Started Nock from the install path with Yuval's own profile (normal `APPDATA`, no trace). `config.ini` keeps his own settings. The measurement settings were only in the scratch copy.
- **Yuval confirmed on the installed Nock:** a station plays, and Stop silences it.

Rollback to 0.13 is unchanged from T4b:

```powershell
Stop-Process -Name nock -Force
Copy-Item "$env:LOCALAPPDATA\Programs\Nock\nock.exe.bak-0.13" "$env:LOCALAPPDATA\Programs\Nock\nock.exe" -Force
Start-Process "$env:LOCALAPPDATA\Programs\Nock\nock.exe"
```

## Untested

- The automatic restart live: "Reconnecting...", then audio, or "Connection lost" when the restart fails. Unit tests only, because the player recovered by itself in this drop.
- A Wi-Fi flap during "Reconnecting..." (unit tests only).
- Stop pressed during "Reconnecting..." (unit test of the toggle rule; the drop path is the same Stop used live).
- Ethernet, VPN-only, captive portal, and networks that switch without a gap (same as T4b).
- Linux `cargo test` (no Linux machine; the changes are in the Windows-only radio code and its tests).
