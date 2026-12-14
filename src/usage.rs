//! Claude plan usage: the data layer behind the usage bar item and the Usage tab.
//!
//! Windows only. One GET to `https://api.anthropic.com/api/oauth/usage`, run by a one-shot
//! PowerShell script on a short-lived thread (like the radio's directory fetch), every
//! `POLL_MS` while `usage_style` isn't off, plus [`App::usage_refresh`] on demand. The
//! result waits in [`take`] and `WM_USAGE` is posted to the window. Nothing else runs.
//!
//! Token: the script reads Claude Code's `%USERPROFILE%\.claude\.credentials.json` itself.
//! The access token never appears in Nock's memory, on a command line (the script text
//! holds no secret), in a log or in config. Nock never refreshes the token: when it has
//! expired the last good data stays, marked stale, until Claude Code refreshes it.
//!
//! Optional fallback: a claude.ai session key the user pasted (tray > Claude usage > Use
//! session key from clipboard). It is kept only in `session.bin` in Nock's data folder,
//! encrypted with DPAPI for the current Windows user. When the Claude Code token is missing,
//! expired or answered 401 and a key is stored, the same script decrypts the key itself and
//! asks `claude.ai/api/organizations/{org}/usage` through Windows' own curl.exe, the cookie
//! passed on curl's stdin (`--config -`), never on a command line. Windows PowerShell's own
//! HTTP gets a Cloudflare challenge on claude.ai; curl.exe (Schannel) gets through.
//!
//! Script output, one line each:
//!   `PLAN|<subscriptionType>|<rateLimitTier>`   (non-secret, from the credentials file)
//!   `ERR|missing` / `ERR|expired`
//!   `HTTP|<status>|<Retry-After>`               (the server answered with an error)
//!   `NET|<message>`                              (no answer)
//!   `BODY|<json>`                                (the response body)
//! and, after `SRC|key` when the session key was tried, the same for it:
//!   `KERR|unreadable`, `KNET|<message>`, `KHTTP|<status>|<Retry-After>`, `KBODY|<json>`

// The pace, forecast and countdown helpers and some fields are read only by the U2/U3 UI.
#![allow(dead_code)]

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;

use crate::json::{self, Json};

/// WM_APP + 17: a usage fetch finished; the result waits in [`take`].
pub const WM_USAGE: u32 = 0x8000 + 17;

const URL: &str = "https://api.anthropic.com/api/oauth/usage";
/// Poll interval while the usage display is on.
pub const POLL_MS: u32 = 120_000;
/// Data older than this is stale even when no fetch failed.
pub const STALE_SECS: i64 = 600;
/// Back-off after 429 / 5xx without Retry-After: the poll interval, doubled per failure, up to this.
const MAX_BACKOFF_SECS: i64 = 1800;
/// A forecast needs at least this much of the window gone, or it is just noise.
const MIN_FORECAST_ELAPSED: f32 = 0.02;

// ------------------------------------------------------------------ model

/// One entry of the server's `limits[]`, in server order.
#[derive(Clone, Debug, PartialEq)]
pub struct Limit {
    /// `session`, `weekly_all`, `weekly_scoped`, ... as the server names it.
    pub kind: String,
    /// `session` or `weekly`: which window it runs on.
    pub group: String,
    /// What to call it: the model or surface it is scoped to, else a name for the kind.
    pub name: String,
    /// Utilization, 0 to 100 (can go past 100).
    pub percent: f32,
    /// When the window resets, UTC epoch seconds.
    pub resets_at: Option<i64>,
    /// The server's own warning level (`normal`, ...), empty if absent.
    pub severity: String,
}

/// One row of this week's per-product split (`seven_day_breakdown.rows`).
#[derive(Clone, Debug, PartialEq)]
pub struct Product {
    pub name: String,
    /// Share of this week's usage, 0 to 100.
    pub percent: f32,
    /// The same usage as a share of the weekly limit.
    pub percent_of_limit: f32,
}

#[derive(Clone, Debug, PartialEq, Default)]
pub struct UsageSnapshot {
    pub limits: Vec<Limit>,
    pub products: Vec<Product>,
    /// e.g. "Max 5x", from the credentials file (the response has no plan name).
    pub plan: Option<String>,
    /// When Nock received it, UTC epoch seconds.
    pub fetched_at: i64,
    /// Which sign-in it was read with.
    pub source: Source,
}

/// Where a snapshot came from.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Source {
    /// Claude Code's own sign-in (`.credentials.json`): the primary source.
    #[default]
    ClaudeCode,
    /// The claude.ai session key the user pasted: the optional fallback.
    SessionKey,
}

impl Source {
    /// The footer and tooltip line: "Source: Claude Code sign-in".
    pub fn text(self) -> &'static str {
        match self {
            Source::ClaudeCode => "Source: Claude Code sign-in",
            Source::SessionKey => "Source: browser session key",
        }
    }
}

/// Why the shown data may be out of date.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StaleReason {
    /// The token has expired (or the server said 401): Claude Code has to run to refresh it.
    Expired,
    /// No Claude Code sign-in on this PC.
    Missing,
    /// No answer (offline, DNS, timeout).
    Network,
    /// 429.
    RateLimited,
    /// 5xx.
    Server,
    /// Any other error status (e.g. 403): the request itself was refused.
    Rejected,
    /// No fetch failed, but the data is older than `STALE_SECS` (polling was off, or the PC slept).
    Old,
}

impl StaleReason {
    pub fn label(self) -> &'static str {
        match self {
            StaleReason::Expired => "expired",
            StaleReason::Missing => "missing",
            StaleReason::Network => "network",
            StaleReason::RateLimited => "rate-limited",
            StaleReason::Server => "server error",
            StaleReason::Rejected => "rejected",
            StaleReason::Old => "old",
        }
    }
}

/// What one fetch produced.
#[derive(Clone, Debug, PartialEq)]
pub struct Fetched {
    pub plan: Option<String>,
    pub result: Result<UsageSnapshot, Failure>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Failure {
    /// Why the Claude Code sign-in gave nothing.
    pub reason: StaleReason,
    pub status: Option<u16>,
    /// Seconds, from the Retry-After header.
    pub retry_after: Option<i64>,
    /// Short detail for the debug log (never holds a secret).
    pub detail: String,
    /// Why the session key gave nothing too, when one is stored and was tried.
    pub key: Option<KeyFailure>,
}

/// The session key's half of a failed fetch.
#[derive(Clone, Debug, PartialEq)]
pub struct KeyFailure {
    /// `Expired` = 401/403 (the key was refused), `Missing` = the stored file can't be
    /// decrypted, else as for the token.
    pub reason: StaleReason,
    pub status: Option<u16>,
    pub retry_after: Option<i64>,
}

/// The state the UI reads: the last good snapshot and how fresh it is.
#[derive(Default, Debug)]
pub struct Usage {
    /// The last good data; kept when later fetches fail.
    pub snap: Option<UsageSnapshot>,
    /// The last fetch's failure, cleared by the next success.
    pub error: Option<StaleReason>,
    /// The session key's failure in that fetch, when one is stored and was tried.
    pub key_error: Option<StaleReason>,
    /// No automatic fetch before this time (UTC epoch seconds) after 429 / 5xx / refusal.
    pub backoff_until: i64,
    /// Failures in a row that set a back-off.
    fails: u32,
}

impl Usage {
    /// Why the data is stale right now, or None when it is fresh (or there is none yet and
    /// nothing failed).
    pub fn stale(&self, now: i64) -> Option<StaleReason> {
        if let Some(r) = self.error {
            return Some(r);
        }
        match &self.snap {
            Some(s) if now - s.fetched_at > STALE_SECS => Some(StaleReason::Old),
            _ => None,
        }
    }

    /// May a fetch start now (back-off over)?
    pub fn may_fetch(&self, now: i64) -> bool {
        now >= self.backoff_until
    }

    /// Take a fetch result in.
    pub fn apply(&mut self, f: Fetched, now: i64) {
        match f.result {
            Ok(mut s) => {
                if s.plan.is_none() {
                    s.plan = f.plan;
                }
                self.snap = Some(s);
                self.error = None;
                self.key_error = None;
                self.fails = 0;
                self.backoff_until = 0;
            }
            Err(e) => {
                self.error = Some(e.reason);
                self.key_error = e.key.as_ref().map(|k| k.reason);
                if let (Some(s), Some(p)) = (self.snap.as_mut(), f.plan) {
                    s.plan = Some(p);
                }
                // the last source asked decides the back-off (the key, when it was tried)
                let (reason, retry_after) = match &e.key {
                    Some(k) => (k.reason, k.retry_after),
                    None => (e.reason, e.retry_after),
                };
                let backs_off = matches!(reason, StaleReason::RateLimited | StaleReason::Server | StaleReason::Rejected);
                if backs_off {
                    self.fails += 1;
                    let doubling = (POLL_MS as i64 / 1000) << self.fails.min(6);
                    let wait = retry_after.filter(|s| *s > 0).unwrap_or(doubling).min(MAX_BACKOFF_SECS);
                    self.backoff_until = now + wait;
                } else {
                    self.fails = 0;
                    self.backoff_until = 0;
                }
            }
        }
    }
}

// ------------------------------------------------------------------ fetch

static BUSY: AtomicBool = AtomicBool::new(false);
static DONE: Mutex<Option<Fetched>> = Mutex::new(None);

/// The stored session key to fall back on: its organization and its encrypted file.
#[derive(Clone, Debug, PartialEq)]
pub struct KeySetup {
    pub org: String,
    pub file: std::path::PathBuf,
}

/// The fallback to use, if the user stored a key and an organization for it.
pub fn key_setup(org: &str) -> Option<KeySetup> {
    let org = clean_org(org)?;
    let file = key_path();
    file.is_file().then_some(KeySetup { org, file })
}

/// Start one fetch on a short-lived thread unless one is already running. When it ends,
/// the result waits in [`take`] and `WM_USAGE` is posted to `hwnd`. False if one was running.
pub fn fetch(hwnd: isize, key: Option<KeySetup>) -> bool {
    if BUSY.swap(true, Ordering::SeqCst) {
        return false;
    }
    std::thread::spawn(move || {
        let out = crate::sys::powershell(&script(key.as_ref())).unwrap_or_default();
        let f = parse_output(&out, now_utc());
        *DONE.lock().unwrap() = Some(f);
        BUSY.store(false, Ordering::SeqCst);
        post(hwnd, WM_USAGE);
    });
    true
}

fn post(hwnd: isize, msg: u32) {
    unsafe {
        use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
        use windows::Win32::UI::WindowsAndMessaging::PostMessageW;
        let _ = PostMessageW(Some(HWND(hwnd as *mut _)), msg, WPARAM(0), LPARAM(0));
    }
}

/// The finished fetch, if the UI has not taken it yet.
pub fn take() -> Option<Fetched> {
    DONE.lock().unwrap().take()
}

/// `s` inside a PowerShell single-quoted string.
fn ps_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', "''"))
}

/// The lines every script starts with, and `K`: the one function that touches the session
/// key. It decrypts `$kf` itself, passes the cookie to curl.exe on stdin (curl's `--config -`)
/// and drops it; the key is never an argument, never written anywhere, never printed.
/// Output: `KERR|unreadable`, `KNET|...`, `KHTTP|<status>|<Retry-After>` or `KBODY|<json>`.
fn script_head() -> String {
    format!(
        r#"$ErrorActionPreference='Stop'
[Console]::OutputEncoding=[Text.Encoding]::UTF8
[Net.ServicePointManager]::SecurityProtocol=[Net.SecurityProtocolType]::Tls12
function C($v){{ ("$v" -replace '[|\r\n\t]',' ').Trim() }}
function K($u,$org,$kf){{
  try {{
    Add-Type -AssemblyName System.Security
    $k=[Text.Encoding]::UTF8.GetString([Security.Cryptography.ProtectedData]::Unprotect([IO.File]::ReadAllBytes($kf),[Text.Encoding]::UTF8.GetBytes('{ENTROPY}'),'CurrentUser'))
  }} catch {{ 'KERR|unreadable'; return }}
  if($k -notmatch '^[A-Za-z0-9_\-]{{20,}}$'){{ $k=$null; 'KERR|unreadable'; return }}
  $c='header = "Cookie: sessionKey='+$k
  $k=$null
  if($org){{ $c+='; lastActiveOrg='+$org }}
  $c+='"'
  $ErrorActionPreference='Continue'
  # curl reads stdin as plain text: no byte-order mark in front of the config line (with
  # Windows' UTF-8 option on, the console's input encoding writes one)
  try {{ [Console]::InputEncoding=New-Object Text.UTF8Encoding $false }} catch {{}}
  $OutputEncoding=New-Object Text.UTF8Encoding $false
  $out=@($c | & (Join-Path $env:SystemRoot 'System32\curl.exe') -s --max-time 20 --config - -H 'User-Agent: Nock/{ver}' -H 'Accept: application/json' -w "`nKHTTP|%{{http_code}}|%header{{retry-after}}" $u 2>$null)
  $x=$LASTEXITCODE
  $c=$null
  $ErrorActionPreference='Stop'
  if($x -ne 0 -or $out.Count -eq 0){{ 'KNET|curl exit '+$x; return }}
  $last=[string]$out[-1]
  $body=''
  if($out.Count -gt 1){{ $body=($out[0..($out.Count-2)] -join ' ') }}
  if($last -match '^KHTTP\|200\|'){{ 'KBODY|'+$body }} else {{ $last }}
}}
"#,
        ver = env!("CARGO_PKG_VERSION"),
    )
}

/// The fetch script. It holds no secret: it reads the token and the key from their files
/// itself and drops them right after the request. The key is only tried when the token
/// gave nothing (`ERR|...` or 401).
fn script(key: Option<&KeySetup>) -> String {
    let mut s = script_head();
    s += &format!(
        r#"function CC {{
  $f=Join-Path $env:USERPROFILE '.claude\.credentials.json'
  if(-not (Test-Path -LiteralPath $f)){{ 'ERR|missing'; return }}
  try {{ $o=(Get-Content -Raw -Encoding UTF8 -LiteralPath $f | ConvertFrom-Json).claudeAiOauth }} catch {{ 'ERR|missing'; return }}
  if(-not $o -or -not $o.accessToken){{ 'ERR|missing'; return }}
  'PLAN|'+(C $o.subscriptionType)+'|'+(C $o.rateLimitTier)
  if($o.expiresAt -and ([int64]$o.expiresAt -le [DateTimeOffset]::UtcNow.ToUnixTimeMilliseconds())){{ 'ERR|expired'; return }}
  $h=@{{'Authorization'='Bearer '+$o.accessToken;'anthropic-beta'='oauth-2025-04-20';'anthropic-version'='2023-06-01';'User-Agent'='Nock/{ver}';'Accept'='application/json'}}
  $o=$null
  try {{
    $r=Invoke-WebRequest -UseBasicParsing -Uri '{URL}' -Headers $h -TimeoutSec 15
    $h=$null
    'BODY|'+[Text.Encoding]::UTF8.GetString($r.RawContentStream.ToArray())
  }} catch {{
    $h=$null
    $resp=$_.Exception.Response
    if($resp){{ 'HTTP|'+[int]$resp.StatusCode+'|'+(C $resp.Headers['Retry-After']) }} else {{ 'NET|'+(C $_.Exception.Message) }}
  }}
}}
$cc=@(CC)
$cc
"#,
        ver = env!("CARGO_PKG_VERSION"),
    );
    if let Some(k) = key {
        let url = format!("https://claude.ai/api/organizations/{}/usage", k.org);
        s += &format!(
            "if(($cc -match '^ERR\\|') -or ($cc -match '^HTTP\\|401\\|')){{\n  'SRC|key'\n  K {} {} {}\n}}\n",
            ps_quote(&url),
            ps_quote(&k.org),
            ps_quote(&k.file.to_string_lossy())
        );
    }
    s
}

/// The plan name ("Max 5x") is only in Claude Code's credentials file. Remember the last one
/// seen in `stored` (config's `usage_plan`, not a secret), and give it to a fetch that has
/// none (the session key read the data, and there is no Claude Code sign-in at all).
/// True when `stored` changed and should be saved.
pub fn remember_plan(f: &mut Fetched, stored: &mut String) -> bool {
    match &f.plan {
        Some(p) => {
            let p = clean_plan(p);
            let changed = !p.is_empty() && *stored != p;
            if changed {
                *stored = p;
            }
            changed
        }
        None => {
            if !stored.is_empty() {
                f.plan = Some(stored.clone());
            }
            false
        }
    }
}

/// A plan name as config may hold it: one short line.
pub fn clean_plan(s: &str) -> String {
    s.chars().filter(|c| !c.is_control()).take(40).collect::<String>().trim().to_string()
}

