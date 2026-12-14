//! Tiny plain-text persistence in %APPDATA%\Nock. No serde, no TOML crate.
//!   config.ini  – a few switches
//!   apps.txt    – pinned launcher entries, one per line:  Name|target|optional args
//!   todos.txt   – the to-do list, one per line:           0|text   (1 = done)
//!   stations.txt – radio favorites, one per line:  name|url_resolved|uuid|countrycode|codec|bitrate|hls (hls optional)

use std::fs;
use std::path::PathBuf;

/// The folder that holds `Nock\` (Windows: %APPDATA%; Linux: the XDG data folder).
/// The only place that reads APPDATA. Under `cargo test` it is always a scratch folder
/// ([`test_root`]), so no test can read or change the real settings.
pub fn appdata_root() -> PathBuf {
    #[cfg(test)]
    {
        test_root()
    }
    #[cfg(not(test))]
    {
        #[cfg(windows)]
        let base = std::env::var_os("APPDATA").map(PathBuf::from);
        #[cfg(not(windows))]
        let base = std::env::var_os("XDG_DATA_HOME")
            .map(PathBuf::from)
            .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local/share")));
        base.unwrap_or_else(|| PathBuf::from("."))
    }
}

/// Tests only: this test run's own data folder (one per process, under the temp folder).
/// Panics if it would be the real one.
#[cfg(test)]
pub fn test_root() -> PathBuf {
    static ROOT: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();
    ROOT.get_or_init(|| {
        let root = std::env::temp_dir().join(format!("nock-test-{}", std::process::id()));
        let _ = fs::create_dir_all(&root);
        for var in ["APPDATA", "XDG_DATA_HOME"] {
            if let Some(real) = std::env::var_os(var) {
                assert!(PathBuf::from(&real) != root, "the test data folder is the real {var}");
            }
        }
        root
    })
    .clone()
}

pub fn data_dir() -> PathBuf {
    let base = appdata_root();
    let d = base.join("Nock");
    #[cfg(test)]
    assert!(d.starts_with(test_root()), "a test opened a data folder outside its scratch folder: {}", d.display());
    // Settings from earlier working names are carried over once.
    if !d.exists() {
        for old in ["Islet", "Notch"] {
            let o = base.join(old);
            if o.exists() {
                let _ = fs::rename(&o, &d);
                break;
            }
        }
    }
    let _ = fs::create_dir_all(&d);
    d
}

pub fn apps_path() -> PathBuf {
    data_dir().join("apps.txt")
}

// ------------------------------------------------------------------ config

pub struct Config {
    /// Open when the pointer rests on the pill (otherwise click to open).
    pub hover_expand: bool,
    /// Animate the little equaliser bars while music plays (≈20 fps, tiny area).
    pub eq_animation: bool,
    /// Idle pill shows 13:05 instead of 1:05 PM.
    pub clock_24h: bool,
    /// Reserve a strip at the top of the screen so maximised windows sit below the notch.
    pub reserve_space: bool,
    /// Full-width status bar along the top; the notch hangs from it.
    pub top_bar: bool,
    /// Buddy on the top bar: 0 = off, 1 blob, 2 cat, 3 bunny, 4 hero, 5 robot.
    pub buddy: u8,
    /// Now and then the characters act out a short fight scene on the bar.
    pub scenes: bool,
    /// Average minutes between automatic scenes.
    pub scene_min: u8,
    /// CPU and memory read-out on the top bar.
    pub stats: bool,
    /// Top bar clock: 0 digital, 1 analog, 2 binary, 3 countdown to Friday.
    pub clock_style: u8,
    /// Minutes between water reminders (0 = off).
    pub water_min: u16,
    /// After a focus session, start a 5 minute break, then focus again.
    pub auto_break: bool,
    /// Minutes between look-away (20-20-20) reminders; 0 = off.
    pub eye_min: u16,
    /// Smart pill: low-battery, long-session break and copied link/code hints on the notch.
    pub smart: bool,
    /// A short chime with the important hints (meeting, low battery, break).
    pub smart_sound: bool,
    /// Optional extra beside the idle clock: 0 off, 1 tasks left, 2 focus minutes today, 3 CPU and RAM, 4 next meeting.
    pub idle_glance: u8,
    /// A thin progress line along the bottom of the notch while a focus session runs.
    pub idle_focus_bar: bool,
    /// Next-meeting glance shows meetings starting within this many hours (1 to 12).
    pub idle_meeting_hours: u8,
    /// A thin line along the bottom of the idle pill: how much of the workday has passed.
    pub day_line: bool,
    /// Workday for the day line, in whole hours (0 to 24).
    pub day_start: u8,
    pub day_end: u8,
    /// Scroll up over the idle pill cycles: time only, date, tasks left, focus today.
    pub idle_cycle: bool,
    /// A state glyph on the idle and timer notch: dot, ring (mic), amber square (battery), arc (focus).
    pub state_dot: bool,
    /// Now and then the buddy peeks over the bottom edge of the notch for a moment.
    pub peek: bool,
    /// Global shortcuts: 0 = off, 1 = Ctrl+Alt, 2 = Ctrl+Shift+Alt (AltGr is Ctrl+Alt on Windows).
    pub hotkeys: u8,
    /// Read-only ICS link (Google / Outlook) for "meeting in 5 min" hints; empty = off.
    pub calendar_url: String,
    /// A Start Menu shortcut so Windows search finds Nock.
    pub start_menu: bool,
    /// Hide the notch and bar while a full-screen app or game is in front.
    pub fs_hide: bool,
    /// Keep the notch and bar hidden until the pointer touches the top edge.
    pub auto_hide: bool,
    /// Fade the notch and bar out while a window covers the notch, and back in when it moves away.
    pub smart_hide: bool,
    /// Close the open panel when the pointer leaves it or another window comes to the front.
    pub auto_close: bool,
    /// Which display the notch and bar live on: 0 = primary, 1.. = that display.
    pub monitor: u8,
    /// Show the Radio tab (internet radio stations).
    pub radio: bool,
    /// Claude plan usage on the top bar: 0 = off, 1 to 4 = style a to d. Not off = fetch it.
    pub usage_style: u8,
    /// Usage percent where the display turns to a warning, and to critical.
    pub usage_warn: u8,
    pub usage_crit: u8,
    /// Text and Mini bars show every limit (per-model ones too), not just 5-hour and weekly.
    pub usage_bar_models: bool,
    /// The claude.ai organization the stored session key reads usage for (not a secret; the
    /// key itself is only in `session.bin`, DPAPI-encrypted). Empty = none chosen.
    pub usage_org: String,
    /// The last plan name seen from the Claude Code sign-in ("Max 5x"), shown when the data
    /// comes from the session key (claude.ai's answer names no plan). Not a secret.
    pub usage_plan: String,
    /// Tabs whose button is hidden from the tab row, by key ("usage", "games", ...). Hiding
    /// a tab never stops its feature. Kept in step with `radio` (the Radio spec's key).
    pub tabs_hidden: Vec<String>,
}

/// Every tab key, in tab order (Usage last). `app::page_key` maps pages to these.
pub const TAB_KEYS: [&str; 11] = ["media", "radio", "controls", "today", "stats", "clipboard", "shelf", "apps", "games", "power", "usage"];

