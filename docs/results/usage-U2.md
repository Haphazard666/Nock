# U2 results: Claude usage top-bar item

Branch `eng/U2-usage-bar`, from `main` at 2a02806 (U1 merged).

**Summary: the usage item is on the bar, left of CPU/RAM, in four styles (text, mini bars, ring, only when close) with normal / close / critical / stale states. It has a tooltip, a tray submenu and a click-through to a Usage page placeholder. Everything reads `App.usage` only. Gate green: 12 new tests, clippy unchanged. All of it was checked live on a scratch profile with real data. Two things need the PM: (1) the tab row is already full, so the Usage page has no tab yet; (2) I briefly changed Yuval's real config.ini during a preview test and restored it byte for byte (details below).**

## Needs a PM decision: no room for a Usage tab

The panel's tab row was already full at 10 tabs: every gap was at the 2 px minimum. A new unit test (`all_tabs_fit_the_tab_row`) showed that an 11th "Usage" tab pushes the row out to x = 21.9 … 578. That runs over the pin button (12–40) and the collapse chevron (560–588). An icon-only tab like Radio's still overflows by about 30 px.

**What I built for now:**
- `Page::Usage` exists. The bar item opens the panel on it.
- It has **no tab in the row** (`App::pages` leaves it out).
- While it is open, no tab is highlighted. Clicking any tab leaves it.
- Nothing about the existing tabs changed.

**Options for the PM:**
1. Shrink every tab's padding when the row is full. This changes the look of all tabs.
2. Make Usage an icon tab and drop or merge another tab.
3. Keep it reachable from the bar item only, as now.

## What changed

- **`src/usage.rs`: the bar view, pure and unit tested.**
  - `level(percent, warn, crit)` → Normal / Close (≥ warn) / Crit (≥ crit). Crit wins even if warn > crit.
  - `top_limit`: the highest percent across **all** limits, the first in server order on a tie.
  - `main_pair`: the 5-hour and all-models weekly limits, else the first two.
  - `short_name`: "5h", "Wk", else the limit's own name ("Fable").
  - `reset_text`: "resets in 20m" / "resetting..." / **"not started"** when `resets_at` is null.
  - `bar_view(usage, style, warn, crit, now) -> Option<BarView>`. It returns prefix, text, suffix, level, stale flag and shape (Text, Bars or Ring), or None when hidden.
  - **Styles:**
    - a: "5h 29% · Wk 41%". When close, a third part names the culprit if it isn't one of the two ("▲ 5h 10% · Wk 20% · Fable 75%").
    - b: "5h" + bar, "Wk" + bar, no numbers.
    - c: ring + "Wk 41%" for the highest limit.
    - d: hidden below warn, else "▲ 5h 74% · resets in 40m".
  - **States** apply to every style:
    - Close: "▲ " prefix.
    - Crit: every style turns into the one chip "! 5h 93% · resets in 20m".
    - **Stale overrides colour** (grey italic, " ?") but keeps the ▲ / ! symbol, so a stale critical still reads as critical.
  - No data yet: hidden. A failure before any data shows "Usage ?" (style d stays hidden).
  - `updated_text` ("updated 3 min ago") and `stale_text` (one line per stale reason) for the tooltip.
  - `fixture(name, now)`, **debug builds only**: normal, close, crit, stale, notstarted, scoped, nodata.
- **`src/bar.rs`:**
  - New `BarAct::Usage`.
  - The chip is drawn left of CPU/RAM in the bar's 12 px font: bold when critical, italic when stale.
  - **Colours** (blue / amber only):

    | State | Text | Chip |
    |---|---|---|
    | Normal | #e6e8ec | #2f3440 |
    | Close | #f2a93b | #3a2f1c (from the board) |
    | Critical | #1b1300 | #f2a93b |
    | Stale | #8a909c | #262930 (from the board) |

  - Bars: 36 × 6 px, rounded, fill #5b9bff on track #343944. A limit at or over warn fills amber.
  - Ring: 16 px, track #444a57 from the board. #343944 vanished on the chip (`render_bar_c_ring_*`).
  - **Never pushes items off.** The chip only takes the room between CPU/RAM and the notch, keeping 170 px clear of the screen's centre, the same as the app name on the left.
    - When short of room it is clipped, and the text ends in "…".
    - Under 28 px of room it is left out.
    - The other items never move (`render_bar_narrow_1440/1366/1280`).
  - Click → `open_usage_page()`.