/// Turn the script's output into a result. `now` becomes the snapshot's `fetched_at`.
/// When the session key was tried, its answer wins if it is good; otherwise the token's
/// failure stays the main reason and the key's is added to it.
pub fn parse_output(out: &str, now: i64) -> Fetched {
    let mut plan = None;
    let fail = |reason, status, retry_after, detail: &str| Failure { reason, status, retry_after, detail: detail.chars().take(120).collect(), key: None };
    let mut result = Err(fail(StaleReason::Network, None, None, "no output"));
    let mut key: Option<Result<UsageSnapshot, KeyFailure>> = None;
    let kfail = |reason, status, retry_after| Err(KeyFailure { reason, status, retry_after });
    for line in out.lines() {
        let line = line.trim_end_matches('\r');
        if let Some(rest) = line.strip_prefix("PLAN|") {
            let (kind, tier) = rest.split_once('|').unwrap_or((rest, ""));
            plan = plan_name(kind, tier);
        } else if let Some(rest) = line.strip_prefix("ERR|") {
            let reason = if rest.trim() == "expired" { StaleReason::Expired } else { StaleReason::Missing };
            result = Err(fail(reason, None, None, rest));
        } else if let Some(rest) = line.strip_prefix("HTTP|") {
            let (code, ra) = http_parts(rest);
            result = Err(fail(status_reason(code, StaleReason::Expired), Some(code), ra, &format!("HTTP {code}")));
        } else if let Some(rest) = line.strip_prefix("NET|") {
            result = Err(fail(StaleReason::Network, None, None, rest));
        } else if let Some(body) = line.strip_prefix("BODY|") {
            result = match json::parse(body).and_then(|j| parse_body(&j, now)) {
                Some(s) => Ok(s),
                None => Err(fail(StaleReason::Rejected, Some(200), None, "unreadable response")),
            };
        } else if line.starts_with("SRC|key") {
            key = Some(kfail(StaleReason::Network, None, None));
        } else if line.starts_with("KERR|") {
            key = Some(kfail(StaleReason::Missing, None, None));
        } else if line.starts_with("KNET|") {
            key = Some(kfail(StaleReason::Network, None, None));
        } else if let Some(rest) = line.strip_prefix("KHTTP|") {
            let (code, ra) = http_parts(rest);
            // 401 and 403: the key was refused (claude.ai answers 403 for a bad key)
            let reason = if code == 403 { StaleReason::Expired } else { status_reason(code, StaleReason::Expired) };
            key = Some(kfail(reason, Some(code), ra));
        } else if let Some(body) = line.strip_prefix("KBODY|") {
            key = Some(match json::parse(body).and_then(|j| parse_body(&j, now)) {
                Some(s) => Ok(UsageSnapshot { source: Source::SessionKey, ..s }),
                None => kfail(StaleReason::Rejected, Some(200), None),
            });
        }
    }
    match (result, key) {
        (Ok(s), _) => Fetched { plan, result: Ok(s) },
        (Err(_), Some(Ok(s))) => Fetched { plan, result: Ok(s) },
        (Err(mut e), Some(Err(k))) => {
            e.key = Some(k);
            Fetched { plan, result: Err(e) }
        }
        (Err(e), None) => Fetched { plan, result: Err(e) },
    }
}

/// `<status>|<Retry-After>` -> (status, seconds).
fn http_parts(rest: &str) -> (u16, Option<i64>) {
    let (code, ra) = rest.split_once('|').unwrap_or((rest, ""));
    (code.trim().parse::<u16>().unwrap_or(0), ra.trim().parse::<i64>().ok())
}

fn status_reason(code: u16, on_401: StaleReason) -> StaleReason {
    match code {
        401 => on_401,
        429 => StaleReason::RateLimited,
        500..=599 => StaleReason::Server,
        _ => StaleReason::Rejected,
    }
}

// --------------------------------------------------------- session key
//
// The optional claude.ai session key. Pasted from the clipboard, checked with one request
// (the organization list), then kept DPAPI-encrypted in `session.bin`. The plain key is in
// Nock's memory only between reading the clipboard and encrypting it, and is wiped then.

/// WM_APP + 18: a session key check finished; the result waits in [`take_key_check`].
pub const WM_USAGE_KEY: u32 = 0x8000 + 18;

/// Extra secret mixed into the DPAPI encryption, so another program running as the user
/// can't decrypt the file by just calling DPAPI with no entropy.
const ENTROPY: &str = "Nock session key";

/// The encrypted key.
pub fn key_path() -> std::path::PathBuf {
    crate::store::data_dir().join("session.bin")
}

/// A key being checked; becomes `session.bin` when claude.ai accepts it.
fn pending_path() -> std::path::PathBuf {
    crate::store::data_dir().join("session.new.bin")
}

pub fn has_key() -> bool {
    key_path().is_file()
}

/// Delete the stored key (tray > Forget session key). True when there was one.
pub fn forget_key() -> bool {
    let p = key_path();
    let had = p.is_file();
    let _ = std::fs::remove_file(&p);
    let _ = std::fs::remove_file(pending_path());
    had
}

/// The session key in clipboard text: a bare key, or a cookie string holding
/// `sessionKey=...` (as DevTools copies it). Trimmed; None when it doesn't look like one.
pub fn parse_session_key(text: &str) -> Option<String> {
    let t = text.trim();
    let raw = match t.find("sessionKey=") {
        Some(i) => {
            let v = &t[i + "sessionKey=".len()..];
            let end = v.find([';', ' ', '\t', '\r', '\n', ',']).unwrap_or(v.len());
            v[..end].trim_matches('"')
        }
        None => t,
    };
    valid_key(raw).then(|| raw.to_string())
}

/// U7's rule for a session key: `sk-ant-`, 40 to 512 characters, only `[A-Za-z0-9_-]`.
pub fn valid_key(raw: &str) -> bool {
    raw.starts_with("sk-ant-") && raw.len() >= 40 && raw.len() <= 512 && raw.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

/// U9: is a key waiting in `session.new.bin` (left by the browser extension's host)?
pub fn has_pending() -> bool {
    pending_path().is_file()
}

/// U9, host mode: encrypt `key` into `session.new.bin` for the running Nock to check. The
/// plain bytes are wiped here. False when it couldn't be encrypted or written.
pub fn store_pending(key: String) -> bool {
    let mut bytes = key.into_bytes();
    let sealed = protect(&bytes);
    bytes.iter_mut().for_each(|b| *b = 0);
    sealed.is_some_and(|s| std::fs::write(pending_path(), s).is_ok())
}

/// U9: check the key the extension left in `session.new.bin`, as a pasted key is checked
/// (`WM_USAGE_KEY`, then [`finish_key_check`]). False when there is none or a check runs.
pub fn check_pending_key(hwnd: isize) -> bool {
    if !has_pending() || KEY_BUSY.swap(true, Ordering::SeqCst) {
        return false;
    }
    run_key_check(hwnd, pending_path());
    true
}

/// An organization id as it may be used in a URL and config: a UUID, lowercased.
pub fn clean_org(s: &str) -> Option<String> {
    let s = s.trim().to_ascii_lowercase();
    let ok = s.len() == 36
        && s.char_indices().all(|(i, c)| if matches!(i, 8 | 13 | 18 | 23) { c == '-' } else { c.is_ascii_hexdigit() });
    ok.then_some(s)
}

/// The organization to read usage for, from claude.ai's organization list (the same choice
/// as the reference widget, without its extra bootstrap call): the ones with the `chat`
/// capability (else all), then a paid plan, then the most capabilities; the first on a tie.
pub fn pick_org(list: &Json) -> Option<String> {
    let orgs: Vec<&Json> = list.arr()?.iter().filter(|o| o.get("uuid").and_then(Json::str).and_then(clean_org).is_some()).collect();
    let caps = |o: &Json| -> Vec<String> { o.get("capabilities").and_then(Json::arr).unwrap_or(&[]).iter().filter_map(|c| c.str().map(str::to_string)).collect() };
    let chat: Vec<&Json> = orgs.iter().copied().filter(|o| caps(o).iter().any(|c| c == "chat")).collect();
    let pool = if chat.is_empty() { orgs } else { chat };
    let rank = |o: &Json| {
        let tier = o.get("rate_limit_tier").and_then(Json::str).unwrap_or("").to_ascii_lowercase();
        let paid = ["max", "pro", "team", "enterprise"].iter().any(|k| tier.contains(k));
        (paid as u8, caps(o).len())
    };
    let mut best: Option<&Json> = None;
    for o in pool {
        if best.is_none_or(|b| rank(o) > rank(b)) {
            best = Some(o);
        }
    }
    best.and_then(|o| o.get("uuid")).and_then(Json::str).and_then(clean_org)
}

/// What a key check found.
#[derive(Clone, Debug, PartialEq)]
pub enum KeyCheck {
    /// Accepted: the organization to read usage for.
    Accepted(String),
    /// Refused (401/403), or no organization in the answer.
    Refused,
    /// No answer, or a server error: not the key's fault, nothing stored.
    Failed(String),
}

/// The check script's output -> the verdict.
pub fn parse_key_check(out: &str) -> KeyCheck {
    let mut v = KeyCheck::Failed("no output".into());
    for line in out.lines().map(|l| l.trim_end_matches('\r')) {
        if line.starts_with("KERR|") {
            v = KeyCheck::Failed("could not decrypt".into());
        } else if let Some(m) = line.strip_prefix("KNET|") {
            v = KeyCheck::Failed(m.chars().take(80).collect());
        } else if let Some(rest) = line.strip_prefix("KHTTP|") {
            let (code, _) = http_parts(rest);
            v = if matches!(code, 401 | 403) { KeyCheck::Refused } else { KeyCheck::Failed(format!("HTTP {code}")) };
        } else if let Some(body) = line.strip_prefix("KBODY|") {
            v = match json::parse(body).as_ref().and_then(pick_org) {
                Some(org) => KeyCheck::Accepted(org),
                None => KeyCheck::Refused,
            };
        }
    }
    v
}

static KEY_BUSY: AtomicBool = AtomicBool::new(false);
static KEY_DONE: Mutex<Option<KeyCheck>> = Mutex::new(None);

/// Check `key` with one request (claude.ai's organization list) on a short-lived thread:
/// it is encrypted to `session.new.bin` first and the check script decrypts it itself.
/// `WM_USAGE_KEY` follows; then [`finish_key_check`]. The key's bytes are wiped here.
/// False when a check is already running or the key couldn't be encrypted.
pub fn check_key(hwnd: isize, key: String) -> bool {
    let mut bytes = key.into_bytes();
    let sealed = protect(&bytes);
    bytes.iter_mut().for_each(|b| *b = 0);
    let Some(sealed) = sealed else { return false };
    if KEY_BUSY.swap(true, Ordering::SeqCst) {
        return false;
    }
    let pending = pending_path();
    if std::fs::write(&pending, sealed).is_err() {
        KEY_BUSY.store(false, Ordering::SeqCst);
        return false;
    }
    run_key_check(hwnd, pending);
    true
}

/// T9: check the key already in `session.bin` again, to pick the organization when
/// `usage_org` was lost (a build without the add-ons rewrote config.ini). The encrypted
/// file is copied to `session.new.bin` as is: no clipboard, and the key is never decrypted
/// in Nock. Same check, same `WM_USAGE_KEY` and [`finish_key_check`] as a pasted key; a
/// refused key leaves `session.bin` alone. False when there is no key or a check is running.
pub fn recheck_stored_key(hwnd: isize) -> bool {
    if !has_key() || KEY_BUSY.swap(true, Ordering::SeqCst) {
        return false;
    }
    let pending = pending_path();
    if std::fs::copy(key_path(), &pending).is_err() {
        KEY_BUSY.store(false, Ordering::SeqCst);
        return false;
    }
    run_key_check(hwnd, pending);
    true
}

/// The check itself, on a short-lived thread (KEY_BUSY is already set).
fn run_key_check(hwnd: isize, pending: std::path::PathBuf) {
    std::thread::spawn(move || {
        let s = format!("{}K 'https://claude.ai/api/organizations' '' {}\n", script_head(), ps_quote(&pending.to_string_lossy()));
        let out = crate::sys::powershell(&s).unwrap_or_default();
        *KEY_DONE.lock().unwrap() = Some(parse_key_check(&out));
        KEY_BUSY.store(false, Ordering::SeqCst);
        post(hwnd, WM_USAGE_KEY);
    });
}

/// T9: should start-up check the stored key again to pick the organization?
pub fn needs_org_recovery(org: &str, has_key: bool) -> bool {
    has_key && clean_org(org).is_none()
}

/// Take the check's verdict in: an accepted key's file becomes `session.bin`, any other
/// is deleted. Returns the verdict (None if there was none waiting).
pub fn finish_key_check() -> Option<KeyCheck> {
    let v = KEY_DONE.lock().unwrap().take()?;
    let pending = pending_path();
    match &v {
        KeyCheck::Accepted(_) => {
            if std::fs::rename(&pending, key_path()).is_err() {
                let _ = std::fs::remove_file(&pending);
                return Some(KeyCheck::Failed("could not store the key".into()));
            }
        }
        _ => {
            let _ = std::fs::remove_file(&pending);
        }
    }
    Some(v)
}

/// DPAPI (current Windows user) with Nock's entropy.
pub fn protect(data: &[u8]) -> Option<Vec<u8>> {
    dpapi(data, true)
}

pub fn unprotect(data: &[u8]) -> Option<Vec<u8>> {
    dpapi(data, false)
}

fn dpapi(data: &[u8], seal: bool) -> Option<Vec<u8>> {
    use windows::Win32::Foundation::{LocalFree, HLOCAL};
    use windows::Win32::Security::Cryptography::{CryptProtectData, CryptUnprotectData, CRYPTPROTECT_UI_FORBIDDEN, CRYPT_INTEGER_BLOB};
    let input = CRYPT_INTEGER_BLOB { cbData: data.len() as u32, pbData: data.as_ptr() as *mut u8 };
    let ent = CRYPT_INTEGER_BLOB { cbData: ENTROPY.len() as u32, pbData: ENTROPY.as_ptr() as *mut u8 };
    let mut out = CRYPT_INTEGER_BLOB::default();
    unsafe {
        let r = if seal {
            CryptProtectData(&input, windows::core::PCWSTR::null(), Some(&ent), None, None, CRYPTPROTECT_UI_FORBIDDEN, &mut out)
        } else {
            CryptUnprotectData(&input, None, Some(&ent), None, None, CRYPTPROTECT_UI_FORBIDDEN, &mut out)
        };
        r.ok()?;
        let v = std::slice::from_raw_parts(out.pbData, out.cbData as usize).to_vec();
        let _ = LocalFree(Some(HLOCAL(out.pbData as _)));
        Some(v)
    }
}

/// The parts of the response the UI shows. An answer of the right shape with no limits in it
/// gives a snapshot with no limits ("No usage data yet"); None when it isn't a usage answer.
pub fn parse_body(j: &Json, now: i64) -> Option<UsageSnapshot> {
    let usage_shaped = j.get("limits").and_then(Json::arr).is_some() || j.get("five_hour").is_some() || j.get("seven_day").is_some();
    let mut limits: Vec<Limit> = j.get("limits").and_then(Json::arr).unwrap_or(&[]).iter().filter_map(parse_limit).collect();
    if limits.is_empty() {
        // older answer shape: only the 5-hour and 7-day windows
        for (key, kind, group) in [("five_hour", "session", "session"), ("seven_day", "weekly_all", "weekly")] {
            if let Some(w) = j.get(key) {
                if let Some(p) = w.get("utilization").and_then(Json::num) {
                    let resets_at = w.get("resets_at").and_then(Json::str).and_then(parse_iso);
                    limits.push(Limit { kind: kind.into(), group: group.into(), name: kind_name(kind).into(), percent: p as f32, resets_at, severity: String::new() });
                }
            }
        }
    }
    if limits.is_empty() && !usage_shaped {
        return None;
    }
    let products = j
        .get("seven_day_breakdown")
        .and_then(|b| b.get("rows"))
        .and_then(Json::arr)
        .unwrap_or(&[])
        .iter()
        .filter_map(|r| {
            Some(Product {
                name: r.get("display_name").and_then(Json::str).or_else(|| r.get("key").and_then(Json::str))?.to_string(),
                percent: r.get("percent").and_then(Json::num)? as f32,
                percent_of_limit: r.get("percent_of_limit").and_then(Json::num).unwrap_or(0.0) as f32,
            })
        })
        .collect();
    let plan = ["plan", "plan_name", "subscription_type"].iter().find_map(|k| j.get(k).and_then(Json::str)).map(str::to_string);
    Some(UsageSnapshot { limits, products, plan, fetched_at: now, source: Source::ClaudeCode })
}

fn parse_limit(l: &Json) -> Option<Limit> {
    let percent = l.get("percent").or_else(|| l.get("utilization")).and_then(Json::num)? as f32;
    let kind = l.get("kind").and_then(Json::str).unwrap_or("").to_string();
    let group = l.get("group").and_then(Json::str).unwrap_or("").to_string();
    let scope = l.get("scope");
    let scoped = |k: &str| {
        let m = scope.and_then(|s| s.get(k))?;
        m.get("display_name").and_then(Json::str).or_else(|| m.get("id").and_then(Json::str)).filter(|s| !s.is_empty())
    };
    let name = scoped("model").or_else(|| scoped("surface")).unwrap_or_else(|| kind_name(&kind)).to_string();
    Some(Limit {
        name,
        percent,
        resets_at: l.get("resets_at").and_then(Json::str).and_then(parse_iso),
        severity: l.get("severity").and_then(Json::str).unwrap_or("").to_string(),
        kind,
        group,
    })
}

/// A readable name for an unscoped limit.
fn kind_name(kind: &str) -> &str {
    match kind {
        "session" | "five_hour" => "5-hour",
        "weekly_all" | "seven_day" => "Weekly",
        k => k,
    }
}

/// "max" + "default_claude_max_5x" -> "Max 5x"; "pro" + "" -> "Pro".
pub fn plan_name(kind: &str, tier: &str) -> Option<String> {
    let kind = kind.trim();
    let mut c = kind.chars();
    let first = c.next()?;
    let mut name: String = first.to_uppercase().chain(c).collect();
    if let Some(m) = tier.trim().rsplit('_').next().filter(|t| t.len() > 1 && t.ends_with('x') && t[..t.len() - 1].chars().all(|d| d.is_ascii_digit())) {
        name = format!("{name} {m}");
    }
    Some(name)
}

// ---------------------------------------------------------------- time

pub fn now_utc() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0)
}

