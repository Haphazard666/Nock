# U9 results: capture the claude.ai session key automatically

**Summary: built as the brief designs it, with a Manifest V3 extension and Nock as its native messaging host. Live on a scratch profile, signing in to claude.ai saved the key with no clipboard. The Usage footer read "Source: browser session key", and the trace logged `session key saved` 2 s after the cookie arrived. A sign-out and sign-in saved a new key by itself (on the second try, see below). A key sent while Nock was stopped was kept and saved at the next start. After Disconnect, the popup said Nock is not connected. Gate green: 8 new tests. Installed as the daily build, with a backup.**

Branch `eng/U9-key-capture` from `main` (T9 merged).

## What was built

### Extension (`extension/nock-key/`, Manifest V3)

| Part | What it does |
|---|---|
| `manifest.json` | Permissions are `cookies`, `nativeMessaging` and `storage`. The only host permission is `https://claude.ai/*`. A fixed public `key` gives the ID `jikoamgphacmnijbapbifgdiokeommno` on every machine. The key pair was made for this task and the private key was never written to disk: it isn't needed for an unpacked extension, and a test checks that the repo holds none. |
| `background.js` | Runs on install, on browser start, and on `cookies.onChanged` for `sessionKey` on `claude.ai`, but not on removal. It reads the cookie and sends `{"sessionKey": ...}` to `one.haphazard.nock`. It sends only when the SHA-256 differs from the last one sent; that hash lives in `chrome.storage.session`. The key itself is never stored, never logged, and sent nowhere else. *Send now* forces a send. |
| `popup.html` / `popup.js` | Shows the last result in words, with an icon as well as colour (blue ✓, amber !): "Sent to Nock", "Nock isn't running: the key waits until Nock starts", "Nock is not connected: tray › Claude usage › Connect browser extension", "Not signed in to claude.ai", "Nock refused it: …" or "Nock did not answer". Below it: a *Send now* button and the time of the last try. |
| `icon.png` | A copy of Nock's own icon. |

### Nock as the native host (`src/keyhost.rs`)

- **Host mode:** `main` checks the arguments before doing anything else. If the first one starts with `chrome-extension://`, Nock runs `keyhost::run_host` and returns. There is no window, no tray icon and no single-instance mutex. An origin other than the fixed ID gets no reply.
- **Reading:** one framed message (4-byte little-endian length, then JSON). Zero length, more than 4096 bytes, a cut-short message, bad JSON, a missing or non-string field, and a key that fails U7's rules (`usage::valid_key`, now shared with the clipboard path) all get `bad-key`.
- **Storing:** `usage::store_pending` DPAPI-encrypts the key with Nock's entropy into `session.new.bin` and wipes the plain bytes. Then `FindWindowW("NockWindow")` and `PostMessageW(WM_KEY_CAPTURE = WM_APP + 19)`.
- **Replies:** one reply, then exit: `sent`, `nock-not-running` (the file stays) or `bad-key`. If the file can't be written, there is no reply and the popup says "Nock did not answer".
- **Running Nock:** `wndproc` handles `WM_KEY_CAPTURE` before it routes by window, because `FindWindowW` may return any of Nock's windows (bar, popup, …). `App::on_key_capture` runs U7's existing check from `session.new.bin`: org pick, rename to `session.bin`, and a tray note. The note says "Session key saved" ("From claude.ai in your browser, by the Nock extension.") or "Key not accepted". The clipboard is not touched.
- **Start:** `sync_usage` looks for a waiting `session.new.bin` once per run and checks it. T9's org recovery steps aside while that check is out, because the check picks the org anyway.
- **Trace:** the host writes only `key capture: received / bad key / nock not running / wrong origin`. The running Nock adds U7's `session key: checking / saved / not accepted`.

### Connecting

- **Connect:** tray › Claude usage › *Connect browser extension* writes `%APPDATA%\Nock\native-host.json`. It holds the name, the absolute path of the running `nock.exe`, `type: stdio`, and the fixed origin in `allowed_origins`. It also sets the default value of `HKCU\Software\Google\Chrome\NativeMessagingHosts\one.haphazard.nock` and of the matching Edge key to that file. The item shows a check mark while connected. Clicking it again rewrites both, which helps if the exe has moved.
- **Disconnect:** *Disconnect browser extension* deletes both keys and the file. It is greyed out when not connected.
- **Packaged (MSIX):** both items are greyed out, and the menu handler also refuses them.
- **README:** the Claude usage section has a new "Or let the browser hand the key over" part: load unpacked, Connect, open claude.ai, what the popup says, and how it works.

## Tests (8 new; 197 pass, 0 fail, 14 ignored)

- `host_mode_starts_only_from_an_extension_origin`: the argument check.
- `only_the_fixed_extension_is_accepted`: other IDs, a longer ID, a non-extension scheme and an empty origin are refused. The public key is in the manifest, and no private key is in it.
- `message_framing`: a short header, a short body, zero length, 4097 bytes, a 5000-byte length refused before any reading, and exactly 4096 bytes still read.
- `the_message_must_hold_a_valid_key`: bad JSON, a missing field, a non-string value, too short, too long, the wrong prefix, a bad character, an array, and non-UTF-8 input.
- `host_mode_never_writes_the_key_to_stdout`: for every reply, the output is exactly one framed status with no `sk-ant` in it. A bad key never reaches the store step. A wrong origin gets no output, and the message isn't read. A failed store gets no output.
- `the_host_manifest`: valid JSON, a path with a quote and backslashes escaped and read back, `stdio`, and the single origin. The extension calls the same host name.
- `the_registry_paths`: the Chrome and Edge HKCU paths.
- `the_extension_never_logs_or_stores_the_key`: no `console.`, no `storage.local` or `storage.sync`, no `fetch` or XHR, and `storage.session.set` never takes the value. The host permission is only claude.ai.
- `window_messages_are_all_different` now includes `WM_KEY_CAPTURE` (19).

