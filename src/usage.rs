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
//! Script output, one line each:
//!   `PLAN|<subscriptionType>|<rateLimitTier>`   (non-secret, from the credentials file)
//!   `ERR|missing` / `ERR|expired`
//!   `HTTP|<status>|<Retry-After>`               (the server answered with an error)
//!   `NET|<message>`                              (no answer)
//!   `BODY|<json>`                                (the last line: the response body)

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
    pub reason: StaleReason,
    pub status: Option<u16>,
    /// Seconds, from the Retry-After header.
    pub retry_after: Option<i64>,
    /// Short detail for the debug log (never holds a secret).
    pub detail: String,
}

/// The state the UI reads: the last good snapshot and how fresh it is.
#[derive(Default, Debug)]
pub struct Usage {
    /// The last good data; kept when later fetches fail.
    pub snap: Option<UsageSnapshot>,
    /// The last fetch's failure, cleared by the next success.
    pub error: Option<StaleReason>,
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
                self.fails = 0;
                self.backoff_until = 0;
            }
            Err(e) => {
                self.error = Some(e.reason);
                if let (Some(s), Some(p)) = (self.snap.as_mut(), f.plan) {
                    s.plan = Some(p);
                }
                let backs_off = matches!(e.reason, StaleReason::RateLimited | StaleReason::Server | StaleReason::Rejected);
                if backs_off {
                    self.fails += 1;
                    let doubling = (POLL_MS as i64 / 1000) << self.fails.min(6);
                    let wait = e.retry_after.filter(|s| *s > 0).unwrap_or(doubling).min(MAX_BACKOFF_SECS);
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

/// Start one fetch on a short-lived thread unless one is already running. When it ends,
/// the result waits in [`take`] and `WM_USAGE` is posted to `hwnd`. False if one was running.
pub fn fetch(hwnd: isize) -> bool {
    if BUSY.swap(true, Ordering::SeqCst) {
        return false;
    }
    std::thread::spawn(move || {
        let out = crate::sys::powershell(&script()).unwrap_or_default();
        let f = parse_output(&out, now_utc());
        *DONE.lock().unwrap() = Some(f);
        BUSY.store(false, Ordering::SeqCst);
        unsafe {
            use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
            use windows::Win32::UI::WindowsAndMessaging::PostMessageW;
            let _ = PostMessageW(Some(HWND(hwnd as *mut _)), WM_USAGE, WPARAM(0), LPARAM(0));
        }
    });
    true
}

/// The finished fetch, if the UI has not taken it yet.
pub fn take() -> Option<Fetched> {
    DONE.lock().unwrap().take()
}

/// The PowerShell script. It holds no secret: it reads the token from the file itself and
/// drops it right after the request.
fn script() -> String {
    format!(
        r#"$ErrorActionPreference='Stop'
[Console]::OutputEncoding=[Text.Encoding]::UTF8
[Net.ServicePointManager]::SecurityProtocol=[Net.SecurityProtocolType]::Tls12
function C($v){{ ("$v" -replace '[|\r\n\t]',' ').Trim() }}
$f=Join-Path $env:USERPROFILE '.claude\.credentials.json'
if(-not (Test-Path -LiteralPath $f)){{ 'ERR|missing'; exit }}
try {{ $o=(Get-Content -Raw -Encoding UTF8 -LiteralPath $f | ConvertFrom-Json).claudeAiOauth }} catch {{ 'ERR|missing'; exit }}
if(-not $o -or -not $o.accessToken){{ 'ERR|missing'; exit }}
'PLAN|'+(C $o.subscriptionType)+'|'+(C $o.rateLimitTier)
if($o.expiresAt -and ([int64]$o.expiresAt -le [DateTimeOffset]::UtcNow.ToUnixTimeMilliseconds())){{ 'ERR|expired'; exit }}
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
"#,
        ver = env!("CARGO_PKG_VERSION"),
    )
}

/// Turn the script's output into a result. `now` becomes the snapshot's `fetched_at`.
pub fn parse_output(out: &str, now: i64) -> Fetched {
    let mut plan = None;
    let fail = |reason, status, retry_after, detail: &str| Failure { reason, status, retry_after, detail: detail.chars().take(120).collect() };
    let mut result = Err(fail(StaleReason::Network, None, None, "no output"));
    for line in out.lines() {
        let line = line.trim_end_matches('\r');
        if let Some(rest) = line.strip_prefix("PLAN|") {
            let (kind, tier) = rest.split_once('|').unwrap_or((rest, ""));
            plan = plan_name(kind, tier);
        } else if let Some(rest) = line.strip_prefix("ERR|") {
            let reason = if rest.trim() == "expired" { StaleReason::Expired } else { StaleReason::Missing };
            result = Err(fail(reason, None, None, rest));
        } else if let Some(rest) = line.strip_prefix("HTTP|") {
            let (code, ra) = rest.split_once('|').unwrap_or((rest, ""));
            let code = code.trim().parse::<u16>().unwrap_or(0);
            let reason = match code {
                401 => StaleReason::Expired,
                429 => StaleReason::RateLimited,
                500..=599 => StaleReason::Server,
                _ => StaleReason::Rejected,
            };
            result = Err(fail(reason, Some(code), ra.trim().parse::<i64>().ok(), &format!("HTTP {code}")));
        } else if let Some(rest) = line.strip_prefix("NET|") {
            result = Err(fail(StaleReason::Network, None, None, rest));
        } else if let Some(body) = line.strip_prefix("BODY|") {
            result = match json::parse(body).and_then(|j| parse_body(&j, now)) {
                Some(s) => Ok(s),
                None => Err(fail(StaleReason::Rejected, Some(200), None, "unreadable response")),
            };
        }
    }
    Fetched { plan, result }
}

/// The parts of the response the UI shows. None when it has no usage at all.
pub fn parse_body(j: &Json, now: i64) -> Option<UsageSnapshot> {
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
    if limits.is_empty() {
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
    Some(UsageSnapshot { limits, products, plan, fetched_at: now })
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

/// The same with this PC's current UTC offset.
pub fn reset_local(utc: i64) -> String {
    local_day_time(utc, crate::cal::now().1)
}

/// One line for the debug log: every limit with %, reset, countdown and forecast. No secrets.
pub fn summary(s: &UsageSnapshot, now: i64, offset: i64) -> String {
    let limits: Vec<String> = s
        .limits
        .iter()
        .map(|l| {
            let reset = l.resets_at.map_or("no reset".into(), |r| format!("resets {} (in {})", local_day_time(r, offset), countdown(r, now)));
            let fc = forecast(l, now).map_or(String::new(), |f| format!(" forecast {f:.0}%"));
            format!("{} {:.0}% {reset}{fc}", l.name, l.percent)
        })
        .collect();
    let products: Vec<String> = s.products.iter().map(|p| format!("{} {:.0}%", p.name, p.percent)).collect();
    format!("plan={} | {} | products: {}", s.plan.as_deref().unwrap_or("?"), limits.join(" | "), products.join(", "))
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

// ------------------------------------------------------------------ tests

#[cfg(test)]
mod tests {
    use super::*;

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
        assert_eq!(parse_body(&json::parse(r#"{"limits":[]}"#).unwrap(), AT), None);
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
            u.apply(Fetched { plan: None, result: Err(Failure { reason: r, status: None, retry_after: None, detail: String::new() }) }, AT + 60);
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
        let fail = |reason, retry_after| Fetched { plan: None, result: Err(Failure { reason, status: None, retry_after, detail: String::new() }) };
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
        let s = script();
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
        assert!(fetch(0), "a fetch was already running");
        let f = (0..300).find_map(|_| take().or_else(|| { std::thread::sleep(std::time::Duration::from_millis(100)); None })).expect("no result in 30 s");
        let now = now_utc();
        let mut u = Usage::default();
        let failure = f.result.as_ref().err().cloned();
        u.apply(f, now);
        let line = match (failure, &u.snap) {
            (None, Some(s)) => format!("ok {}", summary(s, now, crate::cal::now().1)),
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
        let line = summary(&s, AT, 2 * 3600);
        assert!(line.contains("plan=Max 5x"));
        assert!(line.contains("5-hour 34% resets Mon 14:29 (in 18m)"), "{line}");
        assert!(line.contains("Weekly 42% resets Thu 13:59 (in 2d 23h)"), "{line}");
        assert!(line.contains("Fable 4%"), "{line}");
        assert!(line.contains("Cowork 80%"), "{line}");
    }
}