/// `2026-12-03T11:59:59.982545+00:00` (or `...Z`) -> UTC epoch seconds.
pub fn parse_iso(s: &str) -> Option<i64> {
    let s = s.trim();
    let b = s.as_bytes();
    if b.len() < 19 || b[4] != b'-' || b[7] != b'-' || !matches!(b[10], b'T' | b't' | b' ') || b[13] != b':' || b[16] != b':' {
        return None;
    }
    let n = |a: usize, z: usize| s.get(a..z)?.parse::<i64>().ok();
    let (y, mo, d, h, mi, sec) = (n(0, 4)?, n(5, 7)?, n(8, 10)?, n(11, 13)?, n(14, 16)?, n(17, 19)?);
    if !(1..=12).contains(&mo) || !(1..=31).contains(&d) || h > 23 || mi > 59 || sec > 60 {
        return None;
    }
    let mut rest = s.get(19..)?;
    if let Some(r) = rest.strip_prefix('.') {
        rest = r.trim_start_matches(|c: char| c.is_ascii_digit());
    }
    let off = match rest {
        "Z" | "z" | "" => 0,
        r if r.len() == 6 && r.is_ascii() && (r.starts_with('+') || r.starts_with('-')) && &r[3..4] == ":" => {
            let v = r[1..3].parse::<i64>().ok()? * 3600 + r[4..6].parse::<i64>().ok()? * 60;
            if r.starts_with('-') { -v } else { v }
        }
        _ => return None,
    };
    Some(crate::cal::days_from_civil(y, mo, d) * 86400 + h * 3600 + mi * 60 + sec - off)
}

/// How long a limit's window is, from its group/kind. None if unknown.
pub fn window_secs(l: &Limit) -> Option<i64> {
    match (l.group.as_str(), l.kind.as_str()) {
        ("session", _) | (_, "session" | "five_hour") => Some(5 * 3600),
        ("weekly", _) | (_, "weekly_all" | "weekly_scoped" | "seven_day") => Some(7 * 86400),
        (_, k) if k.starts_with("seven_day") || k.starts_with("weekly") => Some(7 * 86400),
        _ => None,
    }
}

/// How much of the window has gone, 0 to 1.
pub fn elapsed_frac(l: &Limit, now: i64) -> Option<f32> {
    let win = window_secs(l)?;
    let left = (l.resets_at? - now).clamp(0, win);
    Some(1.0 - left as f32 / win as f32)
}

/// Usage against time: 1.0 = on track to end the window at exactly 100%, 2.0 = twice as fast.
pub fn pace(l: &Limit, now: i64) -> Option<f32> {
    let e = elapsed_frac(l, now)?;
    (e >= MIN_FORECAST_ELAPSED).then(|| l.percent / 100.0 / e)
}

/// Where the window ends (percent) if usage keeps the pace it has had so far.
/// For a weekly limit this is the end-of-week forecast. Not capped at 100.
pub fn forecast(l: &Limit, now: i64) -> Option<f32> {
    let e = elapsed_frac(l, now)?;
    (e >= MIN_FORECAST_ELAPSED).then(|| l.percent / e)
}

/// Time left until a reset: "53m", "5h 12m", "4d 22h", or "resetting..." once it has passed.
pub fn countdown(resets_at: i64, now: i64) -> String {
    let left = resets_at - now;
    if left <= 0 {
        return "resetting...".into();
    }
    let m = left / 60;
    if m == 0 {
        "<1m".into()
    } else if m < 60 {
        format!("{m}m")
    } else if m < 24 * 60 {
        format!("{}h {}m", m / 60, m % 60)
    } else {
        format!("{}d {}h", m / 1440, (m % 1440) / 60)
    }
}

/// Local weekday and 24-hour time of a UTC instant: "Thu 14:00". `offset` = local - UTC, seconds.
pub fn local_day_time(utc: i64, offset: i64) -> String {
    let t = utc + offset;
    let days = t.div_euclid(86400);
    let secs = t.rem_euclid(86400);
    const DAYS: [&str; 7] = ["Thu", "Fri", "Sat", "Sun", "Mon", "Tue", "Wed"]; // 1970-01-01 was a Thursday
    format!("{} {:02}:{:02}", DAYS[days.rem_euclid(7) as usize], secs / 3600, (secs % 3600) / 60)
}

/// The same in this PC's time zone, with the daylight-saving rule of that date.
pub fn reset_local(utc: i64) -> String {
    local_day_time(utc, local_offset_at(utc))
}

/// Local - UTC (seconds) at the instant `utc`, in this PC's time zone, using Windows' rules for
/// that date (so a reset after a daylight-saving change shows its real local time).
pub fn local_offset_at(utc: i64) -> i64 {
    use windows::Win32::System::Time::{GetDynamicTimeZoneInformation, DYNAMIC_TIME_ZONE_INFORMATION};
    let mut z = DYNAMIC_TIME_ZONE_INFORMATION::default();
    unsafe {
        GetDynamicTimeZoneInformation(&mut z);
    }
    offset_in_zone(utc, &z).unwrap_or_else(|| crate::cal::now().1)
}

/// Local - UTC (seconds) at `utc` in the zone `z` (Windows' own conversion for that date).
fn offset_in_zone(utc: i64, z: &windows::Win32::System::Time::DYNAMIC_TIME_ZONE_INFORMATION) -> Option<i64> {
    use windows::Win32::Foundation::SYSTEMTIME;
    use windows::Win32::System::Time::SystemTimeToTzSpecificLocalTimeEx;
    let (y, m, d) = civil_from_days(utc.div_euclid(86400));
    let s = utc.rem_euclid(86400);
    let st = SYSTEMTIME {
        wYear: u16::try_from(y).ok()?,
        wMonth: m as u16,
        wDay: d as u16,
        wHour: (s / 3600) as u16,
        wMinute: (s % 3600 / 60) as u16,
        wSecond: (s % 60) as u16,
        ..Default::default()
    };
    let mut local = SYSTEMTIME::default();
    unsafe { SystemTimeToTzSpecificLocalTimeEx(Some(z), &st, &mut local).ok()? };
    let back = crate::cal::days_from_civil(local.wYear as i64, local.wMonth as i64, local.wDay as i64) * 86400
        + local.wHour as i64 * 3600
        + local.wMinute as i64 * 60
        + local.wSecond as i64;
    Some(back - utc)
}

/// Days since 1970-01-01 -> (year, month, day). (H. Hinnant's algorithm.)
fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (yoe + era * 400 + i64::from(m <= 2), m, d)
}

/// One line for the debug log: every limit with %, reset, countdown and forecast. No secrets.
/// `offset(utc)` = local - UTC at that instant (`local_offset_at` in the app).
pub fn summary(s: &UsageSnapshot, now: i64, offset: impl Fn(i64) -> i64) -> String {
    let limits: Vec<String> = s
        .limits
        .iter()
        .map(|l| {
            let reset = l.resets_at.map_or("no reset".into(), |r| format!("resets {} (in {})", local_day_time(r, offset(r)), countdown(r, now)));
            let fc = forecast(l, now).map_or(String::new(), |f| format!(" forecast {f:.0}%"));
            format!("{} {:.0}% {reset}{fc}", l.name, l.percent)
        })
        .collect();
    let products: Vec<String> = s.products.iter().map(|p| format!("{} {:.0}%", p.name, p.percent)).collect();
    format!("source={} plan={} | {} | products: {}", if s.source == Source::SessionKey { "key" } else { "claude-code" }, s.plan.as_deref().unwrap_or("?"), limits.join(" | "), products.join(", "))
}

/// Debug log, only when `NOCK_USAGE_TRACE` names a file. Never given a secret.
pub fn trace(what: &str) {
    use std::io::Write;
    static PATH: std::sync::OnceLock<Option<std::path::PathBuf>> = std::sync::OnceLock::new();
    let Some(p) = PATH.get_or_init(|| std::env::var_os("NOCK_USAGE_TRACE").map(Into::into)) else { return };
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(p) {
        let _ = writeln!(f, "{} {what}", now_utc());
    }
}

// ------------------------------------------------------------ bar view
//
// What the top-bar item shows, worked out from `Usage` alone so it can be unit tested.
// `bar.rs` only paints a `BarView`.

/// How close the highest limit is to running out.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Level {
    Normal,
    /// At or over `usage_warn`.
    Close,
    /// At or over `usage_crit`.
    Crit,
}

pub fn level(percent: f32, warn: u8, crit: u8) -> Level {
    if percent >= crit as f32 {
        Level::Crit
    } else if percent >= warn as f32 {
        Level::Close
    } else {
        Level::Normal
    }
}

/// The short name on the bar: "5h", "Wk", else the limit's own name ("Fable").
pub fn short_name(l: &Limit) -> String {
    match l.kind.as_str() {
        "session" | "five_hour" => "5h".into(),
        "weekly_all" | "seven_day" => "Wk".into(),
        _ => l.name.clone(),
    }
}

/// The limit closest to running out: the highest percent, the first in server order on a tie.
pub fn top_limit(s: &UsageSnapshot) -> Option<&Limit> {
    s.limits.iter().fold(None, |best: Option<&Limit>, l| match best {
        Some(b) if b.percent >= l.percent => Some(b),
        _ => Some(l),
    })
}

/// The two limits the text and bar styles show: the 5-hour and the all-models weekly one,
/// else the first two in server order.
pub fn main_pair(s: &UsageSnapshot) -> Vec<&Limit> {
    let find = |kinds: &[&str]| s.limits.iter().find(|l| kinds.contains(&l.kind.as_str()));
    let pair: Vec<&Limit> = [find(&["session", "five_hour"]), find(&["weekly_all", "seven_day"])].into_iter().flatten().collect();
    if pair.len() == 2 {
        pair
    } else {
        s.limits.iter().take(2).collect()
    }
}

/// "resets in 20m", "resetting...", or "not started" for a window with no reset time yet.
pub fn reset_text(l: &Limit, now: i64) -> String {
    match l.resets_at {
        None => "not started".into(),
        Some(r) if r <= now => "resetting...".into(),
        Some(r) => format!("resets in {}", countdown(r, now)),
    }
}

/// What sits inside the chip besides its text.
#[derive(Clone, Debug, PartialEq)]
pub enum Shape {
    /// Text only (style a, style d, and every style in the critical state).
    Text,
    /// Style b: a label and a fill fraction (0 to 1) per bar; `true` = that limit is at warn or over.
    Bars(Vec<(String, f32, bool)>),
    /// Style c: one ring per limit, each followed by its text ("5h 24%", "▲ Wk 74%", "5h –").
    Rings(Vec<RingItem>),
}

/// One ring of style c.
#[derive(Clone, Debug, PartialEq)]
pub struct RingItem {
    /// "5h 24%", "▲ Wk 74%", or without labels "24%"; "5h –" for a window that ended.
    pub text: String,
    /// Fill, 0 to 1 (0 for an ended window).
    pub frac: f32,
    /// At warn or over: the ring and its text turn amber.
    pub warm: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct BarView {
    pub level: Level,
    /// Any stale reason: grey italic with " ?", whatever the level.
    pub stale: bool,
    /// "▲ " (close), "! " (critical) or "".
    pub prefix: String,
    /// The main text ("5h 29% · Wk 41%"); empty for the bar style.
    pub text: String,
    /// " ?" when stale, else "".
    pub suffix: String,
    pub shape: Shape,
    /// Shorter text-only forms, longest first, tried in turn when the full item doesn't fit
    /// ("! 5h 93% · 20m", "! 5h 93%", "! 93%"). Prefix and suffix included.
    pub shorter: Vec<String>,
    /// With per-model limits on: the same item with 5-hour and weekly only, tried before any
    /// shorter form when this one doesn't fit (narrow screens drop the per-model limits first).
    pub fewer: Option<Box<BarView>>,
}

impl BarView {
    /// Everything that is drawn as text, in order.
    pub fn label(&self) -> String {
        format!("{}{}{}", self.prefix, self.text, self.suffix)
    }

