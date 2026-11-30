# U3 results: Usage tab, tab picker, two U2 fixes

Branch `eng/U3-usage-tab`, from `main` at ffac8c1 (U2 merged).

**Summary: the Usage tab, the tray tab picker and both U2 fixes are built and checked live on a scratch profile. The live run found one bug: Radio's tab couldn't be shown again after hiding it. It is fixed and has a test. Gate green: 17 new tests, clippy unchanged. Renders and live captures are committed. During the first attempt two of my clicks landed on the Claude desktop app (details under "Live run").**

## A. Usage tab

- **Model** (`usage.rs`, pure, unit tested):
  - **`meters()`**: one `Meter` per `limits[]` entry, in server order.
    - Name: "5-hour session", "Weekly, all models", "Weekly, <model>", else the server's name.
    - % with ▲ (≥ warn) or ! (≥ crit), and the fill.
    - Pace tick at the window's elapsed fraction.
    - "resets in 2d 23h · Thu 14:00". With `resets_at` null: "not started" and no tick.
  - **`forecast_line()`**: "at this pace you end the week at ~74%", only under the all-models weekly meter, only with a reset time, and only once 2% of the week has gone (the U1 forecast helper).
  - **`stale_hint()`**: the PM's text for each of the 7 reasons. "old" says "Last update N min ago".
  - **`tab_title()`**: "Claude · Max 5x".
