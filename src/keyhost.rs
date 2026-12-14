//! U9: the claude.ai session key, captured by the browser extension (`extension/nock-key`).
//!
//! The extension hands the key over through Chrome/Edge **native messaging**: the browser
//! starts `nock.exe` with `chrome-extension://<id>/` as its first argument, only when the
//! extension sends something. That run is *host mode*: no window, no tray, no single-instance
//! mutex. It reads one message, encrypts the key into `session.new.bin` (U7's DPAPI code),
//! posts [`WM_KEY_CAPTURE`] to the running Nock, replies once and exits. The running Nock then
//! checks the key exactly as a pasted one (org pick, `session.bin`, tray notification).
//! So Nock gains no listener, no thread and no idle cost.
//!
//! The key is never printed, logged, traced or written to stdout. Trace lines only say
//! `key capture: received / bad key / nock not running / wrong origin`.

use std::io::{Read, Write};

/// The native messaging host's name, as the extension calls it.
pub const HOST_NAME: &str = "one.haphazard.nock";
/// The extension's fixed ID (from the public `key` in its manifest). Only it may talk to us.
pub const EXT_ID: &str = "jikoamgphacmnijbapbifgdiokeommno";
/// WM_APP + 19: the host left a key in `session.new.bin`; the running Nock checks it.
pub const WM_KEY_CAPTURE: u32 = 0x8000 + 19;
/// Longest message accepted, in bytes (a key is at most 512 characters).
const MAX_MSG: u32 = 4096;

/// The registry keys Chrome and Edge read to find the host (under HKCU).
pub const REG_KEYS: [&str; 2] = [
    "Software\\Google\\Chrome\\NativeMessagingHosts\\one.haphazard.nock",
    "Software\\Microsoft\\Edge\\NativeMessagingHosts\\one.haphazard.nock",
];

/// The origin when Nock was started as the native host (first argument
/// `chrome-extension://...`), else None: a normal start.
pub fn host_origin(mut args: impl Iterator<Item = String>) -> Option<String> {
    args.nth(1).filter(|a| a.starts_with("chrome-extension://"))
}

/// Only the fixed extension may hand over a key.
pub fn origin_ok(origin: &str) -> bool {
    origin.strip_prefix("chrome-extension://").map(|r| r.trim_end_matches('/')) == Some(EXT_ID)
}

/// Why a message was refused.
#[derive(Debug, PartialEq)]
pub enum FrameError {
    /// Fewer bytes than the header or the length promised.
    Short,
    /// Length zero.
    Empty,
    /// Length over [`MAX_MSG`].
    TooLong,
}

/// One native message: 4-byte little-endian length, then that many bytes of JSON.
pub fn read_message(r: &mut impl Read) -> Result<Vec<u8>, FrameError> {
    let mut len = [0u8; 4];
    r.read_exact(&mut len).map_err(|_| FrameError::Short)?;
    let n = u32::from_le_bytes(len);
    if n == 0 {
        return Err(FrameError::Empty);
    }
    if n > MAX_MSG {
        return Err(FrameError::TooLong);
    }
    let mut body = vec![0u8; n as usize];
    r.read_exact(&mut body).map_err(|_| FrameError::Short)?;
    Ok(body)
}

/// The key in `{"sessionKey": "..."}`, when it passes U7's rules. None on bad JSON, a
/// missing or non-string field, or a value that isn't a session key.
pub fn key_from_message(body: &[u8]) -> Option<String> {
    let text = std::str::from_utf8(body).ok()?;
    let j = crate::json::parse(text)?;
    let k = j.get("sessionKey")?.str()?;
    crate::usage::valid_key(k).then(|| k.to_string())
}

/// The one reply. It never holds the key.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Reply {
    Sent,
    NockNotRunning,
    BadKey,
}

impl Reply {
    fn json(self) -> &'static str {
        match self {
            Reply::Sent => r#"{"status":"sent"}"#,
            Reply::NockNotRunning => r#"{"status":"nock-not-running"}"#,
            Reply::BadKey => r#"{"status":"bad-key"}"#,
        }
    }
}

fn write_reply(w: &mut impl Write, r: Reply) {
    let body = r.json().as_bytes();
    let _ = w.write_all(&(body.len() as u32).to_le_bytes());
    let _ = w.write_all(body);
    let _ = w.flush();
}