/// `tabs_hidden=usage,games` -> the known keys, in tab order, each once.
pub fn parse_tabs_hidden(v: &str) -> Vec<String> {
    let want: Vec<String> = v.split(',').map(|s| s.trim().to_ascii_lowercase()).collect();
    TAB_KEYS.iter().filter(|k| want.iter().any(|w| w == *k)).map(|k| k.to_string()).collect()
}

/// `radio=0` (the Radio spec's key) and `tabs_hidden` say the same thing: the Radio tab is
/// hidden if either says so, and both are written back in step.
pub fn sync_radio_tab(cfg: &mut Config) {
    let listed = cfg.tabs_hidden.iter().any(|k| k == "radio");
    if !cfg.radio && !listed {
        cfg.tabs_hidden = parse_tabs_hidden(&format!("{},radio", cfg.tabs_hidden.join(",")));
    }
    cfg.radio = !cfg.tabs_hidden.iter().any(|k| k == "radio");
}

/// Show or hide one tab's button: the list and `radio` change together. (Not
/// `sync_radio_tab`: that would read the old `radio=0` as a wish to keep Radio hidden.)
pub fn set_tab_hidden(cfg: &mut Config, key: &str, hidden: bool) {
    let mut list: Vec<String> = cfg.tabs_hidden.iter().filter(|k| *k != key).cloned().collect();
    if hidden {
        list.push(key.to_string());
    }
    cfg.tabs_hidden = parse_tabs_hidden(&list.join(","));
    cfg.radio = !cfg.tabs_hidden.iter().any(|k| k == "radio");
}

/// `usage_style` as written in config.ini.
pub fn usage_style_name(s: u8) -> &'static str {
    ["off", "a", "b", "c", "d"].get(s as usize).copied().unwrap_or("a")
}

/// `off|a|b|c|d` (also 0 to 4) -> 0 to 4; anything else gives the default, a.
pub fn parse_usage_style(v: &str) -> u8 {
    match v.trim().to_ascii_lowercase().as_str() {
        "off" | "0" => 0,
        "b" | "2" => 2,
        "c" | "3" => 3,
        "d" | "4" => 4,
        _ => 1,
    }
}

/// The default settings as text. Only tests read it: a missing config.ini is written by
/// `save_config` from `cfg_defaults()` (plus any add-on keys in addons.ini), and a test
/// checks that gives the same settings as this text.
#[cfg(test)]
const DEFAULT_CONFIG: &str = "\
# Nock settings (1 = on, 0 = off)
hover_expand=0
eq_animation=1
clock_24h=0
reserve_space=0
top_bar=1
# buddy: 0 = off, 2 = cat, 5 = robot, 6 = ronin, 7 = courier, 8 = necromancer (1, 3 and 4 were retired and now give the robot)
buddy=5
# fight scenes now and then (needs a buddy): 1 = on
scenes=1
# average minutes between scenes (1 to 60)
scene_min=5
# CPU and memory read-out on the top bar: 1 = on
stats=0
# top bar clock: 0 = digital, 1 = analog, 2 = binary, 3 = countdown to Friday
clock_style=0
# minutes between water reminders (0 = off)
water_min=0
# after a focus session start a 5 minute break, then focus again: 1 = on
auto_break=0
# minutes between look-away reminders for your eyes (0 = off)
eye_min=0
# a Start Menu shortcut so typing Nock in Windows search finds it: 1 = on
start_menu=1
# hide the notch and bar while a full-screen app or game is in front: 1 = on
fs_hide=1
# keep the notch and bar hidden until the pointer touches the top edge: 1 = on
auto_hide=0
# fade the notch out while a window covers it, and back in when the window moves away: 1 = on
smart_hide=0
# close the open panel when the pointer leaves it or another window comes to the front: 1 = on
auto_close=1
# smart notch hints (low battery, take a break after 90 min at the PC, link/code copied): 1 = on
smart=1
# calendar link (Google: Settings > your calendar > Secret address in iCal format) for meeting hints; empty = off
calendar_url=
# a short chime with meeting, low battery and break hints: 1 = on
smart_sound=0
# display for the notch and bar: 0 = primary, 2 = second display, and so on
monitor=0
# extra beside the idle clock: 0 = off, 1 = tasks left, 2 = focus minutes today, 3 = CPU and RAM, 4 = next meeting
idle_glance=0
# progress line on the notch while a focus session runs: 1 = on
idle_focus_bar=1
# next meeting glance (idle_glance=4) shows meetings starting within this many hours (1 to 12)
idle_meeting_hours=3
# thin line along the bottom of the idle notch: how much of your workday has passed: 1 = on
day_line=0
# workday for the day line, in hours (0 to 24)
day_start=9
day_end=18
# scroll up over the idle notch cycles time, date, tasks left and focus today: 1 = on
idle_cycle=0
# a state glyph on the notch: dot, ring (mic in use), amber square (battery low), arc (focus session): 1 = on
state_dot=0
# now and then the buddy peeks over the bottom edge of the notch (robot and kitty): 1 = on
peek=0
# global shortcuts for N (pin), T (quick add), H (hide): 1 = Ctrl+Alt, 2 = Ctrl+Shift+Alt (keeps AltGr+N/T/H free for typing), 0 = off
hotkeys=1
# Radio tab (internet radio): 1 = shown, 0 = hidden
radio=1
# Claude plan usage on the top bar (read from your Claude Code sign-in): off, or style a, b, c or d
usage_style=a
# usage percent that shows as a warning, and as critical
usage_warn=70
usage_crit=90
# text and mini bars show per-model limits too (Fable): 1 = on
usage_bar_models=1
# claude.ai organization for the optional session key (the key itself is stored encrypted in session.bin)
usage_org=
# the plan name last seen from Claude Code, shown when the session key is the source
usage_plan=
# tab buttons hidden from the panel (the feature keeps working): media, radio, controls, today, stats, clipboard, shelf, apps, games, power, usage
tabs_hidden=usage
";

/// Every setting at its default.
fn cfg_defaults() -> Config {
    Config {
        hover_expand: false,
        eq_animation: true,
        clock_24h: false,
        reserve_space: false,
        top_bar: true,
        buddy: 5,
        scenes: true,
        scene_min: 5,
        stats: false,
        clock_style: 0,
        water_min: 0,
        auto_break: false,
        eye_min: 0,
        start_menu: true,
        fs_hide: true,
        auto_hide: false,
        smart_hide: false,
        auto_close: true,
        smart: true,
        smart_sound: false,
        idle_glance: 0,
        idle_focus_bar: true,
        idle_meeting_hours: 3,
        day_line: false,
        day_start: 9,
        day_end: 18,
        idle_cycle: false,
        state_dot: false,
        peek: false,
        hotkeys: 1,
        calendar_url: String::new(),
        monitor: 0,
        radio: true,
        usage_style: 1,
        usage_warn: 70,
        usage_crit: 90,
        usage_bar_models: true,
        usage_org: String::new(),
        usage_plan: String::new(),
        tabs_hidden: vec!["usage".to_string()],
    }
}