## Pipe test of the release exe (before the live run)

This was a .NET process with redirected stdin and stdout, a scratch `APPDATA` and a fake, well-formed key:

| Input | Reply | Effect |
|---|---|---|
| Fixed origin, good key | `{"status":"sent"}` (a NockWindow existed) | `session.new.bin` 294 bytes, no plain text in it |
| `sk-ant-short` / cut JSON / length 5000 | `{"status":"bad-key"}` ×3 | no file |
| Other extension ID | no reply (0 bytes) | no file |

The trace shows only `received`, `bad key` ×3 and `wrong origin`, and contains no key. **A GUI-subsystem exe reads and writes its pipes fine**, so no second exe is needed. Chrome's own `cmd.exe` redirection was then confirmed in the live run.

## Live run (scratch profile, 14 Dec 2026, Israel time)

The daily Nock was stopped. The test build `target\release\nock.exe` ran with `APPDATA` on a scratch folder (a copy of the daily `config.ini`, no `session.bin`) and `USERPROFILE` on an empty folder, so Claude Code's token was out of reach. A second Chrome ran with `--user-data-dir` on a scratch folder and the same scratch `APPDATA`, so the host it starts wrote to the scratch data folder. Yuval did the clicks and the sign-in.

| Time | Event (trace / what Yuval saw) |
|---|---|
| 14:30:53 | Start: `fail reason=missing` (no token, no key). |
| 14:31 | Tray › *Connect browser extension*: the Chrome key pointed at the scratch `native-host.json`. |
| 14:35:36 | Extension loaded unpacked, then claude.ai signed in: `key capture: received`, `session key: checking` |
| 14:35:38 | `session key saved`, then `ok source=key plan=Max 5x` 5-hour 28%, Weekly 43%, Fable 7%. Yuval: the "Session key saved" notification appeared, and the Usage footer read **"Source: browser session key"**. No clipboard was used. `session.bin` 358 bytes, no plain text. |
| 14:37 | Signed out and in again. **No capture.** Yuval saw "saved again", but the trace has nothing new and `session.bin` kept its old time. That was most likely the first notification still showing. The sign-out probably didn't finish, so the cookie never changed. |
| 14:39:52 / :56 | Second try: a sign-out up to the login page, then a sign-in. Two captures 4 s apart, each `received` → `saved` → `ok source=key`. **A new key is saved by itself.** The popup said "Sent to Nock". |
| 14:41:04 | Scratch Nock stopped, then *Send now*: the host traced `key capture: received`, `key capture: nock not running`, and the popup said "Nock isn't running: the key waits until Nock starts". `session.new.bin` stayed. |
| 14:41:17 | Scratch Nock started: `session key: checking`, then `session key saved` 3 s later, and `session.new.bin` was gone. |
| 14:42 | Tray › *Disconnect browser extension*, then *Send now*: the popup said **"Nock is not connected: tray › Claude usage › Connect browser extension"**. Both registry keys and `native-host.json` were gone. |

The whole trace contained no `sk-ant`. Afterwards Yuval signed out of claude.ai in the scratch window, I stopped the scratch Chrome processes, and I deleted the scratch folders (profile, `session.bin`, Chrome profile).

## Install (daily build)

- Stopped Nock. Backed up `%LOCALAPPDATA%\Programs\Nock\nock.exe` (the T9 build, 1,474,048 bytes, 14 Dec 13:47) as `nock.exe.bak-t9`.
- Copied the U9 build (1,497,088 bytes, same hash as `target\release`) and started it.
- **The daily Nock is not connected to the extension.** The registration was removed in the last live step. To use it every day: load the extension in your everyday Chrome, then tray › Claude usage › *Connect browser extension* in the daily Nock.
- Rollback: stop Nock, `Copy-Item $env:LOCALAPPDATA\Programs\Nock\nock.exe.bak-t9 $env:LOCALAPPDATA\Programs\Nock\nock.exe -Force`, start Nock. If you had connected, run *Disconnect* first.

## Gate

- `cargo build --release`: 0 warnings.
- `cargo test`: 197 passed, 0 failed, 14 ignored.
- `cargo clippy`: 25 warnings, the same count as `main`, none in the new or changed code.

## Not tested, and points for PM

- **Edge:** untested live. The Edge registry key is written and removed (it is unit-tested), but only Chrome was run.
- **One tray notification per browser start.** As specified, the last-sent hash lives in `chrome.storage.session`, which empties when the browser closes. So on every browser start the extension sends the same key again. Nock then checks it (one claude.ai request) and shows "Session key saved" again. If that turns out to be noisy, one option is a host-side "same as `session.bin`, skip the check". That needs the host to decrypt `session.bin`, so it's a spec decision. I didn't build it.
- **Rare race:** if a pasted-key check is out at the moment the host writes `session.new.bin`, the paste check may finish on the host's file. Either way the key is a real one from the same account. The extension's next change, or *Send now*, checks again.
- **A failed check of a captured key deletes it**, as a pasted key's does. One example is no network at Nock's start. The extension resends on the next cookie change, the next browser start, or *Send now*.
- **Native-host errors:** the popup maps Chrome's "not found" and "forbidden" errors to "not connected", and any other error to "Nock did not answer".
- **Signing-out note:** the first sign-out/sign-in in the live run caused no capture. The second one, which went all the way to the login page, worked. No code change came from this.
- **Terms**, as in U7: storing a claude.ai session key is Yuval's own decision for his own PC. The key goes only to Nock, then only to claude.ai.