/// Host mode's whole exchange, with the I/O passed in so it can be tested. `deliver` takes
/// the valid key (stores it, tells Nock) and says how it went; None means it couldn't be
/// stored at all, and then nothing is replied. A wrong origin gets no reply either.
pub fn serve(origin: &str, input: &mut impl Read, output: &mut impl Write, deliver: impl FnOnce(String) -> Option<Reply>) -> Option<Reply> {
    if !origin_ok(origin) {
        crate::usage::trace("key capture: wrong origin");
        return None;
    }
    let key = read_message(input).ok().and_then(|b| key_from_message(&b));
    let reply = match key {
        None => {
            crate::usage::trace("key capture: bad key");
            Reply::BadKey
        }
        Some(k) => {
            crate::usage::trace("key capture: received");
            let r = deliver(k)?;
            if r == Reply::NockNotRunning {
                crate::usage::trace("key capture: nock not running");
            }
            r
        }
    };
    write_reply(output, reply);
    Some(reply)
}

/// Host mode, for real: stdin and stdout are the browser's pipes.
pub fn run_host(origin: &str) {
    let stdin = std::io::stdin();
    let stdout = std::io::stdout();
    serve(origin, &mut stdin.lock(), &mut stdout.lock(), |key| {
        if !crate::usage::store_pending(key) {
            return None;
        }
        Some(if notify_nock() { Reply::Sent } else { Reply::NockNotRunning })
    });
}

/// Tell the running Nock a key is waiting. False when Nock isn't running; the key then
/// stays in `session.new.bin` and Nock checks it once at start.
fn notify_nock() -> bool {
    use windows::core::w;
    use windows::Win32::Foundation::{LPARAM, WPARAM};
    use windows::Win32::UI::WindowsAndMessaging::{FindWindowW, PostMessageW};
    unsafe {
        match FindWindowW(w!("NockWindow"), None) {
            Ok(h) if !h.is_invalid() => PostMessageW(Some(h), WM_KEY_CAPTURE, WPARAM(0), LPARAM(0)).is_ok(),
            _ => false,
        }
    }
}

// ---------------------------------------------------------------- connecting

/// `%APPDATA%\Nock\native-host.json`.
pub fn manifest_path() -> std::path::PathBuf {
    crate::store::data_dir().join("native-host.json")
}

fn json_str(s: &str) -> String {
    let mut o = String::with_capacity(s.len() + 2);
    o.push('"');
    for c in s.chars() {
        match c {
            '"' => o.push_str("\\\""),
            '\\' => o.push_str("\\\\"),
            c if (c as u32) < 0x20 => o.push_str(&format!("\\u{:04x}", c as u32)),
            c => o.push(c),
        }
    }
    o.push('"');
    o
}