- **Drawing** (`ui.rs` `page_usage`): two columns, because the panel's page area is 600 × 210 px. Board 2 is a tall 480 px column.
  - **Left:** header "Claude · Max 5x". Up to 3 full meters (name, % in the 17 px title font, 8 px bar #5b9bff on #343944, white 2 px tick, reset line), then the forecast line under weekly all-models, then the legend "white tick = where an even pace would put you".
    - At and over warn, the bar and % turn amber #f2a93b with ▲ / !.
    - With 4 or more limits the meters switch to a compact one-line form. Any that still don't fit show "+N more".
  - **Right:** "updated N min ago" at the top. "This week by product", one row plus a 4 px #8fb6ff bar per `seven_day_breakdown` entry, in server order (up to 4). Then the stale hint, wrapped to two lines.
  - **Footer:** "Source: claude.ai account · every 2 min" and a Refresh button. The button calls `App::usage_refresh()` and is off (greyed, not clickable) for 5 s after a press. A one-shot timer redraws it when it can be pressed again (new timer `T_UREFRESH` = 29, added to the uniqueness test).
  - **Stale:** the numbers stay, in the dimmer text colour, and the fills at 45%.
  - No red or green anywhere.
- **Redraws:** the existing minute tick redraws the tab while it's open (countdowns, "N min ago"), and so does every new fetch. There is no extra fetching.

## B. Tab picker

- **Config:** one list, `tabs_hidden=usage` by default. The keys are media, radio, controls, today, stats, clipboard, shelf, apps, games, power, usage. Unknown names are dropped; the list is kept in tab order.
- **`radio=` is kept, in step with the list.** `docs/radio-spec.md` (PM-owned) defines `radio=0` as hiding the Radio tab, so I didn't remove it.
  - On load, Radio is hidden if either `radio=0` or the list says so.
  - Both are written back in step (`store::sync_radio_tab`).
  - **PM:** if you want one key only, the spec's `radio=` lines need changing first.
- **Order:** Usage moved to the end of `PAGES`, so it's last in the row and in the menu.
- **Capacity** comes from the real row: the same tab widths and 2 px minimum gap as `tab_rects`, between the pin and collapse buttons (`ui::tab_row_fits`).
  - `app::tab_menu(shown)` works out, for each tab, whether it's on and whether it can be clicked:
    - the last shown tab can't be unticked;
    - an unticked tab with no room is greyed;
    - "full" whenever some tab is greyed.
  - The default row (10 tabs, Usage off) is full, so Usage starts greyed. Hide one tab and there's room.
  - A test checks all 2,048 combinations of tabs: every addition the menu allows still fits the row.
- **Tray "Tabs" submenu:** one checkbox per tab, in tab order (Radio is listed by name). When full, a separator and a greyed "Hide a tab to add one" line follow.
- **`App::toggle_tab`** re-checks the same rules and changes the list and `radio=` together (`store::set_tab_hidden`), then saves and redraws.
- **Hiding only hides the button.** `App::pages` filters the row and nothing else. A page whose tab is hidden stays open, with no highlight (U2 logic). The bar item and "Open usage" still open Usage with its tab hidden.
- **Tray "Claude usage" submenu:** "Open usage" (id 106) at the top, then a separator, then the style radio items.

## C. Fixes from U2

1. **Step-by-step shortening.** `BarView` now carries `shorter` forms, longest first, and `usage::fit(view, room, width)` picks the first that fits, or None to hide. The bar uses it instead of clipping with "…".
   - Crit: "! 5h 93% · resets in 20m" → "! 5h 93% · 20m" → "! 5h 93%" → "! 93%"
   - Close: "▲ 5h 74% · Wk 41%" → "▲ 5h 74%" → "▲ 74%"
   - Text: "5h 29% · Wk 41%" → "5h 29%" → "29%"
   - Style d close: "▲ 5h 74% · resets in 20m" → "· 20m" → "▲ 5h 74%" → "▲ 74%"
   - Bars and ring fall back to the text forms.
   - Stale keeps " ?" on every step. With no reset time the time step is skipped.
   - Each step has a unit test, and `fit` is tested with a fake width function at each boundary.
   - Renders at 1600 / 1520 / 1440 / 1400 / 1366 / 1280 px show the full chip, then "· 20m", then "! 5h 93%", then "! 93%", then hidden twice. Nothing else on the bar moves.
2. **Scratch data folder guard.**
   - `store::appdata_root()` is now the only reader of APPDATA. Under `cargo test` it always returns a per-process temp folder, `%TEMP%\nock-test-<pid>` (`store::test_root`). `data_dir()` asserts it stays inside it.
   - The Start Menu shortcut path now goes through it too. Before, `sys.rs` read APPDATA itself.
   - **Fails loudly:** `only_appdata_root_reads_appdata` scans every source file and fails if any other code reads APPDATA directly. `tests_never_get_the_real_data_folder` checks the folder.
   - The preview tests (`App::new`) now get the scratch folder by themselves, with nothing to remember.
   - Checked: a full `cargo test` and every preview render left Yuval's `config.ini` byte-identical (SHA-256 `5570BEE284DA`, same mtime).
   - Each test run leaves a small `nock-test-<pid>` folder in %TEMP%.

## Gate

- `cargo build --release`: ok, 0 warnings.
- `cargo test`: **143 passed**, 0 failed, 9 ignored. Before: 126 passed.
- 17 new tests:
  - A: meters and states, null reset, forecast shown and hidden, stale hint per reason, titles and names.
  - B: parse, defaults / round trip / radio sync, showing or hiding a tab keeps `radio=` in step (the live-run bug), capacity, last-tab rule, all-subsets overflow check, page keys.
  - C: crit steps, close/normal/d/bars/ring/stale steps, `fit`, the two data-folder guards.
- `cargo clippy`: the same 25 warnings as `main`. None are in U3 code; the `ui.rs` one is the existing `slider`, which only moved.

## Renders (`docs/results/U3/`)

- `render_panel_usage_tab_{normal,close,crit,stale,notstarted,nodata}`: the tab in each state (debug fixtures, real drawing code).
- `render_panel_usage_tab_with_its_tab`: Games hidden, Usage ticked; its button sits last in the row, highlighted.
- `render_bar_narrow_{1600,1520,1440,1400,1366,1280}`: the critical chip shortening step by step.
- **Live captures (`live_*`)** from the scratch-profile run, with real data. Cropped and masked so only Nock shows.
  - `live_usage_from_chip`, `live_usage_from_its_tab`, `live_usage_from_tray`: Usage opened three ways.
  - `live_refresh_off_5s`, `live_refresh_ready`: the button greyed right after a press, and white again after 5 s.
  - `live_tabs_menu_full`: the default, with Usage greyed and "Hide a tab to add one".
  - `live_tabs_menu_room`: Games unticked, so Usage can be ticked.
  - `live_tabs_menu_usage_on`: Usage ticked, so the row is full again and Games is greyed.
  - `live_tabs_menu_radio_off`: Radio unticked while playing.
  - `live_claude_usage_menu_open_usage`: "Open usage" above the style items.
  - `live_radio_playing_tab_hidden`, `live_radio_playing_after_toggles`, `live_pill_playing_after_toggles`: the radio kept playing.
- The Tabs submenu is a native Windows menu, so it can only be captured live, not rendered offscreen.

## Live run (scratch profile, with Yuval's OK)

Run on `target\release\nock.exe` with `APPDATA` on a scratch folder holding copies of Yuval's `config.ini` (calendar link blanked) and `stations.txt`, with usage and radio traces on.

### First attempt (15:24, stopped)

- **Opening from the chip passed:** start-up wrote `tabs_hidden=usage` into the copy, the first fetch worked, and the click opened Usage with real data.
- **Then my next two clicks, meant for Refresh, landed on the Claude desktop app.** The panel had auto-closed (the existing "close when the pointer leaves" setting). The clicks opened the app's session popover, which has a "Remote Control" switch.
  - The session reports Remote Control **off**. It was probably off before, as that's the default, but I can't rule out that my second click turned it off. It can't have turned it on. I left it alone.
  - **Since then the click helper refuses to click any window that isn't Nock's** (it checks the window under the pointer first).
- Windows Terminal then came to the front, which looked like Yuval was using the PC, so I stopped and restored his Nock.

### Second attempt (Yuval OK'd it; every step passed)

| Check | Result |
|---|---|
| Refresh | Click → fetch (1 → 2). Second click within 5 s → nothing, button greyed. After 5 s it is white again; a click → fetch (→ 3). |
| Tabs menu, default | All ten ticked, Usage greyed, "Hide a tab to add one" greyed at the bottom. |
| Untick Games | `tabs_hidden=games,usage`. The menu now has room: Usage enabled, no hint line. |
| Tick Usage | `tabs_hidden=games`. The Usage button appears last in the row. The menu is full again: Games greyed, hint back. |
| Open from its tab | Media tab, then the Usage tab: the Usage page with its button highlighted. |
| Tray "Open usage" | With the panel closed: opens the panel on Usage. |
| Radio while ticking tabs | Played Glglz (trace: Opening → Buffering → Playing). Unticked Radio: `radio=0`, `tabs_hidden=radio,games`. No radio trace event (no stop, no state change). The pill kept showing the station with its equaliser. Opening the panel showed the Radio page still playing, with no highlight and no Radio button. |
| **Tick Radio again** | **Failed at first:** the config stayed `radio=0`. |

**The bug and the fix:**
- `toggle_tab` removed "radio" from the list, then called `sync_radio_tab`. That function treats the old `radio=0` as a wish to keep Radio hidden, so it put "radio" straight back. The union rule is only right when loading config.
- Now `store::set_tab_hidden` sets the list and `radio=` together, and has a unit test for exactly this case.
- Rebuilt and re-ran: ticking Radio back gives `radio=1`, `tabs_hidden=games`. Then, while a station played, untick → `radio=0` and tick → `radio=1`, with **zero** radio trace events in between. The Radio page showed "Playing" with its button back and highlighted.
- Then I stopped the stream (trace: player closed).

### Restored

- Stopped the test build and started `%LOCALAPPDATA%\Programs\Nock\nock.exe` (pid 91792).
- Yuval's `config.ini` (`5570BEE284DA`) and `stations.txt` (`B09DEB2E68D3`) are unchanged.
- The Start Menu shortcut wasn't touched by the test build (its path is under the scratch `APPDATA`).

## Untested / known limits

- More than 3 limits on a real account: the compact meter layout is only exercised by code, not by a fixture render.
- Light theme: the panel is always dark (existing design), so it doesn't apply to the tab. The tray menus follow Windows.
