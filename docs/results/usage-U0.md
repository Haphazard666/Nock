# U0 results: Claude usage tracker spike

Branch `eng/U0-usage-spike`, from `main` at 8d8b8c7. Research only: no product code changed.

**Summary: the OAuth usage endpoint works on this PC. One GET returned 200 in 284 ms with account-wide 5-hour %, weekly %, a per-model weekly %, reset times and a per-product breakdown. The Claude Desktop file is not where the brief said, has only 5-hour and weekly %, has no reset times, and is 3 days stale while Desktop runs. Local logs only cover Claude Code on this PC, which this week is about a fifth of the usage. Recommended source: the usage endpoint, with the token read-only from Claude Code's credentials file, and the Desktop file as an offline fallback.**

Measured on 2026-11-30, about 14:00 local (UTC+2). Claude Code CLI 2.1.332. Claude Desktop (MSIX) was running throughout.

Secrets: no token, cookie, org id or account id was printed, logged or committed. The scripts read the credential file read-only and redact every string value that isn't a timestamp or a short label. No token refresh was attempted. The credential file's mtime (13:57:05) is from before this spike first read it, so nothing here wrote to it.

## 1. Claude Desktop file

- **Not at `%APPDATA%\Claude\plan-usage-history.json`.** That folder holds only `claude_desktop_config.json`. Desktop is the Store (MSIX) build, package `Claude_pzs8sxrjxfjjc`. Its data lives in `%LOCALAPPDATA%\Claude-Data\claude_pzs8sxrjxfjjc\`.
- **Found:** `%LOCALAPPDATA%\Claude-Data\claude_pzs8sxrjxfjjc\plan-usage-history.json`. 3,704 bytes, last modified 2026-11-27 17:48:37 +02:00.
- The reference app looks in `<user data root>\Claude\plan-usage-history.json`, so it would also miss the file on this MSIX install. Nock would have to search for `Claude-Data\claude_*`.
- **Shape (v2):**
  ```json
  {"version": 2,
   "samples": [
     {"t": 1795794517690, "org": "<redacted uuid>", "u": {"fh": 19, "sd": 16}}
   ]}
  ```
  That is the last real sample (2026-11-27 17:48). Some samples also carry `"xu": 0`.
  `t` = epoch ms. `fh` = 5-hour window %. `sd` = 7-day (weekly) %. `xu` = extra usage, in 20 of the 41 samples, always 0.
- **What it holds:** 5-hour % and weekly %, whole numbers. **No** per-model weekly %, **no** reset times, no per-product split.
- **Scope:** the numbers are the server's account-wide percentages (one org in the file). But only this PC's Desktop writes the samples, and only when it happens to sample.
- **Contents:** 41 samples from 2026-11-10 19:12 to 2026-11-27 17:48. Median gap 17 min. Largest gap 131 h.
- **Freshness now: 2.8 days stale while Desktop is running.** The last sample shows 5h 19% / weekly 16%. The API now says 32% / 41%. Desktop seems to sample only when its own usage view or meter refreshes, not on a timer.
- **While Desktop is closed:** it can't update, because Desktop is the only writer. I did not close Desktop to prove it, since this session runs inside Desktop. Untested.

## 2. Claude Code token and the usage endpoint

### Credentials file

`%USERPROFILE%\.claude\.credentials.json` exists (15,809 bytes). Key names:

```
claudeAiOauth.accessToken             <redacted>
claudeAiOauth.refreshToken            <redacted>
claudeAiOauth.expiresAt               1796060653685  (2026-11-30 19:44 local, about 5.7 h after the read)
claudeAiOauth.refreshTokenExpiresAt   1796891719843  (2026-12-10 10:35 local)
claudeAiOauth.scopes                  user:file_upload, user:inference, user:mcp_servers, user:plugins,
                                      user:profile, user:sessions:claude_code