    /// The `i`th shorter form as a text-only view of its own.
    fn short_form(&self, i: usize) -> Option<BarView> {
        let text = self.shorter.get(i)?.clone();
        Some(BarView { prefix: String::new(), text, suffix: String::new(), shape: Shape::Text, shorter: Vec::new(), fewer: None, ..self.clone() })
    }
}

/// The first form of `v` that fits `room`: itself, then (per-model limits on) the 5-hour and
/// weekly item and its forms, else each shorter form. None when even the shortest doesn't,
/// and the item is left out.
pub fn fit(v: &BarView, room: f32, width: impl Fn(&BarView) -> f32) -> Option<BarView> {
    if width(v) <= room {
        return Some(v.clone());
    }
    if let Some(f) = &v.fewer {
        return fit(f, room, width);
    }
    (0..v.shorter.len()).filter_map(|i| v.short_form(i)).find(|f| width(f) <= room)
}

/// The bar item for `style` (0 off, 1 to 4 = a to d), or None when nothing is shown:
/// style off, style d while every limit is under `warn`, or no data and nothing failed yet.
/// `models`: the text and bar styles show every limit in server order ("5h 11% · Wk 53% ·
/// Fable 11%"), with the 5-hour and weekly item as the narrower fallback.
/// Style c narrows in steps: every ring, then 5-hour and weekly only, then rings without
/// labels ("◔ 24%  ◔ 57%"), then the text forms.
pub fn bar_view(u: &Usage, style: u8, warn: u8, crit: u8, now: i64, models: bool) -> Option<BarView> {
    let mut base = bar_view_of(u, style, warn, crit, now, false, true)?;
    if matches!(base.shape, Shape::Rings(_)) {
        if let Some(bare) = bar_view_of(u, style, warn, crit, now, false, false) {
            base.shorter = Vec::new();
            base.fewer = Some(Box::new(bare));
        }
    }
    if !models || !matches!(style, 1..=3) {
        return Some(base);
    }
    match bar_view_of(u, style, warn, crit, now, true, true) {
        Some(all) if all.shape != base.shape || all.text != base.text => Some(BarView { shorter: Vec::new(), fewer: Some(Box::new(base)), ..all }),
        _ => Some(base),
    }
}

/// The 5-hour and weekly limits, or with `all` every limit in server order.
pub fn shown_limits(s: &UsageSnapshot, all: bool) -> Vec<&Limit> {
    if all { s.limits.iter().collect() } else { main_pair(s) }
}

fn bar_view_of(u: &Usage, style: u8, warn: u8, crit: u8, now: i64, all: bool, labels: bool) -> Option<BarView> {
    if style == 0 || style > 4 {
        return None;
    }
    let stale = u.stale(now).is_some();
    // stale for over an hour: the age goes after the "?"
    let suffix = match (&u.snap, stale) {
        (Some(s), true) if now - s.fetched_at > CHIP_AGE_SECS => format!(" ? {}", age_short(s.fetched_at, now)),
        (_, true) => " ?".to_string(),
        _ => String::new(),
    };
    let Some(s) = u.snap.as_ref().filter(|s| !s.limits.is_empty()) else {
        // nothing to show yet; after a failure say so (except in "only when close")
        return (u.error.is_some() && style != 4).then(|| BarView { level: Level::Normal, stale: true, prefix: String::new(), text: "Usage".into(), suffix: " ?".into(), shape: Shape::Text, shorter: Vec::new(), fewer: None });
    };
    let gone = |l: &Limit| ended(l, stale, now);
    let pct_only = |l: &Limit| if gone(l) { DASH.to_string() } else { format!("{:.0}%", l.percent.max(0.0)) };
    let pct = |l: &Limit| format!("{} {}", short_name(l), pct_only(l));
    // the level comes from the windows still running; an ended one's percent is from the old window
    let live = UsageSnapshot { limits: s.limits.iter().filter(|l| !gone(l)).cloned().collect(), ..Default::default() };
    let Some(top) = top_limit(&live).and_then(|t| s.limits.iter().find(|l| *l == t)) else {
        // every window ended: dashes only, and nothing at all in "only when close"
        let text = shown_limits(s, all).iter().map(|l| pct(l)).collect::<Vec<_>>().join(" \u{00B7} ");
        let first = main_pair(s).first().map(|l| pct(l)).unwrap_or_default();
        return (style != 4).then(|| BarView { level: Level::Normal, stale, prefix: String::new(), text, suffix: suffix.clone(), shape: Shape::Text, shorter: vec![format!("{first}{suffix}")], fewer: None });
    };
    let lv = level(top.percent, warn, crit);
    // the time part, long and short: "resets in 20m" / "20m"; "not started" has no short form
    let (when_long, when_short) = match top.resets_at {
        Some(r) if r > now => (reset_text(top, now), Some(countdown(r, now))),
        _ => (reset_text(top, now), None),
    };
    let prefix = match lv {
        Level::Crit => "! ",
        Level::Close => "▲ ",
        Level::Normal => "",
    };
    // shorter forms, each with the prefix and the stale suffix
    let forms = |parts: Vec<String>| -> Vec<String> {
        let mut out: Vec<String> = Vec::new();
        for p in parts {
            let f = format!("{prefix}{p}{suffix}");
            if !out.contains(&f) {
                out.push(f);
            }
        }
        out
    };
    // warning forms for the highest limit: "5h 93% · 20m", "5h 93%", "93%"
    let warn_forms = |with_time: bool| {
        let mut v = Vec::new();
        if with_time {
            if let Some(w) = &when_short {
                v.push(format!("{} · {w}", pct(top)));
            }
        }
        v.push(pct(top));
        v.push(pct_only(top));
        forms(v)
    };
    let view = |text: String, shape: Shape, shorter: Vec<String>| Some(BarView { level: lv, stale, prefix: prefix.into(), text, suffix: suffix.clone(), shape, shorter, fewer: None });

    // critical: one loud chip in every style
    if lv == Level::Crit {
        return view(format!("{} · {when_long}", pct(top)), Shape::Text, warn_forms(true));
    }
    let pair = shown_limits(s, all);
    let pair_text = || {
        let mut parts: Vec<String> = pair.iter().map(|l| pct(l)).collect();
        if lv == Level::Close && !pair.iter().any(|l| std::ptr::eq(*l, top)) {
            parts.push(pct(top));
        }
        parts.join(" · ")
    };
    // normal: "5h 29%" then "29%" (the first of the pair)
    let normal_forms = |first: &Limit| forms(vec![pct(first), pct_only(first)]);
    match style {
        1 if lv == Level::Close => view(pair_text(), Shape::Text, warn_forms(false)),
        1 => view(pair_text(), Shape::Text, normal_forms(pair[0])),
        2 => {
            let bars = pair
                .iter()
                .map(|l| if gone(l) { (short_name(l), 0.0, false) } else { (short_name(l), (l.percent / 100.0).clamp(0.0, 1.0), level(l.percent, warn, crit) != Level::Normal) })
                .collect();
            // too narrow for the bars: the text forms of style a
            let mut shorter = forms(vec![pair_text()]);
            shorter.extend(if lv == Level::Close { warn_forms(false) } else { normal_forms(pair[0]) });
            shorter.dedup();
            view(String::new(), Shape::Bars(bars), shorter)
        }
        3 => {
            // one ring per limit; the warning marks go on each ring's own text
            let items: Vec<RingItem> = pair
                .iter()
                .map(|l| {
                    let lvl = if gone(l) { Level::Normal } else { level(l.percent, warn, crit) };
                    let mark = match lvl {
                        Level::Crit => "! ",
                        Level::Close => "▲ ",
                        Level::Normal => "",
                    };
                    let text = if labels { format!("{mark}{}", pct(l)) } else { format!("{mark}{}", pct_only(l)) };
                    let frac = if gone(l) { 0.0 } else { (l.percent / 100.0).clamp(0.0, 1.0) };
                    RingItem { text, frac, warm: lvl != Level::Normal }
                })
                .collect();
            let text = items.iter().map(|i| format!("\u{25D4} {}", i.text)).collect::<Vec<_>>().join("  ");
            // too narrow for rings: the text forms of style a
            let mut shorter = forms(vec![main_pair(s).iter().map(|l| pct(l)).collect::<Vec<_>>().join(" · ")]);
            shorter.extend(if lv == Level::Close { warn_forms(false) } else { normal_forms(main_pair(s)[0]) });
            shorter.dedup();
            Some(BarView { level: lv, stale, prefix: String::new(), text, suffix: suffix.clone(), shape: Shape::Rings(items), shorter, fewer: None })
        }
        _ => (lv == Level::Close).then(|| BarView { level: lv, stale, prefix: prefix.into(), text: format!("{} · {when_long}", pct(top)), suffix: suffix.clone(), shape: Shape::Text, shorter: warn_forms(true), fewer: None }),
    }
}

/// "updated just now", "updated 1 min ago", "updated 14 min ago", "updated 2 h ago".
pub fn updated_text(fetched_at: i64, now: i64) -> String {
    let m = (now - fetched_at).max(0) / 60;
    match m {
        0 => "updated just now".into(),
        1..=119 => format!("updated {m} min ago"),
        _ => format!("updated {} h ago", m / 60),
    }
}

/// The tooltip's lines for a stale state, one per source that failed: the Claude Code
/// sign-in's (left out when there is none on this PC and a key was tried), then the key's.
pub fn stale_lines(r: StaleReason, key: Option<StaleReason>) -> Vec<String> {
    let Some(k) = key else { return vec![stale_text(r)] };
    let mut v = Vec::new();
    if r != StaleReason::Missing {
        v.push(stale_text(r));
    }
    v.push(
        match k {
            StaleReason::Expired | StaleReason::Rejected => "Session key expired: paste a new one",
            StaleReason::Missing => "Session key unreadable: paste it again",
            StaleReason::Network => "Session key: no connection to claude.ai",
            StaleReason::RateLimited | StaleReason::Server => "Session key: server busy, retrying",
            StaleReason::Old => "Session key not tried",
        }
        .into(),
    );
    v
}

/// The tooltip's explanation of a stale reason.
pub fn stale_text(r: StaleReason) -> String {
    match r {
        StaleReason::Expired => "Sign-in expired: run Claude Code to renew",
        StaleReason::Missing => "No Claude Code sign-in on this PC",
        StaleReason::Network => "No connection to Claude",
        StaleReason::RateLimited => "Rate-limited: trying again later",
        StaleReason::Server => "Server error: trying again later",
        StaleReason::Rejected => "Claude refused the request",
        StaleReason::Old => "Not updated for over 10 minutes",
    }
    .into()
}

/// Both sources failed (the key is only tried after the Claude Code sign-in gave nothing).
pub fn key_hint(cc: StaleReason, key: StaleReason) -> String {
    let refused = matches!(key, StaleReason::Expired | StaleReason::Rejected);
    let cc_part = match cc {
        StaleReason::Missing => None,
        StaleReason::Expired => Some("Claude Code sign-in expired"),
        _ => Some("Claude Code sign-in failed"),
    };
    let key_part = match key {
        StaleReason::Expired | StaleReason::Rejected => "session key expired",
        StaleReason::Missing => "session key unreadable",
        StaleReason::Network => "session key: no connection",
        StaleReason::RateLimited | StaleReason::Server => "session key: server busy",
        StaleReason::Old => "session key not tried",
    };
    match (cc_part, refused) {
        (None, true) => "Session key expired: paste a new one (tray \u{203A} Claude usage)".into(),
        (Some(_), true) => "Sign-in and session key expired: run Claude Code or paste a new key".into(),
        (None, false) => upper_first(key_part),
        (Some(c), false) => format!("{c}, {key_part}"),
    }
}

fn upper_first(s: &str) -> String {
    let mut c = s.chars();
    c.next().map(|f| f.to_uppercase().chain(c).collect()).unwrap_or_default()
}

// ------------------------------------------------------------ stale data
//
// When the data is stale it may be hours old. A window that reset in the meantime has a
// percent that belongs to the old window, so it shows "–" instead (no fill, no countdown).

/// Data older than this gets its age on the bar chip ("5h 0% · Wk 50% ? 15h").
pub const CHIP_AGE_SECS: i64 = 3600;
/// What an ended window says in place of its reset time.
pub const ENDED_TEXT: &str = "window ended, waiting for new data";
/// The same, short, for the tooltip's narrow column.
pub const ENDED_SHORT: &str = "window ended";
/// The percent of an ended window.
pub const DASH: &str = "\u{2013}";

/// Did this limit's window end while the data is stale? Then its percent is from the old window.
pub fn ended(l: &Limit, stale: bool, now: i64) -> bool {
    stale && l.resets_at.is_some_and(|r| r <= now)
}

/// The data's age for the chip: "40m", "15h", "2d".
pub fn age_short(fetched_at: i64, now: i64) -> String {
    let m = (now - fetched_at).max(0) / 60;
    match m {
        0..=59 => format!("{m}m"),
        60..=2879 => format!("{}h", m / 60),
        _ => format!("{}d", m / 1440),
    }
}

/// The data's age in words: "under a minute ago", "14 min ago", "15 h ago", "2 d ago".
pub fn age_long(fetched_at: i64, now: i64) -> String {
    let m = (now - fetched_at).max(0) / 60;
    match m {
        0 => "under a minute ago".into(),
        1..=119 => format!("{m} min ago"),
        120..=2879 => format!("{} h ago", m / 60),
        _ => format!("{} d ago", m / 1440),
    }
}

/// The stale bar on the Usage tab: "? Data from 15 h ago · Run Claude Code once to refresh the
/// sign-in", or "? No data yet · ..." before the first answer.
pub fn stale_banner(r: StaleReason, key: Option<StaleReason>, fetched_at: Option<i64>, now: i64) -> String {
    let hint = match (r, key) {
        (_, Some(k)) => key_hint(r, k),
        // the age is already in the bar
        (StaleReason::Old, None) => "Waiting for the next update".to_string(),
        _ => stale_hint(r, fetched_at, now),
    };
    match fetched_at {
        Some(t) => format!("? Data from {} \u{00B7} {hint}", age_long(t, now)),
        None => format!("? No data yet \u{00B7} {hint}"),
    }
}

// ------------------------------------------------------------ tab view
//
// The Usage tab, worked out from `Usage` alone so it can be unit tested. `ui.rs` paints it.

/// One meter on the Usage tab: one `limits[]` entry.
#[derive(Clone, Debug, PartialEq)]
pub struct Meter {
    /// "5-hour session", "Weekly, all models", "Weekly, Fable".
    pub name: String,
    /// "29%", "▲ 74%", "! 93%".
    pub pct: String,
    /// Bar fill, 0 to 1.
    pub frac: f32,
    pub level: Level,
    /// Where an even pace would be now (0 to 1); None without a reset time.
    pub tick: Option<f32>,
    /// "resets in 2d 23h · Thu 14:00", "not started" or "resetting...".
    pub reset: String,
    /// Only under the all-models weekly meter: "at this pace you end the week at ~73%".
    pub forecast: Option<String>,
}

/// The tab's name for a limit.
pub fn meter_name(l: &Limit) -> String {
    match l.kind.as_str() {
        "session" | "five_hour" => "5-hour session".into(),
        "weekly_all" | "seven_day" => "Weekly, all models".into(),
        _ if l.group == "weekly" || l.kind.starts_with("weekly") || l.kind.starts_with("seven_day") => format!("Weekly, {}", l.name),
        _ => l.name.clone(),
    }
}

/// The forecast line, for the all-models weekly limit only, and only once it has a reset
/// time and enough of the week has gone to say anything.
pub fn forecast_line(l: &Limit, now: i64) -> Option<String> {
    if !matches!(l.kind.as_str(), "weekly_all" | "seven_day") || l.resets_at.is_none() {
        return None;
    }
    forecast(l, now).map(|f| format!("at this pace you end the week at ~{f:.0}%"))
}

/// Every limit as a meter, in server order. `offset(utc)` = local - UTC at that instant.
/// With `stale` data, a window that has reset since shows "–", no fill, no tick, no countdown.
pub fn meters(s: &UsageSnapshot, warn: u8, crit: u8, now: i64, stale: bool, offset: impl Fn(i64) -> i64) -> Vec<Meter> {
    s.limits
        .iter()
        .map(|l| {
            if ended(l, stale, now) {
                return Meter { name: meter_name(l), pct: DASH.into(), frac: 0.0, level: Level::Normal, tick: None, reset: ENDED_TEXT.into(), forecast: None };
            }
            let lv = level(l.percent, warn, crit);
            let mark = match lv {
                Level::Crit => "! ",
                Level::Close => "▲ ",
                Level::Normal => "",
            };
            let reset = match l.resets_at {
                None => "not started".to_string(),
                Some(r) if r <= now => "resetting...".to_string(),
                Some(r) => format!("resets in {} · {}", countdown(r, now), local_day_time(r, offset(r))),
            };
            Meter {
                name: meter_name(l),
                pct: format!("{mark}{:.0}%", l.percent.max(0.0)),
                frac: (l.percent / 100.0).clamp(0.0, 1.0),
                level: lv,
                tick: l.resets_at.and_then(|_| elapsed_frac(l, now)),
                reset,
                forecast: forecast_line(l, now),
            }
        })
        .collect()
}

/// The product rows worth a line: those that round to at least 1%. Empty = hide the section.
pub fn shown_products(s: &UsageSnapshot) -> Vec<&Product> {
    s.products.iter().filter(|p| p.percent >= 0.5).collect()
}

/// The Usage tab's one-line hint for a stale reason.
pub fn stale_hint(r: StaleReason, fetched_at: Option<i64>, now: i64) -> String {
    match r {
        StaleReason::Expired | StaleReason::Missing => "Run Claude Code once to refresh the sign-in".into(),
        StaleReason::Network => "No connection".into(),
        StaleReason::RateLimited | StaleReason::Server => "Claude's server is busy, retrying".into(),
        StaleReason::Rejected => "Claude refused the request".into(),
        StaleReason::Old => match fetched_at {
            Some(t) => format!("Last update {} min ago", ((now - t).max(0)) / 60),
            None => "Not updated yet".into(),
        },
    }
}

/// The tab header: "Claude · Max 5x" (or "Claude" without a plan).
pub fn tab_title(s: Option<&UsageSnapshot>) -> String {
    match s.and_then(|s| s.plan.as_deref()) {
        Some(p) => format!("Claude · {p}"),
        None => "Claude".into(),
    }
}

// --------------------------------------------------------- debug fixture

/// Debug builds and tests only: a made-up state for screenshots and checks, by name:
/// `normal`, `close`, `crit`, `stale`, `notstarted`, `scoped` (a model limit is the highest),
/// `nodata` (a failure before any data), `keysource` (fresh, read with the session key),
/// `bothfail` (sign-in and session key both expired). Set `NOCK_USAGE_FIXTURE=<name>` to start
/// Nock with it (no fetching then).
#[cfg(any(debug_assertions, test))]
pub fn fixture(name: &str, now: i64) -> Option<Usage> {
    let lim = |kind: &str, group: &str, name: &str, percent: f32, left: Option<i64>| Limit {
        kind: kind.into(),
        group: group.into(),
        name: name.into(),
        percent,
        resets_at: left.map(|l| now + l),
        severity: "normal".into(),
    };
    let (h5, h5_left, model) = match name {
        "normal" | "stale" => (29.0, Some(2 * 3600 + 10 * 60), 4.0),
        // the numbers of the U7 brief: "5h 11% · Wk 53% · Fable 11%"
        "keysource" | "bothfail" => (11.0, Some(3 * 3600 + 5 * 60), 11.0),
        // fetched 15 h ago, the sign-in expired since; the 5-hour window reset meanwhile
        "stale15h" => (34.0, Some(2 * 3600 + 10 * 60 - 15 * 3600), 4.0),
        "close" => (74.0, Some(40 * 60), 4.0),
        "crit" => (93.0, Some(20 * 60), 4.0),
        "notstarted" => (0.0, None, 4.0),
        "scoped" => (29.0, Some(2 * 3600 + 10 * 60), 78.0),
        "nodata" => {
            return Some(Usage { error: Some(StaleReason::Missing), ..Default::default() });
        }
        // a good answer with no limits in it
        "empty" => {
            let snap = UsageSnapshot { limits: Vec::new(), products: Vec::new(), plan: Some("Max 5x".into()), fetched_at: now - 60, source: Source::ClaudeCode };
            return Some(Usage { snap: Some(snap), ..Default::default() });
        }
        // every product at 0%: the split section is hidden
        "zerosplit" => (29.0, Some(2 * 3600 + 10 * 60), 4.0),
        _ => return None,
    };
    let week = 2 * 86400 + 23 * 3600;
    let snap = UsageSnapshot {
        limits: vec![
            lim("session", "session", "5-hour", h5, h5_left),
            lim("weekly_all", "weekly", "Weekly", match name { "stale15h" => 50.0, "keysource" | "bothfail" => 53.0, _ => 41.0 }, Some(week)),
            lim("weekly_scoped", "weekly", "Fable", model, Some(week)),
        ],
        products: vec![
            Product { name: "Claude Code".into(), percent: 21.0, percent_of_limit: 9.0 },
            Product { name: "Chats".into(), percent: 0.0, percent_of_limit: 0.0 },
            Product { name: "Cowork".into(), percent: 79.0, percent_of_limit: 32.0 },
            Product { name: "Other".into(), percent: 0.0, percent_of_limit: 0.0 },
        ],
        plan: Some("Max 5x".into()),
        fetched_at: now - match name { "stale15h" => 15 * 3600, "bothfail" => 40 * 60, _ => 3 * 60 },
        source: if matches!(name, "keysource" | "bothfail") { Source::SessionKey } else { Source::ClaudeCode },
    };
    let mut snap = snap;
    if name == "zerosplit" {
        for p in &mut snap.products {
            p.percent = 0.0;
        }
    }
    let error = matches!(name, "stale" | "stale15h" | "bothfail").then_some(StaleReason::Expired);
    let key_error = (name == "bothfail").then_some(StaleReason::Expired);
    Some(Usage { snap: Some(snap), error, key_error, ..Default::default() })
}

// ------------------------------------------------------------------ tests

#[cfg(test)]
mod tests {
    use super::*;

    /// T9: start-up re-checks the stored key only when the organization is missing.
    #[test]
    fn org_recovery_only_when_the_org_is_lost() {
        assert!(needs_org_recovery("", true));
        assert!(needs_org_recovery("not-a-uuid", true));
        assert!(!needs_org_recovery("", false), "no session.bin: nothing to check");
        assert!(!needs_org_recovery("aaaaaaaa-0000-4000-8000-000000000001", true));
    }

    /// T9: the re-check works from the encrypted file only: no clipboard, no decryption in Nock.
    #[test]
    fn org_recovery_never_touches_the_clipboard_or_the_plain_key() {
        let src = include_str!("usage.rs");
        let start = src.find("pub fn recheck_stored_key").unwrap();
        // the function ends at the first `}` in column 0 (works with \n and \r\n checkouts)
        let end = start + src[start..].find("\n}").unwrap();
        let body = &src[start..end];
        for banned in ["clipboard", "unprotect", "parse_session_key", "trace("] {
            assert!(!body.contains(banned), "recheck_stored_key uses {banned}");
        }
    }

    /// A real response recorded on 2026-11-30 (no org or account ids in it).
    const RECORDED: &str = include_str!("testdata/usage_response.json");
    /// 2026-11-30 12:11:45 UTC, when it was recorded.
    const AT: i64 = 1_796_040_705;

    fn snap() -> UsageSnapshot {
        parse_body(&json::parse(RECORDED).unwrap(), AT).unwrap()
    }

    #[test]
    fn parses_the_recorded_response() {
        let s = snap();
        let got: Vec<(&str, &str, f32)> = s.limits.iter().map(|l| (l.kind.as_str(), l.name.as_str(), l.percent)).collect();
        assert_eq!(got, [("session", "5-hour", 34.0), ("weekly_all", "Weekly", 42.0), ("weekly_scoped", "Fable", 4.0)]);
        assert_eq!(s.limits[0].resets_at, parse_iso("2026-11-30T12:29:59+00:00"));
        assert_eq!(s.limits[1].resets_at, parse_iso("2026-12-03T11:59:59Z"));
        assert_eq!(s.limits[1].group, "weekly");
        assert_eq!(s.limits[0].severity, "normal");
        let p: Vec<(&str, f32, f32)> = s.products.iter().map(|p| (p.name.as_str(), p.percent, p.percent_of_limit)).collect();
        assert_eq!(p, [("Claude Code", 20.0, 8.0), ("Chats", 0.0, 0.0), ("Cowork", 80.0, 34.0), ("Other", 0.0, 0.0)]);
        assert_eq!(s.plan, None, "the response itself has no plan name");
        assert_eq!(s.fetched_at, AT);
    }