/// The host manifest Chrome and Edge read: our name, the absolute path to `nock.exe`,
/// stdio, and only the fixed extension as an allowed origin.
pub fn host_manifest_json(exe: &str) -> String {
    format!(
        "{{\n  \"name\": {},\n  \"description\": \"Nock: hands the claude.ai session key to Nock\",\n  \"path\": {},\n  \"type\": \"stdio\",\n  \"allowed_origins\": [{}]\n}}\n",
        json_str(HOST_NAME),
        json_str(exe),
        json_str(&format!("chrome-extension://{EXT_ID}/"))
    )
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// Tray › Claude usage › Connect browser extension: write the manifest and point both
/// browsers' registry keys at it.
pub fn connect() -> Result<(), String> {
    use windows::core::PCWSTR;
    use windows::Win32::System::Registry::{RegSetKeyValueW, HKEY_CURRENT_USER, REG_SZ};
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let file = manifest_path();
    std::fs::write(&file, host_manifest_json(&exe.to_string_lossy())).map_err(|e| e.to_string())?;
    let val = wide(&file.to_string_lossy());
    for k in REG_KEYS {
        let key = wide(k);
        let rc = unsafe { RegSetKeyValueW(HKEY_CURRENT_USER, PCWSTR(key.as_ptr()), PCWSTR::null(), REG_SZ.0, Some(val.as_ptr() as *const _), (val.len() * 2) as u32) };
        if rc.is_err() {
            return Err(format!("registry error {}", rc.0));
        }
    }
    Ok(())
}

/// Tray › Disconnect browser extension: remove both keys and the manifest.
pub fn disconnect() {
    use windows::core::PCWSTR;
    use windows::Win32::System::Registry::{RegDeleteKeyW, HKEY_CURRENT_USER};
    for k in REG_KEYS {
        let key = wide(k);
        let _ = unsafe { RegDeleteKeyW(HKEY_CURRENT_USER, PCWSTR(key.as_ptr())) };
    }
    let _ = std::fs::remove_file(manifest_path());
}

/// Is the host registered (Chrome's key present and the manifest file there)?
pub fn is_connected() -> bool {
    use windows::core::PCWSTR;
    use windows::Win32::System::Registry::{RegGetValueW, HKEY_CURRENT_USER, RRF_RT_REG_SZ};
    let key = wide(REG_KEYS[0]);
    let rc = unsafe { RegGetValueW(HKEY_CURRENT_USER, PCWSTR(key.as_ptr()), PCWSTR::null(), RRF_RT_REG_SZ, None, None, None) };
    rc.is_ok() && manifest_path().is_file()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key() -> String {
        format!("sk-ant-sid01-{}", "Ab3_-x".repeat(12))
    }

    fn frame(body: &[u8]) -> Vec<u8> {
        let mut v = (body.len() as u32).to_le_bytes().to_vec();
        v.extend_from_slice(body);
        v
    }

    fn msg(k: &str) -> Vec<u8> {
        frame(format!(r#"{{"sessionKey":"{k}"}}"#).as_bytes())
    }

    const ORIGIN: &str = "chrome-extension://jikoamgphacmnijbapbifgdiokeommno/";

    #[test]
    fn host_mode_starts_only_from_an_extension_origin() {
        let args = |a: &[&str]| a.iter().map(|s| s.to_string()).collect::<Vec<_>>().into_iter();
        assert_eq!(host_origin(args(&["nock.exe", ORIGIN, "--parent-window=0"])).as_deref(), Some(ORIGIN));
        assert_eq!(host_origin(args(&["nock.exe"])), None, "a normal start");
        assert_eq!(host_origin(args(&["nock.exe", "--something"])), None);
    }

    #[test]
    fn only_the_fixed_extension_is_accepted() {
        assert!(origin_ok(ORIGIN));
        assert!(origin_ok("chrome-extension://jikoamgphacmnijbapbifgdiokeommno"));
        assert!(!origin_ok("chrome-extension://aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa/"));
        assert!(!origin_ok("chrome-extension://jikoamgphacmnijbapbifgdiokeommnoX/"));
        assert!(!origin_ok("https://jikoamgphacmnijbapbifgdiokeommno/"));
        assert!(!origin_ok(""));
        // the manifest's public key gives this ID
        let m = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/extension/nock-key/manifest.json")).unwrap();
        let j = crate::json::parse(&m).unwrap();
        assert!(j.get("key").and_then(crate::json::Json::str).is_some_and(|k| !k.is_empty()), "the public key is in the manifest");
        assert!(!m.contains("PRIVATE KEY"), "no private key in the repo");
    }

    #[test]
    fn message_framing() {
        let good = msg(&key());
        assert_eq!(read_message(&mut &good[..]).unwrap(), &good[4..]);
        assert_eq!(read_message(&mut &good[..2]), Err(FrameError::Short), "header cut short");
        assert_eq!(read_message(&mut &good[..good.len() - 3]), Err(FrameError::Short), "body cut short");
        assert_eq!(read_message(&mut &[0u8, 0, 0, 0][..]), Err(FrameError::Empty));
        let big = frame(&vec![b' '; 4097]);
        assert_eq!(read_message(&mut &big[..]), Err(FrameError::TooLong));
        // 4 KB exactly is still read (then refused as JSON further on)
        let edge = frame(&vec![b' '; 4096]);
        assert_eq!(read_message(&mut &edge[..]).unwrap().len(), 4096);
        // a length over 4 KB is refused before anything is read
        assert_eq!(read_message(&mut &(5000u32).to_le_bytes()[..]), Err(FrameError::TooLong));
    }

    #[test]
    fn the_message_must_hold_a_valid_key() {
        let k = key();
        assert_eq!(key_from_message(format!(r#"{{"sessionKey":"{k}"}}"#).as_bytes()).as_deref(), Some(k.as_str()));
        assert_eq!(key_from_message(format!(r#" {{ "other": 1, "sessionKey" : "{k}" }} "#).as_bytes()).as_deref(), Some(k.as_str()));
        for bad in [
            "".to_string(),
            "not json".into(),
            format!(r#"{{"sessionKey":"{k}""#),        // bad JSON
            format!(r#"{{"key":"{k}"}}"#),             // missing field
            r#"{"sessionKey":42}"#.into(),             // not a string
            r#"{"sessionKey":"sk-ant-short"}"#.into(), // too short
            format!(r#"{{"sessionKey":"{}"}}"#, k.replace("sk-ant-", "sk-xyz-")),
            format!(r#"{{"sessionKey":"{k}!"}}"#),
            format!(r#"{{"sessionKey":"sk-ant-{}"}}"#, "a".repeat(600)), // too long
            format!(r#"["{k}"]"#),
        ] {
            assert_eq!(key_from_message(bad.as_bytes()), None, "{bad}");
        }
        assert_eq!(key_from_message(&[0xff, 0xfe]), None, "not UTF-8");
    }

    #[test]
    fn host_mode_never_writes_the_key_to_stdout() {
        let k = key();
        for want in [Reply::Sent, Reply::NockNotRunning] {
            let mut out = Vec::new();
            let mut got_key = String::new();
            let r = serve(ORIGIN, &mut &msg(&k)[..], &mut out, |key| {
                got_key = key;
                Some(want)
            });
            assert_eq!(r, Some(want));
            assert_eq!(got_key, k, "the key reaches the store step");
            assert_eq!(out, frame(want.json().as_bytes()), "exactly one framed reply");
            assert!(!String::from_utf8_lossy(&out).contains("sk-ant"), "no key in the reply");
        }
        // a bad key: refused, the deliver step never runs
        let mut out = Vec::new();
        let r = serve(ORIGIN, &mut &msg("sk-ant-short")[..], &mut out, |_| panic!("delivered a bad key"));
        assert_eq!((r, out), (Some(Reply::BadKey), frame(br#"{"status":"bad-key"}"#)));
        // the wrong origin: no reply at all, the message isn't even read
        let mut out = Vec::new();
        let r = serve("chrome-extension://aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa/", &mut &msg(&k)[..], &mut out, |_| panic!("delivered from the wrong origin"));
        assert_eq!((r, out.len()), (None, 0));
        // storing failed: no reply (the extension says Nock did not answer)
        let mut out = Vec::new();
        assert_eq!(serve(ORIGIN, &mut &msg(&k)[..], &mut out, |_| None), None);
        assert!(out.is_empty());
    }

    #[test]
    fn the_host_manifest() {
        let exe = r#"C:\Users\o"neil\AppData\Local\Programs\Nock\nock.exe"#;
        let text = host_manifest_json(exe);
        let j = crate::json::parse(&text).expect("valid JSON");
        let s = |k: &str| j.get(k).and_then(crate::json::Json::str).map(str::to_string);
        assert_eq!(s("name").as_deref(), Some("one.haphazard.nock"));
        assert_eq!(s("path").as_deref(), Some(exe), "absolute path, escaped");
        assert_eq!(s("type").as_deref(), Some("stdio"));
        let origins: Vec<&str> = j.get("allowed_origins").and_then(crate::json::Json::arr).unwrap().iter().filter_map(crate::json::Json::str).collect();
        assert_eq!(origins, ["chrome-extension://jikoamgphacmnijbapbifgdiokeommno/"]);
        assert!(manifest_path().ends_with("Nock\\native-host.json"));
        // the extension calls the same host name
        let bg = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/extension/nock-key/background.js")).unwrap();
        assert!(bg.contains(&format!("\"{HOST_NAME}\"")));
    }

    #[test]
    fn the_registry_paths() {
        assert_eq!(REG_KEYS, [
            r"Software\Google\Chrome\NativeMessagingHosts\one.haphazard.nock",
            r"Software\Microsoft\Edge\NativeMessagingHosts\one.haphazard.nock",
        ]);
        assert!(REG_KEYS.iter().all(|k| k.ends_with(HOST_NAME)));
    }

    #[test]
    fn the_extension_never_logs_or_stores_the_key() {
        let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/extension/nock-key/");
        for f in ["background.js", "popup.js"] {
            let src = std::fs::read_to_string(format!("{dir}{f}")).unwrap();
            assert!(!src.contains("console."), "{f} logs");
            assert!(!src.contains("storage.sync"), "{f} syncs something");
            assert!(!src.contains("fetch(") && !src.contains("XMLHttpRequest"), "{f} talks to the network");
        }
        let popup = std::fs::read_to_string(format!("{dir}popup.js")).unwrap();
        assert!(!popup.contains("storage.local"), "popup.js keeps something beyond the session");
        let bg = std::fs::read_to_string(format!("{dir}background.js")).unwrap();
        let code: Vec<&str> = bg.lines().map(str::trim).filter(|l| !l.starts_with("//")).collect();
        // storage.local holds the hash of the last key sent and nothing else
        let local: Vec<&&str> = code.iter().filter(|l| l.contains("storage.local")).collect();
        assert!(!local.is_empty(), "the hash is kept across browser restarts");
        for line in local {
            assert!(line.contains(r#"storage.local.get("lastHash")"#) || line.contains("storage.local.set({ lastHash: h })"), "{line}");
        }
        // no storage call ever takes the key value
        for line in code.iter().filter(|l| l.contains("storage.")) {
            assert!(!line.contains("value") && !line.contains("sessionKey"), "{line}");
        }
        // "Send now" still forces a send
        assert!(bg.contains("readAndSend(true)") && bg.contains("if (!force && h === lastHash)"));
        let m = std::fs::read_to_string(format!("{dir}manifest.json")).unwrap();
        assert!(m.contains(r#""host_permissions": ["https://claude.ai/*"]"#));
    }
}