/// The fork's own settings (the add-ons). `save_config` also copies them to `addons.ini`,
/// because a build without the add-ons (an upstream installer, T9) rewrites `config.ini`
/// with only its own keys; `load_config` then takes the missing ones back from the copy.
pub const ADDON_KEYS: [&str; 8] = ["radio", "usage_style", "usage_warn", "usage_crit", "usage_bar_models", "usage_org", "usage_plan", "tabs_hidden"];

/// `key=value` on a settings line (comments and other lines give None).
fn setting(line: &str) -> Option<(&str, &str)> {
    let line = line.trim();
    if line.starts_with('#') {
        return None;
    }
    line.split_once('=').map(|(k, v)| (k.trim(), v))
}

/// Does the settings text have a line for `key`?
fn has_key(text: &str, key: &str) -> bool {
    text.lines().any(|l| setting(l).is_some_and(|(k, _)| k == key))
}

/// An organization id as it may be used in a URL and config: a UUID, lowercased.
pub fn clean_org(s: &str) -> Option<String> {
    let s = s.trim().to_ascii_lowercase();
    let ok = s.len() == 36
        && s.char_indices().all(|(i, c)| if matches!(i, 8 | 13 | 18 | 23) { c == '-' } else { c.is_ascii_hexdigit() });
    ok.then_some(s)
}

/// A plan name as config may hold it: one short line.
pub fn clean_plan(s: &str) -> String {
    s.chars().filter(|c| !c.is_control()).take(40).collect::<String>().trim().to_string()
}

/// Set one setting from its `config.ini` line.
fn apply_setting(cfg: &mut Config, k: &str, v: &str) {
    let on = matches!(v.trim(), "1" | "true" | "yes" | "on");
    match k {
        "hover_expand" => cfg.hover_expand = on,
        "eq_animation" => cfg.eq_animation = on,
        "clock_24h" => cfg.clock_24h = on,
        "reserve_space" => cfg.reserve_space = on,
        "top_bar" => cfg.top_bar = on,
        "scenes" => cfg.scenes = on,
        "stats" => cfg.stats = on,
        "auto_break" => cfg.auto_break = on,
        "start_menu" => cfg.start_menu = on,
        "fs_hide" => cfg.fs_hide = on,
        "auto_hide" => cfg.auto_hide = on,
        "smart_hide" => cfg.smart_hide = on,
        "auto_close" => cfg.auto_close = on,
        "smart" => cfg.smart = on,
        "smart_sound" => cfg.smart_sound = on,
        "idle_glance" => cfg.idle_glance = v.trim().parse::<u8>().unwrap_or(0).min(4),
        "idle_focus_bar" => cfg.idle_focus_bar = on,
        "idle_meeting_hours" => cfg.idle_meeting_hours = v.trim().parse::<u8>().unwrap_or(3).clamp(1, 12),
        "day_line" => cfg.day_line = on,
        "day_start" => cfg.day_start = v.trim().parse::<u8>().unwrap_or(9).min(24),
        "day_end" => cfg.day_end = v.trim().parse::<u8>().unwrap_or(18).min(24),
        "idle_cycle" => cfg.idle_cycle = on,
        "state_dot" => cfg.state_dot = on,
        "peek" => cfg.peek = on,
        "radio" => cfg.radio = on,
        "usage_style" => cfg.usage_style = parse_usage_style(v),
        "usage_warn" => cfg.usage_warn = v.trim().parse::<u8>().unwrap_or(70).min(100),
        "usage_crit" => cfg.usage_crit = v.trim().parse::<u8>().unwrap_or(90).min(100),
        "tabs_hidden" => cfg.tabs_hidden = parse_tabs_hidden(v),
        "usage_bar_models" => cfg.usage_bar_models = on,
        "usage_org" => cfg.usage_org = clean_org(v).unwrap_or_default(),
        "usage_plan" => cfg.usage_plan = clean_plan(v),
        "calendar_url" => cfg.calendar_url = v.trim().to_string(),
        "eye_min" => cfg.eye_min = v.trim().parse::<u16>().unwrap_or(0).min(600),
        "hotkeys" => cfg.hotkeys = v.trim().parse::<u8>().unwrap_or(1).min(2),
        "clock_style" => cfg.clock_style = v.trim().parse::<u8>().unwrap_or(0).min(3),
        "water_min" => cfg.water_min = v.trim().parse::<u16>().unwrap_or(0).min(600),
        "scene_min" => cfg.scene_min = v.trim().parse::<u8>().unwrap_or(5).clamp(1, 60),
        "monitor" => cfg.monitor = v.trim().parse::<u8>().unwrap_or(0).min(16),
        "buddy" => cfg.buddy = match v.trim().parse::<u8>() {
            // retired blob, bunny and hero fall back to the robot
            Ok(1 | 3 | 4) => 5,
            Ok(b) if b <= 8 => b,
            _ => 5,
        },
        _ => {}
    }
}

pub fn load_config() -> Config {
    let path = data_dir().join("config.ini");
    // no file yet: every key is missing, so the whole file is written below
    let text = fs::read_to_string(&path).unwrap_or_default();
    let mut cfg = cfg_defaults();
    for (k, v) in text.lines().filter_map(setting) {
        apply_setting(&mut cfg, k, v);
    }
    // add-on keys that config.ini lost come back from addons.ini; a key config.ini has wins
    let addons = fs::read_to_string(data_dir().join("addons.ini")).ok();
    for (k, v) in addons.as_deref().unwrap_or("").lines().filter_map(setting) {
        if ADDON_KEYS.contains(&k) && !has_key(&text, k) {
            apply_setting(&mut cfg, k, v);
        }
    }
    sync_radio_tab(&mut cfg);
    // A config file from an older version lacks the newer settings: write the
    // file back with every setting present (keeping the user's values).
    let keys = ["hover_expand", "eq_animation", "clock_24h", "reserve_space", "top_bar", "buddy", "scenes", "scene_min", "stats", "clock_style", "water_min", "auto_break", "eye_min", "start_menu", "fs_hide", "auto_hide", "smart_hide", "auto_close", "smart", "calendar_url", "smart_sound", "monitor", "idle_glance", "idle_focus_bar", "idle_meeting_hours", "day_line", "day_start", "day_end", "idle_cycle", "state_dot", "peek", "hotkeys", "radio", "usage_style", "usage_warn", "usage_crit", "usage_bar_models", "usage_org", "usage_plan", "tabs_hidden"];
    let addons_stale = addons.as_deref().is_none_or(|a| ADDON_KEYS.iter().any(|k| !has_key(a, k)));
    if keys.iter().any(|k| !has_key(&text, k)) || addons_stale {
        save_config(&cfg);
    }
    cfg
}

