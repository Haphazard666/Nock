# U1 results: Claude usage data layer

Branch `eng/U1-usage-data`, from `main` at c841011 (U0 merged). No UI changes.

**Summary: Nock now fetches Claude plan usage every 2 minutes with an honest `Nock/0.13.0` User-Agent. The server accepted it (200). Nock parses every `limits[]` entry, the per-product split and the plan, keeps the last good data when a fetch fails, and exposes it as `App.usage` for U2/U3. The gate is green: 21 new tests, clippy unchanged. A live end-to-end run logged the expected line with no secrets. Nothing visible changed.**

## Gate step: honest headers

The first action of the task was one GET with `User-Agent: Nock/0.13.0`, `anthropic-beta: oauth-2025-04-20`, `anthropic-version: 2023-06-01` and `Accept: application/json`. It had **no** `x-app` and no claude-cli UA, and was sent through Windows PowerShell 5.1 the way Nock sends it.

**Result: 200.** The body was the same shape as in U0. That response is the recorded test fixture.

## What changed

- **`src/usage.rs`** (new, Windows only)
  - **Fetch:**
    - `fetch(hwnd)` runs one PowerShell script on a short-lived thread, guarded so only one runs at a time (`BUSY`). It stores the result for `take()` and posts `WM_USAGE` = **WM_APP + 17**.
    - The script reads `%USERPROFILE%\.claude\.credentials.json` itself. It outputs:
      - `PLAN|subscriptionType|rateLimitTier`, both non-secret
      - `ERR|missing` / `ERR|expired` (checks `expiresAt` before calling)
      - `HTTP|status|Retry-After`
      - `NET|message`
      - `BODY|json`
    - The script text holds no secret, so the `-EncodedCommand` command line is clean. The token sits only in the PowerShell process and is set to `$null` right after the request. Nock's own memory never holds it. No refresh exists anywhere: a test asserts the script never says "refresh" and never sends `claude-cli` or `x-app`.
  - **Parse:**
    - `parse_body` builds `UsageSnapshot { limits, products, plan, fetched_at }`.
    - `limits` holds every entry of `limits[]` in server order: kind, group, name, percent, `resets_at` (UTC epoch s), severity. The name is the scope's model `display_name`, else its `id`, else the surface's name, else "5-hour" / "Weekly" for unscoped kinds. No model is hardcoded.
    - If `limits[]` is absent or empty, it falls back to the old `five_hour` / `seven_day` fields.
    - `products` comes from `seven_day_breakdown.rows`.
    - `plan`: the response has none, so it comes from the credentials file's `subscriptionType` + `rateLimitTier`, giving "Max 5x". A plan field in the response would win if one appears.
  - **State `Usage`:**
    - `snap` holds the last good data, kept on failure.
    - `error` holds the last failure's reason, cleared on success.
    - `stale(now)` returns the error's reason, else `Old` when the data is older than 10 min.
  - **Stale reasons:** `expired` (token past `expiresAt`, or 401), `missing`, `network`, `rate-limited` (429).
    - Beyond the PM's four, I added `server error` (5xx), `rejected` (other 4xx, or an unreadable 200) and `old` (more than 10 min, nothing failed). They are cheap to fold back into the four if the PM prefers.
  - **Back-off:**
    - 429, 5xx and other 4xx set `backoff_until`. `Retry-After` (seconds) wins. Without it, the wait is the poll interval doubled per failure in a row (4, 8, 16 min), capped at 30 min.
    - Expired, missing and network errors don't back off. A token Claude Code has refreshed is picked up on the next tick.
  - **Pace and forecast:**
    - `window_secs`: session = 5 h, weekly = 7 d.
    - `elapsed_frac` comes from `resets_at` and the window length.
    - `pace`: 1.0 means on track to end at exactly 100%.
    - `forecast`: the percent at window end at the current pace. For a weekly limit this is the end-of-week forecast. Not capped.
    - Both return None until 2% of the window has gone (3.4 h of a week, 6 min of 5 h).
  - **Countdown:**
    - `countdown(resets_at, now)`: "53m" / "5h 12m" / "4d 22h" / "resetting...".
    - `local_day_time(utc, offset)` gives "Thu 14:00". `reset_local(utc)` does the same with this PC's offset (`cal::now`).
  - `summary()` builds the debug line.
  - `trace()` writes it only when `NOCK_USAGE_TRACE` names a file, the same pattern as `NOCK_RADIO_TRACE`.
- **`src/json.rs`** (new): a small JSON reader, about 180 lines plus tests. It handles escapes and surrogate pairs and caps nesting at 64 levels. I used it instead of the radio's "PowerShell flattens to lines" approach so the unit tests run against the real recorded response.
- **`src/testdata/usage_response.json`** (new): the 200 response recorded during the gate step, 2.8 KB. It contains no org, account or user ids (checked for UUIDs, `@`, `sk-ant`, `Bearer`).
- **`src/store.rs`:**
  - New config keys `usage_style=off|a|b|c|d` (default `a`, also accepts 0 to 4), `usage_warn=70` and `usage_crit=90`, both clamped to 0..100.
  - They are written back with comments, like every other key.
