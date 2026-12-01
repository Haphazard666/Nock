# U5 results: sign-in investigation, and a loud stale state

Branch `eng/U5-signin`, from `main` at 9827c56. Not installed.

**Summary:**
- **Why the token expired.** The Claude desktop app runs Claude Code with its own sign-in. It keeps that sign-in encrypted in its own config and never writes `%USERPROFILE%\.claude\.credentials.json`. Only a terminal `claude` run refreshes that file. A token there lasts **8 hours**.
- **No usage is spent.** `claude --version`, `claude auth status` and `claude doctor` send no model request, but none of them changed a token that was still valid. Whether `auth status` renews an *expired* one is untested: the token was valid all session. Re-test steps are under Q3.
- **ClaudeUsageMonitor signs in as Claude Code.** It uses Claude Code's own OAuth client id and keeps its own copy of the tokens. Anthropic publishes no OAuth client for third-party apps. Its docs say third parties may not offer Claude.ai login or store Claude.ai session tokens.
- **Recommendation:** keep the current read-only design, now with the loud stale state, and add one step: when the token has expired, Nock runs `claude auth status` once. Build it only if the re-test shows that renews the token. Yuval decides.
- **Part 2 is built:**
  - The stale bar on the Usage tab, with dimmed numbers.
  - The data's age on the chip after 1 h.
  - "–" for windows that ended while the data was stale.
  - The stale line first in the tooltip.
  - Gate green, renders in `docs/results/U5/`.

Rules kept:
- Credential files were only read: key names and `expiresAt` only, values shown as `<redacted>`.
- Nothing refreshed or wrote a token on purpose. The only CLI commands run were `--version`, `--help`, `auth status`, `doctor`. None sends a prompt.
- Nothing personal is in this file. The CLI's `auth status` output was masked when it was read.

---

## Part 1: investigation

### Q1. Where does the desktop app keep the Claude Code login? Does it update `.credentials.json`?

**It keeps its own, and it does not write `.credentials.json`.**

Evidence (this session runs inside the desktop app, so its environment shows how the app starts Claude Code; names only):

| What | Found |
|---|---|
| Claude Code under the desktop app | `%LOCALAPPDATA%\Claude-Data\claude_pzs8sxrjxfjjc\claude-code\2.1.330\…\claude.exe`, started by `Claude.exe` (Store app 6.28899.6.0). The terminal CLI is a separate npm install, 2.1.333. |
| Its environment | `CLAUDE_CODE_ENTRYPOINT=claude-desktop`, `CLAUDE_CODE_SDK_HAS_HOST_AUTH_REFRESH=1`. **No** `CLAUDE_CODE_OAUTH_TOKEN`, no API key. `ANTHROPIC_BASE_URL` is the normal `https://api.anthropic.com` (no local proxy). |
| The desktop app's own store | `%LOCALAPPDATA%\Claude-Data\claude_pzs8sxrjxfjjc\config.json` has `oauth:tokenCache` and `oauth:tokenCacheV2`. Both start with `v10`: Electron's safeStorage, encrypted with Windows DPAPI for this user. Not read further. |
| Windows Credential Manager | Not used for this: nothing points to it, and the app's store is the file above. |

`HAS_HOST_AUTH_REFRESH=1` means the host (the desktop app) does the refreshing for the Claude Code it starts. The desktop sessions authenticate through the app, never through `.credentials.json`.

**Timestamps:**

| | Time (local, +02:00) |
|---|---|
| Claude Code sessions in `~\.claude\projects` since yesterday | All `entrypoint: claude-desktop`. Nock sessions ran 30 Nov 10:50–11:32 and 13:57 → now; Haphazard sessions ran 30 Nov 15:33–15:35. No terminal (`cli`) session files. |
| `.credentials.json` last written | **1 Dec 10:58:13**. Creation time is the same, so the file is replaced whole on each write. |
| Its `expiresAt` | 1 Dec 18:57:59 |