pub fn save_config(c: &Config) {
    let b = |v: bool| if v { 1 } else { 0 };
    let text = format!(
        "# Nock settings (1 = on, 0 = off)\nhover_expand={}\neq_animation={}\nclock_24h={}\nreserve_space={}\ntop_bar={}\n# buddy: 0 = off, 2 = cat, 5 = robot, 6 = ronin, 7 = courier, 8 = necromancer (1, 3 and 4 were retired and now give the robot)\nbuddy={}\n# fight scenes now and then (needs a buddy): 1 = on\nscenes={}\n# average minutes between scenes (1 to 60)\nscene_min={}\n# CPU and memory read-out on the top bar: 1 = on\nstats={}\n# top bar clock: 0 = digital, 1 = analog, 2 = binary, 3 = countdown to Friday\nclock_style={}\n# minutes between water reminders (0 = off)\nwater_min={}\n# after a focus session start a 5 minute break, then focus again: 1 = on\nauto_break={}\n# minutes between look-away reminders for your eyes (0 = off)\neye_min={}\n# a Start Menu shortcut so typing Nock in Windows search finds it: 1 = on\nstart_menu={}\n# hide the notch and bar while a full-screen app or game is in front: 1 = on\nfs_hide={}\n# keep the notch and bar hidden until the pointer touches the top edge: 1 = on\nauto_hide={}\n# fade the notch out while a window covers it, and back in when the window moves away: 1 = on\nsmart_hide={}\n# close the open panel when the pointer leaves it or another window comes to the front: 1 = on\nauto_close={}\n# smart notch hints (low battery, take a break after 90 min at the PC, link/code copied): 1 = on\nsmart={}\n# calendar link (Google: Settings > your calendar > Secret address in iCal format) for meeting hints; empty = off\ncalendar_url={}\n# a short chime with meeting, low battery and break hints: 1 = on\nsmart_sound={}\n# display for the notch and bar: 0 = primary, 2 = second display, and so on\nmonitor={}\n# extra beside the idle clock: 0 = off, 1 = tasks left, 2 = focus minutes today, 3 = CPU and RAM, 4 = next meeting\nidle_glance={}\n# progress line on the notch while a focus session runs: 1 = on\nidle_focus_bar={}\n# next meeting glance (idle_glance=4) shows meetings starting within this many hours (1 to 12)\nidle_meeting_hours={}\n# thin line along the bottom of the idle notch: how much of your workday has passed: 1 = on\nday_line={}\n# workday for the day line, in hours (0 to 24)\nday_start={}\nday_end={}\n# scroll up over the idle notch cycles time, date, tasks left and focus today: 1 = on\nidle_cycle={}\n# a state glyph on the notch: dot, ring (mic in use), amber square (battery low), arc (focus session): 1 = on\nstate_dot={}\n# now and then the buddy peeks over the bottom edge of the notch (robot and kitty): 1 = on\npeek={}\n# global shortcuts for N (pin), T (quick add), H (hide): 1 = Ctrl+Alt, 2 = Ctrl+Shift+Alt (keeps AltGr+N/T/H free for typing), 0 = off\nhotkeys={}\n# Radio tab (internet radio): 1 = shown, 0 = hidden\nradio={}\n# Claude plan usage on the top bar (read from your Claude Code sign-in): off, or style a, b, c or d\nusage_style={}\n# usage percent that shows as a warning, and as critical\nusage_warn={}\nusage_crit={}\n# text and mini bars show per-model limits too (Fable): 1 = on\nusage_bar_models={}\n# claude.ai organization for the optional session key (the key itself is stored encrypted in session.bin)\nusage_org={}\n# the plan name last seen from Claude Code, shown when the session key is the source\nusage_plan={}\n# tab buttons hidden from the panel (the feature keeps working): media, radio, controls, today, stats, clipboard, shelf, apps, games, power, usage\ntabs_hidden={}\n",
        b(c.hover_expand),
        b(c.eq_animation),
        b(c.clock_24h),
        b(c.reserve_space),
        b(c.top_bar),
        c.buddy,
        b(c.scenes),
        c.scene_min,
        b(c.stats),
        c.clock_style,
        c.water_min,
        b(c.auto_break),
        c.eye_min,
        b(c.start_menu),
        b(c.fs_hide),
        b(c.auto_hide),
        b(c.smart_hide),
        b(c.auto_close),
        b(c.smart),
        c.calendar_url,
        b(c.smart_sound),
        c.monitor,
        c.idle_glance,
        b(c.idle_focus_bar),
        c.idle_meeting_hours,
        b(c.day_line),
        c.day_start,
        c.day_end,
        b(c.idle_cycle),
        b(c.state_dot),
        b(c.peek),
        c.hotkeys,
        b(c.radio),
        usage_style_name(c.usage_style),
        c.usage_warn,
        c.usage_crit,
        b(c.usage_bar_models),
        c.usage_org,
        c.usage_plan,
        c.tabs_hidden.join(",")
    );
    let _ = fs::write(data_dir().join("config.ini"), text);
    let _ = fs::write(data_dir().join("addons.ini"), addons_text(c));
}

/// `addons.ini`: only the add-on keys, the same values as in `config.ini`.
fn addons_text(c: &Config) -> String {
    format!(
        "# Nock add-ons: a copy of the add-on settings in config.ini. If another Nock build rewrites\n# config.ini without them, the add-ons build takes them back from here. Edit config.ini, not this file.\nradio={}\nusage_style={}\nusage_warn={}\nusage_crit={}\nusage_bar_models={}\nusage_org={}\nusage_plan={}\ntabs_hidden={}\n",
        if c.radio { 1 } else { 0 },
        usage_style_name(c.usage_style),
        c.usage_warn,
        c.usage_crit,
        if c.usage_bar_models { 1 } else { 0 },
        c.usage_org,
        c.usage_plan,
        c.tabs_hidden.join(",")
    )
}

// -------------------------------------------------------------------- apps

#[derive(Clone)]
pub struct AppEntry {
    pub name: String,
    pub target: String,
    pub args: String,
}

#[cfg(windows)]
const DEFAULT_APPS: &str = "\
# Pinned apps for the notch launcher. One per line:  Name|target|optional arguments
# target can be an .exe name or path, a folder, a URL, or something like ms-settings:
# The first 12 entries are shown.
File Explorer|explorer.exe
Terminal|wt.exe
Notepad|notepad.exe
Calculator|calc.exe
Settings|ms-settings:
Browser|https://www.google.com
";

#[cfg(not(windows))]
const DEFAULT_APPS: &str = "\
# Pinned apps for the notch launcher. One per line:  Name|target|optional arguments
# target can be a command, a .desktop file, a folder or a URL.
# The first 12 entries are shown.
Files|xdg-open|~
Terminal|x-terminal-emulator
Browser|https://www.google.com
";

/// Write the pinned apps back (the picker pins and unpins from the panel).
pub fn save_apps(apps: &[AppEntry]) {
    let mut text = String::from("# Pinned apps for the notch launcher. One per line:  Name|target|optional arguments\n# You can edit this file, or just use the + and x buttons in the Apps tab.\n");
    for a in apps {
        text.push_str(&format!("{}|{}", a.name.replace('|', " "), a.target));
        if !a.args.is_empty() {
            text.push_str(&format!("|{}", a.args));
        }
        text.push('\n');
    }
    let _ = fs::write(apps_path(), text);
}

