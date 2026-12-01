# U8 results: tab row overflow, a ring per limit, plan name with the session key

**Summary: all three are fixed or built, with tests and renders. The tab row now uses the real text width, so it can't overflow at any scale. The ring style draws one ring per limit. The plan name is remembered from Claude Code. Gate green: 6 new tests. Merged into main and installed as the daily build (backup `nock.exe.bak-u7`).**

## 1. Tab row overflow

**Cause:** not DPI. Both of Yuval's displays run at 100% (96 dpi), measured with `GetDpiForMonitor`. The U3 capacity check never measured the text. It guessed each label's width from letter counts (3.4 / 6.7 / 9.6 px a letter), and that guess was smaller than the real Segoe UI width:

| | Guessed (U3) | Measured (`small` font) |
|---|---|---|
| All 11 tabs + gaps | fit in the 508 px row | 558 px |
| 10 tabs without Usage | fit | 507 px (1 px to spare) |

So the Tabs menu let Usage in. Once the row was over-full, the gaps stayed at their 2 px minimum and the row was centred, so it ran past both ends: the pin overlapped "Media" and "Usage" went under the arrow.

**Fix:**
- `ui::measure_tabs` measures each label with the font the row is drawn in (`g.text_width(label, small)` at that Gfx's scale, plus 16 px padding).
- `App::tab_px` caches the widths per scale, so moving to a monitor with another DPI measures again.
- The capacity check, the tab positions, the highlight, scrolling over the tabs and the Tabs menu all use these widths.
- `App::row_pages` = the configured tabs, dropped from the end until the row fits (the first always stays). `config.ini` is not changed.
- A tab that config lists but that has no room shows unticked and greyed out in the Tabs menu ("Hide a tab to add one").
- The measured widths are the same at 100, 125, 150 and 175%, because DirectWrite measures in device-independent pixels. So eleven tabs never fit at any scale, and ten do.

**Checks:**
- **Test:** with the real font at 100/125/150/175%, all 2,047 tab combinations: the drawn row never crosses x=46 (the pin) or x=554 (the arrow), and every tab the menu offers to add still fits.
- **Test:** Yuval's all-tabs config is cut from the end (Usage left off) and greyed out in the menu.
- **Renders:** `tabrow_{100,125,150,175}pct.png` with every tab configured. Usage is left off and the row is clear at both ends.
- **Live:** on Yuval's screen (the new build, his real profile, the panel opened by him), `live_tabrow.png`. His config now hides four tabs (`today,shelf,games,power`), so the seven shown tabs fit even with the old code. I did not change his config to recreate the overflow; the all-tabs case is covered by the renders and tests above.

## 2. A ring per limit (style c)

- One 16 px ring per limit, each followed by its label and %, in server order: "◔ 5h 24%  ◔ Wk 57%  ◔ Fable 15%". The ◔ in these strings stands for the drawn ring.
- **Per-model setting:** the rings follow *Show per-model limits in bar*; with it off, only 5h and Wk.
- **State per ring:**
  - At warn, the ring and its text turn amber, with ▲ on its own text. The chip itself stays the normal chip.
  - Critical: the whole chip still becomes the single amber critical chip, as before.
  - Stale: every ring grey, in italic, with the age after the last one.
  - A window that ended while stale: "5h –", an empty ring, never amber.
- **Narrow bars:** every ring, then 5h and Wk only, then rings without labels ("◔ 24%  ◔ 57%"), then the text forms ("5h 24% · Wk 57%", "5h 24%", "24%").
- **Renders** (`{dark,light}_{1440,1600,2560}_rings_{keysource,close,crit,stale,stale15h}_models_{on,off}`), with CPU/RAM on as in Yuval's config:
  - 2560: three rings.
  - 1600: two rings.
  - 1440: falls back to "5h 11%".

## 3. Plan name with the session key

- New config key `usage_plan`. It holds the last plan name read from Claude Code's credentials file (for example "Max 5x"). It is not a secret, and is cleaned to one short line.
- When a fetch has no plan name (the data came from the session key and there is no Claude Code sign-in at all), the stored name is used. The tab title then reads "Claude · Max 5x".
- If no name was ever seen, the title is just "Claude".
- The live build saved `usage_plan=Max 5x` on its first fetch.

## Tests (6 new; 170 passed, 13 ignored)

- `the_picker_never_allows_an_overflowing_row`: now uses the real font at 4 scales.
- `an_overflowing_config_is_cut_from_the_end_and_greyed_in_the_menu`.
- `ring_style_has_a_ring_per_limit_with_its_own_state`.
- `narrow_rings_drop_per_model_then_labels_then_turn_to_text`.
- `the_plan_name_is_remembered_from_claude_code_and_used_for_the_key`.
- Config round trip for `usage_plan`.
- The tab tests' made-up widths are replaced by the measured ones.
- The old single-ring expectations are updated to the new rings.

## Install (daily build)

- Stopped Nock and backed up `%LOCALAPPDATA%\Programs\Nock\nock.exe` as `nock.exe.bak-u7` (1,458,688 bytes, the U7 build).
- Copied the build from main (1,465,856 bytes, same hash as `target\release`) and started it on the real profile.
- On start Nock added `usage_plan=Max 5x` to `config.ini`. Nothing else changed.
- Live bar right after, on the ring style Yuval picked since U7: three rings, "5h 5%", "Wk 58%" and "Fable 16%", clear of CPU/RAM.
- Rollback: stop Nock, run `Copy-Item $env:LOCALAPPDATA\Programs\Nock\nock.exe.bak-u7 $env:LOCALAPPDATA\Programs\Nock\nock.exe -Force`, then start Nock.

## Gate

- `cargo build --release`: 0 warnings.
- `cargo test`: 170 passed, 0 failed, 13 ignored (the new one is the U8 render test).
- `cargo clippy`: 25 warnings, unchanged.

## Not tested

- The live tab row with all eleven tabs configured (Yuval's config hides four now; the renders and tests cover it).
- A real move between monitors with different DPI: both of Yuval's displays are at 100%. The cache re-measures when the scale changes, and the widths are the same at every scale in the test.