- Desktop sessions ran all afternoon on 30 Nov. The file still expired about 19:44 that evening and stayed expired until 10:58 this morning: the desktop app never renewed it.
- The 10:58 write fits Yuval's one terminal `claude` run. A run that sends no prompt leaves no session file, which fits too.

Side finding: the desktop app also keeps `plan-usage-history.json` with the same usage figures (5-hour and weekly). It only adds a sample when its tray usage view is opened. The last sample here is 27 Nov, so it is not a fresh source.

### Q2. How long does an access token last?

**8 hours.** `expiresAt` minus the file's write time is 7.996 h. That matches 19:44 yesterday, 8 h after a write at about 11:44.

The refresh token lasts longer. `claude auth status` reports `loginExpiresAt` = 10 Dec 2026. Once that passes, even the CLI needs a new browser sign-in.

### Q3. Is there a CLI command that renews the token without a model request?

The terminal CLI ran with the desktop app's variables removed (a clean environment, as from a terminal). For each command, `.credentials.json` was checked before and after.

| Command | Sends a prompt? | Output | File written? | `expiresAt` moved? |
|---|---|---|---|---|
| `claude --version` | No | `2.1.333 (Claude Code)` | No | No |
| `claude --help` | No | help text | No | No |
| `claude auth status` | No (profile check only) | JSON: `loggedIn: true`, `authMethod: claude.ai`, `subscriptionType: max`, `planTier: max_5x`, `loginExpiresAt` | No | No |
| `claude doctor` | No | install check, plus an HTTP 200 check of the API and sign-in hosts | No | No |

- **None of them renewed a token that was still valid.** That is expected: the CLI refreshes when the token is close to expiring, and this one had about 8 h left.
- **Untested: what `auth status` does with an expired token.** It needs a run after 18:58 today, before `claude` is used in a terminal. The check:
  1. Note the token's expiry. This prints the time only, never the token:

     ```powershell
     (Get-Content "$env:USERPROFILE\.claude\.credentials.json" -Raw | ConvertFrom-Json).claudeAiOauth.expiresAt
     ```
  2. Run `claude auth status` in a terminal.
  3. Run step 1 again. If the number moved, `auth status` renews the token without spending usage.
- **Not tried:** an interactive `claude` with `/status`. Starting the interactive app may send requests of its own, and the task said nothing that sends a prompt.
- **`claude setup-token`** makes a long-lived token, meant for the `CLAUDE_CODE_OAUTH_TOKEN` variable. It is official, but Nock would then have to store a token, which our rules forbid. Its scope may also be too narrow for the usage endpoint. Not tested; it needs a browser sign-in.

### Q4. ClaudeUsageMonitor's sign-in

ClaudeUsageMonitor 2.9.8.0 is a PyInstaller app (Python 3.12, Qt). Its compressed code was searched for text; nothing in it was run.

| Setting | Value | Same as Claude Code's? |
|---|---|---|
| Client id | `9d1c250a-e61b-44d9-88ed-5944d1962f5e` | **Yes.** Claude Code 2.1.333 has `CLIENT_ID:"9d1c250a-…"`. |
| Authorize | `https://claude.ai/oauth/authorize` | Claude Code now uses `https://claude.com/cai/oauth/authorize`. |
| Token | `https://platform.claude.com/v1/oauth/token` | Yes (`TOKEN_URL`). |
| Redirect | `https://platform.claude.com/oauth/code/callback` | Yes: Claude Code's `MANUAL_REDIRECT_URL`, the copy-the-code flow. |
| Scopes | `org:create_api_key user:profile user:inference` | Older and smaller than Claude Code's current set. |
| Tokens | Its own pair, saved by the app (`_store_refreshed`). It refreshes on expiry and on 401. | A separate sign-in, not Claude Code's file. |
| Fallback | Reads the desktop app's `plan-usage-history.json` when not signed in. | n/a |