pub fn load_apps() -> Vec<AppEntry> {
    let path = apps_path();
    let text = match fs::read_to_string(&path) {
        Ok(t) => t,
        Err(_) => {
            let _ = fs::write(&path, DEFAULT_APPS);
            DEFAULT_APPS.to_string()
        }
    };
    text.lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
        .filter_map(|l| {
            let mut it = l.splitn(3, '|');
            let name = it.next()?.trim().to_string();
            let target = it.next()?.trim().to_string();
            let args = it.next().unwrap_or("").trim().to_string();
            if name.is_empty() || target.is_empty() {
                None
            } else {
                Some(AppEntry { name, target, args })
            }
        })
        .take(12)
        .collect()
}

// ---------------------------------------------------------- radio favorites

/// A favorite radio station (Nock Radio). The station itself lives in `tuner.rs`.
#[cfg(any(windows, test))]
#[derive(Clone, Debug, PartialEq, Default)]
pub struct Favorite {
    pub name: String,
    /// `url_resolved`: the URL that is played.
    pub url: String,
    pub uuid: String,
    pub countrycode: String,
    pub codec: String,
    /// kbps; 0 = unknown.
    pub bitrate: u32,
    /// The stream is HLS (optional 7th field; older 6-field lines load as false).
    pub hls: bool,
}

#[cfg(any(windows, test))]
pub fn stations_path() -> PathBuf {
    data_dir().join("stations.txt")
}

/// Read favorites. Comments, blank lines and lines without a name or an http(s) URL are
/// skipped; missing trailing fields are empty, a bad bitrate is 0, a repeated URL is dropped.
#[cfg(any(windows, test))]
pub fn parse_favorites(text: &str) -> Vec<Favorite> {
    let mut out: Vec<Favorite> = Vec::new();
    for l in text.lines().map(str::trim) {
        if l.is_empty() || l.starts_with('#') {
            continue;
        }
        let f: Vec<&str> = l.split('|').map(str::trim).collect();
        let get = |i: usize| f.get(i).copied().unwrap_or("").to_string();
        let (name, url) = (get(0), get(1));
        let http = url.starts_with("http://") || url.starts_with("https://");
        if name.is_empty() || !http || out.iter().any(|o| o.url == url) {
            continue;
        }
        out.push(Favorite {
            name,
            url,
            uuid: get(2),
            countrycode: get(3),
            codec: get(4),
            bitrate: get(5).parse().unwrap_or(0),
            hls: get(6) == "1",
        });
    }
    out
}

/// The text of stations.txt for these favorites.
#[cfg(any(windows, test))]
pub fn favorites_text(favs: &[Favorite]) -> String {
    let clean = |s: &str| s.replace(['|', '\r', '\n'], " ").trim().to_string();
    let mut text = String::from(
        "# Nock Radio favorites. One per line:  name|url|uuid|countrycode|codec|bitrate|hls\n# Use the star in the Radio tab, or edit this file.\n",
    );
    for f in favs {
        text.push_str(&format!(
            "{}|{}|{}|{}|{}|{}|{}\n",
            clean(&f.name),
            clean(&f.url),
            clean(&f.uuid),
            clean(&f.countrycode),
            clean(&f.codec),
            f.bitrate,
            u8::from(f.hls)
        ));
    }
    text
}

/// The last station played from a Radio list (`radio_last.txt`), as written by
/// `app::LastStation::to_text`. None when there is none yet.
pub fn load_radio_last() -> Option<String> {
    fs::read_to_string(data_dir().join("radio_last.txt")).ok()
}

/// Write `radio_last.txt` through a temp file and a rename, so a crash can't leave half a file.
pub fn save_radio_last(text: &str) {
    let path = data_dir().join("radio_last.txt");
    let tmp = data_dir().join("radio_last.tmp");
    if fs::write(&tmp, text).is_ok() && fs::rename(&tmp, &path).is_err() {
        let _ = fs::remove_file(&tmp);
    }
}

/// Favorites from %APPDATA%\Nock\stations.txt (none when the file is missing).
#[cfg(any(windows, test))]
pub fn load_favorites() -> Vec<Favorite> {
    fs::read_to_string(stations_path()).map(|t| parse_favorites(&t)).unwrap_or_default()
}

/// Save the favorites. The text goes to a temp file that is then renamed over
/// stations.txt, so a crash mid-write can't leave a half-written list. Line order is the order.
#[cfg(any(windows, test))]
pub fn save_favorites(favs: &[Favorite]) {
    let _ = write_atomic(&stations_path(), &favorites_text(favs));
}

/// Write `text` to `<path>.tmp`, then rename it over `path` (the rename replaces the old file).
#[cfg(any(windows, test))]
pub fn write_atomic(path: &std::path::Path, text: &str) -> std::io::Result<()> {
    let mut tmp = path.as_os_str().to_owned();
    tmp.push(".tmp");
    let tmp = PathBuf::from(tmp);
    fs::write(&tmp, text)?;
    fs::rename(&tmp, path).inspect_err(|_| {
        let _ = fs::remove_file(&tmp);
    })
}

// --------------------------------------------------------------- clipboard

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum ClipKind {
    Link,
    Mail,
    Path,
    Code,
    Text,
}

/// What kind of thing was copied.
pub fn clip_kind_of(s: &str) -> ClipKind {
    let t = s.trim();
    let lower = t.to_ascii_lowercase();
    if lower.starts_with("http://") || lower.starts_with("https://") || lower.starts_with("www.") {
        ClipKind::Link
    } else if t.contains('@') && !t.contains(' ') && t.contains('.') {
        ClipKind::Mail
    } else if t.contains(":\\") || t.starts_with("\\\\") || t.starts_with('/') || t.starts_with("~/") {
        ClipKind::Path
    } else if t.contains(" --") || t.contains("();") || t.contains("=>") || t.contains('{') || t.contains("::") || t.starts_with("cargo ") || t.starts_with("git ") {
        ClipKind::Code
    } else {
        ClipKind::Text
    }
}

/// One-line preview of copied text (whitespace collapsed, capped).
pub fn preview(s: &str) -> String {
    let one: String = s.split_whitespace().collect::<Vec<_>>().join(" ");
    if one.chars().count() > 160 {
        one.chars().take(160).collect()
    } else {
        one
    }
}

// ------------------------------------------------------------------- todos

#[derive(Clone)]
pub struct Todo {
    pub done: bool,
    pub text: String,
}

pub fn load_todos() -> Vec<Todo> {
    fs::read_to_string(data_dir().join("todos.txt"))
        .unwrap_or_default()
        .lines()
        .filter_map(|l| {
            let (flag, text) = l.split_once('|')?;
            Some(Todo {
                done: flag.trim() == "1",
                text: text.to_string(),
            })
        })
        .collect()
}

fn today_key() -> String {
    let (y, m, d, ..) = crate::sys::local_time();
    format!("{y:04}-{m:02}-{d:02}")
}

/// (focus minutes, tasks finished) for today; resets itself on a new day.
pub fn load_focus_today() -> (u32, u32) {
    let text = fs::read_to_string(data_dir().join("focus_today.txt")).unwrap_or_default();
    let mut it = text.trim().split('|');
    if it.next() != Some(today_key().as_str()) {
        return (0, 0);
    }
    let mins = it.next().and_then(|v| v.parse().ok()).unwrap_or(0);
    let done = it.next().and_then(|v| v.parse().ok()).unwrap_or(0);
    (mins, done)
}

