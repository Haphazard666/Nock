# U4 results: polish, and install as the daily build

Branch `eng/U4-usage-polish`, from `main` at 24b41b5 (U3 merged), merged back into `main`.

**Summary: every polish item is done and tested:**
- 0% product rows hidden.
- Reset times use Windows' local-time rules for each reset's own date.
- The light theme meets 4.5:1.
- Edge cases handled.
- README and CHANGELOG written.

Gate green: 7 new tests, clippy unchanged. The build is installed as Yuval's daily Nock on his real profile:
- it started;
- `config.ini` gained exactly the four new keys and kept all 32 existing values;
- the first fetch logged ok;
- the radio code still lists stations.

Nothing was clicked.

## 1. Product split

- `usage::shown_products` keeps the rows that round to at least 1% (≥ 0.5%).
- The tab draws only those. When none are left, the "This week by product" title goes too.
- The old "No split from the server" line is gone: no split means no section.
- Renders:
  - `render_panel_usage_tab_normal`: the fixture now has Chats 0% and Other 0%, as the live data did; only Claude Code and Cowork show.
  - `render_panel_usage_tab_zerosplit`: every product at 0%, so no section.

## 2. Daylight saving

- `usage::local_offset_at(utc)` asks Windows for the local time **at that instant**, in the PC's time zone (`GetDynamicTimeZoneInformation` + `SystemTimeToTzSpecificLocalTimeEx`), and takes the offset from that.
- The bar tooltip, the Usage tab and the debug line now take each reset's own offset, not today's. `meters()` and `summary()` take an offset function instead of one number.
- Adds the Windows feature `Win32_System_Time` to the existing `windows` crate (no new crate).
- **Countdowns** were already right: they are the difference between two UTC instants, so a clock change can't skew them. The test checks this too.
- **Test** `reset_times_follow_israel_daylight_saving` uses Windows' own "Israel Standard Time" zone, so it passes whatever zone the PC is in:
  - 24 Oct 2026 12:00 UTC → "Sat 15:00" (+3); 25 Oct (last Sunday of October) → "Sun 14:00" (+2).
  - 26 Mar 2026 → "Thu 14:00" (+2); 27 Mar (the Friday before the last Sunday of March) → "Fri 15:00" (+3).
  - A weekly reset on Tue 27 Oct 09:00 UTC, seen from Thu 22 Oct, is labelled "Tue 11:00". The old code used today's +3 and would have said 12:00. Its countdown is "4d 21h", the real 117 h.
- Also tested: date conversion both ways, and that this PC's offset is a whole number of minutes.

## 3. Light theme

Contrast was measured with the WCAG formula; script output in the session log, summarised here:

| Text | On | Ratio |
|---|---|---|
| Dark chip: normal #e6e8ec | #2f3440 | 10.2 |
| Dark chip: close #f2a93b | #3a2f1c | 6.6 |
| Dark chip: critical #1b1300 | #f2a93b | 9.2 |
| Dark chip: stale #8a909c | #262930 | 4.5 |
| **New light chip: normal #1f2328** | #dfe3ea | 12.3 |
| **New light chip: close, darker amber #7a4a00** | #fbecd2 | 6.4 |
| Light chip: critical #1b1300 (amber fill kept) | #f2a93b | 9.2 |
| **New light chip: stale #5b6270** | #e9ecf0 | 5.2 |
| Light tooltip, secondary text: was black 50% | #f7f7f9 | **3.5, failed** |
| → now black 66% (usage tooltip only) | #f7f7f9 | 5.9 |
| Usage tab, dimmest grey (T3): legend, source, "+N more" | black | **3.4, failed** |
| → now T2 | black | 7.8 |