- **`src/app.rs`:**
  - `pub usage: usage::Usage` is the field U2/U3 read, the same way `stats` feeds the CPU/RAM item.
  - `T_USAGE` = **28** is a repeating 120 s timer.
  - `sync_usage()` arms it (and fetches at once) when `usage_style` isn't off.
  - `usage_refresh()` is the manual-refresh entry point. It honours the back-off and returns whether a fetch started.
  - `on_usage()` applies the result and writes the trace line. **It draws nothing.**
- **`src/win_main.rs`:** dispatches `WM_USAGE` and calls `sync_usage()` at start-up next to `sync_stats()`.
- **`src/cal.rs`:** `days_from_civil` is now `pub(crate)`.
- **`src/main.rs`:** registers `json` and `usage`, Windows only.

No new crates, no new Cargo features, no new long-lived threads.

## Gate

- `cargo build --release`: ok, 0 warnings.
- `cargo test`: **114 passed**, 0 failed, 8 ignored. Before: 93 passed, 7 ignored. The new ignored test is `live_usage`.
- New tests: 4 in `json`, 15 in `usage`, 2 in `store`.
  - Recorded response parse.
  - Server order and unknown models.
  - Old-shape fallback.
  - Every script-output case (missing, expired, 401, 429 with Retry-After, 503, 403, network, empty, bad JSON).
  - Failures keep the last good data.
  - Stale at 10 min + 1 s.
  - Back-off sequence and caps.
  - ISO parsing with offsets.
  - Countdown boundaries: 59m, 59m 59s, 1h 0m, 5h 12m, 23h 59m, 1d 0h, 4d 22h, <1m, 0, past.
  - Local day/time, including day roll-over both ways.
  - Pace and forecast.
  - Plan names.
  - The script holds no secret and no refresh.
  - The summary line.
  - Config style round-trip and defaults.
- `timer_ids_are_all_different` now includes `T_USAGE`. `window_messages_are_all_different` now includes `WM_USAGE`. Both pass.
- `cargo clippy`: the same 25 warnings as `main`, none in U1 code.

## Live run (the debug log line)

`NOCK_USAGE_TRACE=<file> cargo test live_usage -- --ignored --nocapture` runs the real `fetch()` thread, script, server call, parse, `Usage::apply` and `trace()`:

```
1796041141 ok plan=Max 5x | 5-hour 35% resets Mon 14:30 (in 10m) forecast 36% | Weekly 42% resets Thu 14:00 (in 2d 23h) forecast 73% | Fable 4% resets Thu 14:00 (in 2d 23h) forecast 7% | products: Claude Code 20%, Chats 0%, Cowork 80%, Other 0%
```

- The trace file was checked for `sk-ant`, `bearer`, `accessToken` and `refresh`: 0 hits.
- End to end it took 1.71 s.

## Measured

- **CPU per poll:** 344 to 422 ms CPU (3 runs), 610 to 700 ms wall, almost all PowerShell start-up. At one poll per 2 min that is about 0.3% of one core on average, about 11 s of CPU an hour.
- Between polls the cost is zero: one `WM_TIMER`, no thread.
- Since `usage_style` defaults to `a`, **every install will poll by default once U1 is merged**, including in U1 itself where nothing is shown yet. Setting `usage_style=off` stops it.
- Calls made to the usage endpoint during U1: 1 gate call + 1 live test + 3 CPU measurements = 5.

## Not tested / known limits

- **The app itself was not run.** A second Nock exits at once, because Yuval's installed Nock holds the single-instance mutex. A test run would also rewrite his Start Menu shortcut to point at the test exe. These parts aren't covered live:
  - the timer → `WM_USAGE` → `on_usage` path
  - the startup `sync_usage`
  - the config write-back on first start

  The live test covers the same code below that: `fetch` thread, script, parse, `apply`, trace. The message and timer ids are covered by the uniqueness tests. A full app run needs Yuval's OK to stop his Nock for about 5 minutes.
- **First start writes the new keys** (`usage_style`, `usage_warn`, `usage_crit`) into `%APPDATA%\Nock\config.ini`, like any new key. This isn't visible in the UI.
- **Not reproduced live:** 401, 429 with `Retry-After`, 5xx, and an expired or missing credentials file. They are covered by unit tests on the script's output lines, not against the server. The `Retry-After` value comes from Windows PowerShell's `HttpWebResponse` headers; only the seconds form is read, and an HTTP-date falls back to doubling.
- **Local time uses this PC's current UTC offset** (as `cal.rs` does). A reset that falls after a daylight-saving change, at most 7 days ahead, would show one hour off until the change happens.
- **The countdown shows "<1m" in the last minute.** The spec didn't cover under one minute, and "0m" looked like a bug. One line to change if the PM prefers "0m".
- **Sleep:** `WM_TIMER` doesn't fire during sleep. After waking, data older than 10 min shows `old` until the next tick (≤ 2 min).
- **Linux:** the usage modules are Windows only. The new config keys are parsed on Linux too but unused there.