pub fn save_focus_today(mins: u32, done: u32) {
    let _ = fs::write(data_dir().join("focus_today.txt"), format!("{}|{mins}|{done}", today_key()));
}

/// One pinned item <-> one line of text: newlines and backslashes are escaped.
fn pin_escape(p: &str) -> String {
    p.replace('\\', "\\\\").replace('\n', "\\n").replace('\r', "\\r")
}

fn pin_unescape(l: &str) -> String {
    let mut out = String::new();
    let mut chars = l.chars();
    while let Some(c) = chars.next() {
        if c == '\\' {
            match chars.next() {
                Some('n') => out.push('\n'),
                Some('r') => out.push('\r'),
                Some(o) => out.push(o),
                None => {}
            }
        } else {
            out.push(c);
        }
    }
    out
}

/// Pinned clipboard items (they double as saved snippets) survive restarts.
pub fn load_pins() -> Vec<String> {
    fs::read_to_string(data_dir().join("pinned_clips.txt"))
        .unwrap_or_default()
        .lines()
        .map(pin_unescape)
        .filter(|s| !s.trim().is_empty())
        .collect()
}

pub fn save_pins(pins: &[String]) {
    let text: Vec<String> = pins.iter().map(|p| pin_escape(p)).collect();
    let _ = fs::write(data_dir().join("pinned_clips.txt"), text.join("\n"));
}

/// Files parked on the Shelf tab, one full path per line. Files that have since
/// been moved or deleted are dropped when the list is read.
pub fn load_shelf() -> Vec<String> {
    fs::read_to_string(data_dir().join("shelf.txt"))
        .unwrap_or_default()
        .lines()
        .filter(|p| std::path::Path::new(p).exists())
        .map(String::from)
        .collect()
}

pub fn save_shelf(items: &[String]) {
    let _ = fs::write(data_dir().join("shelf.txt"), items.join("\n"));
}

/// Best scores of the four notch games (flight, bricks, slicer, run). The flying
/// game's old single-score file is read once if the new one is missing.
pub fn load_bests() -> [u32; 4] {
    let text = fs::read_to_string(data_dir().join("games_best.txt")).unwrap_or_default();
    let v: Vec<u32> = text.trim().split('|').filter_map(|p| p.parse().ok()).collect();
    if v.len() == 4 {
        [v[0], v[1], v[2], v[3]]
    } else {
        [load_game_best(), 0, 0, 0]
    }
}

pub fn save_bests(b: &[u32; 4]) {
    let _ = fs::write(data_dir().join("games_best.txt"), format!("{}|{}|{}|{}", b[0], b[1], b[2], b[3]));
}

/// Best score of the notch mini game.
pub fn load_game_best() -> u32 {
    fs::read_to_string(data_dir().join("game_best.txt"))
        .ok()
        .and_then(|s| s.trim().parse().ok())
        .unwrap_or(0)
}

pub fn save_todos(todos: &[Todo]) {
    let mut s = String::new();
    for t in todos {
        s.push_str(if t.done { "1|" } else { "0|" });
        s.push_str(&t.text.replace('\n', " "));
        s.push('\n');
    }
    let _ = fs::write(data_dir().join("todos.txt"), s);
}

#[cfg(test)]
mod clip_tests {
    use super::*;

    #[test]
    fn kinds() {
        assert_eq!(clip_kind_of("https://example.com"), ClipKind::Link);
        assert_eq!(clip_kind_of("a@b.co"), ClipKind::Mail);
        assert_eq!(clip_kind_of("/usr/bin"), ClipKind::Path);
        assert_eq!(clip_kind_of("cargo build --release"), ClipKind::Code);
        assert_eq!(clip_kind_of("hello there"), ClipKind::Text);
    }
}

#[cfg(test)]
mod pin_tests {
    use super::*;

    #[test]
    fn pins_survive_multiline_and_backslashes() {
        for t in ["plain", "two\nlines", r"C:\Users\me\file.txt", "tab\there\r\nwindows", r"ends with \"] {
            let one_line = pin_escape(t);
            assert!(!one_line.contains('\n') && !one_line.contains('\r'));
            assert_eq!(pin_unescape(&one_line), t);
        }
    }
}

#[cfg(test)]
mod favorite_tests {
    use super::*;

    fn fav(name: &str, url: &str, bitrate: u32) -> Favorite {
        Favorite {
            name: name.into(),
            url: url.into(),
            uuid: "96062a7b-0601-11e8-ae97-52543be04c81".into(),
            countrycode: "US".into(),
            codec: "AAC".into(),
            bitrate,
            hls: false,
        }
    }

