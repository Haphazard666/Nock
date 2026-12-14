# Nock Radio: status and handoff

Last updated: 2026-11-30. Owner: PM.

## 2026-12-14: upstream 0.13.2 replaced the add-ons

Upstream's installer ran over the daily build and its `save_config` dropped the add-on keys from config.ini. Diagnosis and the fix (T9), plus automatic session-key capture (U9): `docs/briefs/T9-U9.md`.

## Where things stand

- Fork: https://github.com/Haphazard666/Nock, main at the T6 merge. Spec v1.9, tasks T0 to T4c, T6 and T7 done.
- Yuval runs this build daily: `%LOCALAPPDATA%\Programs\Nock\nock.exe`, with the 0.13 backup next to it as `nock.exe.bak-0.13`.
- Upstream proposal: https://github.com/Akhilesh-Varute/Nock/issues/62, posted 2026-11-28, waiting for the author's reply. Upstream main had not moved since the fork (00685fb).

## Shipped

| Task | What |
|---|---|
| T1 | WinRT MediaPlayer spike (code kept on branch `eng/T1-playback-spike`, not merged) |
| T2 | Radio Browser client, favorites store, hostile-input-safe PowerShell fetch |
| T3 | Radio tab: Top / Search / Favorites, now-playing strip, colour-blind-safe states |
| T4 | Stall timeout, non-blocking Stop, strip sync with outside pause, CHANGELOG and README |
| T4b | "No network" from the Windows network event, live streams show no duration in the Media card |
| T4c | One automatic restart if audio doesn't resume after the network returns |
| T6 | Play/pause on the collapsed pill for any media, kept out of hover_expand |
| T7 | Reorder Favorites by dragging a grip: rows slide, edge auto-scroll, Esc cancels, atomic save |
| T8 | Radio tab as a text label (tab label padding 14 px), last station restore (its list, highlighted, never auto-plays) |

## Open items

1. **T5, upstream PR:** shape it to the author's answer on issue #62 (on by default or opt-in; one PR or split). Build it from upstream main and leave out CLAUDE.md, the radio-spec/tasks/status docs and docs/results.
2. **Only covered by unit tests:** the auto-restart path ("Reconnecting..."), Stop during a reconnect, a network drop during connect.
3. **T7 notes:** Esc is a global hotkey only while a drag runs (the panel never takes keyboard focus). Untested live: Alt+Tab or panel collapse mid-drag (same cancel code as Esc).
4. **Untested:** Ethernet, VPN or captive portal, a second monitor, the pill at other DPI or with the top bar on, Radio Browser mirror fallback (only de1 is live).
5. **Known v1 gap:** a station that goes silent while the player still reports Playing isn't detected.
6. **Upstream candidates outside the radio:** the equaliser animation costs about 4% of one core while any media plays.
7. **Ideas for v2:** song titles from the stream (ICY), recently played, sleep timer, country picker.
8. **Tooling:** gh isn't installed on the PC, so the Engineer opens PRs through Composio's GitHub connection, or the PM merges straight from the branch.

## How to resume

The PM reads this file, docs/radio-spec.md and docs/radio-tasks.md. Every Engineer prompt starts with: pull main, confirm the spec version, branch `eng/<task>`.