- **`src/pop.rs`:** a usage tooltip that reuses the Wi-Fi/Bluetooth hover-tip code (350 ms delay, same window, same leave logic).
  - Contents: title, plan, one row per limit (name, %, countdown · local reset time, or "not started"), "updated N min ago", and the stale reason when stale.
  - 300 px wide (the dropdown width).
  - "Close" is marked by "▲" in the normal text colour, because amber on the light-theme tooltip would be hard to read.
- **`src/gfx_win.rs`:**
  - `Gfx::text_width` (DirectWrite layout metrics) and `Gfx::stroke_arc` (path geometry).
  - `small_bold` and `small_italic` fonts.
  - `Gfx` keeps its DirectWrite factory.
- **`src/app.rs`:**
  - `Page::Usage`.
  - `set_usage_style`: saves config. Off hides the item, closes its tooltip, leaves the Usage page and kills the poll timer. Turning it on from Off fetches at once. Changing between styles doesn't fetch.
  - `open_usage_page`.
  - `on_usage` redraws the bar and an open usage tooltip.
  - The minute tick (`T_MIN`, which already redraws the bar) also redraws an open usage tooltip. **Countdowns and "N min ago" move on once a minute with no extra fetch and no new timer.**
  - `sync_usage` loads `NOCK_USAGE_FIXTURE` (debug builds only) and then fetches nothing.
  - The tab highlight hides on a page with no tab.
- **`src/ui.rs`:** the "Usage" label, a placeholder page ("Usage tab coming in U3"), and no highlight pill when `tab_w` is 0.
- **`src/win_main.rs`:** tray submenu "Claude usage" with radio items Off / Text / Mini bars / Ring / Only when close (ids 101–105, `CheckMenuRadioItem`). It writes `usage_style`.

No new crates, threads, timers or `WM_APP` numbers.

## Gate

- `cargo build --release`: ok, 0 warnings.
- `cargo test`: **126 passed**, 0 failed, 9 ignored. Before: 114 passed, 8 ignored. The new ignored test is `preview::render_usage`.
- 12 new tests:
  - Level thresholds, including custom values and warn > crit.
  - The highest limit drives the state; a model limit makes every style "close"; ties.
  - Every style normal, every style close, every style critical.
  - `resets_at: null` ("not started", no countdown, no forecast), and a reset in the past.
  - Stale overrides colour but keeps the symbol; stale at 10 min + 1 s; style d stays hidden when stale and not close.
  - No data yet.
  - Short names and pairs.
  - Updated and stale texts.
  - The fixtures cover every state.
  - All tabs that can be in the row fit it (`all_tabs_fit_the_tab_row`).
- `cargo clippy`: the same 25 warnings as `main`, none in U2 code.

## Screenshots (`docs/results/U2/`)

**`render_*`: from the real drawing code**, via `preview::render_usage` (offscreen, scale 2, a 1920 px bar on a neutral backdrop):

- Every style × state, 16 images: `render_bar_{a_text,b_bars,c_ring,d_only_when_close}_{normal,close,crit,stale}`. Style d's normal and stale images show no chip, which is correct.
- Text style extras:
  - `_notstarted`: 5h 0%.
  - `_scoped`: Fable 78% is the highest, shown "▲ 5h 29% · Wk 41% · Fable 78%".
  - `_nodata`: "Usage ?".
  - `_hover`.
- `render_bar_narrow_{1440,1366,1280}`: the critical chip whole, clipped to "! 5…", then left out. Nothing else moves.
- `render_tooltip_{normal,close,stale,notstarted}`.
- `render_panel_usage_tab`: the placeholder, with no tab highlighted.

**`live_*`: screen captures from the live run** (below), cropped to Nock's own windows:

- `live_text`: real data, "5h 16% · Wk 46%".
- `live_bars`: after choosing Mini bars in the tray.
- `live_off`: after choosing Off; the item is gone.
- `live_tray_submenu`: the "Claude usage" submenu with the radio bullet on Text.
- `live_panel_usage`: after clicking the item.
- `live_fixture_crit`: the debug build with `NOCK_USAGE_FIXTURE=crit`.