    #[test]
    fn round_trip() {
        let favs = vec![
            fav("Radio Paradise", "http://stream-uk1.radioparadise.com/aac-320", 320),
            fav("Armisa", "https://onair.armisa.it/radio.mp3", 0),
            fav("Kan Bet \u{5db}\u{5df}", "https://example.com/kan?x=1&y=2", 64),
        ];
        assert_eq!(parse_favorites(&favorites_text(&favs)), favs);
        let hls = vec![Favorite { hls: true, ..fav("RTL", "https://live.example/index.m3u8", 64) }];
        let text = favorites_text(&hls);
        assert!(text.contains("|AAC|64|1
"), "{text}");
        assert_eq!(parse_favorites(&text), hls);
    }

    #[test]
    fn six_and_seven_field_lines_both_load() {
        let text = "Old|https://old.example/a|u1|DE|MP3|128
New HLS|https://new.example/b.m3u8|u2|FR|AAC|64|1
New plain|https://new.example/c|u3|IT|MP3|96|0
Odd flag|https://new.example/d|u4|IT|MP3|96|yes
";
        let f = parse_favorites(text);
        assert_eq!(f.len(), 4);
        assert_eq!((f[0].name.as_str(), f[0].bitrate, f[0].hls), ("Old", 128, false), "6 fields: hls defaults to 0");
        assert_eq!((f[1].name.as_str(), f[1].bitrate, f[1].hls), ("New HLS", 64, true), "7 fields: hls=1");
        assert!(!f[2].hls, "7 fields: hls=0");
        assert!(!f[3].hls, "anything but 1 is not HLS");
        // saving always writes all 7 fields
        for l in favorites_text(&f).lines().filter(|l| !l.starts_with('#')) {
            assert_eq!(l.split('|').count(), 7, "{l}");
        }
    }

    #[test]
    fn pipes_and_newlines_in_fields_cannot_break_lines() {
        let text = favorites_text(&[fav("Bad|Name\nTwo", "https://a.example/s", 128)]);
        assert_eq!(text.lines().filter(|l| !l.starts_with('#')).count(), 1);
        let back = parse_favorites(&text);
        assert_eq!(back.len(), 1);
        assert_eq!(back[0].name, "Bad Name Two");
        assert_eq!(back[0].url, "https://a.example/s");
    }

    #[test]
    fn a_reordered_list_saves_in_its_new_order_with_all_7_fields() {
        let mut favs: Vec<Favorite> = (0..5).map(|i| fav(&format!("S{i}"), &format!("https://s{i}.example/a"), 64)).collect();
        favs[2].hls = true;
        // S4 dragged to the top: the file's line order is the new order
        let moved = favs.remove(4);
        favs.insert(0, moved);
        let text = favorites_text(&favs);
        let lines: Vec<&str> = text.lines().filter(|l| !l.starts_with('#')).collect();
        assert_eq!(lines.len(), 5);
        for l in &lines {
            assert_eq!(l.split('|').count(), 7, "{l}");
        }
        let names: Vec<String> = parse_favorites(&text).into_iter().map(|f| f.name).collect();
        assert_eq!(names, ["S4", "S0", "S1", "S2", "S3"]);
        assert!(lines[3].ends_with("|1"), "the HLS flag moved with its station: {}", lines[3]);
        assert_eq!(parse_favorites(&text), favs);
    }

    #[test]
    fn write_atomic_replaces_the_file_and_leaves_no_temp() {
        let dir = std::env::temp_dir().join(format!("nock-t7-{}", std::process::id()));
        let _ = fs::create_dir_all(&dir);
        let path = dir.join("stations.txt");
        fs::write(&path, "old
").unwrap();
        write_atomic(&path, "new order
").unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), "new order
");
        assert!(!dir.join("stations.txt.tmp").exists(), "the temp file is renamed away");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn junk_lines_are_tolerated() {
        let text = [
            "# comment",
            "garbage",
            "|https://no.name/x",
            "Only Name",
            "Bad URL|ftp://x|u|US|MP3|128",
            "   ",
            "Good One|https://good.example/a|u1|de|MP3|128",
            "Short|https://short.example/b",
            "Bad Bitrate|https://br.example/c|u3|FR|AAC|lots",
            "Too Many|https://many.example/d|u4|IT|MP3|96|extra|fields",
            "Dupe|https://good.example/a|u5|DE|MP3|128",
            "\r",
        ]
        .join("\r\n");
        let f = parse_favorites(&text);
        let names: Vec<&str> = f.iter().map(|x| x.name.as_str()).collect();
        assert_eq!(names, ["Good One", "Short", "Bad Bitrate", "Too Many"]);
        assert_eq!(f[0].countrycode, "de");
        assert_eq!((f[1].uuid.as_str(), f[1].codec.as_str(), f[1].bitrate), ("", "", 0));
        assert_eq!(f[2].bitrate, 0);
        assert_eq!(f[3].bitrate, 96);
        assert!(parse_favorites("").is_empty());
    }
}

#[cfg(test)]
mod usage_config_tests {
    use super::*;

    #[test]
    fn usage_style_reads_and_writes_back() {
        for (v, n) in [("off", 0), ("a", 1), ("B", 2), (" c ", 3), ("d", 4), ("0", 0), ("4", 4), ("", 1), ("zzz", 1)] {
            assert_eq!(parse_usage_style(v), n, "{v:?}");
        }
        for n in 0..=4 {
            assert_eq!(parse_usage_style(usage_style_name(n)), n);
        }
        assert_eq!(usage_style_name(9), "a");
    }

    #[test]
    fn default_config_has_the_usage_keys() {
        for line in ["usage_style=a", "usage_warn=70", "usage_crit=90", "usage_bar_models=1", "usage_org="] {
            assert!(DEFAULT_CONFIG.lines().any(|l| l == line), "{line}");
        }
    }
}

#[cfg(test)]
mod data_folder_tests {
    use super::*;

    #[test]
    fn tests_never_get_the_real_data_folder() {
        let d = data_dir();
        assert!(d.starts_with(std::env::temp_dir()), "{}", d.display());
        for var in ["APPDATA", "XDG_DATA_HOME"] {
            if let Some(real) = std::env::var_os(var) {
                assert!(!d.starts_with(&real) || std::env::temp_dir().starts_with(&real), "{} is under the real {var}", d.display());
            }
        }
        assert_eq!(config_path_for_test().parent(), Some(d.as_path()));
    }

    fn config_path_for_test() -> PathBuf {
        data_dir().join("config.ini")
    }

    /// Every read of APPDATA must go through `appdata_root`, which tests redirect. A new
    /// direct read anywhere else fails here instead of quietly touching the real settings.
    #[test]
    fn only_appdata_root_reads_appdata() {
        let needles = [format!("var_os(\"{}\")", "APPDATA"), format!("var(\"{}\")", "APPDATA")];
        let sources = [
            ("app.rs", include_str!("app.rs")),
            ("bar.rs", include_str!("bar.rs")),
            ("buddy.rs", include_str!("buddy.rs")),
            ("cal.rs", include_str!("cal.rs")),
            ("cast.rs", include_str!("cast.rs")),
            ("game.rs", include_str!("game.rs")),
            ("games.rs", include_str!("games.rs")),
            ("gfx.rs", include_str!("gfx.rs")),
            ("gfx_linux.rs", include_str!("gfx_linux.rs")),
            ("gfx_win.rs", include_str!("gfx_win.rs")),
            ("json.rs", include_str!("json.rs")),
            ("linux_main.rs", include_str!("linux_main.rs")),
            ("linux_pop.rs", include_str!("linux_pop.rs")),
            ("main.rs", include_str!("main.rs")),
            ("media.rs", include_str!("media.rs")),
            ("media_linux.rs", include_str!("media_linux.rs")),
            ("pixdata.rs", include_str!("pixdata.rs")),
            ("pop.rs", include_str!("pop.rs")),
            ("radio.rs", include_str!("radio.rs")),
            ("scene.rs", include_str!("scene.rs")),
            ("shelf.rs", include_str!("shelf.rs")),
            ("skins.rs", include_str!("skins.rs")),
            ("store.rs", include_str!("store.rs")),
            ("sys.rs", include_str!("sys.rs")),
            ("sys_linux.rs", include_str!("sys_linux.rs")),
            ("tuner.rs", include_str!("tuner.rs")),
            ("ui.rs", include_str!("ui.rs")),
            ("usage.rs", include_str!("usage.rs")),
            ("win_main.rs", include_str!("win_main.rs")),
        ];
        for (name, src) in sources {
            let n: usize = needles.iter().map(|p| src.matches(p.as_str()).count()).sum();
            let allowed = if name == "store.rs" { 1 } else { 0 };
            assert_eq!(n, allowed, "{name} reads APPDATA directly; use store::appdata_root()");
        }
    }
}

#[cfg(test)]
mod tab_config_tests {
    use super::*;

    fn cfg_from(text: &str) -> Config {
        let path = data_dir().join("config.ini");
        fs::write(&path, text).unwrap();
        load_config()
    }

    #[test]
    fn showing_or_hiding_a_tab_keeps_radio_in_step() {
        let mut c = Config { tabs_hidden: vec!["radio".into(), "games".into()], radio: false, ..load_defaults_for_test() };
        // Radio back on: the old radio=0 must not hide it again (found in the U3 live run)
        set_tab_hidden(&mut c, "radio", false);
        assert_eq!((c.tabs_hidden.clone(), c.radio), (vec!["games".to_string()], true));
        set_tab_hidden(&mut c, "radio", true);
        assert_eq!((c.tabs_hidden.clone(), c.radio), (vec!["radio".to_string(), "games".to_string()], false));
        set_tab_hidden(&mut c, "usage", true);
        set_tab_hidden(&mut c, "usage", true);
        assert_eq!(c.tabs_hidden, ["radio", "games", "usage"], "no duplicates, tab order");
        set_tab_hidden(&mut c, "games", false);
        assert_eq!(c.tabs_hidden, ["radio", "usage"]);
        assert!(!c.radio);
    }

    /// The defaults, without touching any file.
    fn load_defaults_for_test() -> Config {
        let mut c = Config { tabs_hidden: Vec::new(), ..cfg_defaults() };
        c.tabs_hidden = vec!["usage".into()];
        c
    }

    #[test]
    fn tabs_hidden_parses_known_keys_in_tab_order() {
        assert_eq!(parse_tabs_hidden("games, USAGE,usage,bogus,media"), ["media", "games", "usage"]);
        assert_eq!(parse_tabs_hidden(""), Vec::<String>::new());
    }

    // one test for everything that writes the shared scratch config.ini, so they don't race
    #[test]
    fn tab_config_defaults_round_trip_and_radio_sync() {
        // defaults: the ten tabs on, Usage off
        let d = cfg_from(DEFAULT_CONFIG);
        assert_eq!(d.tabs_hidden, ["usage"]);
        assert!(d.radio);
        // an older config without the key gets the default, and the key is written back
        let old = cfg_from("radio=1\n");
        assert_eq!(old.tabs_hidden, ["usage"]);
        assert!(fs::read_to_string(data_dir().join("config.ini")).unwrap().lines().any(|l| l == "tabs_hidden=usage"));
        // radio=0 (the Radio spec) hides the Radio tab through the list too
        let r = cfg_from("radio=0\ntabs_hidden=usage\n");
        assert_eq!(r.tabs_hidden, ["radio", "usage"]);
        assert!(!r.radio);
        // the list hides Radio: radio=0 is written back in step
        let l = cfg_from("radio=1\ntabs_hidden=radio,games\n");
        assert!(!l.radio);
        let text = fs::read_to_string(data_dir().join("config.ini")).unwrap();
        assert!(text.lines().any(|x| x == "radio=0") && text.lines().any(|x| x == "tabs_hidden=radio,games"), "{text}");
        // round trip: save, load, same
        let mut c = cfg_from(DEFAULT_CONFIG);
        c.tabs_hidden = vec!["clipboard".into(), "power".into()];
        sync_radio_tab(&mut c);
        save_config(&c);
        let back = load_config();
        assert_eq!(back.tabs_hidden, ["clipboard", "power"]);
        assert!(back.radio);
        // U7: per-model limits default on; the organization only as a UUID
        assert!(d.usage_bar_models && d.usage_org.is_empty());
        let u = cfg_from("usage_bar_models=0\nusage_org=AAAAAAAA-0000-4000-8000-000000000001\n");
        assert!(!u.usage_bar_models);
        assert_eq!(u.usage_org, "aaaaaaaa-0000-4000-8000-000000000001");
        assert_eq!(cfg_from("usage_org=../evil'\n").usage_org, "");
        let mut c = cfg_from(DEFAULT_CONFIG);
        c.usage_bar_models = false;
        c.usage_org = "aaaaaaaa-0000-4000-8000-000000000001".into();
        save_config(&c);
        let back = load_config();
        assert!(!back.usage_bar_models);
        assert_eq!(back.usage_org, c.usage_org);
        c.usage_plan = "Max 5x".into();
        save_config(&c);
        assert_eq!(load_config().usage_plan, "Max 5x");
        // T9: add-on settings survive a build that rewrites config.ini without them
        let addons = data_dir().join("addons.ini");
        let mut c = cfg_from(DEFAULT_CONFIG);
        c.usage_style = 3;
        c.usage_warn = 60;
        c.usage_org = "aaaaaaaa-0000-4000-8000-000000000002".into();
        c.usage_plan = "Max 20x".into();
        c.tabs_hidden = vec!["radio".into(), "games".into()];
        sync_radio_tab(&mut c);
        save_config(&c);
        let a = fs::read_to_string(&addons).unwrap();
        for k in ADDON_KEYS {
            assert!(has_key(&a, k), "addons.ini lacks {k}: {a}");
        }
        assert!(!has_key(&a, "buddy") && !has_key(&a, "hotkeys"), "addons.ini holds only the add-on keys: {a}");
        // an upstream-format config.ini (no add-on keys) plus addons.ini gives the add-on values
        let upstream: String = DEFAULT_CONFIG.lines().filter(|l| setting(l).is_none_or(|(k, _)| !ADDON_KEYS.contains(&k))).map(|l| format!("{l}\n")).collect();
        assert!(ADDON_KEYS.iter().all(|k| !has_key(&upstream, k)));
        let back = cfg_from(&upstream);
        assert_eq!((back.usage_style, back.usage_warn, back.usage_crit), (3, 60, 90));
        assert_eq!(back.usage_org, "aaaaaaaa-0000-4000-8000-000000000002");
        assert_eq!(back.usage_plan, "Max 20x");
        assert_eq!(back.tabs_hidden, ["radio", "games"]);
        assert!(!back.radio);
        // ... and they are written back to config.ini (and stay in addons.ini)
        let text = fs::read_to_string(data_dir().join("config.ini")).unwrap();
        for k in ADDON_KEYS {
            assert!(has_key(&text, k), "config.ini lacks {k} after the fix-up");
        }
        assert!(text.lines().any(|l| l == "usage_org=aaaaaaaa-0000-4000-8000-000000000002"));
        assert!(fs::read_to_string(&addons).unwrap().lines().any(|l| l == "usage_style=c"));
        // addons.ini never overrides a key config.ini has
        let mixed = format!("{upstream}usage_style=off\nusage_org=\n");
        let m = cfg_from(&mixed);
        assert_eq!((m.usage_style, m.usage_org.as_str()), (0, ""));
        assert_eq!(m.usage_warn, 60, "a missing key still comes from addons.ini");
        // no addons.ini: the defaults, and addons.ini is written
        fs::remove_file(&addons).unwrap();
        let d2 = cfg_from(&upstream);
        let def = cfg_defaults();
        assert_eq!((d2.usage_style, d2.usage_warn, d2.usage_crit, d2.usage_bar_models), (def.usage_style, def.usage_warn, def.usage_crit, def.usage_bar_models));
        assert_eq!((d2.usage_org.as_str(), d2.usage_plan.as_str()), ("", ""));
        assert_eq!(d2.tabs_hidden, ["usage"]);
        assert!(d2.radio);
        assert!(addons.exists());
        // no config.ini at all: written from the defaults, the same settings as DEFAULT_CONFIG
        fs::remove_file(&addons).unwrap();
        fs::remove_file(data_dir().join("config.ini")).unwrap();
        let _ = load_config();
        let written = fs::read_to_string(data_dir().join("config.ini")).unwrap();
        let pairs = |t: &str| {
            let mut v: Vec<String> = t.lines().filter(|l| setting(l).is_some()).map(|l| l.trim().to_string()).collect();
            v.sort();
            v
        };
        assert_eq!(pairs(&written), pairs(DEFAULT_CONFIG));
        // leave the default behind for any other test
        fs::write(data_dir().join("config.ini"), DEFAULT_CONFIG).unwrap();
        let _ = fs::remove_file(&addons);
    }
}