So it stays fresh because it **signs in as Claude Code** with its own tokens and refreshes them itself.

**Is there a public OAuth client for third-party apps?** No. Anthropic's [Claude Code legal and compliance page](https://code.claude.com/docs/en/legal-and-compliance) says:
- subscription OAuth is for Claude Code and Anthropic's own apps;
- third parties may not offer Claude.ai login in their apps;
- third parties may not "collect, store, or intermediate Claude.ai credentials or session tokens".

ClaudeUsageMonitor's approach falls under that.

### Q5. Any other source that stays fresh?

| Source | Fresh? | Verdict |
|---|---|---|
| The desktop app's `oauth:tokenCacheV2` | Yes, kept fresh by the app | DPAPI-encrypted. Nock could decrypt it as the same user, but that means reading another app's secret store: fragile, and exactly what the terms forbid. **No.** |
| The desktop app's `plan-usage-history.json` | Only when its tray view is opened (last sample 27 Nov) | No token needed, but not fresh. At best a fallback. |
| The local Claude Code logs (`~\.claude\projects\*.jsonl`) | Yes | Only this PC's Claude Code tokens, not the plan limits. Not the same data. |
| Any `claude` CLI command | Renews when used | See Q3. |

### Options

| | Option | Pros | Cons | Terms |
|---|---|---|---|---|
| **A** | Keep it as is, with Part 2's loud stale state (built) | No new code paths. The tab now tells Yuval exactly what to do. | Still goes stale up to once a day when only the desktop app is used. | Unchanged |
| **B** | **A, and on `Expired`, Nock runs `claude auth status` once** (a short-lived hidden process, at most once per expiry, then re-reads the file) | Claude Code's own client renews its own token, and Nock stays read-only. No usage spent. Small change. | Untested whether `auth status` renews an expired token (Q3). Needs the npm CLI installed. Starts a process, but only on expiry, not on a timer. | Clean: Anthropic's own client, used for what it's for |
| C | Remind with a desktop notification on expiry | Simple. | Still a manual step. | Clean |
| D | Nock's own sign-in with Claude Code's client id (ClaudeUsageMonitor's way) | Always fresh, no CLI needed. | Nock would store tokens. Breaks our "token never in config" rule. | **Not permitted** by the published terms |
| E | Read the desktop app's encrypted token | Always fresh. | Fragile (the format can change), and it means reading another app's secret store. | **Not permitted** |
| F | `claude setup-token` long-lived token | Lasts a long time. | Nock must store it. Scope may not cover usage. Browser step. | Official, but storing it breaks our rule |

**Recommendation: B, if the 18:58 re-test shows `auth status` renews an expired token; otherwise A.** In both cases Nock never touches a token.

---

## Part 2: the loud stale state (built)

### What changed

- **Usage tab:**
  - When stale, a full-width bar sits under the header: amber #f2a93b on #3a2f1c (6.6:1), for example "? Data from 15 h ago · Run Claude Code once to refresh the sign-in".
  - The hints are the existing per-reason hints (`stale_hint`). Only for "old data" does the bar say "Waiting for the next update", because the age is already in the bar.
  - Before any data it says "? No data yet · …".
  - Percentages, bar fills, pace ticks, the forecast line and the product percentages drop to 40% opacity.
  - The small bottom-right hint is gone. The "updated N min ago" in the header is hidden while stale; the bar says it.
- **Bar chip:** stale for more than 1 h adds the age after the "?": "5h 0% · Wk 50% ? 15h".
  - The age reads "40m", "15h", then "2d" from 48 h.
  - Every shortened form keeps it. Up to 1 h it shows " ?" as before.
- **Ended window:** if a limit's `resets_at` passed while the data is stale, its percent belongs to the old window. It shows:
  - **Chip:** "5h –". In mini bars that bar is empty and never amber. The level (warning or critical) comes only from windows still running, so an old 95% no longer turns the chip critical. If every window ended, the chip shows plain dashes ("5h – · Wk – ? 3h"), and "only when close" shows nothing.
  - **Tab:** "–", no fill, no tick, no forecast, and "window ended, waiting for new data" in place of the countdown.
  - **Tooltip:** "–" and "window ended" (the column is too narrow for the full sentence).

  With fresh data nothing changes: a passed reset still says "resetting...".
- **Tooltip:** the stale line now comes first, under the title, in amber: #f2a93b on dark (8.5:1), #7a4a00 on light (7.0:1).
- **Light theme:** the chip keeps U4's light stale colours (#5b6270 on #e9ecf0, 5.2:1). The tab is always on the black panel, so the bar colours are the same in both themes. Still no red or green.

### Contrast

| Text | On | Ratio |
|---|---|---|
| Stale bar, amber #f2a93b | #3a2f1c | 6.6 |
| Tooltip stale line, dark #f2a93b | #1c1c1f | 8.5 |
| Tooltip stale line, light #7a4a00 | #f7f7f9 | 7.0 |
| Light chip, stale #5b6270 | #e9ecf0 | 5.2 |
| Dark chip, stale #8a909c (unchanged) | #262930 | 4.5 |
| **Dimmed tab numbers, white at 40%** | black | **3.2**, below 4.5 on purpose |

The task asked for numbers dimmed to about 40%, so they are meant to recede. The text that must be read, the stale bar, is 6.6:1. If the dimmed numbers should also meet 4.5:1, 55% opacity would (about 4.9:1).

### Code

- `src/usage.rs`:
  - New: `ended()`, `age_short()`, `age_long()`, `stale_banner()`, and `CHIP_AGE_SECS`, `ENDED_TEXT`, `ENDED_SHORT`, `DASH`.
  - `bar_view` adds the age suffix and handles ended windows. `meters` takes a `stale` flag.
  - New debug fixture `stale15h`: fetched 15 h ago, sign-in expired, the 5-hour window reset since, weekly at 50%.
- `src/ui.rs`: the stale bar, 40% dimming and the content moved down. `two_lines` was removed (its only user was the old hint).
- `src/pop.rs`: the stale line first, in amber; ended rows.
- `src/app.rs`: preview test `render_usage_u5`.

### Tests

- `the_chip_shows_the_age_after_an_hour_stale`:
  - the PM's example exactly, "5h 0% · Wk 50% ? 15h";
  - 59 min, exactly 1 h and 1 h + 1 s;
  - the shortened forms; the ring style; old data; fresh data;
  - the age texts.
- `a_window_that_ended_while_stale`:
  - the chip in styles a, b, c and d;
  - the level ignores the old 95%;
  - the meter (dash, no fill, tick, forecast or countdown);
  - the rule's edges: one second before the reset, fresh data, no reset time;
  - every window ended.
- `the_stale_bar_text`: each reason, no data yet, and the `stale15h` fixture.

### Renders (`docs/results/U5/`)

- `panel_usage_tab_{normal,stale,stale15h,nodata}`: the tab: fresh; stale 3 min (sign-in expired); stale 15 h with the 5-hour window ended; no data.
- `{dark,light}_bar_{a_text,b_bars,c_ring}_{stale,stale15h}`: the chip in each style and theme.
- `{dark,light}_tooltip_{stale,stale15h,nodata}`: the tooltip.

Dark items are shown over a dark grey desktop, light ones over a light grey one.

## Gate

- `cargo build --release`: ok, 0 warnings.
- `cargo test`: **153 passed**, 0 failed, 11 ignored. Before: 150 passed, 10 ignored. The new ignored test is `preview::render_usage_u5`.
- `cargo clippy`: 25 warnings, the same as `main`, none new.

## Untested

- Whether `claude auth status` renews an **expired** token (Q3): needs a run after 18:58 today.
- Part 2 on a running Nock: checked in offscreen renders and unit tests only; not installed, as asked.
- The light theme was checked in renders, not on a light desktop.