- The chip follows the bar's theme (`bar.light`).
- Light bar fill is #3d7be0 on track #c4cad3 (ring track #b5bcc7). Warning fills stay amber.
- Still no red or green.
- The Usage tab sits on the panel, which is always black (Nock's design), so it has no light variant; its fix is the grey above.
- **Outside this task:** on the light bar, Nock's own CPU/RAM read-out uses the theme's 50% black, about 3.5:1. That is existing Nock code, so I left it.
- **Renders:**
  - `render_light_bar_{a_text,b_bars,c_ring}_{normal,close,crit,stale}`
  - `render_light_tooltip_{normal,close,stale}`

  These are composited over a light grey desktop.

## 4. Edge cases (unit tested)

- **`limits[]` empty:** an answer of the right shape with no limits is now a valid, empty snapshot. Before, it was treated as "rejected". The chip is hidden in every style; the tab and tooltip say "No usage data yet"; it isn't stale (`empty_limits_mean_no_data_and_no_chip`, `render_panel_usage_tab_empty`). A body that isn't a usage answer at all is still rejected.
- **Over 100%:** 130% shows as "! 130%" on the meter (bar full), "! 5h 130% · resets in 10m" on the chip, and "! 130%" as its shortest form (`a_limit_over_100_percent`).
- **Unknown limit:** kind `monthly_tokens` with no scope is shown as given ("monthly_tokens"), with no pace tick because its window length is unknown. A new model is "Weekly, Opus 9" (`an_unknown_limit_is_shown_as_given`).

## 5. Docs

- **README:**
  - The Usage tab in the pages list.
  - A paragraph on choosing tabs.
  - A new "Claude usage" section: what it shows; styles and states; tooltip, tab and tray; where the data comes from; that it needs Claude Code signed in; that the token is read **read-only** and **never refreshed**; what happens when it expires; the config keys.
  - `tabs_hidden` and the usage keys added to the settings list.
- **CHANGELOG** (Unreleased): the usage tracker, and the Tabs menu.

## Gate

- `cargo build --release`: ok, 0 warnings.
- `cargo test`: **150 passed**, 0 failed, 10 ignored. Before: 143 passed, 9 ignored. The new ignored test is `preview::render_usage_u4`.
- `cargo clippy`: the same 25 warnings as `main`, none new.

## Install as the daily build (no clicks)

| Step | Result |
|---|---|
| Before | `nock.exe` 1,327,104 bytes, SHA-256 `14B5DE5C4912` (the T7 radio build). `nock.exe.bak-0.13` `95F312D24B4A`. |
| Stop Nock | stopped |
| Back up | `nock.exe.bak-radio` = the old `nock.exe` (`14B5DE5C4912`). `nock.exe.bak-0.13` untouched (`95F312D24B4A`). |
| Copy in | `nock.exe` 1,429,504 bytes, `DD77E3AECB73` (this build) |
| Start | Started normally from the install path. The first start had one debug variable (`NOCK_USAGE_TRACE`, pointing at a temp file) to log the first fetch. After the checks I restarted it without the variable (pid 96016), as autostart will run it. |
| config.ini | 32 keys before, 36 after. **Values changed: none. Keys missing: none.** Added: `usage_style=a`, `usage_warn=70`, `usage_crit=90`, `tabs_hidden=usage`. Compared by a script that printed key names only. |
| First fetch | `ok plan=Max 5x \| 5-hour 34% resets Mon 19:30 (in 3h 31m) \| Weekly 50% resets Thu 14:00 (in 2d 22h) \| Fable 11% …` |
| Bar | Captured the screen (no click): "5h 34% · Wk 50%" left of CPU/RAM. |
| Radio | `stations.txt` byte-identical. The radio's live directory test (`tuner::live_fetch`, run in the test scratch folder) lists stations: Top for Israel 50 (first: Glglz), jazz 50, BBC 50. |

**Roll back to the radio build:**

```powershell
Stop-Process -Name nock -Force; Copy-Item "$env:LOCALAPPDATA\Programs\Nock\nock.exe.bak-radio" "$env:LOCALAPPDATA\Programs\Nock\nock.exe" -Force; Start-Process "$env:LOCALAPPDATA\Programs\Nock\nock.exe"
```

The four new config keys can stay: the radio build ignores them.

## Untested / known limits

- **The Usage tab, tooltip and Tabs menu were not opened on the installed build.** The task said no clicks. They were checked live on the same code in U3.
- **Daylight saving was tested in the Israel zone only.** Other zones use the same Windows call.
- **The light theme was checked in renders, not on a light desktop.**