    #[test]
    fn limits_keep_server_order_and_any_new_model() {
        let body = r#"{"limits":[
            {"kind":"weekly_scoped","group":"weekly","percent":7,"resets_at":"2026-12-03T12:00:00Z","scope":{"model":{"id":"x","display_name":"Opus"}}},
            {"kind":"weekly_scoped","group":"weekly","percent":3,"resets_at":null,"scope":{"model":{"id":"brand-new","display_name":null}}},
            {"kind":"weekly_scoped","group":"weekly","percent":1,"scope":{"model":null,"surface":{"display_name":"Cowork"}}},
            {"kind":"session","group":"session","percent":12.5,"resets_at":"2026-11-30T15:00:00Z"},
            {"kind":"no_percent"}]}"#;
        let s = parse_body(&json::parse(body).unwrap(), AT).unwrap();
        let names: Vec<&str> = s.limits.iter().map(|l| l.name.as_str()).collect();
        assert_eq!(names, ["Opus", "brand-new", "Cowork", "5-hour"]);
        assert_eq!(s.limits[1].resets_at, None);
        assert_eq!(s.limits[3].percent, 12.5);
    }

    #[test]
    fn falls_back_to_the_old_shape() {
        let body = r#"{"five_hour":{"utilization":10.0,"resets_at":"2026-11-30T15:00:00+00:00"},"seven_day":{"utilization":20.0,"resets_at":null},"limits":null}"#;
        let s = parse_body(&json::parse(body).unwrap(), AT).unwrap();
        assert_eq!(s.limits.iter().map(|l| (l.name.as_str(), l.percent)).collect::<Vec<_>>(), [("5-hour", 10.0), ("Weekly", 20.0)]);
        // an empty limits[] is a usage answer with nothing in it, not a refusal
        assert_eq!(parse_body(&json::parse(r#"{"limits":[]}"#).unwrap(), AT).map(|s| s.limits.len()), Some(0));
        assert_eq!(parse_body(&json::parse(r#"{"something":"else"}"#).unwrap(), AT), None);
    }

    #[test]
    fn script_output_success() {
        let out = format!("PLAN|max|default_claude_max_5x\r\nBODY|{}", RECORDED.trim());
        let f = parse_output(&out, AT);
        assert_eq!(f.plan.as_deref(), Some("Max 5x"));
        let mut u = Usage::default();
        u.apply(f, AT);
        let s = u.snap.as_ref().unwrap();
        assert_eq!(s.plan.as_deref(), Some("Max 5x"));
        assert_eq!(s.limits.len(), 3);
        assert_eq!(u.stale(AT), None);
    }

    #[test]
    fn script_output_failures() {
        let reason = |out: &str| parse_output(out, AT).result.unwrap_err();
        assert_eq!(reason("ERR|missing").reason, StaleReason::Missing);
        assert_eq!(reason("PLAN|max|x\nERR|expired").reason, StaleReason::Expired);
        assert_eq!(reason("PLAN|max|x\nHTTP|401|").reason, StaleReason::Expired);
        let r = reason("PLAN|max|x\nHTTP|429|30");
        assert_eq!((r.reason, r.status, r.retry_after), (StaleReason::RateLimited, Some(429), Some(30)));
        assert_eq!(reason("HTTP|503|").reason, StaleReason::Server);
        assert_eq!(reason("HTTP|403|").reason, StaleReason::Rejected);
        assert_eq!(reason("NET|The remote name could not be resolved").reason, StaleReason::Network);
        assert_eq!(reason("").reason, StaleReason::Network);
        assert_eq!(reason("BODY|{not json").reason, StaleReason::Rejected);
    }

    #[test]
    fn failures_keep_the_last_good_data() {
        let mut u = Usage::default();
        u.apply(Fetched { plan: None, result: Ok(snap()) }, AT);
        for r in [StaleReason::Expired, StaleReason::Missing, StaleReason::Network] {
            u.apply(Fetched { plan: None, result: Err(Failure { reason: r, status: None, retry_after: None, detail: String::new(), key: None }) }, AT + 60);
            assert_eq!(u.snap.as_ref().unwrap().limits[1].percent, 42.0);
            assert_eq!(u.stale(AT + 60), Some(r));
            assert!(u.may_fetch(AT + 60), "{r:?} must not back off");
        }
        u.apply(Fetched { plan: None, result: Ok(snap()) }, AT + 120);
        assert_eq!(u.stale(AT + 120), None);
    }

    #[test]
    fn old_data_is_stale_after_ten_minutes() {
        let mut u = Usage::default();
        assert_eq!(u.stale(AT), None);
        u.apply(Fetched { plan: None, result: Ok(snap()) }, AT);
        assert_eq!(u.stale(AT + STALE_SECS), None);
        assert_eq!(u.stale(AT + STALE_SECS + 1), Some(StaleReason::Old));
    }

    #[test]
    fn backs_off_on_429_and_5xx() {
        let fail = |reason, retry_after| Fetched { plan: None, result: Err(Failure { key: None, reason, status: None, retry_after, detail: String::new() }) };
        let mut u = Usage::default();
        // Retry-After wins
        u.apply(fail(StaleReason::RateLimited, Some(300)), AT);
        assert!(!u.may_fetch(AT + 299));
        assert!(u.may_fetch(AT + 300));
        // without it: 4, 8, 16 min... (poll interval doubled per failure), capped at 30 min
        let mut u = Usage::default();
        let mut waits = Vec::new();
        for _ in 0..6 {
            u.apply(fail(StaleReason::Server, None), AT);
            waits.push(u.backoff_until - AT);
        }
        assert_eq!(waits, [240, 480, 960, 1800, 1800, 1800]);
        // a huge Retry-After is capped too
        u.apply(fail(StaleReason::RateLimited, Some(86_400)), AT);
        assert_eq!(u.backoff_until - AT, 1800);
        // success clears it
        u.apply(Fetched { plan: None, result: Ok(snap()) }, AT);
        assert!(u.may_fetch(AT));
    }

    #[test]
    fn iso_times() {
        assert_eq!(parse_iso("1970-01-01T00:00:00Z"), Some(0));
        assert_eq!(parse_iso("2026-12-03T11:59:59.982545+00:00"), Some(1_796_299_199));
        assert_eq!(parse_iso("2026-12-03T13:59:59+02:00"), Some(1_796_299_199));
        assert_eq!(parse_iso("2026-12-03T06:59:59-05:00"), Some(1_796_299_199));
        for bad in ["", "2026-12-03", "2026-13-03T00:00:00Z", "2026-12-03T00:00:00+0200", "yesterday"] {
            assert_eq!(parse_iso(bad), None, "{bad:?}");
        }
    }

    #[test]
    fn countdown_boundaries() {
        let at = |secs: i64| countdown(AT + secs, AT);
        assert_eq!(at(59 * 60), "59m");
        assert_eq!(at(59 * 60 + 59), "59m");
        assert_eq!(at(3600), "1h 0m");
        assert_eq!(at(5 * 3600 + 12 * 60), "5h 12m");
        assert_eq!(at(23 * 3600 + 59 * 60), "23h 59m");
        assert_eq!(at(86_400), "1d 0h");
        assert_eq!(at(4 * 86_400 + 22 * 3600 + 59 * 60), "4d 22h");
        assert_eq!(at(30), "<1m");
        assert_eq!(at(0), "resetting...");
        assert_eq!(at(-120), "resetting...");
    }

    #[test]
    fn local_day_and_time() {
        let thu_noon_utc = parse_iso("2026-12-03T12:00:00Z").unwrap();
        assert_eq!(local_day_time(thu_noon_utc, 2 * 3600), "Thu 14:00");
        assert_eq!(local_day_time(thu_noon_utc, 0), "Thu 12:00");
        assert_eq!(local_day_time(thu_noon_utc, 12 * 3600 + 5 * 60), "Fri 00:05");
        assert_eq!(local_day_time(thu_noon_utc, -13 * 3600), "Wed 23:00");
        assert_eq!(local_day_time(parse_iso("2026-11-30T12:29:59Z").unwrap(), 2 * 3600), "Mon 14:29");
    }

    #[test]
    fn pace_and_forecast() {
        let weekly = |percent: f32, left: i64| Limit { kind: "weekly_all".into(), group: "weekly".into(), name: "Weekly".into(), percent, resets_at: Some(AT + left), severity: String::new() };
        let day = 86_400;
        // half the week gone, 50% used: on track, ends at 100%
        let l = weekly(50.0, 7 * day / 2);
        assert_eq!(elapsed_frac(&l, AT), Some(0.5));
        assert_eq!(pace(&l, AT), Some(1.0));
        assert_eq!(forecast(&l, AT), Some(100.0));
        // 4 of 7 days gone, 42% used: 73.5% by the end of the week
        let l = weekly(42.0, 3 * day);
        assert!((forecast(&l, AT).unwrap() - 73.5).abs() < 0.01);
        assert!((pace(&l, AT).unwrap() - 0.735).abs() < 0.001);
        // too early to say
        assert_eq!(forecast(&weekly(5.0, 7 * day - 60), AT), None);
        // a reset already passed: the whole window has gone
        assert_eq!(elapsed_frac(&weekly(90.0, -10), AT), Some(1.0));
        // 5-hour window: 2.5 h gone
        let s = Limit { kind: "session".into(), group: "session".into(), name: "5-hour".into(), percent: 30.0, resets_at: Some(AT + 9000), severity: String::new() };
        assert_eq!(forecast(&s, AT), Some(60.0));
        // unknown window or no reset: no forecast
        assert_eq!(forecast(&Limit { kind: "x".into(), group: "y".into(), ..s.clone() }, AT), None);
        assert_eq!(forecast(&Limit { resets_at: None, ..s }, AT), None);
    }

    #[test]
    fn plan_names() {
        assert_eq!(plan_name("max", "default_claude_max_5x").as_deref(), Some("Max 5x"));
        assert_eq!(plan_name("max", "default_claude_max_20x").as_deref(), Some("Max 20x"));
        assert_eq!(plan_name("pro", "default_claude_pro").as_deref(), Some("Pro"));
        assert_eq!(plan_name("", "x"), None);
    }

    #[test]
    fn the_script_holds_no_secret_and_reads_the_file_itself() {
        let s = script(None);
        assert!(s.contains(".credentials.json"));
        assert!(s.contains("'User-Agent'='Nock/"));
        assert!(!s.contains("claude-cli") && !s.contains("x-app"), "never pose as Claude Code");
        assert!(s.contains("oauth-2025-04-20") && s.contains("2023-06-01"));
        assert!(!s.to_lowercase().contains("refresh"), "never refresh the token");
        assert!(s.contains("$o=$null") && s.contains("$h=$null"));
    }

    /// Live: the real fetch thread, script, parse and state, against the real server with this
    /// PC's Claude Code sign-in. Run with `cargo test live_usage -- --ignored --nocapture`
    /// (set `NOCK_USAGE_TRACE` to a file to also get the debug log line).
    #[test]
    #[ignore]
    fn live_usage() {
        // the session key too when one is stored for real (`NOCK_USAGE_ORG` names its organization)
        let key = std::env::var("NOCK_USAGE_ORG").ok().and_then(|o| key_setup(&o));
        assert!(fetch(0, key), "a fetch was already running");
        let f = (0..300).find_map(|_| take().or_else(|| { std::thread::sleep(std::time::Duration::from_millis(100)); None })).expect("no result in 30 s");
        let now = now_utc();
        let mut u = Usage::default();
        let failure = f.result.as_ref().err().cloned();
        u.apply(f, now);
        let line = match (failure, &u.snap) {
            (None, Some(s)) => format!("ok {}", summary(s, now, local_offset_at)),
            (e, _) => format!("fail {e:?}"),
        };
        trace(&line);
        println!("{line}");
        assert!(u.snap.is_some(), "{line}");
    }

    #[test]
    fn summary_line_has_numbers_and_no_secrets() {
        let mut s = snap();
        s.plan = Some("Max 5x".into());
        let line = summary(&s, AT, |_| 2 * 3600);
        assert!(line.contains("plan=Max 5x"));
        assert!(line.contains("5-hour 34% resets Mon 14:29 (in 18m)"), "{line}");
        assert!(line.contains("Weekly 42% resets Thu 13:59 (in 2d 23h)"), "{line}");
        assert!(line.contains("Fable 4%"), "{line}");
        assert!(line.contains("Cowork 80%"), "{line}");
    }

    // ---------------------------------------------------------- bar view

    fn lim(kind: &str, name: &str, percent: f32, left: Option<i64>) -> Limit {
        let group = if kind == "session" { "session" } else { "weekly" };
        Limit { kind: kind.into(), group: group.into(), name: name.into(), percent, resets_at: left.map(|l| AT + l), severity: String::new() }
    }

    fn usage(limits: Vec<Limit>) -> Usage {
        Usage { snap: Some(UsageSnapshot { limits, products: vec![], plan: None, fetched_at: AT, source: Source::ClaudeCode }), ..Default::default() }
    }

    fn std3(h5: f32, wk: f32, model: f32) -> Usage {
        usage(vec![lim("session", "5-hour", h5, Some(20 * 60)), lim("weekly_all", "Weekly", wk, Some(3 * 86400)), lim("weekly_scoped", "Fable", model, Some(3 * 86400))])
    }

    #[test]
    fn level_thresholds() {
        assert_eq!(level(69.9, 70, 90), Level::Normal);
        assert_eq!(level(70.0, 70, 90), Level::Close);
        assert_eq!(level(89.9, 70, 90), Level::Close);
        assert_eq!(level(90.0, 70, 90), Level::Crit);
        assert_eq!(level(150.0, 70, 90), Level::Crit);
        // custom thresholds from config.ini
        assert_eq!(level(50.0, 50, 80), Level::Close);
        assert_eq!(level(80.0, 50, 80), Level::Crit);
        // warn above crit: crit still wins
        assert_eq!(level(85.0, 95, 80), Level::Crit);
    }

    #[test]
    fn the_highest_limit_drives_the_state() {
        let u = std3(10.0, 20.0, 75.0);
        let s = u.snap.as_ref().unwrap();
        assert_eq!(top_limit(s).unwrap().name, "Fable");
        // a model limit over warn makes every style "close", even though 5h and Wk are low
        for style in 1..=4 {
            assert_eq!(bar_view(&u, style, 70, 90, AT, false).unwrap().level, Level::Close, "style {style}");
        }
        // text style names the culprit when it isn't one of the two shown
        assert_eq!(bar_view(&u, 1, 70, 90, AT, false).unwrap().label(), "▲ 5h 10% · Wk 20% · Fable 75%");
        // a tie goes to the first in server order
        let t = std3(50.0, 50.0, 10.0);
        assert_eq!(top_limit(t.snap.as_ref().unwrap()).unwrap().kind, "session");
    }

    #[test]
    fn each_style_normal() {
        let u = std3(29.0, 41.0, 4.0);
        assert_eq!(bar_view(&u, 0, 70, 90, AT, false), None);
        let a = bar_view(&u, 1, 70, 90, AT, false).unwrap();
        assert_eq!((a.label(), a.level, a.stale), ("5h 29% · Wk 41%".into(), Level::Normal, false));
        let b = bar_view(&u, 2, 70, 90, AT, false).unwrap();
        assert_eq!(b.label(), "");
        assert_eq!(b.shape, Shape::Bars(vec![("5h".into(), 0.29, false), ("Wk".into(), 0.41, false)]));
        let c = bar_view(&u, 3, 70, 90, AT, false).unwrap();
        assert_eq!(c.label(), "◔ 5h 29%  ◔ Wk 41%");
        assert_eq!(c.shape, Shape::Rings(vec![RingItem { text: "5h 29%".into(), frac: 0.29, warm: false }, RingItem { text: "Wk 41%".into(), frac: 0.41, warm: false }]));
        assert_eq!(bar_view(&u, 4, 70, 90, AT, false), None, "style d hides below warn");
    }

    #[test]
    fn each_style_close() {
        let u = std3(74.0, 41.0, 4.0);
        assert_eq!(bar_view(&u, 1, 70, 90, AT, false).unwrap().label(), "▲ 5h 74% · Wk 41%");
        let b = bar_view(&u, 2, 70, 90, AT, false).unwrap();
        assert_eq!(b.prefix, "▲ ");
        assert_eq!(b.shape, Shape::Bars(vec![("5h".into(), 0.74, true), ("Wk".into(), 0.41, false)]));
        let c = bar_view(&u, 3, 70, 90, AT, false).unwrap();
        assert_eq!(c.label(), "◔ ▲ 5h 74%  ◔ Wk 41%");
        assert_eq!((c.level, c.prefix.as_str()), (Level::Close, ""), "the mark is on the ring's own text");
        assert_eq!(bar_view(&u, 4, 70, 90, AT, false).unwrap().label(), "▲ 5h 74% · resets in 20m");
    }

    #[test]
    fn every_style_is_the_same_chip_when_critical() {
        let u = std3(93.0, 41.0, 4.0);
        for style in 1..=4 {
            let v = bar_view(&u, style, 70, 90, AT, false).unwrap();
            assert_eq!((v.level, v.label(), v.shape), (Level::Crit, "! 5h 93% · resets in 20m".into(), Shape::Text), "style {style}");
        }
        let w = std3(10.0, 95.0, 4.0);
        assert_eq!(bar_view(&w, 1, 70, 90, AT, false).unwrap().label(), "! Wk 95% · resets in 3d 0h");
    }

    #[test]
    fn a_window_that_has_not_started() {
        // right after a 5-hour reset the server sends 0% and resets_at null
        let u = usage(vec![lim("session", "5-hour", 0.0, None), lim("weekly_all", "Weekly", 41.0, Some(3 * 86400))]);
        assert_eq!(reset_text(&u.snap.as_ref().unwrap().limits[0], AT), "not started");
        assert_eq!(bar_view(&u, 1, 70, 90, AT, false).unwrap().label(), "5h 0% · Wk 41%");
        // a limit with no reset time can still be the highest; it never shows a countdown
        let v = usage(vec![lim("weekly_all", "Weekly", 95.0, None)]);
        assert_eq!(bar_view(&v, 4, 70, 90, AT, false).unwrap().label(), "! Wk 95% · not started");
        assert_eq!(forecast(&v.snap.as_ref().unwrap().limits[0], AT), None);
        // a reset in the past
        let p = usage(vec![lim("session", "5-hour", 91.0, Some(-5))]);
        assert_eq!(bar_view(&p, 1, 70, 90, AT, false).unwrap().label(), "! 5h 91% · resetting...");
    }

    #[test]
    fn stale_overrides_colour_but_keeps_the_warning_symbol() {
        for (h5, lv) in [(29.0, Level::Normal), (74.0, Level::Close), (93.0, Level::Crit)] {
            let mut u = std3(h5, 41.0, 4.0);
            u.error = Some(StaleReason::Expired);
            let v = bar_view(&u, 1, 70, 90, AT, false).unwrap();
            assert!(v.stale, "{lv:?}");
            assert_eq!(v.level, lv, "the level is kept so the symbol stays");
            assert!(v.label().ends_with(" ?"), "{}", v.label());
        }
        // old data (10 min + 1 s) is stale too
        let u = std3(29.0, 41.0, 4.0);
        assert!(!bar_view(&u, 1, 70, 90, AT + STALE_SECS, false).unwrap().stale);
        assert!(bar_view(&u, 1, 70, 90, AT + STALE_SECS + 1, false).unwrap().stale);
        // style d stays hidden when stale but nothing is close
        let mut q = std3(29.0, 41.0, 4.0);
        q.error = Some(StaleReason::Network);
        assert_eq!(bar_view(&q, 4, 70, 90, AT, false), None);
    }

    #[test]
    fn no_data_yet() {
        let u = Usage::default();
        for style in 1..=4 {
            assert_eq!(bar_view(&u, style, 70, 90, AT, false), None, "nothing before the first answer");
        }
        let f = Usage { error: Some(StaleReason::Missing), ..Default::default() };
        let v = bar_view(&f, 1, 70, 90, AT, false).unwrap();
        assert_eq!((v.label(), v.stale), ("Usage ?".into(), true));
        assert_eq!(bar_view(&f, 4, 70, 90, AT, false), None);
    }

    #[test]
    fn short_names_and_pairs() {
        assert_eq!(short_name(&lim("session", "5-hour", 1.0, None)), "5h");
        assert_eq!(short_name(&lim("weekly_all", "Weekly", 1.0, None)), "Wk");
        assert_eq!(short_name(&lim("weekly_scoped", "Fable", 1.0, None)), "Fable");
        // no 5-hour limit: the first two in server order
        let u = usage(vec![lim("weekly_scoped", "Fable", 5.0, None), lim("weekly_all", "Weekly", 9.0, None), lim("weekly_scoped", "Opus", 1.0, None)]);
        let names: Vec<String> = main_pair(u.snap.as_ref().unwrap()).iter().map(|l| short_name(l)).collect();
        assert_eq!(names, ["Fable", "Wk"]);
    }

    #[test]
    fn updated_and_stale_texts() {
        assert_eq!(updated_text(AT, AT + 30), "updated just now");
        assert_eq!(updated_text(AT, AT + 60), "updated 1 min ago");
        assert_eq!(updated_text(AT, AT + 14 * 60 + 59), "updated 14 min ago");
        assert_eq!(updated_text(AT, AT + 3 * 3600), "updated 3 h ago");
        for r in [StaleReason::Expired, StaleReason::Missing, StaleReason::Network, StaleReason::RateLimited, StaleReason::Server, StaleReason::Rejected, StaleReason::Old] {
            assert!(!stale_text(r).is_empty());
        }
    }

    #[test]
    fn fixtures_cover_every_state() {
        let lv = |n: &str| {
            let u = fixture(n, AT).unwrap();
            bar_view(&u, 1, 70, 90, AT, false).map(|v| (v.level, v.stale))
        };
        assert_eq!(lv("normal"), Some((Level::Normal, false)));
        assert_eq!(lv("close"), Some((Level::Close, false)));
        assert_eq!(lv("crit"), Some((Level::Crit, false)));
        assert_eq!(lv("stale"), Some((Level::Normal, true)));
        assert_eq!(lv("notstarted"), Some((Level::Normal, false)));
        assert_eq!(lv("scoped"), Some((Level::Close, false)));
        assert_eq!(lv("nodata"), Some((Level::Normal, true)));
        assert_eq!(lv("empty"), None, "no limits: no chip");
        assert_eq!(lv("zerosplit"), Some((Level::Normal, false)));
        assert!(shown_products(fixture("zerosplit", AT).unwrap().snap.as_ref().unwrap()).is_empty());
        assert_eq!(shown_products(fixture("normal", AT).unwrap().snap.as_ref().unwrap()).len(), 2);
        assert!(fixture("nope", AT).is_none());
    }

    // ------------------------------------------------- shortening (U3 C1)

    fn steps(v: &BarView) -> Vec<String> {
        std::iter::once(v.label()).chain(v.shorter.iter().cloned()).collect()
    }

    #[test]
    fn critical_shortens_step_by_step() {
        let v = bar_view(&std3(93.0, 41.0, 4.0), 1, 70, 90, AT, false).unwrap();
        assert_eq!(steps(&v), ["! 5h 93% · resets in 20m", "! 5h 93% · 20m", "! 5h 93%", "! 93%"]);
        // the same in every style
        for style in 2..=4 {
            assert_eq!(steps(&bar_view(&std3(93.0, 41.0, 4.0), style, 70, 90, AT, false).unwrap()), steps(&v), "style {style}");
        }
        // no reset time: no time step
        let n = usage(vec![lim("weekly_all", "Weekly", 95.0, None)]);
        assert_eq!(steps(&bar_view(&n, 1, 70, 90, AT, false).unwrap()), ["! Wk 95% · not started", "! Wk 95%", "! 95%"]);
    }

    #[test]
    fn close_and_normal_shorten_step_by_step() {
        assert_eq!(steps(&bar_view(&std3(74.0, 41.0, 4.0), 1, 70, 90, AT, false).unwrap()), ["▲ 5h 74% · Wk 41%", "▲ 5h 74%", "▲ 74%"]);
        assert_eq!(steps(&bar_view(&std3(29.0, 41.0, 4.0), 1, 70, 90, AT, false).unwrap()), ["5h 29% · Wk 41%", "5h 29%", "29%"]);
        // style d (close): with its countdown first
        assert_eq!(steps(&bar_view(&std3(74.0, 41.0, 4.0), 4, 70, 90, AT, false).unwrap()), ["▲ 5h 74% · resets in 20m", "▲ 5h 74% · 20m", "▲ 5h 74%", "▲ 74%"]);
        // bars and ring fall back to text
        let b = bar_view(&std3(29.0, 41.0, 4.0), 2, 70, 90, AT, false).unwrap();
        assert_eq!(b.shorter, ["5h 29% · Wk 41%", "5h 29%", "29%"]);
        // rings: without labels first, then the text forms
        let c = bar_view(&std3(29.0, 41.0, 4.0), 3, 70, 90, AT, false).unwrap();
        let bare = c.fewer.as_deref().unwrap();
        assert_eq!(bare.label(), "◔ 29%  ◔ 41%");
        assert_eq!(bare.shorter, ["5h 29% · Wk 41%", "5h 29%", "29%"]);
        // stale keeps its " ?" on every step
        let mut s = std3(93.0, 41.0, 4.0);
        s.error = Some(StaleReason::Network);
        assert_eq!(steps(&bar_view(&s, 1, 70, 90, AT, false).unwrap()), ["! 5h 93% · resets in 20m ?", "! 5h 93% · 20m ?", "! 5h 93% ?", "! 93% ?"]);
    }

    #[test]
    fn fit_picks_the_longest_form_that_fits() {
        // a fake width: 7 px a character plus 16 px of padding
        let w = |v: &BarView| v.label().chars().count() as f32 * 7.0 + 16.0;
        let v = bar_view(&std3(93.0, 41.0, 4.0), 1, 70, 90, AT, false).unwrap();
        let pick = |room: f32| fit(&v, room, w).map(|f| f.label());
        assert_eq!(pick(1000.0).as_deref(), Some("! 5h 93% · resets in 20m"));
        assert_eq!(pick(w(&v) - 1.0).as_deref(), Some("! 5h 93% · 20m"));
        assert_eq!(pick(14.0 * 7.0 + 16.0).as_deref(), Some("! 5h 93% · 20m"));
        assert_eq!(pick(14.0 * 7.0 + 15.0).as_deref(), Some("! 5h 93%"));
        assert_eq!(pick(5.0 * 7.0 + 16.0).as_deref(), Some("! 93%"));
        assert_eq!(pick(5.0 * 7.0 + 15.0), None, "below the smallest form it is hidden");
        // a shortened form is plain text, keeps the level and stale flag
        let f = fit(&v, 60.0, w).unwrap();
        assert_eq!((f.shape, f.level, f.stale), (Shape::Text, Level::Crit, false));
    }

    // ------------------------------------------------------ tab view (U3 A)

    #[test]
    fn meters_in_server_order_with_states() {
        let u = std3(74.0, 41.0, 93.0);
        let m = meters(u.snap.as_ref().unwrap(), 70, 90, AT, false, |_| 2 * 3600);
        let got: Vec<(&str, &str, Level)> = m.iter().map(|m| (m.name.as_str(), m.pct.as_str(), m.level)).collect();
        assert_eq!(got, [("5-hour session", "▲ 74%", Level::Close), ("Weekly, all models", "41%", Level::Normal), ("Weekly, Fable", "! 93%", Level::Crit)]);
        assert_eq!(m[0].frac, 0.74);
        // 5-hour window with 20 min left: 3/4... of the way through
        assert!((m[0].tick.unwrap() - (1.0 - 1200.0 / 18000.0)).abs() < 1e-4);
        assert!(m[0].reset.starts_with("resets in 20m · "), "{}", m[0].reset);
        // weekly with 3 days left of 7
        assert!((m[1].tick.unwrap() - 4.0 / 7.0).abs() < 1e-4);
        assert!(m[1].reset.starts_with("resets in 3d 0h · "), "{}", m[1].reset);
    }

    #[test]
    fn meter_without_a_reset_time() {
        let u = usage(vec![lim("session", "5-hour", 0.0, None), lim("weekly_all", "Weekly", 41.0, None)]);
        let m = meters(u.snap.as_ref().unwrap(), 70, 90, AT, false, |_| 0);
        for x in &m {
            assert_eq!(x.reset, "not started");
            assert_eq!(x.tick, None, "no pace tick without a reset time");
            assert_eq!(x.forecast, None, "no forecast without a reset time");
        }
        // a reset already passed
        let p = usage(vec![lim("session", "5-hour", 50.0, Some(-1))]);
        assert_eq!(meters(p.snap.as_ref().unwrap(), 70, 90, AT, false, |_| 0)[0].reset, "resetting...");
    }

    #[test]
    fn forecast_only_under_the_weekly_all_models_meter() {
        let u = std3(29.0, 42.0, 4.0);
        let m = meters(u.snap.as_ref().unwrap(), 70, 90, AT, false, |_| 0);
        assert_eq!(m[0].forecast, None, "not for the 5-hour window");
        assert_eq!(m[2].forecast, None, "not for a single model");
        // 4 of 7 days gone at 42%: 73.5% -> "~74%" (rounded)
        assert_eq!(m[1].forecast.as_deref(), Some("at this pace you end the week at ~74%"));
        // too early in the week: no forecast
        let early = usage(vec![lim("weekly_all", "Weekly", 3.0, Some(7 * 86400 - 600))]);
        assert_eq!(meters(early.snap.as_ref().unwrap(), 70, 90, AT, false, |_| 0)[0].forecast, None);
    }

    #[test]
    fn stale_hint_per_reason() {
        let h = |r| stale_hint(r, Some(AT - 25 * 60), AT);
        assert_eq!(h(StaleReason::Expired), "Run Claude Code once to refresh the sign-in");
        assert_eq!(h(StaleReason::Missing), "Run Claude Code once to refresh the sign-in");
        assert_eq!(h(StaleReason::Network), "No connection");
        assert_eq!(h(StaleReason::RateLimited), "Claude's server is busy, retrying");
        assert_eq!(h(StaleReason::Server), "Claude's server is busy, retrying");
        assert_eq!(h(StaleReason::Rejected), "Claude refused the request");
        assert_eq!(h(StaleReason::Old), "Last update 25 min ago");
        assert_eq!(stale_hint(StaleReason::Old, None, AT), "Not updated yet");
    }

    #[test]
    fn tab_titles_and_names() {
        let mut u = std3(1.0, 1.0, 1.0);
        assert_eq!(tab_title(u.snap.as_ref()), "Claude");
        u.snap.as_mut().unwrap().plan = Some("Max 5x".into());
        assert_eq!(tab_title(u.snap.as_ref()), "Claude · Max 5x");
        assert_eq!(tab_title(None), "Claude");
        assert_eq!(meter_name(&lim("something_new", "Odd", 1.0, None)), "Weekly, Odd", "unknown weekly-group kinds");
        let other = Limit { group: "monthly".into(), ..lim("monthly_x", "Monthly", 1.0, None) };
        assert_eq!(meter_name(&other), "Monthly");
    }

    // ------------------------------------------------------------- U4

    /// A Windows time zone by its key ("Israel Standard Time").
    fn zone(key: &str) -> windows::Win32::System::Time::DYNAMIC_TIME_ZONE_INFORMATION {
        use windows::Win32::System::Time::{EnumDynamicTimeZoneInformation, DYNAMIC_TIME_ZONE_INFORMATION};
        for i in 0.. {
            let mut z = DYNAMIC_TIME_ZONE_INFORMATION::default();
            if unsafe { EnumDynamicTimeZoneInformation(i, &mut z) } != 0 {
                break;
            }
            // the name ends at the first NUL; the rest of the buffer can hold leftovers
            let n = &z.TimeZoneKeyName;
            let name = String::from_utf16_lossy(&n[..n.iter().position(|&c| c == 0).unwrap_or(n.len())]);
            if name == key {
                return z;
            }
        }
        panic!("Windows doesn't know the zone {key}");
    }

    #[test]
    fn reset_times_follow_israel_daylight_saving() {
        let il = zone("Israel Standard Time");
        let at = |iso: &str| {
            let u = parse_iso(iso).unwrap();
            local_day_time(u, offset_in_zone(u, &il).unwrap())
        };
        // DST ends on the last Sunday of October (25 Oct 2026, 02:00): +3 before, +2 after
        assert_eq!(at("2026-10-24T12:00:00Z"), "Sat 15:00");
        assert_eq!(at("2026-10-25T12:00:00Z"), "Sun 14:00");
        // DST starts on the Friday before the last Sunday of March (27 Mar 2026, 02:00)
        assert_eq!(at("2026-03-26T12:00:00Z"), "Thu 14:00");
        assert_eq!(at("2026-03-27T12:00:00Z"), "Fri 15:00");
        // a weekly reset seen from before the October change: the label uses the reset date's
        // offset (+2, 11:00), not today's (+3 would say 12:00)
        let now = parse_iso("2026-10-22T12:00:00Z").unwrap();
        let reset = parse_iso("2026-10-27T09:00:00Z").unwrap();
        assert_eq!(offset_in_zone(now, &il), Some(3 * 3600));
        assert_eq!(local_day_time(reset, offset_in_zone(reset, &il).unwrap()), "Tue 11:00");
        // the countdown is real elapsed time (117 h), unaffected by the clock change
        assert_eq!(countdown(reset, now), "4d 21h");
        // the same through meters(), with the zone's per-date offset
        let u = usage(vec![Limit { resets_at: Some(reset), ..lim("weekly_all", "Weekly", 40.0, None) }]);
        let m = meters(u.snap.as_ref().unwrap(), 70, 90, now, false, |t| offset_in_zone(t, &il).unwrap());
        assert_eq!(m[0].reset, "resets in 4d 21h · Tue 11:00");
    }

    #[test]
    fn civil_dates_round_trip() {
        for days in [-1, 0, 1, 59, 60, 365, 10_957, 20_786, 20_787, 47_482] {
            let (y, m, d) = civil_from_days(days);
            assert_eq!(crate::cal::days_from_civil(y, m as i64, d as i64), days, "{y}-{m}-{d}");
        }
        assert_eq!(civil_from_days(20_787), (2026, 11, 30));
    }

    #[test]
    fn this_pc_offset_is_whole_minutes() {
        let off = local_offset_at(AT);
        assert_eq!(off % 60, 0);
        assert!(off.abs() <= 14 * 3600);
    }

    #[test]
    fn product_rows_at_zero_are_hidden() {
        let mut s = UsageSnapshot { products: vec![], ..Default::default() };
        let p = |n: &str, v: f32| Product { name: n.into(), percent: v, percent_of_limit: 0.0 };
        s.products = vec![p("Claude Code", 22.0), p("Chats", 0.0), p("Cowork", 78.0), p("Other", 0.4)];
        let names: Vec<&str> = shown_products(&s).iter().map(|p| p.name.as_str()).collect();
        assert_eq!(names, ["Claude Code", "Cowork"]);
        s.products = vec![p("Chats", 0.0), p("Other", 0.0)];
        assert!(shown_products(&s).is_empty(), "all at 0%: the section is hidden");
        // the recorded response has two 0% rows
        assert_eq!(shown_products(&snap()).len(), 2);
    }

    #[test]
    fn empty_limits_mean_no_data_and_no_chip() {
        let f = parse_output(r#"PLAN|max|x
BODY|{"five_hour":null,"seven_day":null,"limits":[],"seven_day_breakdown":null}"#, AT);
        let mut u = Usage::default();
        u.apply(f, AT);
        assert_eq!(u.snap.as_ref().map(|s| s.limits.len()), Some(0));
        assert_eq!(u.stale(AT), None, "a good answer, just empty");
        for style in 1..=4 {
            assert_eq!(bar_view(&u, style, 70, 90, AT, false), None, "style {style}: chip hidden");
        }
        assert!(meters(u.snap.as_ref().unwrap(), 70, 90, AT, false, |_| 0).is_empty());
    }

    #[test]
    fn a_limit_over_100_percent() {
        let u = usage(vec![lim("session", "5-hour", 130.0, Some(600)), lim("weekly_all", "Weekly", 40.0, Some(86_400))]);
        let m = meters(u.snap.as_ref().unwrap(), 70, 90, AT, false, |_| 0);
        assert_eq!((m[0].pct.as_str(), m[0].frac, m[0].level), ("! 130%", 1.0, Level::Crit));
        assert_eq!(bar_view(&u, 1, 70, 90, AT, false).unwrap().label(), "! 5h 130% · resets in 10m");
        assert_eq!(bar_view(&u, 3, 70, 90, AT, false).unwrap().shorter.last().map(String::as_str), Some("! 130%"));
    }

    #[test]
    fn an_unknown_limit_is_shown_as_given() {
        let body = r#"{"limits":[
            {"kind":"monthly_tokens","group":"monthly","percent":12,"resets_at":"2026-12-31T00:00:00Z"},
            {"kind":"weekly_scoped","group":"weekly","percent":3,"scope":{"model":{"display_name":"Opus 9"}}}]}"#;
        let s = parse_body(&json::parse(body).unwrap(), AT).unwrap();
        let m = meters(&s, 70, 90, AT, false, |_| 0);
        assert_eq!(m[0].name, "monthly_tokens");
        assert_eq!(m[1].name, "Weekly, Opus 9");
        assert_eq!(short_name(&s.limits[0]), "monthly_tokens");
        assert_eq!(window_secs(&s.limits[0]), None, "an unknown window has no pace tick");
        assert_eq!(m[0].tick, None);
    }

    /// U5: stale for over an hour, the chip says how old the data is.
    #[test]
    fn the_chip_shows_the_age_after_an_hour_stale() {
        // the PM's example: 5-hour window not started, weekly at 50%, data 15 h old
        let mut u = usage(vec![lim("session", "5-hour", 0.0, None), lim("weekly_all", "Weekly", 50.0, Some(3 * 86400))]);
        u.error = Some(StaleReason::Expired);
        assert_eq!(bar_view(&u, 1, 70, 90, AT + 15 * 3600, false).unwrap().label(), "5h 0% · Wk 50% ? 15h");
        // an hour or less: as before
        assert_eq!(bar_view(&u, 1, 70, 90, AT + 59 * 60, false).unwrap().label(), "5h 0% · Wk 50% ?");
        assert_eq!(bar_view(&u, 1, 70, 90, AT + CHIP_AGE_SECS, false).unwrap().label(), "5h 0% · Wk 50% ?");
        assert_eq!(bar_view(&u, 1, 70, 90, AT + CHIP_AGE_SECS + 1, false).unwrap().label(), "5h 0% · Wk 50% ? 1h");
        // every shortened form keeps the age
        let v = bar_view(&u, 1, 70, 90, AT + 15 * 3600, false).unwrap();
        assert!(v.shorter.iter().all(|s| s.ends_with(" ? 15h")), "{:?}", v.shorter);
        // the ring style too, and old data (no failure) the same
        let fresh = usage(vec![lim("session", "5-hour", 0.0, None), lim("weekly_all", "Weekly", 50.0, Some(3 * 86400))]);
        assert_eq!(bar_view(&fresh, 3, 70, 90, AT + 2 * 3600, false).unwrap().label(), "◔ 5h 0%  ◔ Wk 50% ? 2h");
        // not stale: no age, whatever the age
        assert_eq!(bar_view(&fresh, 1, 70, 90, AT + 5 * 60, false).unwrap().label(), "5h 0% · Wk 50%");
        // the age itself
        assert_eq!(age_short(AT - 40 * 60, AT), "40m");
        assert_eq!(age_short(AT - 15 * 3600 - 59 * 60, AT), "15h");
        assert_eq!(age_short(AT - 47 * 3600, AT), "47h");
        assert_eq!(age_short(AT - 48 * 3600, AT), "2d");
        assert_eq!(age_long(AT - 30, AT), "under a minute ago");
        assert_eq!(age_long(AT - 14 * 60, AT), "14 min ago");
        assert_eq!(age_long(AT - 15 * 3600, AT), "15 h ago");
        assert_eq!(age_long(AT - 3 * 86400, AT), "3 d ago");
    }

    /// U5: a window that reset while the data was stale shows "–", no fill, no countdown.
    #[test]
    fn a_window_that_ended_while_stale() {
        // fetched at AT: 5-hour at 95% resetting in 2 h, weekly 50% in 3 days; now 15 h later
        let mut u = usage(vec![lim("session", "5-hour", 95.0, Some(2 * 3600)), lim("weekly_all", "Weekly", 50.0, Some(3 * 86400))]);
        u.error = Some(StaleReason::Expired);
        let now = AT + 15 * 3600;
        let v = bar_view(&u, 1, 70, 90, now, false).unwrap();
        assert_eq!(v.label(), "5h – · Wk 50% ? 15h");
        assert_eq!(v.level, Level::Normal, "the old window's 95% no longer counts");
        // mini bars: the ended one is empty and not amber
        match bar_view(&u, 2, 70, 90, now, false).unwrap().shape {
            Shape::Bars(b) => assert_eq!(b, vec![("5h".to_string(), 0.0, false), ("Wk".to_string(), 0.5, false)]),
            s => panic!("{s:?}"),
        }
        // ring: the highest window still running
        assert_eq!(bar_view(&u, 3, 70, 90, now, false).unwrap().label(), "◔ 5h –  ◔ Wk 50% ? 15h");
        // only when close: nothing is close any more
        assert_eq!(bar_view(&u, 4, 70, 90, now, false), None);
        // the tab
        let m = meters(u.snap.as_ref().unwrap(), 70, 90, now, true, |_| 0);
        assert_eq!((m[0].pct.as_str(), m[0].frac, m[0].tick, m[0].reset.as_str()), ("–", 0.0, None, ENDED_TEXT));
        assert_eq!((m[0].level, m[0].forecast.clone()), (Level::Normal, None));
        assert_eq!(m[1].pct, "50%");
        assert!(m[1].reset.starts_with("resets in 2d 9h"), "{}", m[1].reset);
        // the rule itself: only while stale, only once the reset time has passed
        let s5 = &u.snap.as_ref().unwrap().limits[0];
        assert!(ended(s5, true, AT + 2 * 3600));
        assert!(!ended(s5, true, AT + 2 * 3600 - 1));
        assert!(!ended(s5, false, now), "fresh data: \"resetting...\" as before");
        assert!(!ended(&lim("session", "5-hour", 0.0, None), true, now), "no reset time: never ended");
        // fresh data past a reset keeps the old wording
        let fresh = usage(vec![lim("session", "5-hour", 20.0, Some(-60)), lim("weekly_all", "Weekly", 50.0, Some(3 * 86400))]);
        assert_eq!(meters(fresh.snap.as_ref().unwrap(), 70, 90, AT, false, |_| 0)[0].reset, "resetting...");
        // every window ended: dashes, plain
        let mut all = usage(vec![lim("session", "5-hour", 40.0, Some(3600)), lim("weekly_all", "Weekly", 50.0, Some(7200))]);
        all.error = Some(StaleReason::Network);
        let v = bar_view(&all, 2, 70, 90, AT + 3 * 3600, false).unwrap();
        assert_eq!((v.label(), v.shape, v.level), ("5h – · Wk – ? 3h".to_string(), Shape::Text, Level::Normal));
        assert_eq!(bar_view(&all, 4, 70, 90, AT + 3 * 3600, false), None);
    }

    #[test]
    fn the_stale_bar_text() {
        let b = |r| stale_banner(r, None, Some(AT - 15 * 3600), AT);
        assert_eq!(b(StaleReason::Expired), "? Data from 15 h ago · Run Claude Code once to refresh the sign-in");
        assert_eq!(b(StaleReason::Network), "? Data from 15 h ago · No connection");
        assert_eq!(b(StaleReason::Old), "? Data from 15 h ago · Waiting for the next update");
        assert_eq!(stale_banner(StaleReason::Missing, None, None, AT), "? No data yet · Run Claude Code once to refresh the sign-in");
        // the fixture used for the renders
        let u = fixture("stale15h", AT).unwrap();
        assert_eq!(bar_view(&u, 1, 70, 90, AT, false).unwrap().label(), "5h – · Wk 50% ? 15h");
    }

    // ------------------------------------------------------ U7: session key

    /// A made-up key of the right shape (never a real one).
    fn fake_key() -> String {
        format!("sk-ant-sid01-{}", "TESTONLYtestonly0123456789_-".repeat(3))
    }

    #[test]
    fn the_clipboard_key_is_read_bare_or_from_a_cookie_string() {
        let k = fake_key();
        assert_eq!(parse_session_key(&k).as_deref(), Some(k.as_str()));
        assert_eq!(parse_session_key(&format!("  {k}\r\n")).as_deref(), Some(k.as_str()), "trimmed");
        assert_eq!(parse_session_key(&format!("sessionKey={k}")).as_deref(), Some(k.as_str()));
        assert_eq!(parse_session_key(&format!("sessionKey=\"{k}\"")).as_deref(), Some(k.as_str()), "quoted");
        assert_eq!(parse_session_key(&format!("a=1; sessionKey={k}; lastActiveOrg=x")).as_deref(), Some(k.as_str()), "a whole cookie header");
        assert_eq!(parse_session_key(&format!("Cookie: anthropic-device-id=9; sessionKey={k}")).as_deref(), Some(k.as_str()));
        // not a key: empty or cleared cookie, wrong prefix, too short, odd characters, prose
        for bad in ["", "sessionKey=", "sessionKey=\"\"", "sk-ant-short", "hello world", "https://claude.ai/settings"] {
            assert_eq!(parse_session_key(bad), None, "{bad:?}");
        }
        assert_eq!(parse_session_key(&k.replace("sk-ant-", "sk-xyz-")), None);
        assert_eq!(parse_session_key(&format!("{k}!")), None);
        assert_eq!(parse_session_key(&format!("{k} and more")), None);
    }

    #[test]
    fn organization_ids_are_uuids() {
        assert_eq!(clean_org(" 0F1E2D3C-4b5a-6978-8a9b-0c1d2e3f4a5b ").as_deref(), Some("0f1e2d3c-4b5a-6978-8a9b-0c1d2e3f4a5b"));
        for bad in ["", "x", "0f1e2d3c4b5a69788a9b0c1d2e3f4a5b", "0f1e2d3c-4b5a-6978-8a9b-0c1d2e3f4a5g", "../../etc-4b5a-6978-8a9b-0c1d2e3f4a5b", "0f1e2d3c-4b5a-6978-8a9b-0c1d2e3f4a5b'"] {
            assert_eq!(clean_org(bad), None, "{bad:?}");
        }
    }

    const ORG_A: &str = "aaaaaaaa-0000-4000-8000-000000000001";
    const ORG_B: &str = "bbbbbbbb-0000-4000-8000-000000000002";
    const ORG_C: &str = "cccccccc-0000-4000-8000-000000000003";

    #[test]
    fn the_organization_with_claude_plan_access_is_picked() {
        let pick = |s: &str| pick_org(&json::parse(s).unwrap());
        // the one with chat, even when it is not first
        let s = format!(r#"[{{"uuid":"{ORG_A}","capabilities":["api"]}},{{"uuid":"{ORG_B}","capabilities":["chat","claude_max"],"rate_limit_tier":"default_claude_max_5x"}}]"#);
        assert_eq!(pick(&s).as_deref(), Some(ORG_B));
        // two with chat: the paid one
        let s = format!(r#"[{{"uuid":"{ORG_A}","capabilities":["chat"],"rate_limit_tier":"free"}},{{"uuid":"{ORG_B}","capabilities":["chat"],"rate_limit_tier":"default_claude_pro"}}]"#);
        assert_eq!(pick(&s).as_deref(), Some(ORG_B));
        // equal: the one with more capabilities, then the first
        let s = format!(r#"[{{"uuid":"{ORG_A}","capabilities":["chat"]}},{{"uuid":"{ORG_B}","capabilities":["chat","x"]}},{{"uuid":"{ORG_C}","capabilities":["chat","x"]}}]"#);
        assert_eq!(pick(&s).as_deref(), Some(ORG_B));
        // none with chat: the best of all
        let s = format!(r#"[{{"uuid":"{ORG_A}","capabilities":[]}},{{"uuid":"{ORG_C}","capabilities":["api"],"rate_limit_tier":"enterprise"}}]"#);
        assert_eq!(pick(&s).as_deref(), Some(ORG_C));
        // no usable organization: an error answer, an empty list, a bad id
        assert_eq!(pick(r#"{"type":"error","error":{"type":"permission_error"}}"#), None);
        assert_eq!(pick("[]"), None);
        assert_eq!(pick(r#"[{"uuid":"not-a-uuid","capabilities":["chat"]}]"#), None);
    }

    #[test]
    fn the_key_check_says_saved_or_not_accepted() {
        let list = format!(r#"KBODY|[{{"uuid":"{ORG_A}","capabilities":["chat"]}}]"#);
        assert_eq!(parse_key_check(&list), KeyCheck::Accepted(ORG_A.into()));
        assert_eq!(parse_key_check("KHTTP|403|"), KeyCheck::Refused);
        assert_eq!(parse_key_check("KHTTP|401|"), KeyCheck::Refused);
        assert_eq!(parse_key_check("KBODY|[]"), KeyCheck::Refused, "a key that reads no organization is no use");
        assert!(matches!(parse_key_check("KHTTP|503|30"), KeyCheck::Failed(_)), "not the key's fault");
        assert!(matches!(parse_key_check("KNET|curl exit 6"), KeyCheck::Failed(_)));
        assert!(matches!(parse_key_check("KERR|unreadable"), KeyCheck::Failed(_)));
        assert!(matches!(parse_key_check(""), KeyCheck::Failed(_)));
    }

    #[test]
    fn the_session_key_is_tried_only_after_the_token_gave_nothing() {
        const KEY_BODY: &str = r#"KBODY|{"five_hour":{"utilization":11.0,"resets_at":"2026-12-01T20:00:00+00:00"},"seven_day":{"utilization":53.0,"resets_at":"2026-12-04T12:00:00+00:00"}}"#;
        const CC_BODY: &str = r#"BODY|{"five_hour":{"utilization":29.0,"resets_at":"2026-12-01T20:00:00+00:00"}}"#;
        // the token works: its data, from Claude Code
        let f = parse_output(&format!("PLAN|max|default_claude_max_5x\n{CC_BODY}"), AT);
        let s = f.result.unwrap();
        assert_eq!((s.source, s.limits[0].percent), (Source::ClaudeCode, 29.0));
        // token expired, key good: the key's data, said so
        let f = parse_output(&format!("PLAN|max|default_claude_max_5x\nERR|expired\nSRC|key\n{KEY_BODY}"), AT);
        assert_eq!(f.plan.as_deref(), Some("Max 5x"));
        let s = f.result.unwrap();
        assert_eq!((s.source, s.limits.len(), s.limits[1].percent), (Source::SessionKey, 2, 53.0));
        // no Claude Code sign-in at all, and token 401: the same
        for cc in ["ERR|missing", "PLAN|max|x\nHTTP|401|"] {
            assert_eq!(parse_output(&format!("{cc}\nSRC|key\n{KEY_BODY}"), AT).result.unwrap().source, Source::SessionKey, "{cc}");
        }
        // both fail: the token's reason stays, the key's is added
        let e = parse_output("PLAN|max|x\nERR|expired\nSRC|key\nKHTTP|403|", AT).result.unwrap_err();
        assert_eq!((e.reason, e.key.as_ref().map(|k| k.reason)), (StaleReason::Expired, Some(StaleReason::Expired)));
        let e = parse_output("ERR|missing\nSRC|key\nKNET|curl exit 7", AT).result.unwrap_err();
        assert_eq!((e.reason, e.key.map(|k| k.reason)), (StaleReason::Missing, Some(StaleReason::Network)));
        let e = parse_output("ERR|missing\nSRC|key\nKHTTP|429|120", AT).result.unwrap_err();
        assert_eq!(e.key.map(|k| (k.reason, k.retry_after)), Some((StaleReason::RateLimited, Some(120))));
        // no key stored: nothing about one
        assert_eq!(parse_output("ERR|expired", AT).result.unwrap_err().key, None);
    }

    #[test]
    fn the_script_asks_claude_ai_only_with_a_stored_key_and_never_on_a_command_line() {
        let plain = script(None);
        assert!(!plain.contains("claude.ai") && !plain.contains("SRC|key"), "no key: only the Claude Code request");
        let k = KeySetup { org: ORG_A.into(), file: std::path::PathBuf::from(r"C:\Users\o'neil\AppData\Roaming\Nock\session.bin") };
        let s = script(Some(&k));
        assert!(s.contains(&format!("'https://claude.ai/api/organizations/{ORG_A}/usage'")));
        assert!(s.contains(r"'C:\Users\o''neil\AppData\Roaming\Nock\session.bin'"), "the path, quoted for PowerShell");
        // the key only after the token gave nothing
        assert!(s.contains(r"if(($cc -match '^ERR\|') -or ($cc -match '^HTTP\|401\|'))"));
        // the cookie goes to curl on stdin, decrypted inside the script, then dropped
        assert!(s.contains("--config -") && s.contains("$c | & (Join-Path $env:SystemRoot 'System32\\curl.exe')"));
        assert!(s.contains("ProtectedData]::Unprotect") && s.contains("'CurrentUser'"));
        assert!(s.contains("$OutputEncoding=New-Object Text.UTF8Encoding $false"), "no BOM before curl's config line");
        assert!(s.contains("[Console]::InputEncoding=New-Object Text.UTF8Encoding $false"));
        assert!(s.contains("$k=$null") && s.contains("$c=$null"));
        assert!(!s.contains("-b ") && !s.contains("--cookie") && !s.contains("-H 'Cookie") && !s.contains("-H \"Cookie"), "no cookie argument");
        assert!(!s.contains("sk-ant-"), "no key in the script text");
        assert!(s.contains("'User-Agent: Nock/"), "honest user agent on claude.ai too");
        assert!(!s.contains("Mozilla"), "never pose as a browser");
    }

    #[test]
    fn an_expired_key_says_so_and_both_failures_name_both() {
        let mut u = fixture("keysource", AT).unwrap();
        assert_eq!(u.stale(AT), None);
        assert_eq!(u.snap.as_ref().unwrap().source.text(), "Source: browser session key");
        // the next fetch: no Claude Code sign-in, key refused
        let both = parse_output("ERR|missing\nSRC|key\nKHTTP|403|", AT + 120);
        u.apply(both, AT + 120);
        assert_eq!((u.error, u.key_error), (Some(StaleReason::Missing), Some(StaleReason::Expired)));
        assert_eq!(u.backoff_until, 0, "a refused key is no reason to wait");
        assert!(u.snap.is_some(), "the last good data stays");
        let banner = stale_banner(u.stale(AT + 120).unwrap(), u.key_error, Some(AT), AT + 120);
        assert_eq!(banner, "? Data from 2 min ago · Session key expired: paste a new one (tray › Claude usage)");
        assert_eq!(stale_lines(StaleReason::Missing, u.key_error), ["Session key expired: paste a new one"]);
        // the sign-in expired too: both named
        u.apply(parse_output("ERR|expired\nSRC|key\nKHTTP|401|", AT + 240), AT + 240);
        let banner = stale_banner(u.stale(AT + 240).unwrap(), u.key_error, Some(AT), AT + 240);
        assert_eq!(banner, "? Data from 4 min ago · Sign-in and session key expired: run Claude Code or paste a new key");
        assert_eq!(stale_lines(StaleReason::Expired, u.key_error), ["Sign-in expired: run Claude Code to renew", "Session key expired: paste a new one"]);
        // the key rate-limited: its Retry-After sets the back-off
        u.apply(parse_output("ERR|expired\nSRC|key\nKHTTP|429|300", AT + 360), AT + 360);
        assert_eq!(u.backoff_until, AT + 360 + 300);
        assert_eq!(key_hint(StaleReason::Expired, StaleReason::RateLimited), "Claude Code sign-in expired, session key: server busy");
        // a good answer clears both
        u.apply(parse_output(&format!("ERR|expired\nSRC|key\nKBODY|{}", r#"{"five_hour":{"utilization":1.0}}"#), AT + 900), AT + 900);
        assert_eq!((u.error, u.key_error, u.stale(AT + 900)), (None, None, None));
        // no key stored: the old hints, unchanged
        assert_eq!(stale_lines(StaleReason::Expired, None), ["Sign-in expired: run Claude Code to renew"]);
    }

    #[test]
    fn the_key_file_is_dpapi_encrypted_and_powershell_can_read_it() {
        let dir = crate::store::test_root().join("u7-dpapi");
        let _ = std::fs::create_dir_all(&dir);
        let file = dir.join("session.bin");
        let key = fake_key();
        let sealed = protect(key.as_bytes()).expect("DPAPI protect");
        assert!(!sealed.windows(12).any(|w| key.as_bytes().windows(12).any(|k| k == w)), "no plain text in the file");
        std::fs::write(&file, &sealed).unwrap();
        // round trip in Rust
        assert_eq!(unprotect(&std::fs::read(&file).unwrap()).as_deref(), Some(key.as_bytes()));
        // not without Nock's entropy (plain DPAPI from another program)
        assert_ne!(dpapi_plain(&sealed).as_deref(), Some(key.as_bytes()));
        // and the fetch script's way: PowerShell's ProtectedData with the same entropy
        let ps = format!(
            "Add-Type -AssemblyName System.Security; $k=[Text.Encoding]::UTF8.GetString([Security.Cryptography.ProtectedData]::Unprotect([IO.File]::ReadAllBytes({}),[Text.Encoding]::UTF8.GetBytes('{ENTROPY}'),'CurrentUser')); if($k -eq {}){{'SAME'}}else{{'DIFFERENT'}}",
            ps_quote(&file.to_string_lossy()),
            ps_quote(&key)
        );
        assert_eq!(crate::sys::powershell(&ps).unwrap_or_default().trim(), "SAME");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// DPAPI without Nock's entropy, for the test above.
    fn dpapi_plain(data: &[u8]) -> Option<Vec<u8>> {
        use windows::Win32::Foundation::{LocalFree, HLOCAL};
        use windows::Win32::Security::Cryptography::{CryptUnprotectData, CRYPTPROTECT_UI_FORBIDDEN, CRYPT_INTEGER_BLOB};
        let input = CRYPT_INTEGER_BLOB { cbData: data.len() as u32, pbData: data.as_ptr() as *mut u8 };
        let mut out = CRYPT_INTEGER_BLOB::default();
        unsafe {
            CryptUnprotectData(&input, None, None, None, None, CRYPTPROTECT_UI_FORBIDDEN, &mut out).ok()?;
            let v = std::slice::from_raw_parts(out.pbData, out.cbData as usize).to_vec();
            let _ = LocalFree(Some(HLOCAL(out.pbData as _)));
            Some(v)
        }
    }

    #[test]
    fn forgetting_the_key_deletes_the_file() {
        // key_path() is in this test run's scratch data folder (store::data_dir)
        assert!(key_path().starts_with(crate::store::test_root()));
        std::fs::write(key_path(), protect(fake_key().as_bytes()).unwrap()).unwrap();
        assert!(has_key());
        assert!(key_setup(ORG_A).is_some());
        assert_eq!(key_setup("not an org"), None, "no organization, no fallback");
        assert!(forget_key());
        assert!(!has_key() && key_setup(ORG_A).is_none());
        assert!(!forget_key(), "nothing left to forget");
    }

    /// The answer of `claude.ai/api/organizations/{org}/usage`, recorded on 1 Dec 2026 with the
    /// session key (no ids in it; spend and credit fields blanked).
    const RECORDED_CLAUDE_AI: &str = include_str!("testdata/claude_ai_usage.json");

    #[test]
    fn the_claude_ai_answer_maps_like_the_claude_code_one() {
        let f = parse_output(&format!("ERR|missing\nSRC|key\nKBODY|{RECORDED_CLAUDE_AI}"), AT);
        let s = f.result.expect("the recorded answer parses");
        assert_eq!(s.source, Source::SessionKey);
        assert_eq!(s.plan, None, "claude.ai names no plan; the tab then says just \"Claude\"");
        let l: Vec<(&str, &str, f32)> = s.limits.iter().map(|l| (l.kind.as_str(), l.name.as_str(), l.percent)).collect();
        assert_eq!(l, [("session", "5-hour", 21.0), ("weekly_all", "Weekly", 56.0), ("weekly_scoped", "Fable", 14.0)]);
        assert!(s.limits.iter().all(|l| l.resets_at.is_some()));
        let p: Vec<(&str, f32)> = s.products.iter().map(|p| (p.name.as_str(), p.percent)).collect();
        assert_eq!(p, [("Claude Code", 24.0), ("Chats", 0.0), ("Cowork", 76.0), ("Other", 0.0)]);
        // and in the bar, per-model on
        let u = Usage { snap: Some(s), ..Default::default() };
        assert_eq!(bar_view(&u, 1, 70, 90, AT, true).unwrap().label(), "5h 21% · Wk 56% · Fable 14%");
    }

    #[test]
    fn the_plan_name_is_remembered_from_claude_code_and_used_for_the_key() {
        let mut stored = String::new();
        // never seen: nothing to show ("Claude")
        let mut f = parse_output("ERR|missing\nSRC|key\nKBODY|{\"five_hour\":{\"utilization\":1.0}}", AT);
        assert!(!remember_plan(&mut f, &mut stored));
        assert_eq!(f.plan, None);
        let mut u = Usage::default();
        u.apply(f, AT);
        assert_eq!(tab_title(u.snap.as_ref()), "Claude");
        // the Claude Code source names it (even when its token has expired): remembered
        let mut f = parse_output("PLAN|max|default_claude_max_5x\nERR|expired", AT);
        assert!(remember_plan(&mut f, &mut stored));
        assert_eq!(stored, "Max 5x");
        assert!(!remember_plan(&mut f, &mut stored), "the same name: nothing to save");
        // later only the key works: the remembered name is shown
        let mut f = parse_output("ERR|missing\nSRC|key\nKBODY|{\"five_hour\":{\"utilization\":1.0}}", AT + 60);
        assert!(!remember_plan(&mut f, &mut stored));
        u.apply(f, AT + 60);
        let s = u.snap.as_ref().unwrap();
        assert_eq!((s.source, tab_title(Some(s))), (Source::SessionKey, "Claude · Max 5x".to_string()));
        // a new plan replaces it
        let mut f = parse_output("PLAN|max|default_claude_max_20x\nERR|expired", AT);
        assert!(remember_plan(&mut f, &mut stored));
        assert_eq!(stored, "Max 20x");
        assert_eq!(clean_plan(" Max\n5x\r "), "Max5x");
    }

    // ------------------------------------------------- U8: a ring per limit

    fn rings(v: &BarView) -> Vec<(String, f32, bool)> {
        match &v.shape {
            Shape::Rings(r) => r.iter().map(|i| (i.text.clone(), i.frac, i.warm)).collect(),
            s => panic!("not rings: {s:?}"),
        }
    }

    #[test]
    fn ring_style_has_a_ring_per_limit_with_its_own_state() {
        // normal: every limit in server order, per-model on
        let v = bar_view(&std3(24.0, 57.0, 15.0), 3, 70, 90, AT, true).unwrap();
        assert_eq!(v.label(), "◔ 5h 24%  ◔ Wk 57%  ◔ Fable 15%");
        assert_eq!(rings(&v), [("5h 24%".into(), 0.24, false), ("Wk 57%".into(), 0.57, false), ("Fable 15%".into(), 0.15, false)]);
        // close: only that ring is amber, with ▲ on its own text; the chip is not
        let v = bar_view(&std3(24.0, 74.0, 15.0), 3, 70, 90, AT, true).unwrap();
        assert_eq!(rings(&v)[1], ("▲ Wk 74%".into(), 0.74, true));
        assert!(!rings(&v)[0].2 && !rings(&v)[2].2);
        assert_eq!((v.level, v.prefix.as_str()), (Level::Close, ""));
        // critical: still the one loud chip
        let v = bar_view(&std3(24.0, 93.0, 15.0), 3, 70, 90, AT, true).unwrap();
        assert_eq!((v.label(), v.shape), ("! Wk 93% · resets in 3d 0h".into(), Shape::Text));
        // stale: grey (the chip's stale flag), with the age after the last ring
        let mut s = std3(24.0, 57.0, 15.0);
        s.error = Some(StaleReason::Expired);
        let v = bar_view(&s, 3, 70, 90, AT + 2 * 3600, true).unwrap();
        assert!(v.stale);
        // ...and the 5-hour window ended meanwhile: "–", empty ring, never amber
        assert_eq!(v.label(), "◔ 5h –  ◔ Wk 57%  ◔ Fable 15% ? 2h");
        assert_eq!(rings(&v)[0], ("5h –".into(), 0.0, false));
        let mut hot = std3(80.0, 57.0, 15.0);
        hot.error = Some(StaleReason::Expired);
        assert_eq!(rings(&bar_view(&hot, 3, 70, 90, AT + 2 * 3600, true).unwrap())[0], ("5h –".into(), 0.0, false));
        // per-model off: 5h and Wk only
        assert_eq!(bar_view(&std3(24.0, 57.0, 15.0), 3, 70, 90, AT, false).unwrap().label(), "◔ 5h 24%  ◔ Wk 57%");
    }

    #[test]
    fn narrow_rings_drop_per_model_then_labels_then_turn_to_text() {
        let u = std3(24.0, 57.0, 15.0);
        // a made-up width: 16 per ring plus the text's letters
        let width = |v: &BarView| match &v.shape {
            Shape::Rings(r) => r.iter().map(|i| 16.0 + i.text.chars().count() as f32).sum::<f32>(),
            _ => v.label().chars().count() as f32,
        };
        let fits = |room: f32| fit(&bar_view(&u, 3, 70, 90, AT, true).unwrap(), room, width).map(|v| v.label());
        assert_eq!(fits(100.0).as_deref(), Some("◔ 5h 24%  ◔ Wk 57%  ◔ Fable 15%"));
        assert_eq!(fits(60.0).as_deref(), Some("◔ 5h 24%  ◔ Wk 57%"), "per-model first");
        assert_eq!(fits(40.0).as_deref(), Some("◔ 24%  ◔ 57%"), "then the labels");
        assert_eq!(fits(31.0).as_deref(), Some("5h 24% · Wk 57%"), "then the text forms");
        assert_eq!(fits(6.0).as_deref(), Some("5h 24%"));
        assert_eq!(fits(3.0).as_deref(), Some("24%"));
        assert_eq!(fits(2.0), None);
    }

    // --------------------------------------------- U7: per-model limits in the bar

    #[test]
    fn bar_labels() {
        assert_eq!(short_name(&lim("session", "5-hour", 1.0, None)), "5h");
        assert_eq!(short_name(&lim("weekly_all", "Weekly", 1.0, None)), "Wk");
        assert_eq!(short_name(&lim("weekly_scoped", "Fable", 1.0, None)), "Fable");
        let mut old = lim("five_hour", "5-hour", 1.0, None);
        assert_eq!(short_name(&old), "5h");
        old.kind = "seven_day".into();
        assert_eq!(short_name(&old), "Wk");
    }

    #[test]
    fn per_model_limits_on_and_off() {
        let u = std3(11.0, 53.0, 11.0);
        // on: every limit, server order
        assert_eq!(bar_view(&u, 1, 70, 90, AT, true).unwrap().label(), "5h 11% · Wk 53% · Fable 11%");
        // off: as before
        assert_eq!(bar_view(&u, 1, 70, 90, AT, false).unwrap().label(), "5h 11% · Wk 53%");
        let names = |v: BarView| match v.shape {
            Shape::Bars(b) => b.into_iter().map(|(n, _, _)| n).collect::<Vec<_>>(),
            s => panic!("{s:?}"),
        };
        assert_eq!(names(bar_view(&u, 2, 70, 90, AT, true).unwrap()), ["5h", "Wk", "Fable"]);
        assert_eq!(names(bar_view(&u, 2, 70, 90, AT, false).unwrap()), ["5h", "Wk"]);
        // rings follow the setting too; "only when close" is the same either way
        assert_eq!(bar_view(&u, 3, 70, 90, AT, true).unwrap().label(), "◔ 5h 11%  ◔ Wk 53%  ◔ Fable 11%");
        assert_eq!(bar_view(&u, 3, 70, 90, AT, false).unwrap().label(), "◔ 5h 11%  ◔ Wk 53%");
        assert_eq!(bar_view(&u, 4, 70, 90, AT, true), bar_view(&u, 4, 70, 90, AT, false));
        let close = std3(11.0, 20.0, 75.0);
        assert_eq!(bar_view(&close, 3, 70, 90, AT, true).unwrap().label(), "◔ 5h 11%  ◔ Wk 20%  ◔ ▲ Fable 75%");
        assert_eq!(bar_view(&close, 1, 70, 90, AT, true).unwrap().label(), "▲ 5h 11% · Wk 20% · Fable 75%");
        // critical: the one loud chip, either way
        assert_eq!(bar_view(&std3(93.0, 41.0, 4.0), 1, 70, 90, AT, true), bar_view(&std3(93.0, 41.0, 4.0), 1, 70, 90, AT, false));
        // only 5-hour and weekly: nothing extra to drop
        let two = usage(vec![lim("session", "5-hour", 11.0, Some(600)), lim("weekly_all", "Weekly", 53.0, Some(86400))]);
        assert_eq!(bar_view(&two, 1, 70, 90, AT, true).unwrap().fewer, None);
        // stale: the age suffix on the long form too (the 5-hour window ended meanwhile)
        let mut s = std3(11.0, 53.0, 11.0);
        s.error = Some(StaleReason::Expired);
        assert_eq!(bar_view(&s, 1, 70, 90, AT + 2 * 3600, true).unwrap().label(), "5h – · Wk 53% · Fable 11% ? 2h");
    }

    #[test]
    fn narrow_screens_drop_per_model_limits_first() {
        let u = std3(11.0, 53.0, 11.0);
        let width = |v: &BarView| match &v.shape {
            Shape::Bars(b) => b.len() as f32 * 40.0,
            _ => v.label().chars().count() as f32,
        };
        let fits = |style: u8, room: f32| fit(&bar_view(&u, style, 70, 90, AT, true).unwrap(), room, width).map(|v| v.label());
        assert_eq!(fits(1, 100.0).as_deref(), Some("5h 11% · Wk 53% · Fable 11%"));
        assert_eq!(fits(1, 26.0).as_deref(), Some("5h 11% · Wk 53%"), "per-model goes first");
        assert_eq!(fits(1, 14.0).as_deref(), Some("5h 11%"), "then the old steps");
        assert_eq!(fits(1, 3.0).as_deref(), Some("11%"));
        assert_eq!(fits(1, 2.0), None);
        // mini bars: three bars, then two, then the text forms
        let bars = |room: f32| fit(&bar_view(&u, 2, 70, 90, AT, true).unwrap(), room, width).map(|v| match v.shape {
            Shape::Bars(b) => format!("{} bars", b.len()),
            _ => v.label(),
        });
        assert_eq!(bars(120.0).as_deref(), Some("3 bars"));
        assert_eq!(bars(80.0).as_deref(), Some("2 bars"));
        assert_eq!(bars(20.0).as_deref(), Some("5h 11% · Wk 53%"));
    }
}