claudeAiOauth.subscriptionType        max
claudeAiOauth.subscriptionTypeSource  sign_in
claudeAiOauth.rateLimitTier           default_claude_max_5x
organizationUuid                      <redacted>
mcpOAuth.<server>.*                   MCP plugin tokens, 300+ keys; not relevant, never read by value
```

### The request the reference app makes

From `claude_usage/oauth.py` (`fetch_usage` / `_get_usage`) in gaborvidovics76/ClaudeUsageMonitor:

```
GET https://api.anthropic.com/api/oauth/usage[?cedar_ember=1]
Authorization: Bearer <accessToken>
anthropic-beta: oauth-2025-04-20
anthropic-version: 2023-06-01
User-Agent: claude-cli/<installed version, floor 2.1.296> (external, cli)
x-app: cli
Accept: application/json
Content-Type: application/json
```

- `?cedar_ember=1` also asks for saved limit resets. The app falls back to the plain URL on 400/403.
- Its comments say the claude-cli User-Agent is copied **on purpose** to get through Cloudflare (Error 1010 with Python's default UA) and to look like the official client.
- On 401 it **refreshes the token itself** and saves the result (`oauth.refresh` → `_store_refreshed`), against `platform.claude.com/v1/oauth/token`.
- It reads `five_hour`, `seven_day`, `seven_day_opus` / `_sonnet` / `_oauth_apps` / `_cowork` / `_routines`, `extra_usage`, the newer `limits[]` list (`kind`, `group`, `percent`, `resets_at`, `scope.model`), and `seven_day_breakdown`.

### The one GET

I sent exactly one request: the plain URL (no `cedar_ember`), with the headers above and UA `claude-cli/2.1.332 (external, cli)`.

**Status 200, 284 ms.** Response below. The 26 codename keys that were all `null` are folded into one line, and the `rows[].key` values are redacted by my scrubber (they are product keys, not secrets).

```json
{
  "five_hour":  {"utilization": 32.0, "resets_at": "2026-11-30T12:30:00.189722+00:00",
                 "limit_dollars": null, "used_dollars": null, "remaining_dollars": null, "locked_reason": null},
  "seven_day":  {"utilization": 41.0, "resets_at": "2026-12-03T12:00:00.189741+00:00",
                 "limit_dollars": null, "used_dollars": null, "remaining_dollars": null, "locked_reason": null},
  "seven_day_oauth_apps": null, "seven_day_opus": null, "seven_day_sonnet": null, "seven_day_cowork": null,
  "...26 more codename keys (tangelo, cedar_ember, pace, indicator, message_limit, usage_scopes, ...)": null,
  "extra_usage": {"is_enabled": false, "monthly_limit": 3074, "used_credits": 0.0, "utilization": 0.0,
                  "currency": "USD", "decimal_places": 2, "disabled_reason": "out_of_credits", "...": "..."},
  "limits": [
    {"kind": "session",       "group": "session", "percent": 32, "severity": "normal",
     "resets_at": "2026-11-30T12:30:00.189722+00:00", "scope": null, "is_active": false},
    {"kind": "weekly_all",    "group": "weekly",  "percent": 41, "severity": "normal",
     "resets_at": "2026-12-03T12:00:00.189741+00:00", "scope": null, "is_active": true},
    {"kind": "weekly_scoped", "group": "weekly",  "percent": 4,  "severity": "normal",
     "resets_at": "2026-12-03T12:00:00.189885+00:00",
     "scope": {"model": {"id": null, "display_name": "Fable"}, "surface": null}, "is_active": false}
  ],
  "spend": {"used": {"amount_minor": 0, "currency": "USD", "exponent": 2},
            "limit": {"amount_minor": 3074, "currency": "USD", "exponent": 2},
            "percent": 0, "severity": "normal", "enabled": false, "disabled_reason": "out_of_credits", "...": "..."},
  "member_dashboard_available": false,
  "seven_day_breakdown": {
    "as_of": "2026-11-30T12:00:52.211914+00:00", "window_started_at": "2026-11-26T12:00:00.189741+00:00",
    "rows": [
      {"display_name": "Claude Code", "percent": 20, "percent_of_limit": 8},
      {"display_name": "Chats",       "percent": 0,  "percent_of_limit": 0},
      {"display_name": "Cowork",      "percent": 80, "percent_of_limit": 33},
      {"display_name": "Other",       "percent": 0,  "percent_of_limit": 0}
    ]},
  "weekly_scoped_shares": [{"limit_index": 2, "used_percent_of_weekly": 2, "allowance_percent_of_weekly": 50}]
}
```

What this shows:

- **5-hour 32%, resets 14:30 local. Weekly 41%, resets Thu 3 Dec 14:00 local.** Both are account-wide.
- **Per-model weekly:** the old `seven_day_opus` / `_sonnet` fields are `null`. Per-model limits now come only through `limits[]` with `kind: "weekly_scoped"` and `scope.model.display_name` ("Fable" 4%). **Read `limits[]`, not the legacy fields.**
- `severity` ("normal") is a ready-made server-side warning level.
- `seven_day_breakdown` splits the week by product: Claude Code 20%, Cowork 80%.
- Many keys are internal codenames. The schema is undocumented and changes often.

## 3. Local Claude Code logs

- `%USERPROFILE%\.claude\projects\**\*.jsonl`: 54 files, 86 MB.
- **Per-message fields:** lines with `type: "assistant"` carry:
  - `message.model` (e.g. `claude-opus-5-5`)
  - `message.usage.input_tokens`, `output_tokens`, `cache_creation_input_tokens`, `cache_read_input_tokens`
  - `cache_creation.{ephemeral_5m,ephemeral_1h}_input_tokens`, `output_tokens_details.thinking_tokens`, `service_tier`, `speed`
  - top-level `timestamp` and `requestId`, plus `message.id`
- **Dedupe:** one API message is written on several lines (one per content block), each with the same usage. Dedupe on `(message.id, requestId)`: 1,212 duplicate lines skipped here.

**Last 7 days** (15 files touched, 17,187 lines, 0.32 s to scan):

| model | msgs | input | output | cache_write | cache_read | total |
|---|---|---|---|---|---|---|
| claude-opus-5-5 | 1,035 | 2,218 | 917,058 | 4,656,975 | 293,056,816 | 298,633,067 |
| claude-haiku-5-5 | 3 | 6 | 5,258 | 41,547 | 42,648 | 89,459 |

Limits:

- These logs cover Claude Code on this PC only. The server says Claude Code is 20% of this week, and Cowork (80%), chats and other devices are not here.
- Tokens can't be turned into plan % without Anthropic's undocumented weighting. 98% of these tokens are cache reads, which count for much less.
- Usable for a "local tokens by model" detail line. Not usable for the main gauge.

The script ran from the session scratchpad and is not committed.

## 4. Nock code

**Stack:**
- Rust 2021, one crate (`nock` 0.13.0), about 26k lines.
- Windows uses the `windows` 0.62 crate: Win32, Direct2D/DirectWrite, WinRT media.
- No serde: config is a hand-parsed `key=value` file.
- HTTP goes through a one-shot hidden PowerShell `Invoke-WebRequest` on a short-lived thread, which posts a `WM_APP` message back. See `cal.rs:192` and `tuner.rs`.

**CPU/RAM top-bar item:**
- Drawn in `src/bar.rs:388`, `if let Some((cpu, mem)) = stats { let r = item(118.0); g.text("CPU {cpu}%  RAM {mem}%", ...) }`. It is read-only, not a hit target, and placed with the bar's `item(width)` layout helper.
- Data: `App::stats`, sampled by a 3 s `WM_TIMER` (`T_STATS` = 18).
- `App::sync_stats` (`app.rs:1586`) starts and stops the timer from `cfg.stats` or idle glance 3.
- The same numbers feed the idle-glance slot: `glance_text` kind 3, `app.rs:5164`, which reserves a fixed width so numbers don't jitter.

**Radio tab registration:**
- `enum Page` (`app.rs:194`) has a `Radio` variant.
- `PAGES` (`app.rs:208`) is the tab order, with Radio second.
- `App::pages()` (`app.rs:2587`) filters Radio out when `cfg.radio` is off.
- Tab label in `ui.rs:428`, render dispatch in `ui.rs:505` (`Page::Stats => page_stats(a, ca)` pattern).
- Per-tab "came into view" hook at `app.rs:2258` (`if p == Page::Radio { ... }`).
- Frame rate per page at `app.rs:1252`.

**Settings:**
- `%APPDATA%\Nock\config.ini`, loaded and saved by `store::load_config` / `save_config` (`store.rs:167`, `269`).
- To add a key: a `Config` field, a default, a parse arm, a `keys` entry, and a line in the save template with a comment.
- Settings are edited from the tray menu (`win_main.rs:403` on): checkable items plus `MF_POPUP` submenus with a check mark on the current choice. The "Idle glance" submenu (ids 90 to 94) is the model for a style dropdown.
- The tray menu can't hold a text field. "Open settings folder" (id 4) opens the folder for hand edits.

**Free ids:**
- `WM_APP + 17` and up. 1 to 16 are used: 13 to 15 by tuner, 16 by `WM_FAVLOST`.
- Timer ids 28 and up.
- Tray command ids 101 to 255 are untouched.
- Unit tests `timer_ids_are_all_different` and `window_messages_are_all_different` guard these.

### Rough plan

1. **Fetch module** `src/usage.rs`, new, Windows only.
   - A one-shot fetch on a short-lived thread, like `cal::refresh`: build a PowerShell script that reads `.credentials.json` itself, so the token never appears in a command line, and does the GET. It prints the JSON. Rust parses only the needed fields (`limits[]`, `five_hour`, `seven_day`, `seven_day_breakdown`) by hand and posts `WM_USAGE` = `WM_APP + 17`.
   - If the token is expired, or the response is 401, **do not refresh**. Show "Sign in to Claude Code to update" and fall back to the newest Desktop-file sample, marked stale.
   - Back off on 429 using `Retry-After`.
   - Unit tests for the parser against a saved, scrubbed response, as tuner does.
2. **Schedule:**
   - One `WM_TIMER` `T_USAGE` = 28, about every 5 min, armed only while the bar item or the tab is visible (as `sync_stats` does).
   - Refetch when the tab opens if the data is older than 60 s.
   - A one-shot timer at the next `resets_at`, so the display rolls over on time.
   - No new long-lived thread, zero idle CPU when the item is off.
3. **Top-bar item, 4 styles:**
   - `cfg.usage_bar: u8`, 0 = off, 1 to 4 = style.
   - Drawn in `bar.rs` right after the CPU/RAM block, with `item(w)` and a fixed width per style.
   - Candidates for the PM to pick:
     1. text "5h 32% · wk 41%"
     2. two mini bars that glide like `bar_cpu`
     3. ring or arc
     4. one number (the higher of the two) plus a time-to-reset
   - Colour: normal below the warn threshold, amber at warn, red at alert. Clicking opens the Usage tab, which is new: the CPU item isn't clickable.
   - Could also be idle-glance kind 6.
4. **Usage tab:**
   - `Page::Usage` added to the enum, to `PAGES` after Radio, and filtered in `pages()` by `cfg.usage` (like radio).
   - Label and `page_usage` in `ui.rs`.
   - Content: 5-hour and weekly bars with "resets in 2 h 14 m", per-model weekly rows from `limits[]` (weekly_scoped), the product breakdown, a "last updated" line with the source (API or Desktop file), and optionally local Claude Code tokens by model.
5. **Settings:**
   - Tray submenu "Claude usage": Off / style 1 to 4, ids 101 to 105, checked like Idle glance.
   - Keys `usage_bar`, `usage_warn` (default 70), `usage_alert` (default 90) in config.ini, with comments.
   - **The two threshold fields don't fit the tray menu**, which has no text input. Options:
     - (a) preset submenus (50/60/70/80/90), cheapest
     - (b) config.ini only, edited by hand
     - (c) a small Win32 dialog with two `EDIT` controls, new UI code
   - Needs a PM call. See "Spec questions".

## Recommended data source

**Primary: `GET /api/oauth/usage`, using Claude Code's access token read-only from `.credentials.json`. Fallback: the Desktop `plan-usage-history.json` (MSIX path), shown as stale.**

Why:
- It is the only source that is fresh, account-wide across devices and products, and has reset times, per-model weekly limits and a server-side severity.
- One small GET (~300 ms) every few minutes is cheap and fits Nock's existing fetch pattern.
- The Desktop file lacks reset times and per-model data, and was 3 days old while Desktop ran.
- Local logs measure the wrong thing: tokens on one PC rather than plan %.

## Risks

1. **Undocumented internal endpoint.** No contract. Fields are internal codenames, and the legacy per-model fields already went `null` in favour of `limits[]`. Expect breakage: parse defensively and degrade to "unavailable".
2. **Copying the Claude Code User-Agent.** The reference app sets `User-Agent: claude-cli/... (external, cli)` and `x-app: cli` to look like the official client and to pass Cloudflare. My test used the same headers. I did not test a plain or honest UA. Copying another client's identity is a terms-of-use grey area. **PM decision:** accept, or try an honest UA first and see whether it works.
3. **Token refresh must stay with Claude Code.** The refresh token rotates. If Nock refreshed it, Claude Code's stored copy would stop working and the user would be signed out. The reference app does refresh. Nock must not, so when Claude Code hasn't run for about 8 h the access token is expired and the data goes stale until Claude Code runs again. Users without Claude Code get no API data at all (Desktop-file fallback only). The alternative, Nock's own OAuth sign-in like the reference app, is much more code and new secret storage.
4. **Token exposure.** Nock fetches through PowerShell. The token must not go on the command line, where other processes can read it. The script has to read the file itself. Never log the response headers or the token.
5. **Rate limits.** A 429 is possible if we poll too often. Keep at least 5 min, fetch only while shown, and honour `Retry-After`.
6. **Desktop file location varies.** It is `%LOCALAPPDATA%\Claude-Data\claude_<pkg>\` for the MSIX build and `%APPDATA%\Claude\` for the classic installer (per the reference app). The file is only written while Desktop samples it.
7. **Clock/zone:** `resets_at` is UTC ISO 8601 with microseconds. Nock needs a small ISO parser (no chrono).

## Untested

- Whether the Desktop file updates while Desktop is closed. It can't be closed from this session; it is certainly not updated by anything else.
- What triggers Desktop's sampling.
- The `?cedar_ember=1` variant: not sent, to keep to one request.
- A non-claude-cli User-Agent.
- 401 and 429 behaviour: not reproduced.
- How long Claude Code keeps the token fresh when idle.

## Spec questions for the PM

1. The User-Agent copying (risk 2): accept, or try honest first?
2. Expired-token behaviour: stale data with a hint (recommended), or Nock's own sign-in?
3. Threshold editing: preset submenus, config.ini only, or a small dialog?
4. Which per-model rows to show, given the server now sends them only as `limits[]` weekly_scoped entries (currently one, "Fable")?