The live tooltip worked too (see below). Its capture isn't committed: the dropdown is 94% opaque, so the window behind it showed through. The `render_tooltip_*` images come from the same code.

## Live run (with Yuval's OK, scratch profile)

- **Setup:**
  - Stopped Yuval's Nock (pid 93856) at 14:49.
  - Ran `target\release\nock.exe` with `APPDATA` on a scratch folder seeded with a copy of his `config.ini` (calendar link blanked, no usage keys) and `NOCK_USAGE_TRACE` on.
- **Start-up:** the config got `usage_style=a`; the first fetch came with real data ("5h 12% · Wk 45%", later 14–16%). The chip sat left of CPU/RAM with nothing pushed off.
- **Hover:** posted to the bar window, because the pointer tools here can't click the bar. The trace showed `hover Usage` → `show_tip` about 1 s later, and the window (300 × 153 at 1888,34) was visible. It closed only when the pointer left.
  - My first two attempts looked like a failure; I had checked before the 350 ms delay plus PowerShell start-up had passed.
  - I used temporary trace lines in `pop.rs` to find this, then removed them. They are not in the commit.
- **Tray:** opened the menu by posting the tray icon's own message to Nock's window.
  - The submenu shows the five radio items.
  - Choosing Mini bars wrote `usage_style=b` and switched the bar at once, with no fetch.
- **Off:** wrote `usage_style=off` at 14:59:52 and the item disappeared. **No fetch for the next 3 minutes**: the last one was at 14:59:49, the next tick would have been about 15:01:50.
- **Back to Text:** at 15:02:58; a fetch arrived at 15:02:59. **It fetches at once.**
- **Click:** the panel opened on the Usage placeholder.
- **Debug fixture:** `target\debug\nock.exe` with `NOCK_USAGE_FIXTURE=crit`. The trace says `fixture crit` and nothing else (no fetch). The bar showed "! 5h 93% · resets in 19m".
- **Restored:** stopped the test builds and started `%LOCALAPPDATA%\Programs\Nock\nock.exe` again (pid 79332, 15:04).
  - His `config.ini` is 2,473 bytes, SHA-256 `5570BEE284DA…`, the same as recorded in T7.
  - `stations.txt` is untouched.
  - The Start Menu shortcut was rewritten by his installed Nock at its own start, as on every launch, and points to the install path.

## Incident: Yuval's real config.ini was changed by a preview test, and restored

- **What happened:** at 14:46 I ran `preview::render_usage` without redirecting `APPDATA`. `App::new` loads `%APPDATA%\Nock\config.ini` and, because the new usage keys were missing, wrote the file back with them (`usage_style=a`, `usage_warn=70`, `usage_crit=90` and two comment lines). No existing value changed.
- **The cause** is how the preview tests work: every one calls `App::new`, so any of them can write the real config. U2 is the first since U1 to add keys, which is why it showed.
- **How it was fixed:** I found it at 14:49 before the live run. Removing exactly those 5 lines gave 2,473 bytes with SHA-256 `5570BEE284DA`, matching T7's record of the file. I wrote that back and checked it again after every later step. No other file in `%APPDATA%\Nock` changed. The two logs there are written by his running Nock.
- **To stop it happening again:** the `render_usage` doc comment now says to set `APPDATA` to a scratch folder, and every later test run here did.
- **Suggestion:** the PM may want a small task making the preview tests use a scratch data folder by themselves.

## Untested / known limits

- **Hover with a real hand on the mouse.** Synthetic pointer input didn't reach the bar on this desktop (computer use is blocked from clicking the shell, and moving the pointer to the top edge also triggers another usage app's overlay there). So hover and click were driven by posting the same window messages to the bar. That runs the same handlers, but a real mouse wasn't used.
- **Light theme:** not rendered. The chip draws its own background, so it should read on both; the tooltip uses the existing theme colours.
- **Multiple monitors / other DPI:** run at 2560 × 1080, 100% scale, primary display only. The offscreen renders are at scale 2.
- **Mini bars** draw a short pill of at least 6 px for any non-zero value, so 1% is still visible.
