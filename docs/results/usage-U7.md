# U7 results: optional claude.ai session-key fallback, per-model limits in the bar

**Summary: both parts are built, tested and checked live on a scratch profile. The session key was saved, the clipboard cleared, and with Claude Code's token out of reach Nock showed data from the key, with "Source: browser session key" in the footer. With both sources available, the Claude Code token is still used first. Gate green: 13 new tests. Merged into main and installed as the daily build.**

Branch `eng/U7-session-key`. It is built on `eng/U5-signin`, which had not been merged into main, so merging U7 also ships U5.

## Part A: session-key fallback

### How it works

| Step | What happens |
|---|---|
| Tray › Claude usage › *Use session key from clipboard* | Rust reads the clipboard and accepts a bare key or a `sessionKey=...` cookie string, trimmed. A key must start with `sk-ant-`, be 40 to 512 characters long, and use only `[A-Za-z0-9_-]`. |
| Check | The key is DPAPI-encrypted (CurrentUser, plus Nock's own entropy) into `session.new.bin`, and the plain bytes are wiped. A one-shot script decrypts the file itself and calls `GET claude.ai/api/organizations` once. |
| Accepted | The organization is picked the way the reference widget picks it: orgs with `chat`, then a paid plan, then the most capabilities (the reference's extra bootstrap call is left out). `session.new.bin` becomes `session.bin`, the org id goes into `config.ini` as `usage_org`, and the clipboard is cleared, but only if nothing else was copied in the meantime (the clipboard sequence number is checked). The tray notification and the notch say "Session key saved". |
| Refused (401/403, or no organization) | The file is deleted, the clipboard is left alone, and the notification says "Key not accepted". A network or server failure also says "Key not accepted", with "Could not reach claude.ai" as the detail. |
| *Forget session key* | Deletes `session.bin` and clears `usage_org`. The item is greyed out when no key is stored. |
| Each poll | One script. It tries the Claude Code token first. Only if that gives `ERR|missing`, `ERR|expired` or HTTP 401, and a key and an org are stored, does it call `claude.ai/api/organizations/{org}/usage`. The poll interval and back-off are the same as before; when the key was tried, its own 429 or Retry-After sets the back-off. |
| Source | `UsageSnapshot.source` is shown in the tab footer ("Source: Claude Code sign-in" or "Source: browser session key") and as the tooltip's last line. |
| Key refused | Stale state. The tab banner reads "Session key expired: paste a new one (tray › Claude usage)". If both sources failed: "Sign-in and session key expired: run Claude Code or paste a new key". The tooltip gives one line per source. |

### Key handling (hard rules)

- **Never printed, logged, traced or committed.** Trace lines only say `session key: checking / saved / not accepted / not checked (<reason>) / forgotten`.
- **Never on a command line.** The script text holds no secret; it decrypts `session.bin` itself and gives curl the cookie on stdin (`--config -`). No temp file. A unit test checks the script for `-b`, `--cookie`, `-H 'Cookie` and `sk-ant-`.
- **Stored only DPAPI-encrypted** in `session.bin`. A test checks that the file holds no plain text, that DPAPI without Nock's entropy can't open it, and that PowerShell's `ProtectedData.Unprotect` (the script's own path) can.
- **Sent only to claude.ai over HTTPS.** Only two URLs are ever used: `/api/organizations` for the check and `/api/organizations/{org}/usage` for data. The org must be a UUID (`clean_org`).
- **Kept out of Nock's own Clipboard tab.** Key-shaped text is never added to the clipboard history or the copy hints.
- **Live check:** after saving, `session.bin` (358 bytes) contained no `sk-ant-`, and the clipboard was empty. The checks printed only true/false.

### Cloudflare (step 5)

Measured with no key at all, against `GET https://claude.ai/api/organizations`:

| Client | Result |
|---|---|
| Windows PowerShell 5.1 `Invoke-WebRequest` (the one Nock runs), UA `Nock/` or a browser UA | **403 with `cf-mitigated: challenge`**: blocked by Cloudflare |
| `C:\Windows\System32\curl.exe` 8.22.0 (Schannel), UA `Nock/0.1` | 403 JSON `account_session_invalid`: reaches the API |

So the key path uses Windows' own curl.exe with an honest `User-Agent: Nock/<version>`.

**A bug found and fixed during the live run.** This PC's console input encoding is UTF-8 *with* a byte-order mark (the Windows "use UTF-8 worldwide" option). In some runs .NET then puts a byte-order mark in front of what is written to curl's stdin, and curl rejects the first config line (exit 2). Nock's own fetch worked, but the same call from a script file failed. The script now sets `[Console]::InputEncoding` and `$OutputEncoding` to UTF-8 without a byte-order mark before calling curl. A unit test checks for both lines, and the live run passed after the fix (`source=key`).

### Live run (scratch profile)

The test build `target\release\nock.exe` ran with `APPDATA` on a scratch folder (a copy of Yuval's `config.ini` with the calendar link blanked) and `USERPROFILE` on an empty scratch folder, so Claude Code's `.credentials.json` was out of reach. The daily Nock was stopped for the run and restarted afterwards.

| Time (UTC) | Event (trace) |
|---|---|
| 11:47:27 | start: `fail reason=missing`: no token and no key, the bar shows "Usage ?" |
| 11:50:00 | Yuval copied `sessionKey` from Chrome DevTools and clicked *Use session key from clipboard*: `session key: checking` |
| 11:50:01 | `session key saved`. The check took about 1 s. Clipboard empty, `usage_org` set, `session.bin` encrypted. |
| 11:50:05 | `ok`: 5-hour 20%, Weekly 55%, Fable 14%, products Claude Code 23% / Cowork 77%. Yuval saw the Usage tab with "Source: browser session key". |
| 11:55:08 | Restarted with the real `USERPROFILE`, key still stored: `ok source=claude-code plan=Max 5x`. **The token wins when both work.** |
| 11:58:47 | Restarted without the token, after the encoding fix: `ok source=key` 5h 21%, Wk 56% |
| later | Yuval: "No session key on the clipboard" and "Session key forgotten" both appeared as tray notifications. `session.bin` was deleted and `usage_org` emptied (trace: `session key forgotten`). |

**Something Yuval reported.** He looked for "Session key saved" near the tray, but it only appeared on the notch at the time. Since the command starts from the tray, every session-key command now answers with a Windows notification from Nock's tray icon (no sound), and also on the notch for 6 s.

One extra claude.ai usage request was made outside Nock, by a scratch script, to record the answer for the mapping test. That script decrypted the key itself and saved only the body.

## Part B: per-model limits in the bar

- Tray › Claude usage › *Show per-model limits in bar*, a check item, default on (`usage_bar_models=1`).
- **On:** *Text* and *Mini bars* show every limit in server order. Labels: 5-hour "5h", weekly all-models "Wk", per-model by its model name ("Fable"). Example: "5h 11% · Wk 53% · Fable 11%", or three labelled mini bars.
- **Off:** as before (5h and Wk).
- *Ring* and *Only when close* are unchanged; they already pick the highest limit, per-model included. In the critical state it is the same single loud chip either way.
- **Narrow bar:** `BarView.fewer` holds the 5h and Wk item, which is tried before any shorter form. The per-model limit goes first, then the old steps ("5h 11%", "11%").
- **Measured with CPU/RAM on, as in Yuval's config** (renders):

| Bar width | Text, per-model on | Mini bars, per-model on |
|---|---|---|
| 2560 (Yuval's display) | 5h · Wk · Fable | 3 bars |
| 1600 | 5h · Wk (Fable dropped) | 2 bars |
| 1520 | 5h · Wk | text form |
| 1440 | "5h 11%" | text form |

With CPU/RAM off, 1520 and 1600 fit all three. The CPU/RAM read-out takes the room the chip would use.

## Also changed

- **Tray menu id clash fixed.** It existed before U7. "Show on display" used ids 100 to 116, the usage styles 101 to 106 and the tab picker 110 and up. With two or more displays, "Display 1" to "Display 5" set the usage style instead. Usage items now use 200 to 208 and the tab picker starts at 220.
- `WM_USAGE_KEY = WM_APP + 18`, added to the window-message uniqueness test.
- `Win32_Security_Cryptography` feature added to the `windows` crate. It is the same crate, not a new dependency.
- README: the per-model limits, the session-key fallback and how to get the key, and the two new config keys.

## Tests (13 new, 166 pass, 12 ignored)

- **Clipboard parsing:** bare key, cookie string, quoted value, whole header, junk.
- **Org id cleaning:** `clean_org`.
- **Org pick:** chat first, then paid, then most capabilities; error, empty and bad-id answers.
- **Key check verdicts:** accepted, refused, failed.
- **Source order:** token works; token expired, missing or 401 with a good key; both fail; the key's 429 sets the back-off; no key stored.
- **Script:** claude.ai only with a stored key; cookie only on stdin; no key in the script; no byte-order mark; honest user agent.
- **Expired-key path:** the banner and tooltip lines for one or both sources; back-off; a later success clears both.
- **DPAPI round trip** in the test scratch folder: Rust and PowerShell can open the file, plain DPAPI without the entropy can't.
- **Forget:** deletes the file in the scratch data folder.
- **Recorded claude.ai answer** (`src/testdata/claude_ai_usage.json`, recorded 1 Dec; it holds no ids; spend and credit fields set to null): it maps to 5-hour 21, Weekly 56, Fable 14, four products, chip "5h 21% · Wk 56% · Fable 14%".
- **Bar labels.**
- **Per-model on and off** for every style.
- **Narrow-screen drop order** for text and mini bars.
- **Config:** defaults, a bad org is dropped, save and load round trip.

## Renders (`docs/results/U7/`, 45 images)

- `dark_{1440,1520,1600,2560}_{stats,nostats}_{a_text,b_bars}_models_{on,off}`, plus `light_2560_stats_*`.
- `{dark,light}_tooltip_{normal,keysource,bothfail}`.
- `panel_usage_tab_{normal,keysource,bothfail}`: the footer shows each source, and `bothfail` shows the banner naming both.

## Install (daily build)

- Stopped Nock and backed up `%LOCALAPPDATA%\Programs\Nock\nock.exe` as `nock.exe.bak-u5b` (1,429,504 bytes, the U4 build).
- Copied the build from main (1,458,688 bytes, same hash as `target\release`) and started it on the real profile.
- On start, Nock added `usage_bar_models=1` and an empty `usage_org=` to `config.ini`, as it does for any new setting. Nothing else changed.
- The live bar right after showed `5h 1% · Wk 57% · Fable 15%`, from the Claude Code sign-in.
- No session key is stored in the daily profile.
- Rollback: stop Nock, run `Copy-Item $env:LOCALAPPDATA\Programs\Nock\nock.exe.bak-u5b $env:LOCALAPPDATA\Programs\Nock\nock.exe -Force`, then start Nock.

## Gate

- `cargo build --release`: 0 warnings.
- `cargo test`: 166 passed, 0 failed, 12 ignored.
- `cargo clippy`: 25 warnings, the same as main plus U5.

## Not tested, and limits

- **Key rotation:** claude.ai sometimes sends a new `sessionKey` in Set-Cookie. Nock does not follow it, so when the stored key expires you paste a new one.
- **Plan name:** the claude.ai answer has no plan name. With only the key working, the tab title says "Claude" without "Max 5x".
- **Untested:** an organization picked by rank when the account has more than one paid organization. Yuval's account has one.
- **Untested:** an expired key live. The 401/403 path is covered by unit tests only.
- **Windows clipboard history (Win+V)** keeps its own copy of the copied key. Nock can't clear that, and the README says so.
- **Terms:** Anthropic's Claude Code legal page (see U5) says third parties may not offer Claude.ai login or store Claude.ai tokens. This is Yuval's own decision for his own PC, and the key never leaves it except to claude.ai.
- **Not done:** the daily build does not have a key. The scratch key was deleted. To use the fallback day to day, paste the key once in the daily Nock.
