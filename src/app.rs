//! Application state, animation and input handling. All of this runs on the
//! single UI thread, driven purely by window messages and a few short-lived
//! timers. When nothing is animating the process sits in GetMessage().

use std::sync::Arc;
use std::time::Instant;

use windows::core::*;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Direct2D::ID2D1Bitmap;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::Diagnostics::Debug::{Beep, MessageBeep};
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::WindowsAndMessaging::*;

use crate::gfx::*;
use crate::media::{self, Cmd, MediaState};
use crate::radio::{self, Kind, Radios, Req};
use crate::store::{self, AppEntry, Config, Todo};
use crate::sys;

// ------------------------------------------------------------------ layout

pub const EXP_W: f32 = 600.0;
pub const EXP_H: f32 = 250.0;
pub const COL_H: f32 = 34.0;
pub const COL_IDLE_W: f32 = 176.0;
pub const COL_MEDIA_W: f32 = 296.0;
pub const COL_TIMER_W: f32 = 132.0;
pub const MARGIN: f32 = 24.0; // room for spring overshoot
/// Width of the play/pause button at the collapsed pill's right end, over the
/// equaliser bars (logical px, so it scales with DPI). The pill is 30 or 34 tall.
pub const PILL_BTN_W: f32 = 38.0;
/// Spare room the window gets on each side while the hover squash plays (logical px).
const SQUASH_PAD: f32 = 6.0;

/// The play/pause button on the collapsed pill, in pill coordinates: the right end,
/// where the equaliser bars sit, at least 24 x 24.
pub fn pill_button_rect(w: f32, ch: f32) -> Rect {
    Rect::new(w - PILL_BTN_W, 0.0, PILL_BTN_W, ch.max(24.0))
}

/// Is a point in window coordinates (logical px) on the pill's play/pause button?
/// While the hover squash plays (`jiggle` > 0) the window is `pad` wider on each side
/// and the pill is scaled about its top centre, so the point is mapped back first.
pub fn on_pill_button(w: f32, ch: f32, jiggle: f32, pad: f32, x: f32, y: f32) -> bool {
    let (mut px, mut py) = (x, y);
    if jiggle > 0.0 {
        let (sx, sy) = crate::ui::squash(jiggle);
        px = w / 2.0 + (x - pad - w / 2.0) / sx;
        py = y / sy;
    }
    pill_button_rect(w, ch).contains(px, py)
}

/// Should a mouse move over the collapsed pill arm the hover-expand timer? Never on
/// the play/pause button, or the panel would open before it could be clicked.
pub fn arms_hover_expand(hover_expand: bool, on_button: bool) -> bool {
    hover_expand && !on_button
}
pub const MAX_TODO: usize = 5;
/// Files the Shelf tab holds.
pub const SHELF_MAX: usize = 12;

/// Rows the app picker shows at once.
pub const PICK_ROWS: usize = 5;

/// Settings pages the Controls tab links to (display, sound, network, power, all settings).
pub const SETTINGS_PAGES: [&str; 5] = [
    "ms-settings:display",
    "ms-settings:sound",
    "ms-settings:network",
    "ms-settings:powersleep",
    "ms-settings:",
];
pub const CLIP_ROWS: usize = 5;

/// Posted once per display refresh while something animates (see `pump`).
pub const WM_FRAME: u32 = 0x8000 + 12; // WM_APP + 12

/// Seconds a page cross-fade takes.
const PAGE_FADE_S: f32 = 0.20;

/// Display-synced frame source. WM_TIMER is the lowest-priority message and ticks at
/// the ~15.6 ms system clock, so animation driven by it stutters. This thread sleeps
/// in `DwmFlush` (returns at each vblank) and posts WM_FRAME, which beats WM_TIMER in
/// the queue. It parks when nothing animates, so idle cost stays zero.
mod pump {
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::OnceLock;
    use std::thread::{self, Thread};
    use std::time::Duration;

    use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
    use windows::Win32::Graphics::Dwm::DwmFlush;
    use windows::Win32::UI::WindowsAndMessaging::PostMessageW;

    static ON: AtomicBool = AtomicBool::new(false);
    /// A WM_FRAME is queued and not yet handled; never queue a second one.
    static PENDING: AtomicBool = AtomicBool::new(false);
    static THREAD: OnceLock<Thread> = OnceLock::new();

    pub fn set(hwnd: isize, on: bool) {
        ON.store(on, Ordering::Release);
        if !on {
            return;
        }
        let t = THREAD.get_or_init(|| {
            thread::spawn(move || loop {
                while !ON.load(Ordering::Acquire) {
                    thread::park();
                }
                if unsafe { DwmFlush() }.is_err() {
                    thread::sleep(Duration::from_millis(16));
                }
                if ON.load(Ordering::Acquire) && !PENDING.swap(true, Ordering::AcqRel) {
                    unsafe {
                        let _ = PostMessageW(Some(HWND(hwnd as *mut _)), super::WM_FRAME, WPARAM(0), LPARAM(0));
                    }
                }
            })
            .thread()
            .clone()
        });
        t.unpark();
    }

    pub fn handled() {
        PENDING.store(false, Ordering::Release);
    }
}

const T_ANIM: usize = 1;
const T_SEC: usize = 2;
const T_MIN: usize = 3;
const T_LEAVE: usize = 4;
const T_HOVER: usize = 5;
const T_PASTE: usize = 6;
const T_EDGE: usize = 8;
const T_PEEK: usize = 9;
const T_FSCHK: usize = 10;
const T_STATS: usize = 18;
const T_GAME: usize = 19;
const T_WATER: usize = 20;
const T_EYES: usize = 21;
/// One-shot: hides the cycle page dots 2 s after the last scroll.
const T_DOTS: usize = 22;
/// One-shot, rare (3 to 8 minutes): the next buddy peek over the notch.
const T_BPEEK: usize = 23;
/// One-shot, 10 s after pressing play: the station never answered (no `MediaOpened`).
const T_RADIO: usize = 24;
/// How long a station may take to open before Nock gives up on it.
const RADIO_CONNECT_MS: u32 = 10_000;
/// One-shot, 15 s after an opened stream starts buffering: the connection was lost.
/// Killed when it plays again (or is paused, stopped or fails).
const T_RSTALL: usize = 25;
/// How long an opened stream may sit in Buffering before Nock gives up on it.
const RADIO_STALL_MS: u32 = 15_000;
/// What the strip says when an opened stream dropped (stall timeout, ended, failed).
const RADIO_LOST: &str = "Connection lost";
/// One-shot, 15 s after Windows reports the network is back: if the audio has not moved
/// on by then, the connection is lost. Killed when it plays again, pauses, fails or stops.
const T_RNET: usize = 26;
/// How long after the network returns the audio may take to resume.
const RADIO_RESUME_MS: u32 = 15_000;
/// The position must move at least this much (1 s, in 100 ns ticks) in those 15 s.
const RADIO_RESUME_TICKS: i64 = 10_000_000;
/// Station rows the Radio tab shows at once.
pub const RADIO_ROWS: usize = 4;
/// One-shot, re-armed while a Favorites drag holds the pointer near the list's top or
/// bottom edge: scroll one row. Only runs during a drag.
const T_FSCROLL: usize = 27;
/// Repeating, every `usage::POLL_MS` while `usage_style` isn't off: fetch the Claude plan usage.
const T_USAGE: usize = 28;
/// One-shot, 5 s after the Usage tab's Refresh was clicked: redraw it as clickable again.
const T_UREFRESH: usize = 29;
/// How long the Refresh button stays off after a click.
const USAGE_REFRESH_LOCK_MS: u32 = 5000;
/// Posted when the window loses mouse capture, so a Favorites drag can be cancelled
/// outside the `WM_CAPTURECHANGED` call (which arrives inside `ReleaseCapture`).
pub const WM_FAVLOST: u32 = 0x8000 + 16; // WM_APP + 16
/// Hotkey id for Esc, registered only while a Favorites drag runs (the panel never
/// takes keyboard focus, so a plain key message would not arrive).
pub const HK_FAV_ESC: i32 = 4;
/// Width of the grip at the left of a Favorites row (logical px, full row height).
pub const FAV_GRIP_W: f32 = 24.0;
/// The pointer must move more than this (logical px) after pressing a grip to start a drag.
const FAV_DRAG_PX: f32 = 4.0;
/// How long the other rows take to slide into place.
const FAV_SLIDE_S: f32 = 0.12;
/// Auto-scroll starts this close to the list's top or bottom edge (logical px).
const FAV_EDGE: f32 = 24.0;
/// Auto-scroll: ms per row at the edge (or past it) and at the start of the zone.
const FAV_SCROLL_FAST_MS: u32 = 70;
const FAV_SCROLL_SLOW_MS: u32 = 320;
/// Upstream 0.13.1: fires once after media pauses, so the idle pill goes back to the clock.
/// Upstream uses 24; the fork moves it to 30 because 24 to 29 are the radio and usage timers.
const T_MPAUSE: usize = 30;
/// how long a paused track keeps the idle pill before the clock returns
const MEDIA_PAUSE_GRACE_MS: u32 = 5000;
/// How long a peek lasts, seconds.
const PEEK_SECS: f32 = 1.5;

/// Does the idle pill keep showing the track? Playing: yes. Paused: for
/// `MEDIA_PAUSE_GRACE_MS` (upstream 0.13.1, then the clock returns), except Nock's own
/// paused radio, which stays so the pill's play button can resume it (T9).
pub fn pill_keeps_track(has_track: bool, playing: bool, paused_ms: Option<u128>, radio_paused: bool) -> bool {
    has_track && (playing || radio_paused || paused_ms.is_none_or(|ms| ms < MEDIA_PAUSE_GRACE_MS as u128))
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Page {
    Media,
    Controls,
    Clipboard,
    Shelf,
    Apps,
    Tasks,
    Game,
    Stats,
    Power,
    Radio,
    /// Claude plan usage (a placeholder until U3).
    Usage,
}

/// Every tab, in order (Usage last). Which ones have a button in the row is set in the
/// tray's Tabs menu (`tabs_hidden`, see `App::pages`); a hidden tab still works.
pub const PAGES: [Page; 11] = [
    Page::Media,
    Page::Radio,
    Page::Controls,
    Page::Tasks,
    Page::Stats,
    Page::Clipboard,
    Page::Shelf,
    Page::Apps,
    Page::Game,
    Page::Power,
    Page::Usage,
];

/// A tab's key in config.ini (`tabs_hidden`), the same order as `store::TAB_KEYS`.
pub fn page_key(p: Page) -> &'static str {
    store::TAB_KEYS[PAGES.iter().position(|q| *q == p).unwrap_or(0)]
}

/// One line of the tray's Tabs menu.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TabItem {
    pub page: Page,
    /// Its button is in the row.
    pub shown: bool,
    /// Can be clicked: not the last tab left, and not one there is no room for.
    pub enabled: bool,
}

/// The Tabs menu for these shown tabs: every tab in order, which are on, which can change,
/// and whether the row is full ("Hide a tab to add one"). `shown` = the tabs drawn
/// ([`App::row_pages`]); capacity is the real row width with the measured labels `px`.
/// A tab config.ini lists but that has no room is unticked and greyed out.
pub fn tab_menu(shown: &[Page], px: &crate::ui::TabPx) -> (Vec<TabItem>, bool) {
    let items: Vec<TabItem> = PAGES
        .iter()
        .map(|&p| {
            let on = shown.contains(&p);
            let enabled = if on {
                shown.len() > 1
            } else {
                let with: Vec<Page> = PAGES.iter().copied().filter(|q| *q == p || shown.contains(q)).collect();
                crate::ui::tab_row_fits(&with, px)
            };
            TabItem { page: p, shown: on, enabled }
        })
        .collect();
    let full = items.iter().any(|i| !i.shown && !i.enabled);
    (items, full)
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Act {
    Collapse,
    /// Usage tab: fetch the usage now.
    UsageRefresh,
    Pin,
    Tab(Page),
    Prev,
    PlayPause,
    Next,
    Seek,
    Quick(u8),
    ClipItem(usize),
    ClipClear,
    Launch(usize),
    TimerPreset(u32),
    /// type any number of minutes
    TimerCustom,
    /// pin / unpin the n-th clipboard row
    ClipPin(usize),
    /// type to filter the clipboard list
    ClipSearch,
    ClipSearchClear,
    /// start a focus session on the n-th to-do
    TodoFocus(usize),
    /// open a Windows Settings page: an index into `SETTINGS_PAGES`
    OpenSettings(usize),
    /// Apps tab: open the picker / pin the n-th listed app / unpin the n-th pinned app / leave
    AppAdd,
    AppPick(usize),
    AppUnpin(usize),
    AppDone,
    AppSearch,
    /// the app list took too long: ask again
    AppRetry,
    /// look for new / changed apps again (keeps showing the current list meanwhile)
    AppRefresh,
    /// restart / shut down (asks to click twice)
    PowerRestart,
    PowerShutdown,
    /// click inside the running game
    GameClick,
    /// pick a game on the arcade screen
    GamePick(usize),
    /// back to the arcade screen
    GameBack,
    TimerToggle,
    TimerReset,
    TodoToggle(usize),
    TodoDel(usize),
    TodoAdd,
    /// Shelf tab: press on the n-th file (click opens it, dragging takes it out) / remove it / remove all
    ShelfItem(usize),
    ShelfDel(usize),
    ShelfClear,
    /// Radio tab: show the Top / Search / Favorites list
    RadioList(RList),
    /// click the search box, then type; Enter searches
    RadioSearch,
    RadioSearchClear,
    /// play the n-th station of the list shown / star or unstar it
    RadioPlay(usize),
    RadioStar(usize),
    /// the grip at the left of the n-th Favorites row: press and move to reorder
    RadioGrip(usize),
    /// the now-playing strip's button: stop, resume, or play the last station again
    RadioToggle,
    /// the list could not be loaded: ask again
    RadioRetry,
}

/// Which list the Radio tab shows.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum RList {
    #[default]
    Top,
    Search,
    Favs,
}

/// What the now-playing strip says.
#[derive(Clone, PartialEq, Debug, Default)]
pub enum RStatus {
    /// nothing playing (never played, or stopped)
    #[default]
    Idle,
    /// pressed play, the station has not opened yet
    Connecting,
    /// opened, waiting for data (not an error: it flips back to Playing by itself)
    Buffering,
    Playing,
    /// paused from the Windows media flyout or Nock's Media card
    Paused,
    /// Windows reports no network; the player is kept and waits for it to come back
    NoNetwork,
    /// the audio did not come back after the network did: the same station is being
    /// restarted once, automatically (a new player that has not opened yet)
    Reconnecting,
    Error(String),
}

/// The Radio tab's state. The player only exists while a station plays.
#[derive(Default)]
pub struct RadioUi {
    pub list: RList,
    /// None = not loaded yet
    pub top: Option<Vec<crate::tuner::Station>>,
    pub search: Option<Vec<crate::tuner::Station>>,
    pub favs: Vec<crate::tuner::Station>,
    pub favs_loaded: bool,
    /// fetches still running (their ids)
    pub top_fetch: Option<usize>,
    pub search_fetch: Option<usize>,
    /// the last fetch of that list failed
    pub top_err: bool,
    pub search_err: bool,
    /// text in the search box, and the text the shown results are for
    pub query: String,
    pub searched: String,
    pub scroll: usize,
    pub player: Option<crate::tuner::Player>,
    /// the station playing, or last played
    pub now: Option<crate::tuner::Station>,
    pub status: RStatus,
    /// the current player has opened its stream
    pub opened: bool,
    /// counts players, so events from an old one are ignored
    pub gen: usize,
    /// Windows reported the network gone while this player lived (and not back yet)
    pub net_down: bool,
    /// player position when the network came back (for the 15 s resume check)
    pub resume_from: i64,
    /// the current player is the automatic restart after a network drop and has not
    /// opened yet: if it fails, that is "Connection lost" (and no second restart)
    pub restart: bool,
    /// the country the Top list is for (the Windows region), if any
    pub country: Option<String>,
    /// the last station, highlighted in its list after a restart (its URL); cleared when
    /// another station is played
    pub hl: Option<String>,
    /// scroll the highlighted station into view once its list has arrived
    pub hl_pending: bool,
    /// the last station was restored this session (only on the first open of the tab)
    pub restored: bool,
}

/// The station last played from a list, and which list (T8). Saved to `radio_last.txt` on
/// play; on the first open of the Radio tab it is shown again (not played).
#[derive(Clone, Debug, PartialEq)]
pub struct LastStation {
    pub list: RList,
    /// the search text, for a station found by search
    pub query: String,
    pub station: crate::tuner::Station,
}

impl LastStation {
    /// `list=search`, `query=...`, `station=<a station line>`, one per line.
    pub fn to_text(&self) -> String {
        let clean = |s: &str| s.replace(['|', '\r', '\n'], " ").trim().to_string();
        let st = &self.station;
        let list = match self.list {
            RList::Top => "top",
            RList::Search => "search",
            RList::Favs => "favorites",
        };
        format!(
            "list={list}\nquery={}\nstation={}|{}|{}|{}|{}|{}|{}|{}\n",
            clean(&self.query),
            clean(&st.uuid),
            clean(&st.name),
            clean(&st.countrycode),
            clean(&st.codec),
            st.bitrate,
            st.hls as u8,
            clean(&st.tags),
            clean(&st.url)
        )
    }

    /// None when the text is not a whole, sound record.
    pub fn parse(text: &str) -> Option<LastStation> {
        let field = |k: &str| text.lines().find_map(|l| l.trim_end_matches('\r').strip_prefix(k).map(str::to_string));
        let list = match field("list=")?.trim() {
            "top" => RList::Top,
            "search" => RList::Search,
            "favorites" => RList::Favs,
            _ => return None,
        };
        let station = crate::tuner::parse_line(&field("station=")?)?;
        Some(LastStation { list, query: field("query=").unwrap_or_default().trim().to_string(), station })
    }
}

/// How to show the last station again when the Radio tab opens.
#[derive(Clone, Debug, PartialEq)]
pub struct RadioRestore {
    pub list: RList,
    /// run this search again
    pub search: Option<String>,
    /// highlight this station (its URL) in the list once it is there
    pub hl: Option<String>,
}

/// Top: that list, highlighted. Search: the same search again, highlighted if it comes back.
/// Favorites: that list, highlighted only if it is still a favorite. A search with no usable
/// text falls back to Top.
pub fn radio_restore(last: &LastStation, favs: &[crate::tuner::Station]) -> RadioRestore {
    let url = Some(last.station.url.clone());
    match last.list {
        RList::Favs => RadioRestore { list: RList::Favs, search: None, hl: url.filter(|u| favs.iter().any(|f| f.url == *u)) },
        RList::Search if crate::tuner::query_for(&last.query).is_some() => RadioRestore { list: RList::Search, search: Some(last.query.clone()), hl: url },
        _ => RadioRestore { list: RList::Top, search: None, hl: url },
    }
}

/// The scroll that puts the station `url` in view in `view` (`rows` visible), or None when it
/// isn't in the list. It goes in the first row, or as far down as the list allows.
pub fn radio_scroll_to(view: &[crate::tuner::Station], url: &str, rows: usize) -> Option<usize> {
    let i = view.iter().position(|s| s.url == url)?;
    Some(i.min(view.len().saturating_sub(rows)))
}

impl RadioUi {
    /// The stations of the list shown (empty while it loads).
    pub fn view(&self) -> &[crate::tuner::Station] {
        match self.list {
            RList::Top => self.top.as_deref().unwrap_or(&[]),
            RList::Search => self.search.as_deref().unwrap_or(&[]),
            RList::Favs => &self.favs,
        }
    }

    /// The list shown is waiting for the directory.
    pub fn loading(&self) -> bool {
        match self.list {
            RList::Top => self.top_fetch.is_some(),
            RList::Search => self.search_fetch.is_some(),
            RList::Favs => false,
        }
    }

    /// The list shown failed to load.
    pub fn failed(&self) -> bool {
        match self.list {
            RList::Top => self.top_err && self.top_fetch.is_none(),
            RList::Search => self.search_err && self.search_fetch.is_none(),
            RList::Favs => false,
        }
    }

    pub fn is_fav(&self, st: &crate::tuner::Station) -> bool {
        self.favs.iter().any(|f| f.url == st.url)
    }

    /// A station is playing, connecting, buffering or paused (a player exists for it).
    pub fn active(&self) -> bool {
        matches!(self.status, RStatus::Connecting | RStatus::Reconnecting | RStatus::Buffering | RStatus::Playing | RStatus::Paused | RStatus::NoNetwork)
    }

    /// The station in the list is the one playing (or connecting).
    pub fn is_now(&self, st: &crate::tuner::Station) -> bool {
        self.active() && self.now.as_ref().is_some_and(|n| n.url == st.url)
    }
}

#[derive(Clone, Copy)]
pub struct Hit {
    pub r: Rect,
    pub act: Act,
}

#[derive(Clone, Copy)]
enum Drag {
    Seek(Rect),
    /// reordering Favorites by a row's grip
    Fav(FavDrag),
}

/// A Favorites row being dragged. Nothing is reordered until the drop.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FavDrag {
    /// the row's index in the favorites
    pub from: usize,
    /// where it lands if dropped now
    pub to: usize,
    /// pointer y minus the row's top at the press (window coordinates)
    pub grab: f32,
    /// pointer y (window coordinates, logical px)
    pub y: f32,
}

/// Favorites rows easing between slots (during a drag, and briefly after the drop or
/// cancel). Slots are row positions in the whole list; index k is the k-th favorite.
pub struct FavSlide {
    pub from: Vec<f32>,
    pub to: Vec<f32>,
    pub t0: Instant,
}

impl FavSlide {
    /// The slot the k-th row is drawn at now.
    pub fn at(&self, k: usize, now: Instant) -> f32 {
        let (Some(a), Some(b)) = (self.from.get(k), self.to.get(k)) else { return k as f32 };
        a + (b - a) * ease_out(now.saturating_duration_since(self.t0).as_secs_f32() / FAV_SLIDE_S)
    }

    pub fn done(&self, now: Instant) -> bool {
        now.saturating_duration_since(self.t0).as_secs_f32() >= FAV_SLIDE_S
    }
}

/// Cubic ease-out over 0..1 (clamped).
fn ease_out(t: f32) -> f32 {
    1.0 - (1.0 - t.clamp(0.0, 1.0)).powi(3)
}

/// Move the item at `i` to index `j` (the others keep their order).
pub fn move_item<T>(v: &mut Vec<T>, i: usize, j: usize) {
    if i >= v.len() || i == j {
        return;
    }
    let x = v.remove(i);
    v.insert(j.min(v.len()), x);
}

/// A grip press becomes a drag once the pointer has moved more than about 4 px.
pub fn grip_drag_starts(x0: f32, y0: f32, x: f32, y: f32) -> bool {
    (x - x0).hypot(y - y0) > FAV_DRAG_PX
}

/// The slot each of `n` rows takes while the row `from` is dragged to `to`: the others
/// close up behind it and open a gap at `to` (the dragged row itself gets `to`).
pub fn fav_slots(n: usize, from: usize, to: usize) -> Vec<f32> {
    (0..n)
        .map(|k| {
            if k == from {
                return to as f32;
            }
            let k2 = if k > from { k - 1 } else { k };
            (if k2 >= to { k2 + 1 } else { k2 }) as f32
        })
        .collect()
}

/// Top of the dragged row: it follows the pointer, clamped to the rows shown.
pub fn fav_row_top(pointer_y: f32, grab: f32, list_top: f32, pitch: f32, rows_shown: usize) -> f32 {
    let max = list_top + rows_shown.saturating_sub(1) as f32 * pitch;
    (pointer_y - grab).clamp(list_top, max)
}

/// Where the dragged row lands: the slot nearest its top, counting the rows scrolled away.
pub fn fav_drop_index(row_top: f32, list_top: f32, pitch: f32, scroll: usize, n: usize) -> usize {
    let row = ((row_top - list_top) / pitch).round() as isize + scroll as isize;
    row.clamp(0, n.saturating_sub(1) as isize) as usize
}

/// Auto-scroll near the list's edges: `Some((down, ms per row))` within `FAV_EDGE` of the
/// top or bottom (or past it), faster nearer the edge; `None` elsewhere.
pub fn fav_autoscroll(pointer_y: f32, top: f32, bottom: f32) -> Option<(bool, u32)> {
    let speed = |d: f32| {
        let k = (d.max(0.0) / FAV_EDGE).min(1.0);
        FAV_SCROLL_FAST_MS + ((FAV_SCROLL_SLOW_MS - FAV_SCROLL_FAST_MS) as f32 * k) as u32
    };
    if pointer_y < top + FAV_EDGE {
        Some((false, speed(pointer_y - top)))
    } else if pointer_y > bottom - FAV_EDGE {
        Some((true, speed(bottom - pointer_y)))
    } else {
        None
    }
}

// ------------------------------------------------------------------ spring

#[derive(Clone, Copy)]
pub struct Spring {
    pub x: f32,
    v: f32,
}

impl Spring {
    fn new(x: f32) -> Self {
        Spring { x, v: 0.0 }
    }
    fn step(&mut self, target: f32, dt: f32) {
        const K: f32 = 520.0; // stiffness
        const ZETA: f32 = 0.82; // slightly under-damped: a hint of overshoot
        let c = 2.0 * ZETA * K.sqrt();
        let a = K * (target - self.x) - c * self.v;
        self.v += a * dt;
        self.x += self.v * dt;
    }
    fn settled(&self, target: f32) -> bool {
        (target - self.x).abs() < 0.25 && self.v.abs() < 3.0
    }
}

/// A Previous / Next press that has not shown up as a new track yet. The panel keeps
/// showing the old track (with a spinner) instead of dropping to "Nothing playing"
/// while the player loads the next one.
pub struct Skip {
    pub t0: Instant,
    pub next: bool,
    pub snap: MediaState,
    pub art: Option<ID2D1Bitmap>,
}

// --------------------------------------------------------------------- app

pub struct App {
    pub hwnd: HWND,
    pub gfx: Gfx,
    pub scale: f32,
    pub mon: RECT,
    pub cfg: Config,

    // window animation
    pub sw: Spring,
    pub sh: Spring,
    pub expanded: bool,
    pub pinned: bool,
    pub hidden: bool,
    pub tucked: bool,
    /// A full-screen app (or tuck) is hiding the bar and notch, ignoring any peek.
    fs_hidden: bool,
    /// The bar/notch are temporarily shown over a full-screen video/browser.
    peek: bool,
    fs_peekable: bool,
    pub bar: Option<crate::bar::Bar>,
    pub pop: Option<crate::pop::Pop>,
    pub page: Page,
    pub eq_phase: f32,
    last_tick: Instant,
    /// page being faded out, and how far the cross-fade has got (1.0 = finished)
    pub prev_page: Page,
    pub page_t: f32,
    /// waiting for the player to load the track a Previous / Next press asked for
    pub skip: Option<Skip>,
    /// when the current track stopped playing (None while it plays)
    pub media_paused_at: Option<Instant>,
    /// a window covers the notch (only tracked with the smart-hide option)
    smart_hit: bool,
    /// opacity of the notch and bar while they fade in or out, and where that is heading
    fade: f32,
    fade_to: f32,
    /// the fade-out has finished: now really hide
    fade_out_done: bool,
    /// the sliding highlight behind the active tab (x and width, in points)
    pub tab_x: f32,
    pub tab_w: f32,
    /// hover fade per control: (control, 0..1), so highlights ease in and out
    pub hover: Vec<(Act, f32)>,
    /// CPU / memory bars as drawn (they glide to the real value)
    pub bar_cpu: f32,
    pub bar_mem: f32,
    anim_ms: u32,
    sec_on: bool,

    // input
    pub hits: Vec<Hit>,
    pub hot: Option<Act>,
    drag: Option<Drag>,
    /// CPU and memory percent for the top bar (when enabled)
    pub stats: Option<(u32, u32)>,
    cpu_prev: (u64, u64),
    /// Claude plan usage: the last good snapshot and its staleness. The UI only reads it.
    pub usage: crate::usage::Usage,
    /// When the Usage tab's Refresh was last clicked (it is off for 5 s after).
    pub usage_click: Option<Instant>,
    /// The clipboard's sequence number when a session key was read from it: cleared after
    /// the key is saved only if nothing was copied since.
    pub key_clip_seq: Option<u32>,
    /// T9: the start-up re-check of the stored key ran (once per run); true while its
    /// answer is out, so [`Self::on_usage_key`] treats it as a quiet recovery.
    org_recheck_done: bool,
    org_rechecking: bool,
    /// U9: the check out now is of a key the browser extension captured.
    key_from_ext: bool,
    /// U9: a key the extension left while Nock wasn't running was looked for (once per run).
    captured_looked: bool,
    /// [`Self::tab_px`]'s cache: (scale it was measured at, widths).
    tab_px_cache: std::cell::Cell<(f32, crate::ui::TabPx)>,
    pub seek_frac: Option<f32>,
    tracking: bool,

    // media
    pub media: media::Handle,
    pub mstate: MediaState,
    pub art: Option<ID2D1Bitmap>,
    art_bytes: Option<Arc<Vec<u8>>>,
    art_gen: u64,
    pub accent: Color,

    // controls
    pub volume: f32,
    pub muted: bool,
    pub has_volume: bool,
    pub radio: radio::Handle,
    pub radios: Radios,
    pub brightness: Option<u32>,
    bri_asked: bool,

    // clipboard
    pub clips: Vec<String>,
    /// pinned items: kept first, never cleared, saved between runs (also works as snippets)
    pub pins: Vec<String>,
    /// files parked on the Shelf tab (full paths) and their icons
    pub shelf: Vec<String>,
    pub shelf_icons: Vec<Option<ID2D1Bitmap>>,
    /// a file is being dragged over the notch
    pub shelf_hover: bool,
    /// the drag itself opened the panel, so closing it again if nothing is dropped
    shelf_auto_open: bool,
    /// pressed a shelf file: (index, x, y); becomes a drag once the pointer moves
    shelf_press: Option<(usize, f32, f32)>,
    /// pressed a Favorites grip: (index, x, y); becomes a drag after about 4 px, else nothing
    fav_press: Option<(usize, f32, f32)>,
    /// Favorites rows sliding (during a drag, and for 120 ms after it ends)
    pub fav_slide: Option<FavSlide>,
    /// the Esc hotkey is registered (only during a Favorites drag)
    fav_esc: bool,
    /// the auto-scroll timer is armed
    fav_scroll_on: bool,
    /// our own drag-out is running (no auto-close meanwhile)
    shelf_out: bool,
    pub clip_filter: String,
    pub entry_search: bool,
    pub clip_scroll: usize,
    /// months the top-bar calendar is shown away from the current month
    pub cal_off: i32,
    ignore_clip: Option<String>,

    // launcher
    pub apps: Vec<AppEntry>,
    pub app_icons: Vec<Option<ID2D1Bitmap>>,

    // tasks
    pub timer_total_s: u32,
    /// Which page the scroll-up cycle is on: 0 time only, 1 date, 2 tasks left, 3 focus today.
    pub cycle: u8,
    /// The page dots stay visible until then.
    pub cycle_until: Option<Instant>,
    /// When the running buddy peek started.
    bpeek: Option<Instant>,
    /// Width of the glance last time the minute timer looked (to resize the pill when it changes).
    glance_last: f32,
    /// the task being focused on, and whether the timer is running a break
    pub timer_task: Option<String>,
    pub break_mode: bool,
    /// focus length to come back to after an automatic break
    cycle_focus_s: u32,
    /// today's focus minutes and finished tasks
    pub focus_today: u32,
    pub done_today: u32,
    timer_left_ms: i64,
    timer_start: Option<Instant>,
    pub todos: Vec<Todo>,
    pub entering: Option<Vec<u16>>,
    /// the text being typed is a timer length in minutes, not a task
    pub entry_timer: bool,
    /// the notch was opened by the quick-add hotkey, so close it again afterwards
    capture_open: bool,
    /// output level 0..1 driving the music glow, smoothed
    pub level: f32,
    /// click squish and hover jiggle, both decaying 1 -> 0
    pub squish: f32,
    pub jiggle: f32,
    /// the cursor is on the collapsed pill's play/pause button (its right end)
    pub pill_btn_hot: bool,
    pub fx_phase: f32,
    beat_start: Option<Instant>,
    confetti_start: Option<Instant>,
    /// what the pill says while it pulses ("Time's up", "Drink water")
    pub alert_msg: &'static str,
    pub hub: crate::games::Hub,
    /// Apps tab picker: open?, the installed apps (None while loading), search text, scroll
    pub picking: bool,
    pub app_list: Option<Vec<(String, String)>>,
    pub app_loading: bool,
    /// when the current app-list request started (for the "taking too long" retry)
    pub app_load_t0: Option<Instant>,
    pub app_filter: String,
    pub app_scroll: usize,
    /// icons of the rows shown so far, by app id
    pub picker_icons: Vec<(String, Option<windows::Win32::Graphics::Direct2D::ID2D1Bitmap>)>,
    /// seconds, for spinners
    pub spin_t: f32,
    /// which power button (1 restart, 2 shut down) was clicked once, and when
    pub power_confirm: Option<(u8, Instant)>,
    /// live numbers for the Stats page
    pub stat_cpu: u32,
    pub stat_mem: u32,
    stat_prev: (u64, u64),
    pub stat_hist: Vec<f32>,
    /// pointer inside the open panel (logical px) and whether the button is held, for the games
    cursor_x: f32,
    cursor_y: f32,
    mouse_down: bool,
    /// interval of the page animation timer (0 = off)
    page_ms: u32,
    game_last: Instant,
    prev_fg: HWND,
    /// Bluetooth device being connected/disconnected: (address, connect?, name).
    pub bt_busy: Option<(u64, bool, String)>,
    /// Frame counter for the connecting animations.
    pub link_phase: u32,
    /// Result of the last Wi-Fi/Bluetooth attempt, shown briefly: (which, text, ok).
    pub link_msg: Option<(crate::bar::BarAct, String, bool)>,
    /// Wi-Fi password being typed in the dropdown.
    pub pw: Option<crate::pop::PwEntry>,
    pub pw_prev_fg: HWND,
    pub buddy: Option<crate::buddy::Buddy>,
    pub stage: Option<crate::scene::Stage>,
    pub scene_seen: bool,
    /// Set when the focus timer finishes: the pill pulses and shows "Time's up".
    alert_until: Option<Instant>,
    /// smart hints: low-battery warning already shown, minutes of continuous use so far
    batt_warned: bool,
    active_min: u16,
    /// what clicking the pill does while a copied-link/path hint is showing
    alert_act: Option<AlertAct>,
    /// colour dot shown beside a "Colour copied" hint
    pub alert_swatch: Option<Color>,
    /// when the microphone started being used (a call), for the pill
    pub call_since: Option<Instant>,
    pub mic_muted: bool,
    /// text for a meeting hint ("Standup 5m"), shown instead of alert_msg when set
    pub alert_label: String,
    /// start of the meeting a hint is about (local epoch), so its countdown stays live
    pub alert_start: Option<i64>,
    /// minutes since the calendar link was fetched, and the meeting already announced
    cal_age: u16,
    cal_seen: Option<(i64, u8)>,
    /// the Radio tab: lists, search, the player and its state
    pub rad: RadioUi,
}

enum AlertAct {
    Open(String),
    Reveal(String),
}

pub const DEFAULT_ACCENT: Color = Color(0.40, 0.62, 1.0, 1.0);

impl App {
    pub fn new(hwnd: HWND, scale: f32) -> Result<App> {
        let max_w = ((EXP_W + MARGIN) * scale).ceil() as i32 + 2;
        let max_h = ((EXP_H + MARGIN) * scale).ceil() as i32 + 2;
        let gfx = Gfx::new(max_w, max_h, scale)?;
        let mut a = App {
            hwnd,
            gfx,
            scale,
            mon: RECT::default(),
            cfg: store::load_config(),
            sw: Spring::new(COL_IDLE_W),
            sh: Spring::new(COL_H), // corrected in new() once cfg is known
            expanded: false,
            pinned: false,
            hidden: false,
            tucked: false,
            fs_hidden: false,
            peek: false,
            fs_peekable: false,
            bar: None,
            pop: None,
            page: Page::Media,
            eq_phase: 0.0,
            last_tick: Instant::now(),
            prev_page: Page::Media,
            page_t: 1.0,
            skip: None,
            media_paused_at: None,
            smart_hit: false,
            fade: 1.0,
            fade_to: 1.0,
            fade_out_done: false,
            tab_x: 0.0,
            tab_w: 0.0,
            hover: Vec::new(),
            bar_cpu: 0.0,
            bar_mem: 0.0,
            anim_ms: 0,
            sec_on: false,
            hits: Vec::new(),
            hot: None,
            drag: None,
            stats: None,
            usage: Default::default(),
            usage_click: None,
            key_clip_seq: None,
            org_recheck_done: false,
            org_rechecking: false,
            key_from_ext: false,
            captured_looked: false,
            tab_px_cache: std::cell::Cell::new((0.0, [0.0; 11])),
            cpu_prev: (0, 0),
            seek_frac: None,
            tracking: false,
            media: media::start(hwnd.0 as isize),
            mstate: MediaState::default(),
            art: None,
            art_bytes: None,
            art_gen: 0,
            accent: DEFAULT_ACCENT,
            volume: 0.0,
            muted: false,
            has_volume: false,
            radio: radio::start(hwnd.0 as isize),
            radios: Radios::default(),
            brightness: None,
            bri_asked: false,
            clips: Vec::new(),
            pins: store::load_pins(),
            shelf: store::load_shelf(),
            shelf_icons: Vec::new(),
            shelf_hover: false,
            shelf_auto_open: false,
            shelf_press: None,
            fav_press: None,
            fav_slide: None,
            fav_esc: false,
            fav_scroll_on: false,
            shelf_out: false,
            clip_filter: String::new(),
            entry_search: false,
            clip_scroll: 0,
            cal_off: 0,
            ignore_clip: None,
            apps: store::load_apps(),
            app_icons: Vec::new(),
            timer_total_s: 25 * 60,
            cycle: 0,
            cycle_until: None,
            bpeek: None,
            glance_last: 0.0,
            timer_task: None,
            break_mode: false,
            cycle_focus_s: 25 * 60,
            focus_today: store::load_focus_today().0,
            done_today: store::load_focus_today().1,
            timer_left_ms: 25 * 60 * 1000,
            timer_start: None,
            todos: store::load_todos(),
            entering: None,
            entry_timer: false,
            capture_open: false,
            level: 0.0,
            squish: 0.0,
            jiggle: 0.0,
            pill_btn_hot: false,
            fx_phase: 0.0,
            beat_start: None,
            confetti_start: None,
            alert_msg: "Time's up",
            hub: crate::games::Hub::new(store::load_bests()),
            picking: false,
            app_list: None,
            app_loading: false,
            app_load_t0: None,
            app_filter: String::new(),
            app_scroll: 0,
            picker_icons: Vec::new(),
            spin_t: 0.0,
            power_confirm: None,
            stat_cpu: 0,
            stat_mem: 0,
            stat_prev: (0, 0),
            stat_hist: Vec::new(),
            cursor_x: 0.0,
            cursor_y: 0.0,
            mouse_down: false,
            page_ms: 0,
            game_last: Instant::now(),
            prev_fg: HWND::default(),
            bt_busy: None,
            link_phase: 0,
            link_msg: None,
            pw: None,
            pw_prev_fg: HWND::default(),
            buddy: None,
            stage: None,
            scene_seen: false,
            alert_until: None,
            batt_warned: false,
            alert_act: None,
            alert_swatch: None,
            call_since: None,
            mic_muted: false,
            alert_label: String::new(),
            alert_start: None,
            cal_age: 60,
            cal_seen: None,
            active_min: 0,
            rad: RadioUi::default(),
        };
        a.update_monitor();
        sys::watch_mic(hwnd.0 as isize);
        sys::watch_mic_sessions(hwnd.0 as isize);
        a.load_app_icons();
        a.load_shelf_icons();
        a.snap_tab();
        let (w, h) = a.target_size();
        a.sw = Spring::new(w);
        a.sh = Spring::new(h);
        Ok(a)
    }

    // ------------------------------------------------------------ helpers --

    pub(crate) fn set_timer(&self, id: usize, ms: u32) {
        unsafe {
            SetTimer(Some(self.hwnd), id, ms, None);
        }
    }
    pub(crate) fn kill_timer(&self, id: usize) {
        unsafe {
            let _ = KillTimer(Some(self.hwnd), id);
        }
    }

    pub fn update_monitor(&mut self) {
        unsafe {
            let mon = sys::pick_monitor(self.cfg.monitor);
            let mut mi = MONITORINFO {
                cbSize: std::mem::size_of::<MONITORINFO>() as u32,
                ..Default::default()
            };
            if GetMonitorInfoW(mon, &mut mi).as_bool() {
                self.mon = mi.rcMonitor;
                // for "I can't see it" reports: which monitor Nock drew on, and how many there are
                let count = GetSystemMetrics(SM_CMONITORS);
                sys::log_visibility(&format!(
                    "monitor {},{},{},{} (of {count} monitor(s)), scale {:.2}",
                    mi.rcMonitor.left, mi.rcMonitor.top, mi.rcMonitor.right, mi.rcMonitor.bottom, self.scale
                ));
            }
        }
    }

    /// Rebuild all GPU-side resources (display change, new DPI).
    pub fn rebuild_gfx(&mut self, scale: f32) {
        let max_w = ((EXP_W + MARGIN) * scale).ceil() as i32 + 2;
        let max_h = ((EXP_H + MARGIN) * scale).ceil() as i32 + 2;
        if self.gfx.resize(max_w, max_h, scale) {
            self.scale = scale;
            self.reload_bitmaps();
        }
        self.update_reserve();
    }

    /// The notch's render target was lost: make it again, with everything drawn on it.
    fn recreate_gfx(&mut self) -> bool {
        let ok = self.gfx.recreate();
        if ok {
            self.reload_bitmaps();
        }
        ok
    }

    /// Bitmaps belong to the render target that made them, so a new one needs new bitmaps.
    fn reload_bitmaps(&mut self) {
        if let Some(s) = self.skip.as_mut() {
            s.art = None;
        }
        self.load_art();
        self.load_app_icons();
        self.load_shelf_icons();
        self.picker_icons.clear();
        if self.picking {
            self.ensure_picker_icons();
        }
    }

    /// A track worth showing on the idle pill: playing, or paused only a moment ago
    /// (upstream 0.13.1), or Nock's own radio paused (radio spec criterion 15: the pill's
    /// play button resumes it, so it must stay). See [`pill_keeps_track`].
    pub fn has_media(&self) -> bool {
        let radio_paused = self.rad.player.is_some() && self.rad.status == RStatus::Paused && self.mstate.is_live();
        pill_keeps_track(self.mstate.has_track(), self.mstate.playing, self.media_paused_at.map(|t| t.elapsed().as_millis()), radio_paused)
    }
    pub fn timer_running(&self) -> bool {
        self.timer_start.is_some()
    }
    pub fn timer_remaining_ms(&self) -> i64 {
        match self.timer_start {
            Some(t) => self.timer_left_ms - t.elapsed().as_millis() as i64,
            None => self.timer_left_ms,
        }
        .max(0)
    }

    fn eq_active(&self) -> bool {
        !self.expanded
            && !self.hidden
            && self.cfg.eq_animation
            && self.mstate.playing
            && self.mstate.has_track()
    }

    /// Heartbeat after copying a link: 0..1, two quick bumps ("lub-dub").
    pub fn beat_factor(&self) -> f32 {
        let Some(t0) = self.beat_start else { return 0.0 };
        let t = t0.elapsed().as_secs_f32();
        let bump = |c: f32, w: f32| (-((t - c) / w).powi(2)).exp();
        (bump(0.08, 0.06) + 0.8 * bump(0.36, 0.07)).min(1.0)
    }

    /// Seconds since the confetti burst, while it is still falling.
    pub fn confetti_t(&self) -> Option<f32> {
        self.confetti_start.map(|t| t.elapsed().as_secs_f32()).filter(|t| *t < 3.0)
    }

    fn fx_active(&self) -> bool {
        self.squish > 0.0
            || self.jiggle > 0.0
            || self.beat_start.is_some_and(|t| t.elapsed().as_secs_f32() < 1.0)
            || self.confetti_t().is_some()
            || self.bpeek.is_some()
    }

    /// What the clipboard page lists: pinned items first, then recent ones, filtered
    /// by the search text. Each entry is (text, pinned).
    pub fn clip_view(&self) -> Vec<(&str, bool)> {
        let q = self.clip_filter.to_lowercase();
        self.pins
            .iter()
            .map(|t| (t.as_str(), true))
            .chain(self.clips.iter().map(|t| (t.as_str(), false)))
            .filter(|(t, _)| q.is_empty() || t.to_lowercase().contains(&q))
            .collect()
    }

    pub fn alerting(&self) -> bool {
        self.alert_until.is_some_and(|t| Instant::now() < t)
    }

    /// Height of the collapsed pill: flush with the top bar when it is on.
    pub fn col_h(&self) -> f32 {
        if self.cfg.top_bar {
            crate::bar::BAR_H
        } else {
            COL_H
        }
    }

    /// Bottom-corner radius of the collapsed pill.
    pub fn col_rad(&self) -> f32 {
        if self.cfg.top_bar {
            12.0
        } else {
            17.0
        }
    }

    fn target_size(&self) -> (f32, f32) {
        if self.expanded {
            (EXP_W, EXP_H)
        } else if self.alerting() {
            // a meeting hint grows to fit its text
            let w = if self.alert_msg == "Meeting" { (84.0 + (self.alert_label.chars().count() + 4) as f32 * 7.5).clamp(190.0, 340.0) } else { 190.0 };
            (w, self.col_h())
        } else if self.call_since.is_some() && !self.timer_running() {
            (COL_TIMER_W + 20.0, self.col_h())
        } else if self.has_media() {
            let extra = if self.timer_running() { 58.0 } else { 0.0 };
            (COL_MEDIA_W + extra, self.col_h())
        } else if self.timer_running() {
            (COL_TIMER_W, self.col_h())
        } else {
            (COL_IDLE_W + self.glance_extra_w(), self.col_h())
        }
    }

    /// Text and reserved width (fixed, so numbers never jitter) of the idle glance slot.
    pub fn glance(&self) -> Option<(String, f32)> {
        let kind = self.glance_kind();
        let left = self.todos.iter().filter(|t| !t.done).count();
        let (_, mo, day, wday, hh, mm, ..) = sys::local_time();
        let meeting = if kind == 4 {
            let (now, _) = crate::cal::now();
            let hours = self.cfg.idle_meeting_hours as i64;
            next_meeting(&crate::cal::EVENTS.lock().unwrap(), now, hours).map(|e| meeting_text(&e.title, e.start, self.cfg.clock_24h))
        } else {
            None
        };
        let _ = (hh, mm);
        glance_text(&GlanceIn { kind, has_todos: !self.todos.is_empty(), left, focus_min: self.focus_today, stats: self.stats, meeting, date: date_text(mo, day, wday) })
    }

    /// What the slot shows right now: the cycle page when cycling is on, else the chosen glance.
    /// Kinds: 0 none, 1 tasks left, 2 focus today, 3 CPU and RAM, 4 next meeting, 5 date.
    pub fn glance_kind(&self) -> u8 {
        if self.cfg.idle_cycle {
            [0, 5, 1, 2][(self.cycle % 4) as usize]
        } else {
            self.cfg.idle_glance
        }
    }

    /// What the state glyph shows: the mic and battery states win over a running focus session.
    pub fn dot_state(&self) -> DotState {
        dot_state(self.call_since.is_some(), self.mic_muted, self.batt_warned, self.timer_running())
    }

    /// Height factor of the running buddy peek, 0 to 1 (None when no peek is running).
    pub fn peek_k(&self) -> Option<f32> {
        peek_height(self.bpeek?.elapsed().as_secs_f32())
    }

    /// Seconds into the running peek (0 when none).
    pub fn peek_t(&self) -> f32 {
        self.bpeek.map_or(0.0, |t| t.elapsed().as_secs_f32())
    }

    /// Arm the next peek with one long one-shot timer (nothing at all when peeks are off).
    pub fn plan_peek(&mut self) {
        self.kill_timer(T_BPEEK);
        let kind = crate::buddy::BuddyKind::from_id(self.cfg.buddy);
        if self.cfg.peek && matches!(kind, Some(crate::buddy::BuddyKind::Robot | crate::buddy::BuddyKind::Cat)) {
            let (_, _, _, _, h, m, s, ms) = sys::local_time();
            self.set_timer(T_BPEEK, peek_delay_ms((h * 3600 + m * 60 + s) * 1000 + ms));
        }
    }

    fn on_peek_timer(&mut self) {
        self.kill_timer(T_BPEEK);
        if !self.cfg.peek {
            return;
        }
        // only when the notch is visible, closed and showing just the clock or a timer, and no scene plays
        let ok = !self.hidden && !self.fs_hidden && !self.expanded && !self.scene_active() && self.cfg.buddy != 0 && !self.alerting() && !self.has_media();
        if !ok {
            self.set_timer(T_BPEEK, 60_000);
            return;
        }
        self.bpeek = Some(Instant::now());
        self.last_tick = Instant::now();
        self.set_anim(16);
        self.render();
        self.plan_peek();
    }

    pub fn toggle_peek(&mut self) {
        self.cfg.peek = !self.cfg.peek;
        store::save_config(&self.cfg);
        self.plan_peek();
    }

    pub fn toggle_state_dot(&mut self) {
        self.cfg.state_dot = !self.cfg.state_dot;
        store::save_config(&self.cfg);
        if !self.hidden {
            self.render();
        }
    }

    /// Page dots are showing (during and just after a scroll).
    pub fn cycle_dots(&self) -> bool {
        self.cfg.idle_cycle && self.cycle_until.is_some_and(|t| Instant::now() < t)
    }

    /// True when the collapsed pill would show only the clock.
    fn idle_pill(&self) -> bool {
        !self.alerting() && !(self.call_since.is_some() && !self.timer_running()) && !self.has_media() && !self.timer_running()
    }

    /// Scroll up over the idle pill: next page. A one-shot timer hides the dots afterwards.
    fn cycle_next(&mut self) {
        self.cycle = (self.cycle + 1) % 4;
        self.cycle_until = Some(Instant::now() + std::time::Duration::from_secs(2));
        self.set_timer(T_DOTS, 2000);
        self.retarget();
        self.render();
    }

    pub fn toggle_day_line(&mut self) {
        self.cfg.day_line = !self.cfg.day_line;
        store::save_config(&self.cfg);
        if !self.hidden {
            self.render();
        }
    }

    pub fn toggle_idle_cycle(&mut self) {
        self.cfg.idle_cycle = !self.cfg.idle_cycle;
        self.cycle = 0;
        store::save_config(&self.cfg);
        // the CPU and RAM sampling follows what the slot shows
        self.sync_stats();
        if !self.hidden && !self.expanded {
            self.retarget();
            self.render();
        }
    }

    /// Extra pill width for the glance (separator and padding included).
    pub fn glance_extra_w(&self) -> f32 {
        self.glance().map_or(0.0, |(_, w)| w + 16.0)
    }

    pub fn set_idle_glance(&mut self, v: u8) {
        self.cfg.idle_glance = v.min(4);
        store::save_config(&self.cfg);
        self.sync_stats();
        if !self.hidden && !self.expanded {
            self.retarget();
            self.render();
        }
    }

    pub fn toggle_idle_focus_bar(&mut self) {
        self.cfg.idle_focus_bar = !self.cfg.idle_focus_bar;
        store::save_config(&self.cfg);
        if !self.hidden {
            self.render();
        }
    }

    /// 0 = collapsed pill, 1 = fully expanded.
    pub fn t_expand(&self) -> f32 {
        ((self.sh.x - self.col_h()) / (EXP_H - self.col_h())).clamp(0.0, 1.0)
    }

    fn retarget(&mut self) {
        self.last_tick = Instant::now();
        self.set_anim(16);
    }

    fn set_anim(&mut self, ms: u32) {
        if self.anim_ms == ms {
            return;
        }
        // 16 means "every frame": use the display-synced pump instead of WM_TIMER
        pump::set(self.hwnd.0 as isize, ms == 16);
        if ms == 0 || ms == 16 {
            self.kill_timer(T_ANIM);
        } else {
            self.set_timer(T_ANIM, ms);
        }
        self.anim_ms = ms;
    }

    /// One display refresh while animating (posted by the pump).
    pub fn on_frame(&mut self) {
        pump::handled();
        if self.anim_ms == 16 {
            self.on_anim_tick();
        }
    }

    /// Start/stop the 1 Hz timer that is only needed for a moving progress bar,
    /// the volume read-out and a running focus timer.
    pub fn sync_timers(&mut self) {
        let need = !self.hidden
            && ((self.expanded && self.mstate.playing)
                || self.timer_running());
        if need && !self.sec_on {
            self.set_timer(T_SEC, 1000);
            self.sec_on = true;
        } else if !need && self.sec_on {
            self.kill_timer(T_SEC);
            self.sec_on = false;
        }
        // the mini game ticks at 60 Hz only while its tab is open
        let want: u32 = if self.expanded && !self.hidden {
            match self.page {
                Page::Game if self.hub.is_playing() => 16,
                Page::Stats => 1000,
                Page::Apps if self.picking && (self.app_list.is_none() || self.app_loading) => 33,
                // the spinner, only while a station list is loading and on screen
                Page::Radio if self.rad.loading() => 33,
                _ => 0,
            }
        } else {
            0
        };
        if want != self.page_ms {
            if want == 0 {
                self.kill_timer(T_GAME);
            } else {
                self.game_last = Instant::now();
                self.set_timer(T_GAME, want);
            }
            self.page_ms = want;
        }
        // keep the equaliser running (or not)
        if self.eq_active() && self.anim_ms == 0 {
            self.last_tick = Instant::now();
            self.set_anim(50);
        }
    }

    /// One-shot timer that fires at the next minute boundary (for the clock).
    pub fn arm_minute_timer(&self) {
        let (_, _, _, _, _, _, s, ms) = sys::local_time();
        let wait = (60 - s) * 1000 - ms + 30;
        self.set_timer(T_MIN, wait.max(100));
    }

    // -------------------------------------------------------------- render --

    pub fn render(&mut self) {
        draw_window(self, "notch", Self::draw_notch, Self::recreate_gfx);
    }

    fn draw_notch(&mut self) -> std::result::Result<(), Lost> {
        if self.hidden {
            return Ok(());
        }
        let w = self.sw.x.clamp(60.0, EXP_W + MARGIN);
        let h = self.sh.x.clamp(20.0, EXP_H + MARGIN);
        // The hover squash grows the pill a few points past its resting size, so the
        // window gets a little spare room (sides and bottom) while it plays.
        let squash = !self.expanded && self.jiggle > 0.0;
        let pad = if squash { (SQUASH_PAD * self.scale).round() as i32 } else { 0 };
        let padb = if squash { (3.0 * self.scale).round() as i32 } else { 0 };
        let pw = (w * self.scale).round() as i32 + 2 * pad;
        let ph = (h * self.scale).round() as i32 + padb;
        self.gfx.begin_frame(pw, ph)?;
        let mut hits = std::mem::take(&mut self.hits);
        hits.clear();
        if squash {
            let (sx, sy) = crate::ui::squash(self.jiggle);
            let g = &self.gfx;
            g.shifted(pad as f32 / self.scale, 0.0, || {
                g.scaled(w / 2.0, 0.0, sx, sy, || crate::ui::draw(self, w, h, &mut hits))
            });
        } else {
            crate::ui::draw(self, w, h, &mut hits);
        }
        self.hits = hits;
        self.gfx.end_frame()?;
        let mon_w = self.mon.right - self.mon.left;
        let x = self.mon.left + (mon_w - pw) / 2;
        let y = self.mon.top;
        let _ = self.gfx.present(self.hwnd, x, y, pw, ph);
        Ok(())
    }

    // ----------------------------------------------------------- animation --

    fn on_anim_tick(&mut self) {
        let now = Instant::now();
        let mut dt = (now - self.last_tick).as_secs_f32().min(0.05);
        self.last_tick = now;
        if self.bpeek.is_some_and(|t| t.elapsed().as_secs_f32() >= PEEK_SECS) {
            self.bpeek = None; // the peek is over
        }
        if self.alert_until.is_some() && !self.alerting() {
            self.alert_until = None; // alert expired: shrink back
        }
        if self.eq_active() || self.alerting() {
            self.eq_phase += dt * 9.0;
        }
        self.fx_phase += dt * 45.0;
        self.squish = (self.squish - dt * 4.5).max(0.0);
        self.jiggle = (self.jiggle - dt * 2.5).max(0.0); // the 0.4 s hover squash
        if self.eq_active() {
            // music glow follows the real output level (with a slow release)
            let peak = sys::audio_peak().unwrap_or(0.5 + 0.4 * self.eq_phase.sin());
            self.level = peak.max(self.level - dt * 2.2);
        } else {
            self.level = (self.level - dt * 4.0).max(0.0);
        }
        if self.page_t < 1.0 {
            self.page_t = (self.page_t + dt / PAGE_FADE_S).min(1.0);
        }
        let (tw, th) = self.target_size();
        let dt0 = dt;
        while dt > 0.0 {
            let h = dt.min(1.0 / 240.0);
            self.sw.step(tw, h);
            self.sh.step(th, h);
            dt -= h;
        }
        if self.skip.is_some() {
            self.spin_t += dt0;
            if self.skip_done() {
                self.skip = None;
            }
        }
        let ui_busy = self.step_ui(dt0) || self.skip.is_some();
        let moving = !(self.sw.settled(tw) && self.sh.settled(th)) || self.page_t < 1.0 || ui_busy;
        if !moving {
            self.sw = Spring::new(tw);
            self.sh = Spring::new(th);
        }
        self.render();
        let next = if moving || self.fx_active() {
            16
        } else if self.eq_active() || self.alerting() {
            50
        } else {
            0
        };
        self.set_anim(next);
    }

    pub fn on_timer(&mut self, id: usize) {
        match id {
            T_ANIM => self.on_anim_tick(),
            T_EDGE => {
                self.kill_timer(T_EDGE);
                if self.fs_peekable && !self.peek && self.cursor_in_edge_zone() {
                    self.peek = true;
                    self.on_foreground();
                    self.set_timer(T_PEEK, 450);
                }
            }
            T_PEEK => self.on_peek_tick(),
            T_GAME => self.on_game_tick(),
            T_WATER => self.water_reminder(),
            T_EYES => self.eye_reminder(),
            T_BPEEK => self.on_peek_timer(),
            T_RADIO => self.on_radio_timeout(),
            T_RSTALL => self.on_radio_stall(),
            T_RNET => self.on_radio_resume_check(),
            T_FSCROLL => self.on_fav_scroll(),
            T_MPAUSE => {
                self.kill_timer(T_MPAUSE);
                self.retarget();
                self.sync_timers();
                if self.anim_ms == 0 {
                    self.render();
                }
            }
            T_DOTS => {
                self.kill_timer(T_DOTS);
                self.cycle_until = None;
                if !self.expanded && !self.hidden {
                    self.render();
                }
            }
            T_STATS => self.on_stats_tick(),
            T_USAGE => self.on_usage_tick(),
            T_UREFRESH => {
                self.kill_timer(T_UREFRESH);
                if self.expanded && self.page == Page::Usage && self.anim_ms == 0 {
                    self.render();
                }
            }
            T_FSCHK => {
                self.kill_timer(T_FSCHK);
                self.on_foreground();
            }
            crate::pop::T_POPLEAVE => self.on_pop_leave_timer(),
            crate::pop::T_LINK => self.on_link_tick(),
            crate::buddy::T_BUDDY => self.on_buddy_tick(),
            crate::buddy::T_BWAKE => self.on_buddy_wake(),
            crate::scene::T_SCENE => self.on_scene_timer(),
            crate::scene::T_SCENEANIM => self.on_scene_anim(),
            crate::pop::T_TIP => self.on_tip_timer(),
            crate::pop::T_LINKMSG => self.on_linkmsg_timer(),
            T_SEC => {
                if self.timer_running() && self.timer_remaining_ms() <= 0 {
                    self.timer_done();
                }
                if !self.hidden {
                    self.render();
                }
            }
            T_MIN => {
                self.arm_minute_timer();
                self.smart_tick();
                if self.bar_visible() {
                    self.refresh_bar_data();
                    // also moves the usage countdowns on (drawn from the cached snapshot)
                    self.render_bar();
                    if self.pop_kind() == Some(crate::bar::BarAct::Usage) {
                        self.render_pop();
                    }
                }
                // the Usage tab's countdowns and "updated N min ago" too
                if self.expanded && self.page == Page::Usage && self.anim_ms == 0 {
                    self.render();
                }
                // a meeting entering or leaving the window changes the glance width
                let gx = self.glance_extra_w();
                if (gx - self.glance_last).abs() > 0.5 {
                    self.glance_last = gx;
                    if !self.expanded && !self.hidden {
                        self.retarget();
                    }
                }
                if !self.expanded && (self.call_since.is_some() || (!self.has_media() && !self.timer_running())) {
                    self.render();
                }
            }
            T_LEAVE => {
                self.kill_timer(T_LEAVE);
                if self.expanded && !self.pinned && self.entering.is_none() && self.drag.is_none() && !self.shelf_out && self.cfg.auto_close {
                    self.set_expanded(false);
                }
            }
            T_HOVER => {
                self.kill_timer(T_HOVER);
                if !self.expanded && !self.pill_btn_hot && self.cursor_inside() {
                    self.set_expanded(true);
                }
            }
            T_PASTE => {
                self.kill_timer(T_PASTE);
                sys::send_ctrl_v();
            }
            _ => {}
        }
    }

    fn cursor_inside(&self) -> bool {
        unsafe {
            let mut p = POINT::default();
            let mut r = RECT::default();
            GetCursorPos(&mut p).is_ok()
                && GetWindowRect(self.hwnd, &mut r).is_ok()
                && p.x >= r.left
                && p.x < r.right
                && p.y >= r.top
                && p.y < r.bottom
        }
    }

    // ------------------------------------------------------ expand/collapse --

    pub fn set_expanded(&mut self, on: bool) {
        if self.expanded == on {
            return;
        }
        if !on {
            self.fav_cancel();
            self.fav_press = None;
        }
        self.expanded = on;
        if on {
            self.alert_until = None;
        }
        self.kill_timer(T_LEAVE);
        self.kill_timer(T_HOVER);
        if on {
            if self.page == Page::Controls {
                self.refresh_controls();
            }
            if self.page == Page::Radio {
                self.radio_open();
            }
        } else {
            self.page_t = 1.0;
            self.finish_entry(false, false);
            self.drag = None;
            self.seek_frac = None;
            self.hot = None;
            self.hover.clear();
        }
        if on {
            self.snap_tab();
        }
        self.retarget();
        self.sync_timers();
    }

    /// Hide the notch completely (Ctrl+Alt+H / tray) or bring it back.
    /// Ctrl+Alt+T: open the notch straight into the to-do box. Enter saves, Esc
    /// cancels, and the notch closes again if the hotkey was what opened it.
    pub fn quick_capture(&mut self) {
        if self.todos.len() >= MAX_TODO {
            self.buddy_say("To-do list is full", 3000);
            return;
        }
        self.tucked = false;
        let was_open = self.expanded;
        self.set_expanded(true);
        self.select_page(Page::Tasks);
        self.start_entry();
        self.capture_open = !was_open && self.entering.is_some();
        self.render();
    }

    /// Tray: hide while a full-screen app is in front (on by default).
    pub fn toggle_fs_hide(&mut self) {
        self.cfg.fs_hide = !self.cfg.fs_hide;
        crate::store::save_config(&self.cfg);
        self.on_foreground();
    }

    /// Tray: hide the notch until the pointer touches the top edge.
    pub fn toggle_auto_hide(&mut self) {
        self.cfg.auto_hide = !self.cfg.auto_hide;
        crate::store::save_config(&self.cfg);
        self.on_foreground();
    }

    /// Tray: close the open panel automatically (on by default) or keep it until closed.
    pub fn toggle_auto_close(&mut self) {
        self.cfg.auto_close = !self.cfg.auto_close;
        crate::store::save_config(&self.cfg);
    }

    /// Tray: move the notch and bar to another display (0 = primary).
    pub fn set_monitor(&mut self, idx: u8) {
        self.cfg.monitor = idx;
        store::save_config(&self.cfg);
        self.on_display_change(sys::scale_of(sys::pick_monitor(idx)));
    }

    pub fn toggle_tucked(&mut self) {
        self.tucked = !self.tucked;
        if self.tucked {
            self.pinned = false;
            self.set_expanded(false);
        }
        self.on_foreground();
    }

    /// Turn the "reserve screen space" strip on or off and remember the choice.
    pub fn toggle_top_bar(&mut self) {
        self.cfg.top_bar = !self.cfg.top_bar;
        store::save_config(&self.cfg);
        self.sync_bar();
        self.update_reserve();
        if !self.expanded {
            let (w, h) = self.target_size();
            self.sw = Spring::new(w);
            self.sh = Spring::new(h);
        }
        self.render();
    }

    /// Start or stop the 3 s CPU/RAM sampling to match the setting.
    pub fn sync_stats(&mut self) {
        if self.cfg.stats || self.glance_kind() == 3 {
            self.cpu_prev = sys::cpu_times();
            self.set_timer(T_STATS, 3000);
        } else {
            self.kill_timer(T_STATS);
            self.stats = None;
        }
    }

    /// Tray: show 13:05 instead of 1:05 PM (on the bar, the pill and the clock pop-up).
    pub fn toggle_clock24(&mut self) {
        self.cfg.clock_24h = !self.cfg.clock_24h;
        store::save_config(&self.cfg);
        self.render_bar();
        self.render();
    }

    pub fn set_clock_style(&mut self, n: u8) {
        self.cfg.clock_style = n.min(3);
        store::save_config(&self.cfg);
        self.render_bar();
    }

    /// (Re)arm the repeating water reminder to match the setting.
    pub fn sync_water(&mut self) {
        if self.cfg.water_min > 0 {
            self.set_timer(T_WATER, self.cfg.water_min as u32 * 60_000);
        } else {
            self.kill_timer(T_WATER);
        }
    }

    /// (Re)arm the repeating look-away reminder (the 20-20-20 rule) to match the setting.
    pub fn sync_eyes(&mut self) {
        if self.cfg.eye_min > 0 {
            self.set_timer(T_EYES, self.cfg.eye_min as u32 * 60_000);
        } else {
            self.kill_timer(T_EYES);
        }
    }

    pub fn set_eye_min(&mut self, mins: u16) {
        self.cfg.eye_min = mins;
        store::save_config(&self.cfg);
        self.sync_eyes();
    }

    /// Pulse a short message on the collapsed pill (skipped while the panel is open or a timer runs).
    fn pill_alert(&mut self, msg: &'static str, secs: u64) {
        if !self.expanded && !self.timer_running() {
            self.alert_msg = msg;
            self.alert_act = None;
            self.alert_swatch = None;
            self.alert_label.clear();
            self.alert_start = None;
            self.alert_until = Some(Instant::now() + std::time::Duration::from_secs(secs));
            self.retarget();
            self.render();
        }
    }

    /// Show or hide the call pill when the microphone starts or stops being used.
    pub fn update_call(&mut self) {
        let on = self.cfg.smart && sys::mic_in_use();
        if on != self.call_since.is_some() {
            self.call_since = on.then(Instant::now);
            self.mic_muted = on && sys::mic_muted();
            if !self.expanded && !self.timer_running() {
                self.retarget();
                self.render();
            }
        }
    }

    /// Re-read the calendar link about hourly and announce a meeting that starts within 5 minutes.
    fn meeting_hint(&mut self) {
        self.cal_age = self.cal_age.saturating_add(1);
        if self.cal_age >= 60 {
            self.cal_age = 0;
            crate::cal::refresh(&self.cfg.calendar_url);
        }
        let (now, _) = crate::cal::now();
        let Some(e) = crate::cal::soon(&crate::cal::EVENTS.lock().unwrap(), now).cloned() else { return };
        let mins = (e.start - now + 59).div_euclid(60);
        // stage 1: five minutes out; stage 2: the last minute
        let stage = if mins <= 1 { 2 } else { 1 };
        if self.cal_seen == Some((e.start, stage)) {
            return;
        }
        self.cal_seen = Some((e.start, stage));
        let short: String = if e.title.chars().count() > 24 { e.title.chars().take(23).chain(std::iter::once('\u{2026}')).collect() } else { e.title.clone() };
        self.buddy_say(&format!("{} starts {}", e.title, if mins > 0 { format!("in {mins} min") } else { "now".to_string() }), 7000);
        // stays up until the meeting has started (or you click it)
        self.pill_alert("Meeting", (e.start - now + 60).clamp(30, 900) as u64);
        if self.alert_msg == "Meeting" {
            self.alert_label = short;
            self.alert_start = Some(e.start);
            self.alert_act = e.link.map(AlertAct::Open);
        }
        self.chime();
    }

    /// The Windows notification sound (follows the user's sound scheme and volume).
    fn chime(&self) {
        if self.cfg.smart_sound {
            unsafe {
                let _ = MessageBeep(MB_ICONASTERISK);
            }
        }
    }

    pub fn toggle_smart_sound(&mut self) {
        self.cfg.smart_sound = !self.cfg.smart_sound;
        store::save_config(&self.cfg);
        self.chime();
    }

    pub fn toggle_smart(&mut self) {
        self.cfg.smart = !self.cfg.smart;
        store::save_config(&self.cfg);
    }

    /// Once a minute: warn on low battery, and nudge a break after 90 minutes of steady use.
    fn smart_tick(&mut self) {
        self.update_call();
        if !self.cfg.smart {
            return;
        }
        if let Some(b) = sys::battery_info() {
            if b.plugged || b.charging || b.percent > 20 {
                self.batt_warned = false;
            } else if b.percent <= 15 && !self.batt_warned {
                self.batt_warned = true;
                self.buddy_say("Battery is low, find a charger", 6000);
                self.pill_alert("Battery low", 60);
                self.chime();
            }
        }
        if !self.cfg.calendar_url.is_empty() {
            self.meeting_hint();
        }
        // a 5 minute gap in typing or mouse use counts as a break
        self.active_min = if sys::idle_secs() < 300 { self.active_min + 1 } else { 0 };
        if self.active_min >= 90 {
            self.active_min = 0;
            self.buddy_say("You have been at it for 90 minutes. Stretch!", 7000);
            self.pill_alert("Take a break", 60);
            self.chime();
        }
    }

    fn eye_reminder(&mut self) {
        self.buddy_say("Look at something far away for 20 seconds", 7000);
        if !self.expanded && !self.timer_running() {
            self.alert_msg = "Look away";
            self.alert_until = Some(Instant::now() + std::time::Duration::from_secs(20));
            self.retarget();
            self.render();
        }
    }

    pub fn set_water_min(&mut self, mins: u16) {
        self.cfg.water_min = mins;
        store::save_config(&self.cfg);
        self.sync_water();
    }

    fn water_reminder(&mut self) {
        self.buddy_say("Time to drink some water!", 6000);
        if !self.expanded && !self.timer_running() {
            self.alert_msg = "Drink water";
            self.alert_until = Some(Instant::now() + std::time::Duration::from_secs(10));
            self.retarget();
            self.render();
        }
    }

    pub fn toggle_stats(&mut self) {
        self.cfg.stats = !self.cfg.stats;
        store::save_config(&self.cfg);
        self.sync_stats();
        self.render_bar();
    }

    // ---------------------------------------------------------------- usage --

    /// Start or stop the Claude usage polling to match `usage_style` (any style = poll).
    /// Starting also fetches at once.
    pub fn sync_usage(&mut self) {
        // debug builds: NOCK_USAGE_FIXTURE=<name> shows a made-up state and fetches nothing
        #[cfg(debug_assertions)]
        if let Some(name) = std::env::var_os("NOCK_USAGE_FIXTURE") {
            let name = name.to_string_lossy().to_string();
            if let Some(u) = crate::usage::fixture(&name, crate::usage::now_utc()) {
                crate::usage::trace(&format!("fixture {name}"));
                self.usage = u;
                self.kill_timer(T_USAGE);
                self.render_bar();
                return;
            }
        }
        // U9: a key the extension left while Nock wasn't running, checked once at start
        if !self.captured_looked {
            self.captured_looked = true;
            self.on_key_capture();
        }
        if self.cfg.usage_style != 0 {
            self.set_timer(T_USAGE, crate::usage::POLL_MS);
            self.usage_refresh();
            self.recover_usage_org();
        } else {
            self.kill_timer(T_USAGE);
        }
    }

    /// Tray: the usage item's style (0 off, 1 to 4 = a to d). Off hides the item, the tab and
    /// stops polling; turning it back on fetches at once.
    pub fn set_usage_style(&mut self, v: u8) {
        let was_off = self.cfg.usage_style == 0;
        self.cfg.usage_style = v.min(4);
        store::save_config(&self.cfg);
        if self.cfg.usage_style == 0 {
            self.kill_timer(T_USAGE);
            if self.pop_kind() == Some(crate::bar::BarAct::Usage) {
                self.close_pop();
            }
            if self.page == Page::Usage {
                self.select_page(Page::Media);
            }
        } else if was_off {
            self.sync_usage();
        }
        self.render_bar();
        if self.expanded && self.anim_ms == 0 {
            self.render();
        }
    }

    /// Tray Tabs menu: show or hide a tab's button. The last tab can't be hidden and a tab
    /// can't be added when the row has no room (the menu greys those out too).
    pub fn toggle_tab(&mut self, p: Page) {
        let shown = self.row_pages();
        let (items, _) = tab_menu(&shown, &self.tab_px());
        let Some(item) = items.iter().find(|i| i.page == p) else { return };
        if !item.enabled {
            return;
        }
        store::set_tab_hidden(&mut self.cfg, page_key(p), item.shown);
        store::save_config(&self.cfg);
        // the highlight follows the row; a page whose tab was hidden stays open, unhighlighted
        self.snap_tab();
        if self.expanded && self.anim_ms == 0 {
            self.render();
        }
    }

    /// The usage item was clicked: open the panel on the Usage tab.
    pub fn open_usage_page(&mut self) {
        self.close_pop();
        if !self.expanded {
            self.tucked = false;
            self.set_expanded(true);
        }
        self.select_page(Page::Usage);
        if self.anim_ms == 0 {
            self.render();
        }
    }

    /// Can the Usage tab's Refresh be pressed (not within 5 s of the last press)?
    pub fn usage_refresh_ready(&self) -> bool {
        self.usage_click.is_none_or(|t| t.elapsed().as_millis() >= USAGE_REFRESH_LOCK_MS as u128)
    }

    fn on_usage_tick(&mut self) {
        if self.cfg.usage_style == 0 {
            self.kill_timer(T_USAGE);
            return;
        }
        self.usage_refresh();
    }

    /// Fetch the usage now (also the manual refresh). Skipped while a 429 / 5xx back-off
    /// runs or a fetch is already out. True when a fetch started.
    pub fn usage_refresh(&mut self) -> bool {
        let now = crate::usage::now_utc();
        if !self.usage.may_fetch(now) {
            crate::usage::trace(&format!("skip: backing off for {} s more", self.usage.backoff_until - now));
            return false;
        }
        crate::usage::fetch(self.hwnd.0 as isize, crate::usage::key_setup(&self.cfg.usage_org))
    }

    /// Tray: show every limit on the Text and Mini bars, or 5-hour and weekly only.
    pub fn toggle_usage_models(&mut self) {
        self.cfg.usage_bar_models = !self.cfg.usage_bar_models;
        store::save_config(&self.cfg);
        self.render_bar();
    }

    /// Tray: take a claude.ai session key from the clipboard and check it with one request.
    /// Nothing is stored until claude.ai accepts it ([`Self::on_usage_key`]).
    pub fn paste_session_key(&mut self) {
        let seq = sys::clipboard_seq();
        let Some(key) = sys::clipboard_text(self.hwnd).as_deref().and_then(crate::usage::parse_session_key) else {
            crate::usage::trace("session key: none on the clipboard");
            self.key_note("No session key on the clipboard", "Copy the sessionKey cookie's value from claude.ai first.");
            return;
        };
        if crate::usage::check_key(self.hwnd.0 as isize, key) {
            self.key_clip_seq = Some(seq);
            crate::usage::trace("session key: checking");
        } else {
            self.key_note("Key not accepted", "It could not be stored. Nothing was saved.");
        }
    }

    /// Answer a tray "session key" command where it was given (a notification from the tray
    /// icon) and on the notch.
    fn key_note(&mut self, title: &'static str, text: &str) {
        sys::tray_note(self.hwnd, title, text);
        self.pill_alert(title, 6);
    }

    /// T9: `usage_org` is empty but a key is stored (a build without the add-ons dropped the
    /// key from config.ini): check the stored key once to pick the organization again.
    fn recover_usage_org(&mut self) {
        // a captured key is being checked: that picks the organization anyway
        if self.key_from_ext {
            return;
        }
        if self.org_recheck_done || !crate::usage::needs_org_recovery(&self.cfg.usage_org, crate::usage::has_key()) {
            return;
        }
        self.org_recheck_done = true;
        if crate::usage::recheck_stored_key(self.hwnd.0 as isize) {
            self.org_rechecking = true;
            crate::usage::trace("session key: checking the stored key for the organization");
        }
    }

    /// A session key check finished (`WM_USAGE_KEY`).
    pub fn on_usage_key(&mut self) {
        use crate::usage::KeyCheck;
        let Some(v) = crate::usage::finish_key_check() else { return };
        if std::mem::take(&mut self.org_rechecking) {
            // the start-up re-check: no clipboard, no notification
            match v {
                KeyCheck::Accepted(org) => {
                    self.cfg.usage_org = org;
                    store::save_config(&self.cfg);
                    crate::usage::trace("session key saved");
                    self.usage.key_error = None;
                    self.usage.backoff_until = 0;
                    if self.cfg.usage_style != 0 {
                        self.usage_refresh();
                    }
                }
                KeyCheck::Refused => {
                    crate::usage::trace("session key: not accepted");
                    self.usage.key_error = Some(crate::usage::StaleReason::Rejected);
                    self.render_bar();
                }
                KeyCheck::Failed(why) => crate::usage::trace(&format!("session key: not checked ({why})")),
            }
            return;
        }
        if std::mem::take(&mut self.key_from_ext) {
            // U9: from the browser extension: no clipboard involved
            match v {
                KeyCheck::Accepted(org) => {
                    self.cfg.usage_org = org;
                    store::save_config(&self.cfg);
                    crate::usage::trace("session key saved");
                    self.key_note("Session key saved", "From claude.ai in your browser, by the Nock extension.");
                    self.usage.key_error = None;
                    self.usage.backoff_until = 0;
                    if self.cfg.usage_style != 0 {
                        self.usage_refresh();
                    }
                }
                KeyCheck::Refused => {
                    crate::usage::trace("session key: not accepted");
                    self.key_note("Key not accepted", "claude.ai refused the key from your browser. Nothing was saved.");
                }
                KeyCheck::Failed(why) => {
                    crate::usage::trace(&format!("session key: not checked ({why})"));
                    self.key_note("Key not accepted", "Could not reach claude.ai to check the key from your browser. Nothing was saved.");
                }
            }
            return;
        }
        let seq = self.key_clip_seq.take();
        match v {
            KeyCheck::Accepted(org) => {
                self.cfg.usage_org = org;
                store::save_config(&self.cfg);
                // the key leaves the clipboard, unless something else was copied meanwhile
                if seq == Some(sys::clipboard_seq()) {
                    sys::clear_clipboard(self.hwnd);
                }
                crate::usage::trace("session key saved");
                self.key_note("Session key saved", "Used when the Claude Code sign-in has expired. Clipboard cleared.");
                // the new key may be all there is: ask now, past any back-off
                self.usage.backoff_until = 0;
                if self.cfg.usage_style != 0 {
                    self.usage_refresh();
                }
            }
            KeyCheck::Refused => {
                crate::usage::trace("session key: not accepted");
                self.key_note("Key not accepted", "claude.ai refused it. Nothing was saved; the clipboard is unchanged.");
            }
            KeyCheck::Failed(why) => {
                crate::usage::trace(&format!("session key: not checked ({why})"));
                self.key_note("Key not accepted", "Could not reach claude.ai to check it. Nothing was saved.");
            }
        }
    }

    /// U9: the extension's host left a key in `session.new.bin` (`WM_KEY_CAPTURE`, or found
    /// at start): check it like a pasted one. If a check is already out, that one finishes
    /// first and the extension's next send (or *Send now*) is checked then.
    pub fn on_key_capture(&mut self) {
        if !crate::usage::has_pending() || self.key_from_ext {
            return;
        }
        if crate::usage::check_pending_key(self.hwnd.0 as isize) {
            self.key_from_ext = true;
            crate::usage::trace("session key: checking");
        }
    }

    /// Tray: register Nock as the extension's native messaging host (Chrome and Edge).
    pub fn connect_extension(&mut self) {
        match crate::keyhost::connect() {
            Ok(()) => self.key_note("Browser extension connected", "Load extension\\nock-key in Chrome or Edge (Developer mode \u{203A} Load unpacked), then open claude.ai."),
            Err(e) => self.key_note("Could not connect the extension", &e),
        }
    }

    /// Tray: undo [`Self::connect_extension`].
    pub fn disconnect_extension(&mut self) {
        crate::keyhost::disconnect();
        self.key_note("Browser extension disconnected", "Nock no longer takes the key from your browser.");
    }

    /// Tray: delete the stored session key.
    pub fn forget_session_key(&mut self) {
        crate::usage::forget_key();
        self.cfg.usage_org.clear();
        store::save_config(&self.cfg);
        self.usage.key_error = None;
        crate::usage::trace("session key forgotten");
        self.key_note("Session key forgotten", "The stored key was deleted.");
        self.render_bar();
    }

    /// A usage fetch finished (`WM_USAGE`). Keeps the last good data when it failed.
    /// Nothing is drawn from it yet (U2 and U3 read `self.usage`).
    pub fn on_usage(&mut self) {
        let Some(mut f) = crate::usage::take() else { return };
        let now = crate::usage::now_utc();
        // the plan name: remembered from Claude Code, shown with session-key data too
        if crate::usage::remember_plan(&mut f, &mut self.cfg.usage_plan) {
            store::save_config(&self.cfg);
        }
        let failure = f.result.as_ref().err().cloned();
        self.usage.apply(f, now);
        self.render_bar();
        if self.pop_kind() == Some(crate::bar::BarAct::Usage) {
            self.render_pop();
        }
        if self.expanded && self.page == Page::Usage && self.anim_ms == 0 {
            self.render();
        }
        let line = match (failure, &self.usage.snap) {
            (None, Some(s)) => format!("ok {}", crate::usage::summary(s, now, crate::usage::local_offset_at)),
            (Some(e), snap) => format!(
                "fail reason={} status={} retry_after={} detail={:?} back_off_s={} kept_data={}",
                e.reason.label(),
                e.status.map_or("-".into(), |s| s.to_string()),
                e.retry_after.map_or("-".into(), |s| s.to_string()),
                e.detail,
                (self.usage.backoff_until - now).max(0),
                snap.is_some(),
            ),
            (None, None) => "ok but empty".into(),
        };
        crate::usage::trace(&line);
    }

    fn on_stats_tick(&mut self) {
        // sampled for the bar read-out and/or the idle glance, never otherwise
        let on_bar = self.cfg.stats && self.bar_visible();
        let on_pill = self.glance_kind() == 3 && !self.hidden;
        if !on_bar && !on_pill {
            return;
        }
        let (idle, total) = sys::cpu_times();
        let (di, dt) = (idle.wrapping_sub(self.cpu_prev.0), total.wrapping_sub(self.cpu_prev.1));
        self.cpu_prev = (idle, total);
        let cpu = if dt == 0 { 0 } else { (100 - (di.min(dt) * 100 / dt)) as u32 };
        let now = Some((cpu, sys::mem_percent()));
        if now != self.stats {
            let first = self.stats.is_none();
            self.stats = now;
            if on_bar {
                self.render_bar();
            }
            if on_pill && !self.expanded {
                // the slot only changes width when the first sample arrives
                if first {
                    self.retarget();
                }
                self.render();
            }
        }
    }

    pub fn toggle_reserve(&mut self) {
        self.cfg.reserve_space = !self.cfg.reserve_space;
        store::save_config(&self.cfg);
        self.update_reserve();
    }

    pub fn update_reserve(&self) {
        let on = (self.cfg.reserve_space || self.cfg.top_bar) && !self.fs_hidden;
        let strip = if self.cfg.top_bar { crate::bar::BAR_H } else { COL_H + 4.0 };
        let h = if on { (strip * self.scale).round() as i32 } else { 0 };
        sys::reserve_top(self.hwnd, &self.mon, h);
    }

    pub fn toggle_pinned_open(&mut self) {
        if self.tucked {
            self.tucked = false;
            self.on_foreground();
        }
        if self.expanded {
            self.pinned = false;
            self.set_expanded(false);
        } else {
            self.pinned = true;
            self.set_expanded(true);
        }
    }

    // --------------------------------------------------------------- input --

    /// The collapsed pill is showing a track (so its right end is the play/pause button).
    /// Same order as `ui::draw_collapsed`: an alert or the call pill hides the track.
    fn pill_shows_track(&self) -> bool {
        !self.expanded
            && !self.alerting()
            && !(self.call_since.is_some() && !self.timer_running())
            // has_media, as ui::draw_collapsed: once a paused video has left the pill (upstream
            // 0.13.1) the clock shows and there is no hidden play button (T9)
            && self.has_media()
    }

    /// Is the cursor (window coordinates, logical px) on the pill's play/pause button?
    fn cursor_on_pill_button(&self, x: f32, y: f32) -> bool {
        let w = self.sw.x.clamp(60.0, EXP_W + MARGIN);
        let pad = (SQUASH_PAD * self.scale).round() / self.scale;
        self.pill_shows_track() && on_pill_button(w, self.col_h(), self.jiggle, pad, x, y)
    }

    fn hit_at(&self, x: f32, y: f32) -> Option<Act> {
        self.hits.iter().rev().find_map(|h| {
            let r = match h.act {
                Act::Seek => {
                    Rect::new(h.r.x - 8.0, h.r.y, h.r.w + 16.0, h.r.h)
                }
                _ => h.r,
            };
            r.contains(x, y).then_some(h.act)
        })
    }

    fn rect_of(&self, act: Act) -> Option<Rect> {
        self.hits.iter().rev().find(|h| h.act == act).map(|h| h.r)
    }

    pub fn on_mouse_move(&mut self, px: i32, py: i32) {
        let (x, y) = (px as f32 / self.scale, py as f32 / self.scale);
        self.cursor_x = x;
        self.cursor_y = y;
        self.kill_timer(T_LEAVE);
        if !self.tracking {
            unsafe {
                let mut t = TRACKMOUSEEVENT {
                    cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                    dwFlags: TME_LEAVE,
                    hwndTrack: self.hwnd,
                    dwHoverTime: 0,
                };
                if TrackMouseEvent(&mut t).is_ok() {
                    self.tracking = true;
                    if !self.expanded {
                        self.jiggle = 1.0;
                        self.retarget();
                    }
                }
            }
        }
        if !self.expanded {
            let on_btn = self.cursor_on_pill_button(x, y);
            if arms_hover_expand(self.cfg.hover_expand, on_btn) {
                self.set_timer(T_HOVER, 120);
            } else if on_btn {
                self.kill_timer(T_HOVER);
            }
            if on_btn != self.pill_btn_hot {
                // the bars swap for a play/pause glyph: redraw on the change only
                self.pill_btn_hot = on_btn;
                self.render();
            }
            return;
        }
        if let Some((i, x0, y0)) = self.shelf_press {
            if unsafe { GetAsyncKeyState(VK_LBUTTON.0 as i32) } >= 0 {
                self.shelf_press = None; // released somewhere we did not see
            } else if (x - x0).hypot(y - y0) > 6.0 {
                self.shelf_press = None;
                self.shelf_drag_out(i);
                return;
            }
        }
        if let Some((i, x0, y0)) = self.fav_press {
            if unsafe { GetAsyncKeyState(VK_LBUTTON.0 as i32) } >= 0 {
                self.fav_press = None; // released somewhere we did not see
            } else if grip_drag_starts(x0, y0, x, y) {
                self.fav_press = None;
                self.fav_drag_start(i, y0, y);
                return;
            }
        }
        if self.drag.is_some() {
            self.apply_drag(x, y);
            self.render();
            return;
        }
        let hot = self.hit_at(x, y);
        if hot != self.hot {
            self.hot = hot;
            // the hover fade runs on the frame clock
            if self.anim_ms != 16 {
                self.retarget();
            }
        }
    }

    pub fn on_mouse_leave(&mut self) {
        self.tracking = false;
        self.kill_timer(T_HOVER);
        if self.pill_btn_hot {
            self.pill_btn_hot = false;
            if !self.expanded {
                self.render();
            }
        }
        if self.hot.is_some() {
            self.hot = None;
            if self.expanded && self.anim_ms != 16 {
                self.retarget();
            }
        }
        if self.expanded && !self.pinned && self.entering.is_none() && self.drag.is_none() && !self.shelf_out && self.cfg.auto_close {
            self.set_timer(T_LEAVE, 450);
        }
    }

    pub fn on_lbutton_down(&mut self, px: i32, py: i32) {
        self.mouse_down = true;
        let (x, y) = (px as f32 / self.scale, py as f32 / self.scale);
        if !self.expanded && !self.alerting() && !self.timer_running() && self.call_since.is_some() && x > self.sw.x / 2.0 - 58.0 && x < self.sw.x / 2.0 - 18.0 {
            self.mic_muted = sys::toggle_mic_mute();
            self.render();
            return;
        }
        if !self.expanded && self.alerting() {
            match (self.alert_msg, self.alert_act.take()) {
                ("Link copied" | "Meeting", Some(AlertAct::Open(u))) => {
                    sys::open(&u, "");
                    if let Some(s) = self.alert_start {
                        self.cal_seen = Some((s, 2)); // joined: no second reminder
                    }
                    self.alert_until = None;
                    self.retarget();
                    return;
                }
                ("Path copied", Some(AlertAct::Reveal(p))) => {
                    sys::open("explorer.exe", &format!("/select,\"{}\"", p));
                    self.alert_until = None;
                    self.retarget();
                    return;
                }
                _ => {}
            }
        }
        if !self.expanded && self.cursor_on_pill_button(x, y) {
            // play/pause the session the pill shows, without opening the panel
            self.kill_timer(T_HOVER);
            let _ = self.media.tx.send(Cmd::PlayPause);
            self.render();
            return;
        }
        if !self.expanded {
            self.pill_btn_hot = false;
            self.squish = 1.0;
            self.retarget();
            self.set_expanded(true);
            return;
        }
        if let Some(act) = self.hit_at(x, y) {
            if let Act::ShelfItem(i) = act {
                // a click opens the file, a drag takes it out: decided on release or move
                self.shelf_press = Some((i, x, y));
            } else if let Act::RadioGrip(i) = act {
                // a grip press plays nothing: it becomes a drag only if the pointer moves
                self.fav_press = Some((i, x, y));
            } else {
                self.do_act(act, x);
            }
        } else if self.entering.is_some() {
            // clicking elsewhere inside the notch keeps the text box open
        }
        if self.anim_ms == 0 {
            self.render();
        }
    }

    pub fn on_lbutton_up(&mut self) {
        self.mouse_down = false;
        if let Some((i, ..)) = self.shelf_press.take() {
            self.shelf_open(i);
            return;
        }
        // a grip click without moving: nothing happens
        self.fav_press = None;
        let Some(d) = self.drag.take() else { return };
        unsafe {
            let _ = ReleaseCapture();
        }
        match d {
            Drag::Fav(fd) => self.fav_drag_end(fd, true),
            Drag::Seek(_) => {
                if let Some(f) = self.seek_frac.take() {
                    let (_, dur) = self.mstate.progress(sys::filetime_now());
                    if dur > 0.0 {
                        let secs = f as f64 * dur;
                        let _ = self.media.tx.send(Cmd::SeekSecs(secs));
                        // optimistic local update so the bar doesn't jump back
                        self.mstate.pos_ticks = (secs * 1e7) as i64;
                        self.mstate.pos_stamp = sys::filetime_now();
                    }
                }
            }
        }
        self.render();
    }

    fn apply_drag(&mut self, x: f32, y: f32) {
        match self.drag {
            Some(Drag::Seek(r)) => {
                self.seek_frac = Some(((x - r.x) / r.w).clamp(0.0, 1.0));
            }
            Some(Drag::Fav(d)) => self.fav_drag_to(d, y),
            None => {}
        }
    }

    fn start_drag(&mut self, d: Drag, x: f32) {
        self.drag = Some(d);
        unsafe {
            SetCapture(self.hwnd);
        }
        self.apply_drag(x, self.cursor_y);
    }

    // ------------------------------------------------ favorites reorder --

    /// Top of the Favorites list in window coordinates (logical px).
    fn fav_list_top(&self) -> f32 {
        crate::ui::CONTENT_Y + crate::ui::RADIO_LIST_Y
    }

    /// Rows the Favorites list shows (at most `RADIO_ROWS`).
    fn fav_rows_shown(&self) -> usize {
        self.rad.favs.len().min(RADIO_ROWS)
    }

    /// The row being dragged and its top in content coordinates, for drawing.
    pub fn fav_drag_view(&self) -> Option<(usize, f32)> {
        match self.drag {
            Some(Drag::Fav(d)) => {
                let top = fav_row_top(d.y, d.grab, self.fav_list_top(), crate::ui::RADIO_PITCH, self.fav_rows_shown());
                Some((d.from, top - crate::ui::CONTENT_Y))
            }
            _ => None,
        }
    }

    /// The pointer moved more than about 4 px with a grip pressed: lift the row.
    fn fav_drag_start(&mut self, i: usize, y0: f32, y: f32) {
        if self.page != Page::Radio || self.rad.list != RList::Favs || i >= self.rad.favs.len() || self.drag.is_some() {
            return;
        }
        let pitch = crate::ui::RADIO_PITCH;
        let row_top = self.fav_list_top() + (i as f32 - self.rad.scroll as f32) * pitch;
        let n = self.rad.favs.len();
        let still = fav_slots(n, i, i);
        let past = Instant::now().checked_sub(std::time::Duration::from_secs(1)).unwrap_or_else(Instant::now);
        self.fav_slide = Some(FavSlide { from: still.clone(), to: still, t0: past });
        self.hot = None;
        self.kill_timer(T_LEAVE);
        // Esc cancels: the panel never has keyboard focus, so ask for the key itself
        self.fav_esc = unsafe { RegisterHotKey(Some(self.hwnd), HK_FAV_ESC, MOD_NOREPEAT, VK_ESCAPE.0 as u32) }.is_ok();
        let d = FavDrag { from: i, to: i, grab: y0 - row_top, y };
        self.cursor_y = y;
        self.start_drag(Drag::Fav(d), self.cursor_x);
        self.render();
    }

    /// The pointer moved (or the list scrolled) during a drag: move the row and, when its
    /// landing place changes, slide the others to open the gap there.
    fn fav_drag_to(&mut self, mut d: FavDrag, y: f32) {
        let n = self.rad.favs.len();
        let (top, pitch) = (self.fav_list_top(), crate::ui::RADIO_PITCH);
        d.y = y;
        let row_top = fav_row_top(y, d.grab, top, pitch, self.fav_rows_shown());
        let to = fav_drop_index(row_top, top, pitch, self.rad.scroll, n);
        if to != d.to {
            d.to = to;
            let now = Instant::now();
            let from: Vec<f32> = (0..n).map(|k| self.fav_slide.as_ref().map_or(k as f32, |s| s.at(k, now))).collect();
            self.fav_slide = Some(FavSlide { from, to: fav_slots(n, d.from, to), t0: now });
            self.retarget(); // the slide runs on the frame clock
        }
        self.drag = Some(Drag::Fav(d));
        self.fav_scroll_sync();
    }

    /// Arm the auto-scroll timer when the pointer is near an edge and the list can move
    /// that way; kill it otherwise.
    fn fav_scroll_sync(&mut self) {
        let want = match self.drag {
            Some(Drag::Fav(d)) => {
                let top = self.fav_list_top();
                let bottom = top + RADIO_ROWS as f32 * crate::ui::RADIO_PITCH;
                let max = self.rad.favs.len().saturating_sub(RADIO_ROWS);
                fav_autoscroll(d.y, top, bottom).filter(|(down, _)| if *down { self.rad.scroll < max } else { self.rad.scroll > 0 })
            }
            _ => None,
        };
        match want {
            Some((_, ms)) if !self.fav_scroll_on => {
                self.set_timer(T_FSCROLL, ms);
                self.fav_scroll_on = true;
            }
            None if self.fav_scroll_on => {
                self.kill_timer(T_FSCROLL);
                self.fav_scroll_on = false;
            }
            _ => {}
        }
    }

    /// Auto-scroll tick: one row toward the edge the pointer is at, then re-arm at the
    /// speed for where the pointer is now (one-shot, so a still pointer keeps its speed).
    fn on_fav_scroll(&mut self) {
        self.kill_timer(T_FSCROLL);
        self.fav_scroll_on = false;
        let Some(Drag::Fav(d)) = self.drag else { return };
        let top = self.fav_list_top();
        let bottom = top + RADIO_ROWS as f32 * crate::ui::RADIO_PITCH;
        let max = self.rad.favs.len().saturating_sub(RADIO_ROWS);
        if let Some((down, _)) = fav_autoscroll(d.y, top, bottom) {
            self.rad.scroll = if down { (self.rad.scroll + 1).min(max) } else { self.rad.scroll.saturating_sub(1) };
        }
        self.fav_drag_to(d, d.y);
        self.render();
    }

    /// The drag ended: on a drop (`commit`) the row moves and the order is saved at once;
    /// on a cancel nothing changes. Either way the rows ease into their final places.
    fn fav_drag_end(&mut self, d: FavDrag, commit: bool) {
        self.kill_timer(T_FSCROLL);
        self.fav_scroll_on = false;
        if std::mem::take(&mut self.fav_esc) {
            unsafe {
                let _ = UnregisterHotKey(Some(self.hwnd), HK_FAV_ESC);
            }
        }
        let n = self.rad.favs.len();
        let now = Instant::now();
        let (top, pitch) = (self.fav_list_top(), crate::ui::RADIO_PITCH);
        let mut shown: Vec<f32> = (0..n).map(|k| self.fav_slide.as_ref().map_or(k as f32, |s| s.at(k, now))).collect();
        if d.from < n {
            // the lifted row eases from where the pointer left it
            shown[d.from] = (fav_row_top(d.y, d.grab, top, pitch, self.fav_rows_shown()) - top) / pitch + self.rad.scroll as f32;
        }
        if fav_commit(&mut self.rad.favs, d, commit) {
            move_item(&mut shown, d.from, d.to);
            crate::tuner::save_favorites(&self.rad.favs);
        }
        self.fav_slide = Some(FavSlide { from: shown, to: (0..n).map(|k| k as f32).collect(), t0: now });
        self.retarget();
    }

    /// Esc or a lost capture during a Favorites drag: put the row back, save nothing.
    pub fn fav_cancel(&mut self) {
        let Some(Drag::Fav(d)) = self.drag else { return };
        self.drag = None;
        self.mouse_down = false;
        unsafe {
            let _ = ReleaseCapture();
        }
        self.fav_drag_end(d, false);
        self.render();
    }

    /// `WM_FAVLOST`: the window lost the mouse capture (posted from `WM_CAPTURECHANGED`).
    /// If a Favorites drag still runs and the capture went elsewhere, cancel it.
    pub fn on_capture_lost(&mut self) {
        if matches!(self.drag, Some(Drag::Fav(_))) && unsafe { GetCapture() } != self.hwnd {
            self.fav_cancel();
        }
    }

    pub fn on_wheel(&mut self, delta: i32, py: i32) {
        let y = py as f32 / self.scale;
        if !self.expanded {
            if delta < 0 {
                // scrolling down opens the panel, as always
                self.set_expanded(true);
            } else if delta > 0 && self.cfg.idle_cycle && self.idle_pill() {
                // scrolling up cycles the idle extra
                self.cycle_next();
            }
            return;
        }
        if y < crate::ui::CONTENT_Y {
            // over the tab row: switch pages
            let pages = self.row_pages();
            let i = pages.iter().position(|p| *p == self.page).unwrap_or(0) as i32;
            let n = (i + if delta < 0 { 1 } else { -1 }).clamp(0, pages.len() as i32 - 1);
            self.select_page(pages[n as usize]);
        } else if self.page == Page::Radio && matches!(self.drag, Some(Drag::Fav(_))) {
            // the list scrolls by itself at the edges during a drag
        } else if self.page == Page::Radio {
            let max = self.rad.view().len().saturating_sub(RADIO_ROWS);
            self.rad.scroll = if delta < 0 { (self.rad.scroll + 1).min(max) } else { self.rad.scroll.saturating_sub(1) };
            self.render();
        } else if self.page == Page::Apps && self.picking {
            let max = self.app_view().len().saturating_sub(PICK_ROWS);
            self.app_scroll = if delta < 0 { (self.app_scroll + 1).min(max) } else { self.app_scroll.saturating_sub(1) };
            self.ensure_picker_icons();
            self.render();
        } else if self.page == Page::Clipboard {
            let max = self.clip_view().len().saturating_sub(CLIP_ROWS);
            if delta < 0 {
                self.clip_scroll = (self.clip_scroll + 1).min(max);
            } else {
                self.clip_scroll = self.clip_scroll.saturating_sub(1);
            }
            self.render();
        }
    }

    pub(crate) fn select_page(&mut self, p: Page) {
        if self.page == p {
            return;
        }
        self.finish_entry(false, false);
        self.prev_page = self.page;
        self.page = p;
        self.page_t = if self.expanded { 0.0 } else { 1.0 };
        if p == Page::Controls {
            self.refresh_controls();
        }
        if p == Page::Radio {
            self.radio_open();
        }
        if p != Page::Apps {
            self.picking = false;
            self.app_filter.clear();
        }
        self.sync_timers();
        if self.page_t < 1.0 {
            self.retarget(); // runs the cross-fade, and renders the first frame
        } else {
            self.render();
        }
    }

    // ------------------------------------------------------------- actions --

    pub(crate) fn do_act(&mut self, act: Act, x: f32) {
        match act {
            Act::Collapse => {
                self.pinned = false;
                self.set_expanded(false);
            }
            Act::Pin => self.pinned = !self.pinned,
            Act::Tab(p) => self.select_page(p),
            Act::Prev => {
                self.begin_skip(false);
                let _ = self.media.tx.send(Cmd::Prev);
            }
            Act::PlayPause => {
                let _ = self.media.tx.send(Cmd::PlayPause);
            }
            Act::Next => {
                self.begin_skip(true);
                let _ = self.media.tx.send(Cmd::Next);
            }
            Act::Seek => {
                if let Some(r) = self.rect_of(Act::Seek) {
                    self.start_drag(Drag::Seek(r), x);
                }
            }
            Act::Quick(i) => match i {
                0 => match self.radios.wifi {
                    Some(on) => {
                        self.radios.wifi = Some(!on); // optimistic; the worker confirms
                        let _ = self.radio.tx.send(Req::Toggle(Kind::Wifi));
                    }
                    None => sys::open("ms-settings:network-wifi", ""),
                },
                1 => match self.radios.bluetooth {
                    Some(on) => {
                        self.radios.bluetooth = Some(!on);
                        let _ = self.radio.tx.send(Req::Toggle(Kind::Bluetooth));
                    }
                    None => sys::open("ms-settings:bluetooth", ""),
                },
                2 => {
                    self.set_expanded(false);
                    sys::open("ms-screenclip:", "");
                }
                3 => sys::lock_pc(),
                _ => sys::sleep_pc(),
            },
            Act::ClipItem(i) => {
                let item = self.clip_view().get(i).map(|(t, p)| (t.to_string(), *p));
                if let Some((t, pinned)) = item {
                    self.ignore_clip = Some(t.clone());
                    if sys::set_clipboard_text(self.hwnd, &t) {
                        if !pinned {
                            self.clips.retain(|c| *c != t);
                            self.clips.insert(0, t);
                        }
                        self.clip_scroll = 0;
                        self.pinned = false;
                        self.set_expanded(false);
                        // give the target window a moment to regain input focus
                        self.set_timer(T_PASTE, 170);
                    }
                }
            }
            Act::ClipPin(i) => {
                let item = self.clip_view().get(i).map(|(t, p)| (t.to_string(), *p));
                if let Some((t, pinned)) = item {
                    if pinned {
                        self.pins.retain(|p| *p != t);
                        self.clips.insert(0, t);
                    } else {
                        self.clips.retain(|c| *c != t);
                        self.pins.insert(0, t);
                        self.pins.truncate(20);
                    }
                    store::save_pins(&self.pins);
                }
            }
            Act::ClipSearch => {
                self.start_entry();
                if self.entering.is_some() {
                    self.entry_search = true;
                    self.entering = Some(self.clip_filter.encode_utf16().collect());
                }
            }
            Act::ClipSearchClear => {
                self.clip_filter.clear();
                self.clip_scroll = 0;
            }
            Act::ClipClear => {
                self.clips.clear();
                self.clip_scroll = 0;
            }
            Act::Launch(i) => {
                if let Some(e) = self.apps.get(i) {
                    sys::open(&e.target, &e.args);
                    self.pinned = false;
                    self.set_expanded(false);
                }
            }
            Act::TimerPreset(mins) => {
                self.timer_task = None;
                self.break_mode = false;
                self.timer_total_s = mins * 60;
                self.timer_left_ms = mins as i64 * 60_000;
                self.timer_start = Some(Instant::now());
                self.after_timer_change();
            }
            Act::TimerToggle => {
                if self.timer_running() {
                    self.timer_left_ms = self.timer_remaining_ms();
                    self.timer_start = None;
                } else {
                    if self.timer_left_ms <= 0 {
                        self.timer_left_ms = self.timer_total_s as i64 * 1000;
                    }
                    self.timer_start = Some(Instant::now());
                }
                self.after_timer_change();
            }
            Act::TimerReset => {
                self.break_mode = false;
                self.timer_total_s = self.cycle_focus_s;
                self.timer_start = None;
                self.timer_left_ms = self.timer_total_s as i64 * 1000;
                self.after_timer_change();
            }
            Act::TodoToggle(i) => {
                if let Some(t) = self.todos.get_mut(i) {
                    t.done = !t.done;
                    if t.done {
                        self.done_today += 1;
                    } else {
                        self.done_today = self.done_today.saturating_sub(1);
                    }
                    store::save_todos(&self.todos);
                    store::save_focus_today(self.focus_today, self.done_today);
                }
            }
            Act::TodoFocus(i) => {
                if let Some(t) = self.todos.get(i) {
                    self.timer_task = Some(t.text.clone());
                    self.break_mode = false;
                    self.cycle_focus_s = 25 * 60;
                    self.timer_total_s = 25 * 60;
                    self.timer_left_ms = 25 * 60_000;
                    self.timer_start = Some(Instant::now());
                    self.after_timer_change();
                }
            }
            Act::TodoDel(i) => {
                if i < self.todos.len() {
                    self.todos.remove(i);
                    store::save_todos(&self.todos);
                }
            }
            Act::TodoAdd => self.start_entry(),
            Act::AppAdd => {
                self.picking = true;
                self.app_filter.clear();
                self.app_scroll = 0;
                // always look again, so apps installed (or icons fixed) since last time show up;
                // the old list stays visible until the new one arrives
                if !self.app_loading {
                    self.app_loading = true;
                    self.app_load_t0 = Some(Instant::now());
                    sys::list_start_apps(self.hwnd.0 as isize);
                }
                self.ensure_picker_icons();
                self.sync_timers();
            }
            Act::AppRefresh => {
                if !self.app_loading {
                    self.app_loading = true;
                    self.app_load_t0 = Some(Instant::now());
                    sys::list_start_apps(self.hwnd.0 as isize);
                    self.sync_timers();
                }
            }
            Act::AppRetry => {
                self.app_list = None;
                self.app_loading = true;
                self.app_load_t0 = Some(Instant::now());
                sys::list_start_apps(self.hwnd.0 as isize);
            }
            Act::AppDone => {
                self.picking = false;
                self.app_filter.clear();
                self.sync_timers();
            }
            Act::AppSearch => {
                self.start_entry();
                if self.entering.is_some() {
                    self.entry_search = true;
                    self.entering = Some(self.app_filter.encode_utf16().collect());
                }
            }
            Act::AppPick(i) => {
                let item = self.app_view().get(i).map(|(n, id)| (n.clone(), id.clone()));
                if let Some((name, id)) = item {
                    let target = format!("shell:AppsFolder\\{id}");
                    if !self.apps.iter().any(|a| a.target == target) {
                        self.apps.push(store::AppEntry { name, target, args: String::new() });
                        store::save_apps(&self.apps);
                        self.load_app_icons();
                    }
                }
            }
            Act::AppUnpin(i) => {
                if i < self.apps.len() {
                    self.apps.remove(i);
                    store::save_apps(&self.apps);
                    self.load_app_icons();
                }
            }
            Act::ShelfItem(i) => self.shelf_open(i),
            Act::ShelfDel(i) => {
                if i < self.shelf.len() {
                    self.shelf.remove(i);
                    self.shelf_changed();
                }
            }
            Act::ShelfClear => {
                self.shelf.clear();
                self.shelf_changed();
            }
            Act::OpenSettings(k) => sys::open(SETTINGS_PAGES[k.min(SETTINGS_PAGES.len() - 1)], ""),
            Act::PowerRestart => self.power_press(1),
            Act::PowerShutdown => self.power_press(2),
            Act::GameClick => self.hub.click(),
            Act::GamePick(k) => {
                self.hub.pick(k);
                self.sync_timers();
            }
            Act::GameBack => {
                self.hub.back();
                self.sync_timers();
            }
            Act::TimerCustom => {
                self.start_entry();
                self.entry_timer = self.entering.is_some();
            }
            Act::RadioList(l) => {
                self.rad.list = l;
                self.rad.scroll = 0;
                self.sync_timers();
            }
            Act::RadioSearch => {
                self.rad.list = RList::Search;
                self.rad.scroll = 0;
                self.start_entry();
                if self.entering.is_some() {
                    self.entry_search = true;
                    self.entering = Some(self.rad.query.encode_utf16().collect());
                }
                self.sync_timers();
            }
            Act::UsageRefresh => {
                if self.usage_refresh_ready() {
                    self.usage_click = Some(Instant::now());
                    self.usage_refresh();
                    // draw the button again when it can be pressed again
                    self.set_timer(T_UREFRESH, USAGE_REFRESH_LOCK_MS);
                }
            }
            Act::RadioSearchClear => {
                self.rad.query.clear();
                self.rad.searched.clear();
                self.rad.search = None;
                self.rad.search_fetch = None;
                self.rad.search_err = false;
                self.rad.scroll = 0;
                self.sync_timers();
            }
            Act::RadioPlay(i) => {
                if let Some(st) = self.rad.view().get(i).cloned() {
                    if self.rad.is_now(&st) {
                        match radio_toggle(self.rad.player.is_some(), &self.rad.status) {
                            Toggle::Resume => self.radio_resume(),
                            _ => self.radio_stop(),
                        }
                    } else {
                        self.radio_remember(&st);
                        self.radio_play(st);
                    }
                }
            }
            Act::RadioStar(i) => {
                if let Some(st) = self.rad.view().get(i).cloned() {
                    self.radio_star(st);
                }
            }
            // a grip press is handled in on_lbutton_down (drag or nothing)
            Act::RadioGrip(_) => {}
            Act::RadioToggle => match radio_toggle(self.rad.player.is_some(), &self.rad.status) {
                Toggle::Resume => self.radio_resume(),
                Toggle::Stop => self.radio_stop(),
                Toggle::Play => {
                    if let Some(st) = self.rad.now.clone() {
                        self.radio_play(st);
                    }
                }
            },
            Act::RadioRetry => {
                match self.rad.list {
                    RList::Top => {
                        self.rad.top_err = false;
                        self.radio_open();
                    }
                    _ => {
                        let q = self.rad.searched.clone();
                        self.radio_search(&q);
                    }
                }
                self.sync_timers();
            }
        }
    }

    // --------------------------------------------------------------- radio --

    /// The tab buttons' widths, measured with the row's font at the current scale (once per
    /// scale: a move to a monitor with another DPI measures again).
    pub fn tab_px(&self) -> crate::ui::TabPx {
        let (s, px) = self.tab_px_cache.get();
        if s == self.scale {
            return px;
        }
        let px = crate::ui::measure_tabs(&self.gfx);
        self.tab_px_cache.set((self.scale, px));
        px
    }

    /// The tabs drawn in the row: [`Self::pages`] with any that don't fit left off the end.
    pub fn row_pages(&self) -> Vec<Page> {
        crate::ui::fit_row(&self.pages(), &self.tab_px())
    }

    /// The tabs shown, in order (`radio=0` leaves out the Radio tab).
    pub fn pages(&self) -> Vec<Page> {
        let shown: Vec<Page> = PAGES.iter().copied().filter(|p| !self.cfg.tabs_hidden.iter().any(|k| k == page_key(*p))).collect();
        // a hand-edited config.ini that hides every tab still gets one
        if shown.is_empty() {
            vec![Page::Media]
        } else {
            shown
        }
    }

    /// The Radio tab came into view: load the favorites once, and the Top list for the
    /// user's country if it is not loaded (or failed last time). This, a search and play
    /// are the only things that use the network.
    fn radio_open(&mut self) {
        if !self.rad.favs_loaded {
            self.rad.favs = crate::tuner::load_favorites();
            self.rad.favs_loaded = true;
        }
        if !self.rad.restored {
            self.rad.restored = true;
            self.radio_restore_last();
        }
        if self.rad.top.is_none() && self.rad.top_fetch.is_none() {
            crate::tuner::trace("radio tab opened: loading Top");
            self.rad.top_err = false;
            self.rad.country = crate::tuner::default_country();
            self.rad.top_fetch = Some(crate::tuner::fetch(self.hwnd.0 as isize, crate::tuner::Query::Top(self.rad.country.clone())));
        }
        self.sync_timers();
    }

    /// Save the station about to play, with the list it was picked from (and the search).
    fn radio_remember(&mut self, st: &crate::tuner::Station) {
        let query = if self.rad.list == RList::Search { self.rad.searched.clone() } else { String::new() };
        let last = LastStation { list: self.rad.list, query, station: st.clone() };
        store::save_radio_last(&last.to_text());
        self.rad.hl = None;
        self.rad.hl_pending = false;
    }

    /// First open of the tab this session: show the last station again (its list, the
    /// station highlighted and in view, the strip ready to play it), without playing.
    fn radio_restore_last(&mut self) {
        if self.rad.now.is_some() {
            return; // something was played already this session
        }
        let Some(last) = store::load_radio_last().as_deref().and_then(LastStation::parse) else { return };
        let r = radio_restore(&last, &self.rad.favs);
        crate::tuner::trace(&format!("restore last station: list {:?}, highlight {}", r.list, r.hl.is_some()));
        self.rad.now = Some(last.station);
        self.rad.status = RStatus::Idle;
        self.rad.list = r.list;
        self.rad.hl = r.hl;
        self.rad.hl_pending = self.rad.hl.is_some();
        if let Some(q) = r.search {
            self.rad.query = q.clone();
            self.radio_search(&q);
        }
        self.radio_scroll_to_hl();
    }

    /// Scroll the highlighted station into view once the list shown has it.
    fn radio_scroll_to_hl(&mut self) {
        if !self.rad.hl_pending || self.rad.loading() {
            return;
        }
        let Some(url) = self.rad.hl.clone() else { return };
        if let Some(s) = radio_scroll_to(self.rad.view(), &url, RADIO_ROWS) {
            self.rad.scroll = s;
            self.rad.hl_pending = false;
        } else if self.rad.list == RList::Favs || !self.rad.view().is_empty() {
            // the list is there and the station isn't in it: the strip still offers it
            self.rad.hl_pending = false;
        }
    }

    /// Search for what was typed (a two-letter country code, or a name or genre).
    fn radio_search(&mut self, text: &str) {
        let Some(q) = crate::tuner::query_for(text) else { return };
        self.rad.list = RList::Search;
        self.rad.searched = text.trim().to_string();
        self.rad.search = None;
        self.rad.search_err = false;
        self.rad.scroll = 0;
        self.rad.search_fetch = Some(crate::tuner::fetch(self.hwnd.0 as isize, q));
        self.sync_timers();
    }

    /// A directory fetch finished (`WM_TUNER`).
    pub fn on_tuner(&mut self, id: usize) {
        let Some(f) = crate::tuner::take(id) else { return };
        crate::tuner::trace(&format!("list {id} arrived {:?}", f.query));
        if self.rad.top_fetch == Some(id) {
            self.rad.top_fetch = None;
            match f.result {
                Ok(v) => self.rad.top = Some(v),
                Err(_) => self.rad.top_err = true,
            }
        } else if self.rad.search_fetch == Some(id) {
            self.rad.search_fetch = None;
            match f.result {
                Ok(v) => self.rad.search = Some(v),
                Err(_) => self.rad.search_err = true,
            }
        } else {
            return; // an older fetch nobody waits for
        }
        crate::tuner::trace(&format!("list {id} shown"));
        self.radio_scroll_to_hl();
        self.sync_timers();
        if self.expanded && self.page == Page::Radio {
            self.render();
        }
    }

    /// Play a station: a new player (the old one is dropped first), the 10 s connect
    /// timeout, and the click-count call Radio Browser asks for.
    fn radio_play(&mut self, st: crate::tuner::Station) {
        self.radio_drop_player();
        self.rad.gen += 1;
        self.rad.opened = false;
        match crate::tuner::Player::start(self.hwnd.0 as isize, &st, self.rad.gen) {
            Ok(p) => {
                self.rad.player = Some(p);
                self.rad.status = RStatus::Connecting;
                self.set_timer(T_RADIO, RADIO_CONNECT_MS);
                crate::tuner::click(&st.uuid);
            }
            Err(_) => self.rad.status = RStatus::Error(crate::tuner::Fail::Offline.text().into()),
        }
        self.rad.now = Some(st);
    }

    /// The automatic restart after a network drop (criterion 12a): the same station on
    /// the normal play path (a new player, the 10 s connect timeout, the click count),
    /// shown as "Reconnecting...". Only `on_radio_resume_check` calls it, once per drop.
    fn radio_restart(&mut self) {
        let Some(st) = self.rad.now.clone() else {
            self.radio_drop_player();
            self.rad.status = RStatus::Error(RADIO_LOST.into());
            return;
        };
        crate::tuner::trace("automatic restart");
        self.radio_play(st);
        if self.rad.player.is_some() {
            self.rad.status = RStatus::Reconnecting;
            self.rad.restart = true;
        } else {
            self.rad.status = RStatus::Error(RADIO_LOST.into());
        }
    }

    fn radio_resume(&mut self) {
        if let Some(p) = &self.rad.player {
            p.resume();
        }
    }

    /// Drop the player: silent at once, closed off the UI thread (`Player::drop`).
    /// This also calls off an automatic restart in progress.
    fn radio_drop_player(&mut self) {
        self.kill_timer(T_RADIO);
        self.kill_timer(T_RSTALL);
        self.kill_timer(T_RNET);
        self.rad.player = None;
        self.rad.net_down = false;
        self.rad.restart = false;
    }

    /// Stop: the player is dropped, so nothing of it is left running.
    fn radio_stop(&mut self) {
        self.radio_drop_player();
        self.rad.status = RStatus::Idle;
    }

    /// The station never opened within 10 s. For the automatic restart that means the
    /// connection is lost.
    fn on_radio_timeout(&mut self) {
        self.kill_timer(T_RADIO);
        if self.rad.player.is_some() && !self.rad.opened {
            crate::tuner::trace("connect timeout");
            let text = if self.rad.restart { RADIO_LOST } else { "Station not responding" };
            self.radio_drop_player();
            self.rad.status = RStatus::Error(text.into());
            self.render_radio();
        }
    }

    /// An opened stream sat in Buffering for 15 s: the connection is gone.
    fn on_radio_stall(&mut self) {
        self.kill_timer(T_RSTALL);
        if self.rad.player.is_some() && self.rad.status == RStatus::Buffering {
            crate::tuner::trace("stall timeout");
            self.radio_drop_player();
            self.rad.status = RStatus::Error(RADIO_LOST.into());
            self.render_radio();
        }
    }

    /// A player event (`WM_TUNER_PLAY`). Events from a player already dropped are ignored.
    /// The strip follows pause and resume from the Windows media flyout or Nock's Media
    /// card too, since those reach Nock only as these events.
    pub fn on_tuner_play(&mut self, gen: usize, lp: isize) {
        if self.rad.player.as_ref().map(|p| p.gen) != Some(gen) {
            return;
        }
        let Some(ev) = crate::tuner::decode_event(lp) else { return };
        crate::tuner::trace(&format!("player {gen} {ev:?}"));
        let step = radio_step(&self.rad.status, self.rad.opened, self.rad.net_down, self.rad.restart, ev);
        self.radio_apply(step);
    }

    /// Windows reported a network change (`WM_TUNER_NET`, only while a player exists).
    /// Gone: "No network", the player is kept. Back: the strip shows what the player is
    /// really doing, and a 15 s check starts that the audio moves on.
    pub fn on_tuner_net(&mut self, gen: usize, up: bool) {
        let Some(p) = self.rad.player.as_ref().filter(|p| p.gen == gen) else { return };
        let (real, pos) = (p.state(), p.position());
        crate::tuner::trace(&format!("player {gen} network {} (player {real:?}, position {pos})", if up { "up" } else { "down" }));
        let (step, down) = radio_net(&self.rad.status, self.rad.opened, self.rad.net_down, self.rad.restart, up, real);
        if step.resume == Tm::Start {
            self.rad.resume_from = pos;
        }
        self.rad.net_down = down;
        self.radio_apply(step);
    }

    /// 15 s after the network came back: if the audio has not moved on, the same station
    /// is restarted once ("Reconnecting..."); see `resume_check`.
    fn on_radio_resume_check(&mut self) {
        self.kill_timer(T_RNET);
        let Some(p) = self.rad.player.as_ref() else { return };
        let pos = p.position();
        crate::tuner::trace(&format!("resume check: position {} -> {pos}", self.rad.resume_from));
        match resume_check(&self.rad.status, self.rad.restart, self.rad.resume_from, pos) {
            Resume::Fine => return,
            Resume::Restart => self.radio_restart(),
            Resume::Lost => {
                crate::tuner::trace("resume timeout");
                self.radio_drop_player();
                self.rad.status = RStatus::Error(RADIO_LOST.into());
            }
        }
        crate::tuner::trace(&format!("strip {:?}", self.rad.status));
        self.render_radio();
    }

    /// Carry out one step of the radio's rules: timers, dropping the player, the strip.
    fn radio_apply(&mut self, step: RStep) {
        self.rad.opened = step.opened;
        if step.opened {
            // the restart opened: from here on the normal rules apply
            self.rad.restart = false;
        }
        for (id, ms, tm) in [(T_RADIO, RADIO_CONNECT_MS, step.connect), (T_RSTALL, RADIO_STALL_MS, step.stall), (T_RNET, RADIO_RESUME_MS, step.resume)] {
            match tm {
                Tm::Start => self.set_timer(id, ms),
                Tm::Kill => self.kill_timer(id),
                Tm::Keep => {}
            }
        }
        if step.drop {
            self.radio_drop_player();
        }
        if let Some(st) = step.status {
            self.rad.status = st;
        }
        crate::tuner::trace(&format!("strip {:?}", self.rad.status));
        self.render_radio();
    }

    fn render_radio(&mut self) {
        if self.expanded && self.page == Page::Radio && self.anim_ms == 0 {
            self.render();
        }
    }

    /// Star or unstar a station; favorites are saved at once.
    fn radio_star(&mut self, st: crate::tuner::Station) {
        if self.rad.is_fav(&st) {
            self.rad.favs.retain(|f| f.url != st.url);
            if self.rad.list == RList::Favs {
                self.rad.scroll = self.rad.scroll.min(self.rad.favs.len().saturating_sub(RADIO_ROWS));
            }
        } else {
            self.rad.favs.push(st);
        }
        crate::tuner::save_favorites(&self.rad.favs);
    }

    fn on_game_tick(&mut self) {
        let now = Instant::now();
        let dt = now.duration_since(self.game_last).as_secs_f32().min(0.05);
        self.game_last = now;
        self.spin_t += dt;
        match self.page {
            Page::Game => {
                let ox = (EXP_W - crate::game::W) / 2.0;
                let inp = crate::games::Input { x: self.cursor_x - ox, y: self.cursor_y - 14.0 - crate::ui::CONTENT_Y, down: self.mouse_down };
                let out = self.hub.step(dt, &inp);
                if out.new_best {
                    store::save_bests(&self.hub.best);
                }
                play_sfx(out.sfx);
            }
            Page::Stats => {
                let (idle, total) = sys::cpu_times();
                if self.stat_prev != (0, 0) {
                    let (di, dt) = (idle.wrapping_sub(self.stat_prev.0), total.wrapping_sub(self.stat_prev.1));
                    self.stat_cpu = if dt == 0 { 0 } else { (100 - (di.min(dt) * 100 / dt)) as u32 };
                }
                self.stat_prev = (idle, total);
                self.stat_mem = sys::mem_percent();
                self.stat_hist.push(self.stat_cpu as f32 / 100.0);
                if self.stat_hist.len() > 40 {
                    self.stat_hist.remove(0);
                }
                self.retarget(); // the bars glide to the new values
            }
            _ => {}
        }
        self.render();
    }

    /// Restart / shut down only on a second click within a few seconds.
    fn power_press(&mut self, k: u8) {
        let armed = matches!(self.power_confirm, Some((p, t)) if p == k && t.elapsed().as_secs_f32() < 3.5);
        if armed {
            self.power_confirm = None;
            if k == 1 {
                sys::restart_pc();
            } else {
                sys::shutdown_pc();
            }
        } else {
            self.power_confirm = Some((k, Instant::now()));
        }
    }

    fn after_timer_change(&mut self) {
        self.retarget(); // pill width depends on the timer
        self.sync_timers();
    }

    fn timer_done(&mut self) {
        self.timer_start = None;
        self.timer_left_ms = 0;
        let was_break = self.break_mode;
        if !was_break {
            self.focus_today += self.timer_total_s / 60;
            store::save_focus_today(self.focus_today, self.done_today);
        }
        alarm_sound();
        self.confetti_start = Some(Instant::now());
        self.buddy_event(crate::buddy::BuddyEv::TimerDone);
        // celebrate with the Quidditch scene (the Snitch is caught) when there is room
        if self.cfg.scenes && self.cfg.buddy != 0 && self.stage_has_room() {
            self.play_scene(10);
        }
        self.page = Page::Tasks; // so a click on the pill lands on the timer
        if !self.expanded {
            self.alert_msg = "Time's up";
            // pulse the pill for 30 s (or until it is clicked)
            self.alert_until = Some(Instant::now() + std::time::Duration::from_secs(30));
        }
        if self.cfg.auto_break {
            // focus -> 5 minute break -> focus again, until paused or reset
            if was_break {
                self.break_mode = false;
                self.timer_total_s = self.cycle_focus_s;
            } else {
                self.cycle_focus_s = self.timer_total_s;
                self.break_mode = true;
                self.timer_total_s = 5 * 60;
            }
            self.timer_left_ms = self.timer_total_s as i64 * 1000;
            self.timer_start = Some(Instant::now());
            self.alert_msg = if was_break { "Back to focus" } else { "Break time" };
        }
        self.retarget();
        self.sync_timers();
        self.render();
    }

    pub fn toggle_auto_break(&mut self) {
        self.cfg.auto_break = !self.cfg.auto_break;
        store::save_config(&self.cfg);
    }

    // ------------------------------------------------------ text entry (todo) --

    fn make_activatable(&self, on: bool) {
        unsafe {
            let ex = GetWindowLongPtrW(self.hwnd, GWL_EXSTYLE);
            let flag = WS_EX_NOACTIVATE.0 as isize;
            let new = if on { ex & !flag } else { ex | flag };
            SetWindowLongPtrW(self.hwnd, GWL_EXSTYLE, new);
        }
    }

    pub fn is_entering(&self) -> bool {
        self.entering.is_some()
    }

    fn start_entry(&mut self) {
        self.entry_timer = false;
        self.entry_search = false;
        unsafe {
            self.prev_fg = GetForegroundWindow();
        }
        self.entering = Some(Vec::new());
        self.make_activatable(true);
        unsafe {
            let _ = SetForegroundWindow(self.hwnd);
        }
        self.kill_timer(T_LEAVE);
    }

    /// `commit`: keep the text as a new task. `refocus`: hand focus back to the
    /// window that had it before.
    pub fn finish_entry(&mut self, commit: bool, refocus: bool) {
        let Some(buf) = self.entering.take() else {
            return;
        };
        self.make_activatable(false);
        let timer = std::mem::take(&mut self.entry_timer);
        let search = std::mem::take(&mut self.entry_search);
        if search && self.page == Page::Radio {
            // Enter searches; Esc puts back the text of the results shown
            if commit {
                let q = self.rad.query.clone();
                self.radio_search(&q);
            } else {
                self.rad.query = self.rad.searched.clone();
            }
        } else if search && !commit {
            // Esc drops the filter; Enter keeps it
            if self.page == Page::Apps {
                self.app_filter.clear();
            } else {
                self.clip_filter.clear();
            }
        }
        if commit && timer {
            let mins = String::from_utf16_lossy(&buf).parse::<u32>().unwrap_or(0).min(600);
            if mins > 0 {
                self.timer_task = None;
                self.break_mode = false;
                self.timer_total_s = mins * 60;
                self.timer_left_ms = mins as i64 * 60_000;
                self.timer_start = Some(Instant::now());
                self.after_timer_change();
            }
        } else if commit && !search {
            let s = String::from_utf16_lossy(&buf).trim().to_string();
            if !s.is_empty() && self.todos.len() < MAX_TODO {
                self.todos.push(Todo {
                    done: false,
                    text: s,
                });
                store::save_todos(&self.todos);
            }
        }
        if refocus && !self.prev_fg.0.is_null() {
            unsafe {
                let _ = SetForegroundWindow(self.prev_fg);
            }
        }
        self.prev_fg = HWND::default();
        if std::mem::take(&mut self.capture_open) {
            self.set_expanded(false);
        }
    }

    pub fn on_char(&mut self, c: u16) {
        enum Do {
            Commit,
            Cancel,
            Redraw,
        }
        let d = {
            let Some(buf) = self.entering.as_mut() else {
                return;
            };
            match c {
                0x0D => Do::Commit,
                0x1B => Do::Cancel,
                0x08 => {
                    buf.pop();
                    Do::Redraw
                }
                // Ctrl+Backspace arrives as DEL: delete the word before the cursor
                0x7F => {
                    delete_word(buf);
                    Do::Redraw
                }
                c if self.entry_timer && !(0x30..=0x39).contains(&c) && c >= 0x20 => Do::Redraw,
                c if c >= 0x20 && buf.len() < if self.entry_timer { 3 } else { 80 } => {
                    buf.push(c);
                    Do::Redraw
                }
                _ => Do::Redraw,
            }
        };
        if self.entry_search {
            if let Some(buf) = &self.entering {
                let t = String::from_utf16_lossy(buf);
                if self.page == Page::Radio {
                    self.rad.query = t; // typing only; the search runs on Enter
                } else if self.page == Page::Apps {
                    self.app_filter = t;
                    self.app_scroll = 0;
                } else {
                    self.clip_filter = t;
                    self.clip_scroll = 0;
                }
            }
            if self.page == Page::Apps {
                self.ensure_picker_icons();
            }
        }
        match d {
            Do::Commit => self.finish_entry(true, true),
            Do::Cancel => self.finish_entry(false, true),
            Do::Redraw => {}
        }
        self.render();
    }

    /// Our window lost focus while typing a task: cancel quietly.
    pub fn on_kill_focus(&mut self) {
        if self.entering.is_some() {
            self.finish_entry(false, false);
            self.render();
        }
    }

    // ------------------------------------------------------------- events ---

    /// Previous / Next was pressed: remember the current track so the panel can show
    /// "loading" over it until the new one arrives.
    fn begin_skip(&mut self, next: bool) {
        if self.mstate.has_track() {
            self.skip = Some(Skip { t0: Instant::now(), next, snap: self.mstate.clone(), art: self.art.clone() });
            self.spin_t = 0.0;
            self.retarget();
        }
    }

    /// The press has been answered (a different track, or the same one restarted) or took too long.
    fn skip_done(&self) -> bool {
        let Some(s) = &self.skip else { return false };
        let m = &self.mstate;
        let moved = m.has_track() && (m.title != s.snap.title || m.pos_ticks + 20_000_000 < s.snap.pos_ticks);
        moved || s.t0.elapsed().as_secs_f32() > 4.0
    }

    /// The track change that is still loading, if any.
    pub fn skip_loading(&self) -> Option<&Skip> {
        self.skip.as_ref().filter(|s| s.t0.elapsed().as_secs_f32() <= 4.0)
    }

    pub fn on_media(&mut self) {
        let st = self.media.state.lock().unwrap().clone();
        if st.art_gen != self.art_gen {
            self.art_gen = st.art_gen;
            self.art_bytes = st.art.clone();
            self.load_art();
        }
        let started = st.playing && !self.mstate.playing;
        if st.playing {
            self.media_paused_at = None;
            self.kill_timer(T_MPAUSE);
        } else if self.media_paused_at.is_none() {
            self.media_paused_at = Some(Instant::now());
            self.set_timer(T_MPAUSE, MEDIA_PAUSE_GRACE_MS + 50);
        }
        self.mstate = st;
        if self.skip_done() {
            self.skip = None;
        }
        if started {
            self.buddy_event(crate::buddy::BuddyEv::MusicStarted);
        }
        self.retarget();
        self.sync_timers();
        if self.anim_ms == 0 {
            self.render();
        }
    }

    fn load_art(&mut self) {
        self.art = None;
        self.accent = DEFAULT_ACCENT;
        if let Some(bytes) = self.art_bytes.clone() {
            if let Ok((bmp, col)) = self.gfx.decode_image(&bytes) {
                self.art = Some(bmp);
                self.accent = boost(col);
            }
        }
    }

    fn load_app_icons(&mut self) {
        self.app_icons = self
            .apps
            .iter()
            .map(|e| {
                let icon = if e.target.starts_with("shell:AppsFolder") {
                    sys::shell_icon(&e.target)?
                } else {
                    sys::file_icon(&sys::resolve_path(&e.target)?)?
                };
                let bmp = self.gfx.bitmap_from_hicon(icon).ok();
                unsafe {
                    let _ = DestroyIcon(icon);
                }
                bmp
            })
            .collect();
    }

    // ------------------------------------------------------ motion polish --

    /// Put the tab highlight straight under the current page (no slide).
    pub(crate) fn snap_tab(&mut self) {
        let pages = self.row_pages();
        if let Some(i) = pages.iter().position(|p| *p == self.page) {
            let r = crate::ui::tab_rects(&pages, &self.tab_px())[i];
            self.tab_x = r.x;
            self.tab_w = r.w;
        } else {
            // a page with no tab (Usage): no highlight
            self.tab_w = 0.0;
        }
    }

    /// Ease the tab highlight, the stat bars and the hover fades toward where they
    /// belong. Returns true while any of them is still moving.
    fn step_ui(&mut self, dt: f32) -> bool {
        let fading = self.step_fade(dt);
        if !self.expanded {
            return fading;
        }
        let mut busy = false;
        let pages = self.row_pages();
        if let Some(i) = pages.iter().position(|p| *p == self.page) {
            let r = crate::ui::tab_rects(&pages, &self.tab_px())[i];
            let k = (dt * 20.0).min(1.0);
            self.tab_x += (r.x - self.tab_x) * k;
            self.tab_w += (r.w - self.tab_w) * k;
            if (r.x - self.tab_x).abs() > 0.2 || (r.w - self.tab_w).abs() > 0.2 {
                busy = true;
            } else {
                self.tab_x = r.x;
                self.tab_w = r.w;
            }
        } else {
            // a page with no tab (Usage): no highlight
            self.tab_w = 0.0;
        }
        if self.page == Page::Stats {
            let k = (dt * 8.0).min(1.0);
            for (shown, real) in [(&mut self.bar_cpu, self.stat_cpu), (&mut self.bar_mem, self.stat_mem)] {
                let want = real as f32 / 100.0;
                *shown += (want - *shown) * k;
                if (want - *shown).abs() > 0.003 {
                    busy = true;
                } else {
                    *shown = want;
                }
            }
        }
        let hot = self.hot;
        if let Some(h) = hot {
            if !self.hover.iter().any(|(a, _)| *a == h) {
                self.hover.push((h, 0.0));
            }
        }
        let k = (dt * 14.0).min(1.0);
        for (a, v) in self.hover.iter_mut() {
            let target = if Some(*a) == hot { 1.0 } else { 0.0 };
            *v += (target - *v) * k;
        }
        self.hover.retain(|(a, v)| Some(*a) == hot || *v > 0.02);
        let now = Instant::now();
        if self.fav_slide.as_ref().is_some_and(|s| !s.done(now)) {
            busy = true;
        } else if self.drag.is_none() && self.fav_slide.is_some() {
            self.fav_slide = None; // settled after the drop or cancel
            busy = true; // one more frame draws the rows in their plain places
        }
        busy || fading || self.hover.iter().any(|(a, v)| if Some(*a) == hot { *v < 0.98 } else { true })
    }

    fn apply_fade(&self) {
        self.gfx.set_alpha(self.hwnd, self.fade);
        self.set_bar_alpha(self.fade);
    }

    /// Fade the notch and bar in or out (0.18 s). When a fade-out ends, the hide
    /// that was waiting for it goes ahead.
    fn step_fade(&mut self, dt: f32) -> bool {
        if self.fade == self.fade_to {
            return false;
        }
        let step = dt / 0.18;
        self.fade = if self.fade_to > self.fade { (self.fade + step).min(self.fade_to) } else { (self.fade - step).max(self.fade_to) };
        self.apply_fade();
        if self.fade == 0.0 && self.fade_to == 0.0 {
            self.fade_out_done = true;
            self.on_foreground();
            self.fade_out_done = false;
            return false;
        }
        self.fade != self.fade_to
    }

    /// Does `w` cover the notch? Only with the smart-hide option, and never while the
    /// panel is open or for our own and shell windows.
    fn overlaps_notch(&self, w: HWND) -> bool {
        use windows::Win32::Graphics::Dwm::{DwmGetWindowAttribute, DWMWA_EXTENDED_FRAME_BOUNDS};
        if !self.cfg.smart_hide || self.expanded || w.is_invalid() || w == self.hwnd {
            return false;
        }
        if self.is_bar(w) || self.is_pop(w) || self.is_buddy(w) || self.is_stage(w) {
            return false;
        }
        unsafe {
            if !IsWindowVisible(w).as_bool() || IsIconic(w).as_bool() {
                return false;
            }
            if matches!(sys::class_of(w).as_str(), "Progman" | "WorkerW" | "Shell_TrayWnd" | "Shell_SecondaryTrayWnd") {
                return false;
            }
            let mut r = RECT::default();
            // the visible frame, without the invisible resize border
            if DwmGetWindowAttribute(w, DWMWA_EXTENDED_FRAME_BOUNDS, &mut r as *mut _ as *mut _, std::mem::size_of::<RECT>() as u32).is_err() {
                let _ = GetWindowRect(w, &mut r);
            }
            let cx = (self.mon.left + self.mon.right) / 2;
            let half = ((self.sw.x * self.scale) / 2.0) as i32;
            let bottom = self.mon.top + (self.col_h() * self.scale) as i32;
            r.top < bottom && r.bottom > self.mon.top && r.left < cx + half && r.right > cx - half
        }
    }

    /// Tray: hide while a window covers the notch, show again when it moves away.
    pub fn toggle_smart_hide(&mut self) {
        self.cfg.smart_hide = !self.cfg.smart_hide;
        store::save_config(&self.cfg);
        self.on_foreground();
    }

    // ------------------------------------------------------------- shelf --

    fn load_shelf_icons(&mut self) {
        self.shelf_icons = self
            .shelf
            .iter()
            .map(|p| {
                let icon = sys::file_icon(std::path::Path::new(p))?;
                let bmp = self.gfx.bitmap_from_hicon(icon).ok();
                unsafe {
                    let _ = DestroyIcon(icon);
                }
                bmp
            })
            .collect();
    }

    fn shelf_changed(&mut self) {
        store::save_shelf(&self.shelf);
        self.load_shelf_icons();
    }

    pub fn shelf_dragging(&self) -> bool {
        self.shelf_out
    }

    /// A file drag from another program reached the notch: open the Shelf tab.
    pub fn on_shelf_enter(&mut self) {
        self.shelf_hover = true;
        if !self.expanded {
            self.shelf_auto_open = true;
            self.tucked = false;
            self.set_expanded(true);
        }
        self.select_page(Page::Shelf);
        if self.anim_ms == 0 {
            self.render();
        }
    }

    /// The drag left without dropping: fold the panel again if the drag opened it.
    pub fn on_shelf_leave(&mut self) {
        self.shelf_hover = false;
        if std::mem::take(&mut self.shelf_auto_open) && !self.pinned {
            self.set_expanded(false);
        } else if self.anim_ms == 0 {
            self.render();
        }
    }

    pub fn on_shelf_drop(&mut self, paths: Vec<String>) {
        self.shelf_hover = false;
        self.shelf_auto_open = false;
        for p in paths {
            if self.shelf.len() < SHELF_MAX && !self.shelf.contains(&p) {
                self.shelf.push(p);
            }
        }
        self.shelf_changed();
        self.render();
    }

    fn shelf_open(&mut self, i: usize) {
        let Some(p) = self.shelf.get(i).cloned() else { return };
        if !std::path::Path::new(&p).exists() {
            self.shelf.remove(i);
            self.shelf_changed();
            return;
        }
        sys::open(&p, "");
        self.pinned = false;
        self.set_expanded(false);
    }

    /// Drag the i-th shelf file out into another program.
    fn shelf_drag_out(&mut self, i: usize) {
        let Some(p) = self.shelf.get(i).cloned() else { return };
        self.shelf_out = true;
        crate::shelf::drag_out(self.hwnd, &p);
        self.shelf_out = false;
        self.mouse_down = false;
        // the target may have moved the file away
        if !std::path::Path::new(&p).exists() {
            self.shelf.retain(|s| *s != p);
            self.shelf_changed();
        }
        unsafe {
            let (mut pt, mut r) = (POINT::default(), RECT::default());
            let _ = GetCursorPos(&mut pt);
            let _ = GetWindowRect(self.hwnd, &mut r);
            if !(pt.x >= r.left && pt.x < r.right && pt.y >= r.top && pt.y < r.bottom) {
                self.on_mouse_leave();
            }
        }
        self.render();
    }

    /// The installed apps matching the search text.
    pub fn app_view(&self) -> Vec<&(String, String)> {
        let q = self.app_filter.to_lowercase();
        self.app_list
            .as_ref()
            .map(|l| l.iter().filter(|(n, _)| q.is_empty() || n.to_lowercase().contains(&q)).collect())
            .unwrap_or_default()
    }

    /// Load the icons of the rows the picker is showing (a few at a time, not all 150).
    pub fn ensure_picker_icons(&mut self) {
        let ids: Vec<String> = self.app_view().iter().skip(self.app_scroll).take(PICK_ROWS).map(|(_, id)| id.clone()).collect();
        for id in ids {
            if self.picker_icons.iter().any(|(k, _)| *k == id) {
                continue;
            }
            let bmp = sys::shell_icon(&format!("shell:AppsFolder\\{id}")).and_then(|icon| {
                let b = self.gfx.bitmap_from_hicon(icon).ok();
                unsafe {
                    let _ = DestroyIcon(icon);
                }
                b
            });
            self.picker_icons.push((id, bmp));
        }
    }

    /// The Start-menu list arrived.
    pub fn on_app_list(&mut self) {
        self.app_loading = false;
        self.app_load_t0 = None;
        self.app_list = Some(sys::START_APPS.lock().unwrap().clone());
        self.app_scroll = 0;
        self.picker_icons.clear();
        self.load_app_icons();
        self.ensure_picker_icons();
        self.sync_timers();
        self.render();
    }

    pub fn reload_apps(&mut self) {
        self.apps = store::load_apps();
        self.load_app_icons();
        self.render();
    }

    pub fn on_clipboard(&mut self) {
        if sys::clipboard_excluded() {
            return;
        }
        let Some(text) = sys::clipboard_text(self.hwnd) else {
            return;
        };
        if self.ignore_clip.as_deref() == Some(text.as_str()) {
            self.ignore_clip = None;
            return;
        }
        // a claude.ai session key is a full sign-in: never kept in the history or shown
        if crate::usage::parse_session_key(&text).is_some() {
            return;
        }
        if text.trim().is_empty() {
            return;
        }
        if text.starts_with("http://") || text.starts_with("https://") {
            self.beat_start = Some(Instant::now());
            self.retarget();
        }
        if let Some(h) = self.cfg.smart.then(|| clip_hint(&text)).flatten() {
            self.pill_alert(h.msg, 4);
            if self.alert_msg == h.msg {
                self.alert_act = h.act;
                self.alert_swatch = h.swatch;
            }
        }
        if self.pins.contains(&text) {
            return; // already pinned
        }
        self.clips.retain(|c| *c != text);
        self.clips.insert(0, text);
        self.clips.truncate(20);
        self.clip_scroll = 0;
        if self.expanded && self.page == Page::Clipboard {
            self.render();
        }
    }

    pub fn on_brightness(&mut self, supported: bool, percent: u32) {
        self.brightness = supported.then_some(percent.min(100));
        if self.expanded && self.page == Page::Controls {
            self.render();
        }
        self.render_bar();
        self.on_pop_data();
    }

    /// Ask for the brightness once so the top bar knows whether to show the icon.
    pub fn load_brightness_once(&mut self) {
        if !self.bri_asked {
            self.bri_asked = true;
            sys::brightness_load(self.hwnd.0 as isize);
        }
    }

    fn edge_zone(&self) -> (i32, i32, i32) {
        let cx = (self.mon.left + self.mon.right) / 2;
        let half = (170.0 * self.scale) as i32;
        (cx - half, cx + half, self.mon.top + 1)
    }

    fn cursor_in_edge_zone(&self) -> bool {
        let (l, r, y) = self.edge_zone();
        unsafe {
            let mut p = POINT::default();
            GetCursorPos(&mut p).is_ok() && p.y <= y && p.x >= l && p.x < r
        }
    }

    /// The pointer touched the top edge while a full-screen app is running.
    pub fn on_edge(&mut self) {
        // dragging a window up to the top edge must not peek the notch back
        if self.smart_hit && unsafe { GetAsyncKeyState(VK_LBUTTON.0 as i32) } < 0 {
            return;
        }
        if self.fs_peekable && !self.peek {
            // short dwell so a stray flick does nothing; shorter when the notch is
            // meant to live behind the edge
            self.set_timer(T_EDGE, if self.cfg.auto_hide { 80 } else { 250 });
        }
    }

    fn on_peek_tick(&mut self) {
        if !self.peek {
            self.kill_timer(T_PEEK);
            return;
        }
        let busy = self.expanded || self.pop_kind().is_some() || self.entering.is_some();
        let low = unsafe {
            let mut p = POINT::default();
            GetCursorPos(&mut p).is_ok()
                && p.y > self.mon.top + ((crate::bar::BAR_H + 10.0) * self.scale) as i32
        };
        if low && !busy {
            self.peek = false;
            self.kill_timer(T_PEEK);
            self.on_foreground();
        }
    }

    /// The foreground window moved/resized: re-check full screen shortly (debounced).
    pub fn on_fullscreen_check(&mut self) {
        // smart-hide reacts at once (a cheap rectangle test), not after the 150 ms debounce
        if self.cfg.smart_hide {
            let hit = self.overlaps_notch(unsafe { GetForegroundWindow() });
            if hit != self.smart_hit {
                self.on_foreground();
                return;
            }
        }
        self.set_timer(T_FSCHK, 150);
    }

    pub fn on_foreground(&mut self) {
        self.update_call();
        // Never hide because of our own window (typing a task makes us the
        // foreground window), and never hide while a task is being typed.
        let fgw = unsafe { GetForegroundWindow() };
        let ours = fgw == self.hwnd || self.pop.as_ref().map(|p| p.hwnd) == Some(fgw);
        self.smart_hit = self.overlaps_notch(fgw);
        let kind = if self.tucked || ours || self.entering.is_some() {
            0
        } else if self.cfg.auto_hide || self.smart_hit {
            1 // hidden, but the top edge peeks it back (same as a full-screen app)
        } else if !self.cfg.fs_hide {
            0
        } else {
            sys::fullscreen_kind(&[self.hwnd, self.bar.as_ref().map(|b| b.hwnd).unwrap_or_default(), self.pop.as_ref().map(|p| p.hwnd).unwrap_or_default()], &self.mon)
        };
        let fs_all = self.tucked || kind != 0;
        self.fs_peekable = !self.tucked && kind == 1;
        if !self.fs_peekable && self.peek {
            self.peek = false;
            self.kill_timer(T_PEEK);
        }
        let fs = fs_all && !(self.peek && self.fs_peekable);
        if fs && !self.hidden && !self.fade_out_done {
            // fade out first; this runs again once the fade has finished
            self.fade_to = 0.0;
            self.retarget();
            return;
        }
        let fs_changed = fs_all != self.fs_hidden;
        self.fs_hidden = fs_all;
        sys::edge_watch(self.fs_peekable, self.hwnd, self.edge_zone());
        // Clicking into any other window closes an open dropdown / unpinned panel.
        if !ours && self.entering.is_none() {
            self.close_pop();
            if self.expanded && !self.pinned && self.drag.is_none() && !self.cursor_inside() && self.cfg.auto_close {
                // the "it closed by itself" case: say which window caused it
                sys::log_visibility(&format!("panel closed: another window came to the front (class '{}')", sys::class_of(fgw)));
                self.set_expanded(false);
            }
        }
        if fs != self.hidden {
            self.hidden = fs;
            unsafe {
                let _ = ShowWindow(self.hwnd, if fs { SW_HIDE } else { SW_SHOWNOACTIVATE });
            }
            if !fs {
                self.fade = 0.0; // fades in from nothing
                self.apply_fade();
                self.render();
            }
            self.sync_timers();
            self.sync_bar();
        }
        if !fs && self.fade_to < 1.0 {
            self.fade_to = 1.0;
            self.retarget();
        }
        if fs_changed {
            self.update_reserve();
        }
        if !fs {
            // some apps grab TOPMOST; take it back (no activation, no repaint)
            self.raise_windows();
            self.on_bar_foreground();
        }
    }

    pub fn on_display_change(&mut self, new_scale: f32) {
        self.update_monitor();
        // always, not only for a new scale: the GPU behind the old target may be gone
        self.rebuild_gfx(new_scale);
        self.rebuild_bar();
        self.rebuild_pop();
        self.rebuild_buddy();
        self.rebuild_stage();
        self.update_reserve();
        self.render();
        self.render_bar();
        // `rebuild_buddy` hid it; it needs the bar drawn first, to know where there is room
        self.sync_buddy();
    }

    // ------------------------------------------------------------ controls --

    pub(crate) fn read_volume(&mut self) {
        match sys::get_volume() {
            Some((v, m)) => {
                self.volume = v;
                self.muted = m;
                self.has_volume = true;
            }
            None => self.has_volume = false,
        }
    }

    pub fn on_radio(&mut self) {
        self.radios = *self.radio.state.lock().unwrap();
        self.render_bar();
        self.on_pop_data();
        if self.expanded && self.page == Page::Controls && self.anim_ms == 0 {
            self.render();
        }
    }

    fn refresh_controls(&mut self) {
        let _ = self.radio.tx.send(Req::Refresh);
        self.read_volume();
        if !self.bri_asked {
            self.bri_asked = true;
            sys::brightness_load(self.hwnd.0 as isize);
        }
    }
}

/// Make the album colour usable as an accent on black (never too dark/dull).
struct Hint {
    msg: &'static str,
    act: Option<AlertAct>,
    swatch: Option<Color>,
}

/// What the pill says about something just copied: a link, a colour, a file path or
/// a short numeric (one-time) code. Links and paths can be opened by clicking the pill.
fn clip_hint(t: &str) -> Option<Hint> {
    let t = t.trim();
    let hint = |msg, act, swatch| Some(Hint { msg, act, swatch });
    if t.starts_with("http://") || t.starts_with("https://") {
        return hint("Link copied", Some(AlertAct::Open(t.to_string())), None);
    }
    if (4..=8).contains(&t.len()) && t.bytes().all(|b| b.is_ascii_digit()) {
        return hint("Code copied", None, None);
    }
    if let Some(c) = hex_colour(t) {
        return hint("Colour copied", None, Some(c));
    }
    let b = t.as_bytes();
    if t.len() > 3 && b[0].is_ascii_alphabetic() && &b[1..3] == b":\\" && !t.contains('\n') && !t.contains('"') {
        return hint("Path copied", Some(AlertAct::Reveal(t.to_string())), None);
    }
    None
}

/// `#rgb` or `#rrggbb`.
fn hex_colour(t: &str) -> Option<Color> {
    let h = t.strip_prefix('#')?;
    if !h.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let v = u32::from_str_radix(h, 16).ok()?;
    let (r, g, b) = match h.len() {
        3 => (((v >> 8) & 15) * 17, ((v >> 4) & 15) * 17, (v & 15) * 17),
        6 => ((v >> 16) & 255, (v >> 8) & 255, v & 255),
        _ => return None,
    };
    Some(Color(r as f32 / 255.0, g as f32 / 255.0, b as f32 / 255.0, 1.0))
}

fn boost(c: Color) -> Color {
    let m = c.0.max(c.1).max(c.2);
    if m < 0.02 {
        return DEFAULT_ACCENT;
    }
    let k = 0.92 / m;
    let (r, g, b) = (c.0 * k, c.1 * k, c.2 * k);
    // pull slightly towards white so very muddy colours still read
    let lift = 0.12;
    Color(
        r + (1.0 - r) * lift,
        g + (1.0 - g) * lift,
        b + (1.0 - b) * lift,
        1.0,
    )
}

/// Three clear tones, independent of the Windows sound scheme (which is often
/// muted). Runs on its own thread because Beep() blocks for its duration.
/// Short game sounds, played one batch at a time so they never pile up.
fn play_sfx(list: Vec<(u32, u32)>) {
    use std::sync::atomic::{AtomicBool, Ordering};
    static BUSY: AtomicBool = AtomicBool::new(false);
    if list.is_empty() || BUSY.swap(true, Ordering::AcqRel) {
        return;
    }
    std::thread::spawn(move || {
        for (hz, ms) in list.into_iter().take(3) {
            unsafe {
                let _ = Beep(hz.clamp(37, 32_000), ms.clamp(10, 400));
            }
        }
        BUSY.store(false, Ordering::Release);
    });
}

fn alarm_sound() {
    std::thread::spawn(|| unsafe {
        for _ in 0..3 {
            let _ = Beep(1175, 170);
            std::thread::sleep(std::time::Duration::from_millis(90));
        }
        let _ = MessageBeep(MB_ICONEXCLAMATION);
    });
}

/// Renders the open panel's pages to raw files for eyeballing (run with --ignored and
/// PREVIEW_DIR set). Test-only: it builds the real app state without a window.
/// Ctrl+Backspace in a text box: drop trailing spaces, then the word before them.
fn delete_word(buf: &mut Vec<u16>) {
    while buf.last() == Some(&0x20) {
        buf.pop();
    }
    while buf.last().is_some_and(|c| *c != 0x20) {
        buf.pop();
    }
}

/// A one-shot radio timer: start it, kill it, or leave it as it is.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Tm {
    Keep,
    Start,
    Kill,
}

/// What one player event does to the Radio tab.
#[derive(Clone, PartialEq, Debug)]
struct RStep {
    /// the strip's new status (None: unchanged)
    status: Option<RStatus>,
    opened: bool,
    /// the 10 s connect timer (`T_RADIO`), the 15 s stall timer (`T_RSTALL`) and the
    /// 15 s check after the network came back (`T_RNET`)
    connect: Tm,
    stall: Tm,
    resume: Tm,
    /// drop the player
    drop: bool,
}

/// The end of a Favorites drag: a drop (`commit`) moves the row and returns true (save
/// it); a cancel, or a drop where it started, leaves the order alone and returns false.
fn fav_commit<T>(favs: &mut Vec<T>, d: FavDrag, commit: bool) -> bool {
    if !commit || d.to == d.from || d.from >= favs.len() {
        return false;
    }
    move_item(favs, d.from, d.to);
    true
}

/// The radio's playback rules, kept apart from the window so they can be tested:
/// - Buffering is not an error. After the stream opened, entering Buffering starts the
///   15 s stall timer (only on entering, so a repeat does not push it back). Playing,
///   Paused, a failure and Stop kill it.
/// - Paused and Playing come from Nock or from outside (the Windows media flyout, the
///   Media card): the strip shows whichever is true.
/// - A live stream that ends or fails after it opened lost its connection.
/// - While Windows reports no network (`net_down`), the strip keeps saying "No network"
///   whatever the player claims (it can claim Playing while silent), and no stall timer
///   starts. A pause still shows, and a failure still drops the player.
/// - `restart`: this player is the automatic restart and has not opened. If it fails or
///   ends before it opens, the connection is lost (its own reason would mislead).
fn radio_step(status: &RStatus, opened: bool, net_down: bool, restart: bool, ev: crate::tuner::PlayEv) -> RStep {
    use crate::tuner::{Fail, PlayEv, PlayState};
    let mut r = RStep { status: None, opened, connect: Tm::Keep, stall: Tm::Keep, resume: Tm::Keep, drop: false };
    match ev {
        PlayEv::Opened => {
            r.connect = Tm::Kill;
            r.opened = true;
            if matches!(status, RStatus::Connecting | RStatus::Reconnecting) {
                r.status = Some(RStatus::Playing);
            }
        }
        PlayEv::Failed(f) => {
            r.drop = true;
            (r.connect, r.stall, r.resume) = (Tm::Kill, Tm::Kill, Tm::Kill);
            let text = if restart || (opened && f != Fail::Format) { RADIO_LOST } else { f.text() };
            r.status = Some(RStatus::Error(text.into()));
        }
        PlayEv::Ended => {
            r.drop = true;
            (r.connect, r.stall, r.resume) = (Tm::Kill, Tm::Kill, Tm::Kill);
            r.status = Some(RStatus::Error(if opened || restart { RADIO_LOST } else { Fail::Offline.text() }.into()));
        }
        PlayEv::State(PlayState::Playing) => {
            r.connect = Tm::Kill;
            r.stall = Tm::Kill;
            r.opened = true;
            if !net_down {
                r.resume = Tm::Kill;
                r.status = Some(RStatus::Playing);
            }
        }
        PlayEv::State(PlayState::Buffering) if opened && !net_down => {
            if *status != RStatus::Buffering {
                r.stall = Tm::Start;
            }
            r.status = Some(RStatus::Buffering);
        }
        PlayEv::State(PlayState::Paused) if opened => {
            r.stall = Tm::Kill;
            r.resume = Tm::Kill;
            r.status = Some(RStatus::Paused);
        }
        PlayEv::State(_) => {}
    }
    // "No network" stays until Windows reports the network back
    if net_down && *status == RStatus::NoNetwork && matches!(r.status, Some(RStatus::Playing | RStatus::Buffering)) {
        r.status = None;
    }
    r
}

/// The rules for a network change Windows reported while a player exists. Returns the
/// step and whether the network now counts as down.
/// - Gone while connecting, playing or buffering: "No network". The player is kept, and
///   its timers stop (a stall is expected now, it is not the station's fault).
/// - Back after "No network": the strip shows what the player really does (`real`). An
///   opened stream gets the 15 s resume check; one that never opened gets its 10 s
///   connect timeout again.
/// - Repeats (Windows sends several events per change) change nothing.
/// - A drop during the automatic restart (`restart`): the same, and it says
///   "Reconnecting..." again when the network is back. It does not earn a second restart.
fn radio_net(status: &RStatus, opened: bool, net_down: bool, restart: bool, up: bool, real: crate::tuner::PlayState) -> (RStep, bool) {
    use crate::tuner::PlayState;
    let mut r = RStep { status: None, opened, connect: Tm::Keep, stall: Tm::Keep, resume: Tm::Keep, drop: false };
    if !up {
        match status {
            RStatus::Connecting | RStatus::Reconnecting | RStatus::Playing | RStatus::Buffering => {
                (r.connect, r.stall, r.resume) = (Tm::Kill, Tm::Kill, Tm::Kill);
                r.status = Some(RStatus::NoNetwork);
            }
            RStatus::Paused => r.resume = Tm::Kill,
            _ => {}
        }
        return (r, true);
    }
    if net_down && *status == RStatus::NoNetwork {
        if !opened {
            r.connect = Tm::Start;
            r.status = Some(if restart { RStatus::Reconnecting } else { RStatus::Connecting });
        } else {
            r.status = Some(match real {
                PlayState::Playing => RStatus::Playing,
                PlayState::Paused => RStatus::Paused,
                _ => RStatus::Buffering,
            });
            if real != PlayState::Paused {
                r.resume = Tm::Start;
            }
        }
    }
    (r, false)
}

/// The resume check: the position moved on at least 1 s since the network came back.
fn resumed(from: i64, now: i64) -> bool {
    now - from >= RADIO_RESUME_TICKS
}

/// What the 15 s check after the network came back decides.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Resume {
    /// the audio moved on, or the check no longer applies (paused, no network, failed)
    Fine,
    /// the audio is stuck: restart the same station once ("Reconnecting...")
    Restart,
    /// stuck, and this player already is the restart: "Connection lost"
    Lost,
}

/// The 15 s check (criterion 12a). The check only runs on a player that opened, so the
/// restart (which has not) never gets one: a restart that fails goes by the normal play
/// rules (connect timeout, MediaFailed) to "Connection lost". `restart` is still checked
/// here so a second restart can never come from this path.
fn resume_check(status: &RStatus, restart: bool, from: i64, now: i64) -> Resume {
    if matches!(status, RStatus::Paused | RStatus::NoNetwork | RStatus::Error(_) | RStatus::Idle) || resumed(from, now) {
        Resume::Fine
    } else if restart {
        Resume::Lost
    } else {
        Resume::Restart
    }
}

/// What the strip's play/stop button (or clicking the station playing) does.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Toggle {
    Resume,
    Stop,
    Play,
}

/// Paused: resume. Any other state with a player (connecting, reconnecting, playing,
/// no network): stop, which also calls off an automatic restart. No player: play again.
fn radio_toggle(has_player: bool, status: &RStatus) -> Toggle {
    match (has_player, status) {
        (true, RStatus::Paused) => Toggle::Resume,
        (true, _) => Toggle::Stop,
        (false, _) => Toggle::Play,
    }
}

#[cfg(test)]
mod radio_tests {
    use super::*;
    use crate::tuner::{Fail, PlayEv, PlayState};

    // ------------------------------------------------ T8: the last station

    fn station(n: usize) -> crate::tuner::Station {
        crate::tuner::Station {
            uuid: format!("uuid-{n}"),
            name: format!("Station {n}"),
            countrycode: "IL".into(),
            codec: "MP3".into(),
            bitrate: 128,
            hls: false,
            tags: "jazz,news".into(),
            url: format!("https://radio.example/{n}"),
        }
    }

    #[test]
    fn the_last_station_is_saved_and_read_back() {
        for (list, query) in [(RList::Top, ""), (RList::Search, "jazz"), (RList::Favs, "")] {
            let last = LastStation { list, query: query.into(), station: station(3) };
            assert_eq!(LastStation::parse(&last.to_text()), Some(last.clone()), "{list:?}");
        }
        // what a station or search can hold can't break the record
        let mut odd = station(4);
        odd.name = "Kan | Bet\nnews".into();
        let last = LastStation { list: RList::Search, query: "a|b\nc".into(), station: odd };
        let back = LastStation::parse(&last.to_text()).unwrap();
        assert_eq!((back.station.name.as_str(), back.query.as_str()), ("Kan   Bet news", "a b c"));
        // a missing or damaged file gives nothing, not a half station
        for bad in ["", "list=top", "list=elsewhere\nstation=u|n|IL|MP3|1|0||https://x", "list=top\nstation=u|n|IL|MP3|1|0||ftp://x"] {
            assert_eq!(LastStation::parse(bad), None, "{bad:?}");
        }
        // CRLF from an edited file
        let crlf = last_crlf();
        assert_eq!(LastStation::parse(&crlf).map(|l| l.list), Some(RList::Top));
        // and through the data folder (this test run's scratch folder)
        let last = LastStation { list: RList::Search, query: "BBC".into(), station: station(7) };
        store::save_radio_last(&last.to_text());
        assert_eq!(store::load_radio_last().as_deref().and_then(LastStation::parse), Some(last));
    }

    fn last_crlf() -> String {
        "list=top\r\nquery=\r\nstation=u|n|IL|MP3|1|0||https://x\r\n".into()
    }

    #[test]
    fn restoring_selects_the_list_and_highlights_the_station() {
        let favs = vec![station(1), station(2)];
        let url = |n: usize| Some(format!("https://radio.example/{n}"));
        // Top: that list, highlighted
        let r = radio_restore(&LastStation { list: RList::Top, query: String::new(), station: station(9) }, &favs);
        assert_eq!(r, RadioRestore { list: RList::Top, search: None, hl: url(9) });
        // Search: the same search again
        let r = radio_restore(&LastStation { list: RList::Search, query: "jazz".into(), station: station(9) }, &favs);
        assert_eq!(r, RadioRestore { list: RList::Search, search: Some("jazz".into()), hl: url(9) });
        // a search with no usable text: Top
        let r = radio_restore(&LastStation { list: RList::Search, query: "  ".into(), station: station(9) }, &favs);
        assert_eq!(r.list, RList::Top);
        // Favorites, still a favorite: highlighted
        let r = radio_restore(&LastStation { list: RList::Favs, query: String::new(), station: station(2) }, &favs);
        assert_eq!(r, RadioRestore { list: RList::Favs, search: None, hl: url(2) });
        // removed from favorites since: Favorites, no highlight (the strip still offers it)
        let r = radio_restore(&LastStation { list: RList::Favs, query: String::new(), station: station(5) }, &favs);
        assert_eq!(r, RadioRestore { list: RList::Favs, search: None, hl: None });
    }

    #[test]
    fn the_highlighted_station_is_scrolled_into_view() {
        let view: Vec<_> = (0..10).map(station).collect();
        let u = |n: usize| format!("https://radio.example/{n}");
        assert_eq!(radio_scroll_to(&view, &u(0), 4), Some(0));
        assert_eq!(radio_scroll_to(&view, &u(5), 4), Some(5), "at the top of the list");
        assert_eq!(radio_scroll_to(&view, &u(9), 4), Some(6), "as far down as the list goes");
        assert_eq!(radio_scroll_to(&view, &u(42), 4), None, "not in the new results");
        assert_eq!(radio_scroll_to(&view[..2], &u(1), 4), Some(0), "a short list doesn't scroll");
    }

    #[test]
    fn the_default_ten_tabs_fit_with_radio_as_text() {
        // T8: "Radio" is a text label now; the ten default tabs (all but Usage) still fit
        for scale in [1.0, 1.25, 1.5, 1.75] {
            unsafe {
                let _ = windows::Win32::System::Com::CoInitializeEx(None, windows::Win32::System::Com::COINIT_APARTMENTTHREADED);
            }
            let g = crate::gfx::Gfx::new((EXP_W * scale) as i32, (60.0 * scale) as i32, scale).expect("gfx");
            let px = crate::ui::measure_tabs(&g);
            let ten: Vec<Page> = PAGES.iter().copied().filter(|p| *p != Page::Usage).collect();
            assert!(crate::ui::tab_row_fits(&ten, &px), "{scale}: {px:?}");
            assert!(px[1] > 32.0, "the Radio tab is measured as text, not the 32 px icon");
        }
    }

    const BUF: PlayEv = PlayEv::State(PlayState::Buffering);
    const PLAY: PlayEv = PlayEv::State(PlayState::Playing);
    const PAUSE: PlayEv = PlayEv::State(PlayState::Paused);

    /// Feed events from `Connecting`; return the last step and the status reached.
    fn run(evs: &[PlayEv]) -> (RStep, RStatus) {
        let (mut st, mut opened) = (RStatus::Connecting, false);
        let mut last = None;
        for e in evs {
            let r = radio_step(&st, opened, false, false, *e);
            opened = r.opened;
            if let Some(s) = r.status.clone() {
                st = s;
            }
            last = Some(r);
        }
        (last.expect("events"), st)
    }

    #[test]
    fn opening_kills_the_connect_timer_and_plays() {
        let (r, st) = run(&[PlayEv::Opened]);
        assert_eq!((r.connect, r.stall, r.drop), (Tm::Kill, Tm::Keep, false));
        assert_eq!(st, RStatus::Playing);
    }

    #[test]
    fn buffering_before_open_is_not_a_stall() {
        let (r, st) = run(&[BUF]);
        assert_eq!(r.stall, Tm::Keep);
        assert_eq!(st, RStatus::Connecting);
    }

    #[test]
    fn buffering_after_open_starts_the_stall_timer_once() {
        let (r, st) = run(&[PlayEv::Opened, PLAY, BUF]);
        assert_eq!(r.stall, Tm::Start);
        assert_eq!(st, RStatus::Buffering);
        // a second Buffering event must not push the 15 s back
        let (r, _) = run(&[PlayEv::Opened, PLAY, BUF, BUF]);
        assert_eq!(r.stall, Tm::Keep);
    }

    #[test]
    fn playing_again_kills_the_stall_timer() {
        let (r, st) = run(&[PlayEv::Opened, PLAY, BUF, PLAY]);
        assert_eq!((r.stall, r.drop), (Tm::Kill, false));
        assert_eq!(st, RStatus::Playing);
    }

    #[test]
    fn pause_and_resume_from_outside_are_followed() {
        let (r, st) = run(&[PlayEv::Opened, PLAY, PAUSE]);
        assert_eq!((r.stall, r.drop), (Tm::Kill, false));
        assert_eq!(st, RStatus::Paused);
        let (_, st) = run(&[PlayEv::Opened, PLAY, PAUSE, BUF, PLAY]);
        assert_eq!(st, RStatus::Playing);
        // a pause while buffering is not a stall either
        let (r, st) = run(&[PlayEv::Opened, PLAY, BUF, PAUSE]);
        assert_eq!((r.stall, st), (Tm::Kill, RStatus::Paused));
    }

    #[test]
    fn a_drop_after_playing_is_connection_lost() {
        for e in [PlayEv::Ended, PlayEv::Failed(Fail::Network), PlayEv::Failed(Fail::Offline)] {
            let (r, st) = run(&[PlayEv::Opened, PLAY, e]);
            assert!(r.drop);
            assert_eq!((r.connect, r.stall), (Tm::Kill, Tm::Kill));
            assert_eq!(st, RStatus::Error(RADIO_LOST.into()));
        }
    }

    #[test]
    fn a_failure_before_open_keeps_its_own_words() {
        let (r, st) = run(&[PlayEv::Failed(Fail::Offline)]);
        assert!(r.drop);
        assert_eq!(st, RStatus::Error("Station offline".into()));
        let (_, st) = run(&[PlayEv::Opened, PLAY, PlayEv::Failed(Fail::Format)]);
        assert_eq!(st, RStatus::Error("Format not supported".into()));
    }

    /// Feed network changes and player events, from a stream that opened and plays.
    /// `Err(up)` is a network change, `Ok(ev)` a player event; `real` is what the player
    /// reports when the network comes back.
    fn run_net(steps: &[std::result::Result<PlayEv, bool>], real: PlayState) -> (RStep, RStatus, bool) {
        let (mut st, mut opened, mut down) = (RStatus::Playing, true, false);
        let mut last = None;
        for s in steps {
            let r = match s {
                Ok(e) => radio_step(&st, opened, down, false, *e),
                Err(up) => {
                    let (r, d) = radio_net(&st, opened, down, false, *up, real);
                    down = d;
                    r
                }
            };
            opened = r.opened;
            if let Some(s) = r.status.clone() {
                st = s;
            }
            last = Some(r);
        }
        (last.expect("steps"), st, down)
    }

    #[test]
    fn network_gone_shows_no_network_and_keeps_the_player() {
        for from in [PLAY, BUF] {
            let (r, st, down) = run_net(&[Ok(from), Err(false)], PlayState::Playing);
            assert_eq!(st, RStatus::NoNetwork);
            assert!(down && !r.drop);
            assert_eq!((r.connect, r.stall, r.resume), (Tm::Kill, Tm::Kill, Tm::Kill));
        }
        // the player may keep claiming Playing, or start buffering: still "No network",
        // and no stall timer (that would drop the player)
        let (r, st, _) = run_net(&[Err(false), Ok(PLAY), Ok(BUF), Ok(PLAY), Err(false)], PlayState::Playing);
        assert_eq!((st, r.drop), (RStatus::NoNetwork, false));
        let (r, _, _) = run_net(&[Err(false), Ok(BUF)], PlayState::Playing);
        assert_eq!(r.stall, Tm::Keep);
    }

    #[test]
    fn network_back_shows_the_real_state_and_starts_the_resume_check() {
        let (r, st, down) = run_net(&[Err(false), Err(true)], PlayState::Playing);
        assert_eq!((st, down, r.resume), (RStatus::Playing, false, Tm::Start));
        let (r, st, _) = run_net(&[Err(false), Err(true)], PlayState::Buffering);
        assert_eq!((st, r.resume), (RStatus::Buffering, Tm::Start));
        let (r, st, _) = run_net(&[Err(false), Err(true)], PlayState::Paused);
        assert_eq!((st, r.resume), (RStatus::Paused, Tm::Keep));
        // audio comes back (Buffering then Playing): the check is called off
        let (r, st, _) = run_net(&[Err(false), Err(true), Ok(BUF), Ok(PLAY)], PlayState::Buffering);
        assert_eq!((st, r.resume, r.drop), (RStatus::Playing, Tm::Kill, false));
        // the 15 s check itself: the position has to move on at least a second
        assert!(!resumed(50 * 10_000_000, 50 * 10_000_000));
        assert!(!resumed(50 * 10_000_000, 50 * 10_000_000 + 9_999_999));
        assert!(resumed(50 * 10_000_000, 51 * 10_000_000));
    }

    #[test]
    fn repeated_network_events_change_nothing() {
        // Windows sends several events per change
        let (r, st, down) = run_net(&[Err(false), Err(false)], PlayState::Playing);
        assert_eq!((st, down, r.status, r.resume), (RStatus::NoNetwork, true, None, Tm::Keep));
        let (r, st, _) = run_net(&[Err(false), Err(true), Err(true)], PlayState::Playing);
        assert_eq!((st, r.resume, r.status), (RStatus::Playing, Tm::Keep, None));
        // network up while it never went down: nothing
        let (r, st, _) = run_net(&[Err(true)], PlayState::Playing);
        assert_eq!((st, r.status, r.resume), (RStatus::Playing, None, Tm::Keep));
    }

    #[test]
    fn network_and_pause_and_failure() {
        // paused from outside while there is no network: the pause shows
        let (r, st, _) = run_net(&[Err(false), Ok(PAUSE)], PlayState::Paused);
        assert_eq!((st, r.resume), (RStatus::Paused, Tm::Kill));
        // network gone while paused: stays Paused, and back again: still Paused
        let (_, st, down) = run_net(&[Ok(PAUSE), Err(false)], PlayState::Paused);
        assert_eq!((st, down), (RStatus::Paused, true));
        let (r, st, _) = run_net(&[Ok(PAUSE), Err(false), Err(true)], PlayState::Paused);
        assert_eq!((st, r.resume), (RStatus::Paused, Tm::Keep));
        // the player gives up on its own while there is no network: connection lost
        let (r, st, _) = run_net(&[Err(false), Ok(PlayEv::Ended)], PlayState::Playing);
        assert!(r.drop);
        assert_eq!((st, r.resume), (RStatus::Error(RADIO_LOST.into()), Tm::Kill));
        // after the network is back, a pause calls off the resume check
        let (r, _, _) = run_net(&[Err(false), Err(true), Ok(PAUSE)], PlayState::Playing);
        assert_eq!(r.resume, Tm::Kill);
    }

    #[test]
    fn network_gone_while_connecting() {
        let (st0, opened) = (RStatus::Connecting, false);
        let (r, down) = radio_net(&st0, opened, false, false, false, PlayState::Opening);
        assert_eq!((r.status.clone(), down, r.connect), (Some(RStatus::NoNetwork), true, Tm::Kill));
        // back: connecting again, with its 10 s timeout
        let (r, down) = radio_net(&RStatus::NoNetwork, opened, true, false, true, PlayState::Opening);
        assert_eq!((r.status, down, r.connect, r.resume), (Some(RStatus::Connecting), false, Tm::Start, Tm::Keep));
        // opening while there is no network keeps "No network"
        let r = radio_step(&RStatus::NoNetwork, false, true, false, PlayEv::Opened);
        assert_eq!((r.status, r.opened), (None, true));
    }

    #[test]
    fn network_events_leave_idle_and_errors_alone() {
        for st in [RStatus::Idle, RStatus::Error(RADIO_LOST.into())] {
            for up in [false, true] {
                let (r, _) = radio_net(&st, true, !up, false, up, PlayState::Playing);
                assert_eq!(r.status, None);
                assert_eq!((r.connect, r.stall, r.resume, r.drop), (Tm::Keep, Tm::Keep, Tm::Keep, false));
            }
        }
    }

    /// The automatic restart's own rules: feed player events and network changes to a
    /// restart player (Reconnecting, not opened, `restart` set) and follow `restart` the
    /// way `radio_apply` and `radio_drop_player` do.
    fn run_restart(steps: &[std::result::Result<PlayEv, bool>]) -> (RStep, RStatus, bool) {
        let (mut st, mut opened, mut down, mut restart) = (RStatus::Reconnecting, false, false, true);
        let mut last = None;
        for s in steps {
            let r = match s {
                Ok(e) => radio_step(&st, opened, down, restart, *e),
                Err(up) => {
                    let (r, d) = radio_net(&st, opened, down, restart, *up, PlayState::Opening);
                    down = d;
                    r
                }
            };
            opened = r.opened;
            if opened || r.drop {
                restart = false;
            }
            if let Some(s) = r.status.clone() {
                st = s;
            }
            last = Some(r);
        }
        (last.expect("steps"), st, restart)
    }

    const MIN: i64 = 60 * 10_000_000;

    #[test]
    fn a_stuck_stream_after_the_network_returns_is_restarted_once() {
        // the 15 s check finds the position unchanged: restart, not "Connection lost"
        for st in [RStatus::Playing, RStatus::Buffering] {
            assert_eq!(resume_check(&st, false, MIN, MIN), Resume::Restart);
        }
        // the audio moved on: nothing to do
        assert_eq!(resume_check(&RStatus::Playing, false, MIN, MIN + 2 * 10_000_000), Resume::Fine);
        // paused, no network again, already failed, stopped: the check no longer applies
        for st in [RStatus::Paused, RStatus::NoNetwork, RStatus::Error(RADIO_LOST.into()), RStatus::Idle] {
            assert_eq!(resume_check(&st, false, MIN, MIN), Resume::Fine);
        }
        // the restart opens and plays: the strip says Playing and the normal rules apply
        let (r, st, restart) = run_restart(&[Ok(PlayEv::Opened)]);
        assert_eq!((st, r.connect, r.drop, restart), (RStatus::Playing, Tm::Kill, false, false));
        let (_, st, restart) = run_restart(&[Ok(BUF), Ok(PLAY)]);
        assert_eq!((st, restart), (RStatus::Playing, false));
        // buffering before it opens is not a stall, and it keeps saying "Reconnecting..."
        let (r, st, _) = run_restart(&[Ok(BUF)]);
        assert_eq!((st, r.stall), (RStatus::Reconnecting, Tm::Keep));
    }

    #[test]
    fn a_failed_restart_is_connection_lost_and_there_is_no_second_one() {
        // MediaFailed or the stream ending before it opened: "Connection lost", whatever
        // the reason the player gives, and the player is dropped
        for e in [PlayEv::Failed(Fail::Offline), PlayEv::Failed(Fail::Network), PlayEv::Failed(Fail::Format), PlayEv::Ended] {
            let (r, st, restart) = run_restart(&[Ok(e)]);
            assert!(r.drop && !restart);
            assert_eq!((st, r.connect), (RStatus::Error(RADIO_LOST.into()), Tm::Kill));
        }
        // (the 10 s connect timeout says "Connection lost" for a restart in
        // `on_radio_timeout`, from the same `restart` flag)
        // a check that ever ran on the restart would not restart again
        assert_eq!(resume_check(&RStatus::Playing, true, MIN, MIN), Resume::Lost);
        assert_eq!(resume_check(&RStatus::Reconnecting, true, MIN, MIN), Resume::Lost);
    }

    #[test]
    fn stop_during_reconnecting_cancels_the_restart() {
        // the strip button and clicking the station both stop it
        assert_eq!(radio_toggle(true, &RStatus::Reconnecting), Toggle::Stop);
        assert_eq!(radio_toggle(true, &RStatus::NoNetwork), Toggle::Stop);
        assert_eq!(radio_toggle(true, &RStatus::Paused), Toggle::Resume);
        assert_eq!(radio_toggle(false, &RStatus::Error(RADIO_LOST.into())), Toggle::Play);
        // Stop drops the player (`radio_drop_player` kills all three timers and clears
        // `restart`), and the strip shows Idle: a late resume check finds no player, and
        // events from the dropped player are ignored by their generation
        assert_eq!(resume_check(&RStatus::Idle, false, MIN, MIN), Resume::Fine);
        let r = RadioUi { status: RStatus::Reconnecting, ..Default::default() };
        assert!(r.active());
    }

    #[test]
    fn a_new_drop_during_the_restart() {
        // the network goes again while the restart connects: "No network", the player is
        // kept and its connect timer stops
        let (r, st, restart) = run_restart(&[Err(false)]);
        assert_eq!((st, r.connect, r.drop, restart), (RStatus::NoNetwork, Tm::Kill, false, true));
        // back: "Reconnecting..." again with a fresh 10 s connect timeout, no resume check
        let (r, st, restart) = run_restart(&[Err(false), Err(true)]);
        assert_eq!((st, r.connect, r.resume, restart), (RStatus::Reconnecting, Tm::Start, Tm::Keep, true));
        // it then fails: "Connection lost", not a second restart
        let (r, st, _) = run_restart(&[Err(false), Err(true), Ok(PlayEv::Failed(Fail::Network))]);
        assert!(r.drop);
        assert_eq!(st, RStatus::Error(RADIO_LOST.into()));
        // or it opens after all: Playing
        let (_, st, restart) = run_restart(&[Err(false), Err(true), Ok(PlayEv::Opened)]);
        assert_eq!((st, restart), (RStatus::Playing, false));
        // a restart that played and then loses the network is a new drop: its own 15 s
        // check may restart once more
        let (r, st, restart) = run_restart(&[Ok(PlayEv::Opened), Ok(PLAY), Err(false), Err(true)]);
        assert_eq!((st.clone(), r.resume, restart), (RStatus::Buffering, Tm::Start, false));
        assert_eq!(resume_check(&st, restart, MIN, MIN), Resume::Restart);
    }

    #[test]
    fn pill_button_is_the_right_end_and_big_enough() {
        for ch in [COL_H, crate::bar::BAR_H] {
            let r = pill_button_rect(COL_MEDIA_W, ch);
            assert!(r.w >= 24.0 && r.h >= 24.0, "hit target at least 24 x 24 at 100%");
            assert_eq!(r.x + r.w, COL_MEDIA_W, "flush with the right end");
            // the equaliser bars (x = w - 30 .. w - 10.5) sit inside it
            assert!(r.contains(COL_MEDIA_W - 30.0, ch / 2.0) && r.contains(COL_MEDIA_W - 10.5, ch / 2.0));
            // the title text ends at w - 42: not part of the button
            assert!(!r.contains(COL_MEDIA_W - 42.0, ch / 2.0));
        }
    }

    #[test]
    fn pill_button_hit_testing() {
        let (w, ch) = (COL_MEDIA_W, COL_H);
        // resting pill: the right end hits, the middle, the art and outside do not
        assert!(on_pill_button(w, ch, 0.0, 0.0, w - 20.0, ch / 2.0));
        assert!(on_pill_button(w, ch, 0.0, 0.0, w - 1.0, 1.0));
        assert!(!on_pill_button(w, ch, 0.0, 0.0, w / 2.0, ch / 2.0));
        assert!(!on_pill_button(w, ch, 0.0, 0.0, 15.0, ch / 2.0));
        assert!(!on_pill_button(w, ch, 0.0, 0.0, w + 1.0, ch / 2.0));
        assert!(!on_pill_button(w, ch, 0.0, 0.0, w - 20.0, ch + 1.0));
        // during the hover squash the window has 6 px spare on each side: the
        // drawn button moved right with it, so the same window x maps back
        let pad = 6.0;
        for jig in [1.0, 0.8, 0.5, 0.2] {
            let (sx, _) = crate::ui::squash(jig);
            let drawn = |px: f32| pad + w / 2.0 + (px - w / 2.0) * sx;
            assert!(on_pill_button(w, ch, jig, pad, drawn(w - 20.0), ch / 2.0), "jiggle {jig}");
            assert!(!on_pill_button(w, ch, jig, pad, drawn(w - 45.0), ch / 2.0), "jiggle {jig}");
        }
    }

    #[test]
    fn hover_expand_skips_the_pill_button() {
        assert!(arms_hover_expand(true, false), "hover_expand=1 off the button: opens");
        assert!(!arms_hover_expand(true, true), "hover_expand=1 on the button: never opens");
        assert!(!arms_hover_expand(false, false), "hover_expand=0: hover never opens");
        assert!(!arms_hover_expand(false, true));
    }

    /// The tab widths as the row really measures them, at `scale`.
    fn real_px(scale: f32) -> crate::ui::TabPx {
        unsafe {
            let _ = windows::Win32::System::Com::CoInitializeEx(None, windows::Win32::System::Com::COINIT_APARTMENTTHREADED);
        }
        let g = crate::gfx::Gfx::new((EXP_W * scale) as i32, (60.0 * scale) as i32, scale).expect("gfx");
        crate::ui::measure_tabs(&g)
    }

    /// The widths measured at every scale (Segoe UI, small font, "Radio" as text, 14 px pad): all eleven need
    /// 551 px, the row has 508; the ten without Usage fit (502).
    const PX: crate::ui::TabPx = [48.0, 45.0, 59.0, 46.0, 40.0, 66.0, 41.0, 41.0, 51.0, 47.0, 47.0];

    #[test]
    fn tab_picker_defaults_and_capacity() {
        // the default row: the ten tabs without Usage. It is full, so Usage is greyed out.
        let def: Vec<Page> = PAGES.iter().copied().filter(|p| *p != Page::Usage).collect();
        let (items, full) = tab_menu(&def, &PX);
        assert!(full, "the default row is full");
        assert_eq!(items.len(), 11);
        assert_eq!(items.last().map(|i| i.page), Some(Page::Usage), "Usage is last");
        let usage = items.iter().find(|i| i.page == Page::Usage).unwrap();
        assert_eq!((usage.shown, usage.enabled), (false, false));
        assert!(items.iter().filter(|i| i.shown).all(|i| i.enabled), "every shown tab can be hidden");
        // hide Games: now there is room for Usage
        let less: Vec<Page> = def.iter().copied().filter(|p| *p != Page::Game).collect();
        let (items, full) = tab_menu(&less, &PX);
        assert!(!full);
        assert!(items.iter().find(|i| i.page == Page::Usage).unwrap().enabled);
        // ...and once Usage is in, the row is full again and Games is greyed out
        let with: Vec<Page> = PAGES.iter().copied().filter(|p| *p != Page::Game).collect();
        let (items, full) = tab_menu(&with, &PX);
        assert!(full);
        assert!(!items.iter().find(|i| i.page == Page::Game).unwrap().enabled);
    }

    #[test]
    fn the_last_tab_cannot_be_hidden() {
        let (items, full) = tab_menu(&[Page::Media], &PX);
        assert!(!full);
        for i in &items {
            assert_eq!(i.enabled, i.page != Page::Media, "{:?}", i.page);
        }
    }

    #[test]
    fn the_picker_never_allows_an_overflowing_row() {
        // with the real font at every scale, every set of tabs (2^11): the drawn row never
        // touches the pin or the collapse button, and each tab the menu lets you add still fits
        for scale in [1.0, 1.25, 1.5, 1.75] {
            let px = real_px(scale);
            for mask in 1u32..(1 << PAGES.len()) {
                let config: Vec<Page> = PAGES.iter().enumerate().filter(|(i, _)| mask & (1 << i) != 0).map(|(_, p)| *p).collect();
                let shown = crate::ui::fit_row(&config, &px);
                let rects = crate::ui::tab_rects(&shown, &px);
                let last = rects.last().unwrap();
                assert!(rects[0].x >= 46.0 - 0.01 && last.x + last.w <= EXP_W - 46.0 + 0.01, "{scale} {shown:?}");
                let (items, _) = tab_menu(&shown, &px);
                for it in items.iter().filter(|i| !i.shown && i.enabled) {
                    let with: Vec<Page> = PAGES.iter().copied().filter(|p| *p == it.page || shown.contains(p)).collect();
                    let rects = crate::ui::tab_rects(&with, &px);
                    let last = rects.last().unwrap();
                    assert!(rects[0].x >= 46.0 - 0.01 && last.x + last.w <= EXP_W - 46.0 + 0.01, "{scale} {with:?}");
                }
            }
        }
    }

    #[test]
    fn an_overflowing_config_is_cut_from_the_end_and_greyed_in_the_menu() {
        // Yuval's config: every tab on (tabs_hidden empty). Measured, eleven don't fit.
        for scale in [1.0, 1.25, 1.5, 1.75] {
            let px = real_px(scale);
            println!("scale {scale}: {px:?}");
            assert!(!crate::ui::tab_row_fits(&PAGES, &px), "{scale}: all eleven fit after all?");
            let row = crate::ui::fit_row(&PAGES, &px);
            assert_eq!(row, PAGES[..row.len()].to_vec(), "dropped from the end");
            assert!(row.len() < PAGES.len() && !row.is_empty());
            let (items, full) = tab_menu(&row, &px);
            assert!(full);
            for it in &items {
                let drawn = row.contains(&it.page);
                assert_eq!(it.shown, drawn, "{:?}", it.page);
                if !drawn {
                    assert!(!it.enabled, "{:?}: no room, greyed out", it.page);
                }
            }
        }
        // the first tab always stays, however narrow
        assert_eq!(crate::ui::fit_row(&PAGES, &[900.0; 11]), [Page::Media]);
    }

    #[test]
    fn page_keys_match_the_config_keys() {
        for (i, p) in PAGES.iter().enumerate() {
            assert_eq!(page_key(*p), store::TAB_KEYS[i]);
        }
        assert_eq!(page_key(Page::Usage), "usage");
        assert_eq!(page_key(Page::Tasks), "today");
        assert_eq!(page_key(Page::Game), "games");
    }

    #[test]
    fn all_tabs_fit_the_tab_row() {
        // every tab that can be in the row (the Usage page has none, see `App::pages`)
        let row: Vec<Page> = PAGES.iter().copied().filter(|p| *p != Page::Usage).collect();
        let rects = crate::ui::tab_rects(&row, &PX);
        assert_eq!(rects.len(), row.len());
        let last = rects.last().unwrap();
        assert!(rects[0].x >= 46.0 - 0.01 && last.x + last.w <= EXP_W - 46.0 + 0.01, "{rects:?}");
        for w in rects.windows(2) {
            assert!(w[1].x >= w[0].x + w[0].w + 2.0 - 0.01, "tabs overlap: {w:?}");
        }
    }

    #[test]
    fn timer_ids_are_all_different() {
        let all = [
            ("anim", T_ANIM),
            ("sec", T_SEC),
            ("min", T_MIN),
            ("leave", T_LEAVE),
            ("hover", T_HOVER),
            ("paste", T_PASTE),
            ("pop leave", crate::pop::T_POPLEAVE),
            ("edge", T_EDGE),
            ("peek", T_PEEK),
            ("fullscreen", T_FSCHK),
            ("link", crate::pop::T_LINK),
            ("tip", crate::pop::T_TIP),
            ("link msg", crate::pop::T_LINKMSG),
            ("buddy", crate::buddy::T_BUDDY),
            ("buddy wake", crate::buddy::T_BWAKE),
            ("scene", crate::scene::T_SCENE),
            ("scene anim", crate::scene::T_SCENEANIM),
            ("stats", T_STATS),
            ("game", T_GAME),
            ("water", T_WATER),
            ("eyes", T_EYES),
            ("dots", T_DOTS),
            ("buddy peek", T_BPEEK),
            ("radio connect", T_RADIO),
            ("radio stall", T_RSTALL),
            ("radio resume", T_RNET),
            ("favorites auto-scroll", T_FSCROLL),
            ("usage", T_USAGE),
            ("usage refresh", T_UREFRESH),
            // upstream 0.13.1 gave it 24, the radio connect timer's id (T9 moved it to 30)
            ("media pause", T_MPAUSE),
        ];
        for (i, (na, a)) in all.iter().enumerate() {
            for (nb, b) in &all[i + 1..] {
                assert_ne!(a, b, "{na} and {nb} use the same timer id");
            }
        }
    }
}

#[cfg(test)]
mod smart_tests {
    use super::*;

    /// T9: upstream returns the idle pill to the clock 5 s after media pauses; Nock's own
    /// paused radio stays on the pill (radio spec criterion 15).
    #[test]
    fn paused_media_leaves_the_pill_but_paused_radio_stays() {
        assert!(pill_keeps_track(true, true, None, false), "playing");
        assert!(pill_keeps_track(true, false, Some(4_000), false), "paused a moment ago");
        assert!(!pill_keeps_track(true, false, Some(5_000), false), "a paused video: the clock returns after 5 s");
        assert!(pill_keeps_track(true, false, Some(60_000), true), "a paused station stays");
        assert!(!pill_keeps_track(false, false, None, true), "no track: nothing to keep");
    }

    #[test]
    fn clip_hint_survives_unicode() {
        // a multibyte char right after an ASCII letter used to panic (#56)
        assert!(clip_hint("aé text").is_none());
        assert!(clip_hint("Cé\\x").is_none());
        assert!(clip_hint("C:\\Users\\é").is_some());
    }

    #[test]
    fn ctrl_backspace_deletes_a_word() {
        let run = |s: &str| {
            let mut b: Vec<u16> = s.encode_utf16().collect();
            delete_word(&mut b);
            String::from_utf16_lossy(&b)
        };
        assert_eq!(run("Terminal"), "");
        assert_eq!(run("open the Terminal"), "open the ");
        assert_eq!(run("open the  "), "open ");
        assert_eq!(run(""), "");
    }

    fn msg(t: &str) -> Option<&'static str> {
        clip_hint(t).map(|h| h.msg)
    }

    #[test]
    fn clip_hints() {
        assert_eq!(msg("https://example.com"), Some("Link copied"));
        assert_eq!(msg(" 482913 "), Some("Code copied"));
        assert_eq!(msg("#1e90ff"), Some("Colour copied"));
        assert_eq!(msg("#fff"), Some("Colour copied"));
        assert_eq!(msg("C:\\Users\\me\\a.txt"), Some("Path copied"));
        assert_eq!(msg("#12"), None);
        assert_eq!(msg("123"), None);
        assert_eq!(msg("123456789"), None);
        assert_eq!(msg("hello"), None);
    }
}

#[cfg(test)]
mod preview {
    use super::*;
    use windows::Win32::System::Com::{CoInitializeEx, COINIT_APARTMENTTHREADED};

    #[test]
    #[ignore]
    fn render_pages() {
        unsafe {
            let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        }
        let dir = std::env::var("PREVIEW_DIR").expect("PREVIEW_DIR");
        let scale = 2.0f32;
        let mut a = App::new(HWND::default(), scale).expect("app");
        a.expanded = true;
        a.sw = Spring::new(EXP_W);
        a.sh = Spring::new(EXP_H);
        a.todos = vec![
            Todo { done: false, text: "Review the pull request".into() },
            Todo { done: true, text: "Buy groceries".into() },
            Todo { done: false, text: "Call the dentist".into() },
        ];
        a.clips = vec!["https://example.com/some/long/link/to/read/later".into(), "Meeting at 11:00 in room 4".into(), "cargo build --release".into()];
        a.pins = vec!["hello@example.com".into()];
        a.mstate.has_session = true;
        a.mstate.title = "lofi beats to study and relax".into();
        a.mstate.artist = "lofi radio".into();
        a.mstate.playing = true;
        a.mstate.dur_ticks = 62 * 60 * 10_000_000 / 60;
        a.radios.wifi = Some(true);
        a.radios.bluetooth = Some(false);
        a.stats = Some((23, 61));
        let render = |a: &App, name: &str| {
            let (pw, ph) = ((EXP_W * scale) as i32, (EXP_H * scale) as i32);
            a.gfx.begin(pw, ph).unwrap();
            let mut hits = Vec::new();
            crate::ui::draw(a, EXP_W, EXP_H, &mut hits);
            let _ = a.gfx.end();
            let (bw, _bh, buf) = a.gfx.snapshot();
            let mut out = Vec::new();
            out.extend_from_slice(&(pw as u32).to_le_bytes());
            out.extend_from_slice(&(ph as u32).to_le_bytes());
            for y in 0..ph {
                let row = (y * bw * 4) as usize;
                out.extend_from_slice(&buf[row..row + (pw * 4) as usize]);
            }
            std::fs::write(format!("{dir}/panel_{name}.raw"), out).unwrap();
        };
        let pages: Vec<(String, Page)> = PAGES.iter().map(|p| (format!("{p:?}").to_lowercase(), *p)).collect();
        for (name, page) in pages {
            a.page = page;
            a.snap_tab();
            (a.stat_cpu, a.stat_mem, a.bar_cpu, a.bar_mem) = (23, 61, 0.23, 0.61);
            render(&a, &name);
        }
        // the Media card for a live stream (internet radio): no times, no progress bar
        {
            let dur = a.mstate.dur_ticks;
            a.page = Page::Media;
            a.snap_tab();
            a.mstate.dur_ticks = 256_204_778 * 3600 * 10_000_000;
            render(&a, "media_live");
            a.mstate.dur_ticks = dur;
        }
        // the Radio tab: empty, loading, a list, playing, buffering, errors, search, favorites
        {
            use crate::tuner::Station;
            let st = |uuid: &str, name: &str, cc: &str, codec: &str, bitrate: u32, hls: bool| Station {
                uuid: uuid.into(),
                name: name.into(),
                countrycode: cc.into(),
                codec: codec.into(),
                bitrate,
                hls,
                tags: String::new(),
                url: format!("https://stream.example/{uuid}"),
            };
            let list = vec![
                st("a1", "Harbour Jazz Lounge", "DE", "MP3", 128, false),
                st("a2", "Morning News Radio", "GB", "AAC", 64, true),
                st("a3", "Late Night Classics", "FR", "MP3", 0, false),
                st("a4", "Coastline FM", "IL", "AAC", 96, false),
                st("a5", "Hill Country Folk", "US", "OGG", 112, false),
                st("a6", "Radio Example Uno", "IT", "MP3", 192, false),
            ];
            a.page = Page::Radio;
            a.snap_tab();
            a.rad.country = Some("DE".into());
            a.rad.favs_loaded = true;
            a.rad.list = RList::Search;
            render(&a, "radio_empty");
            a.rad.list = RList::Favs;
            render(&a, "radio_favs_empty");
            a.rad.list = RList::Top;
            a.rad.top_fetch = Some(1);
            a.spin_t = 0.4;
            render(&a, "radio_loading");
            a.rad.top_fetch = None;
            a.rad.top_err = true;
            render(&a, "radio_list_error");
            a.rad.top_err = false;
            a.rad.top = Some(list.clone());
            a.rad.favs = vec![list[0].clone(), list[3].clone()];
            render(&a, "radio_list");
            a.rad.now = Some(list[1].clone());
            a.rad.status = RStatus::Connecting;
            render(&a, "radio_connecting");
            a.rad.status = RStatus::Playing;
            a.hot = Some(Act::RadioPlay(2));
            a.hover = vec![(Act::RadioPlay(2), 1.0)];
            render(&a, "radio_playing");
            a.hot = None;
            a.hover.clear();
            a.rad.status = RStatus::Buffering;
            render(&a, "radio_buffering");
            a.rad.status = RStatus::Paused;
            render(&a, "radio_paused");
            a.rad.status = RStatus::NoNetwork;
            render(&a, "radio_no_network");
            a.rad.status = RStatus::Reconnecting;
            render(&a, "radio_reconnecting");
            a.rad.now = Some(list[2].clone());
            a.rad.status = RStatus::Error("Station not responding".into());
            render(&a, "radio_error");
            a.rad.status = RStatus::Error("Format not supported".into());
            render(&a, "radio_error_format");
            a.rad.status = RStatus::Idle;
            render(&a, "radio_stopped");
            a.rad.list = RList::Search;
            a.rad.query = "jazz".into();
            a.entry_search = true;
            render(&a, "radio_search_typing");
            a.entry_search = false;
            a.rad.searched = "jazz".into();
            a.rad.search = Some(vec![list[0].clone(), list[4].clone(), list[5].clone()]);
            render(&a, "radio_search");
            a.rad.list = RList::Favs;
            render(&a, "radio_favs");
            // reorder Favorites: grips at rest, a hovered grip, and mid-drag with the gap open
            let long: Vec<Station> = (0..12)
                .map(|i| {
                    let mut s = list[i % list.len()].clone();
                    s.name = format!("{} {}", s.name, i + 1);
                    s.url = format!("https://stream.example/fav{i}");
                    s
                })
                .collect();
            a.rad.favs = long;
            a.rad.now = Some(a.rad.favs[2].clone());
            a.rad.status = RStatus::Playing;
            a.rad.scroll = 0;
            render(&a, "radio_favs_grips");
            a.hot = Some(Act::RadioGrip(1));
            a.hover = vec![(Act::RadioGrip(1), 1.0)];
            render(&a, "radio_favs_grip_hover");
            a.hot = None;
            a.hover.clear();
            // row 4 (index 3) lifted and held between rows 1 and 2: the gap opens at index 1
            let top = crate::ui::CONTENT_Y + crate::ui::RADIO_LIST_Y;
            let d = FavDrag { from: 3, to: 1, grab: 12.0, y: top + 1.0 * crate::ui::RADIO_PITCH + 6.0 + 12.0 };
            let settled = Instant::now() - std::time::Duration::from_secs(1);
            let slots = fav_slots(a.rad.favs.len(), d.from, d.to);
            a.fav_slide = Some(FavSlide { from: slots.clone(), to: slots, t0: settled });
            a.drag = Some(Drag::Fav(d));
            render(&a, "radio_favs_dragging");
            // the playing station (index 2) lifted near the bottom edge of a scrolled list
            a.rad.scroll = 5;
            let d = FavDrag { from: 2, to: 8, grab: 10.0, y: top + 3.0 * crate::ui::RADIO_PITCH + 10.0 };
            let slots = fav_slots(a.rad.favs.len(), d.from, d.to);
            a.fav_slide = Some(FavSlide { from: slots.clone(), to: slots, t0: settled });
            a.drag = Some(Drag::Fav(d));
            render(&a, "radio_favs_dragging_playing");
            a.drag = None;
            a.fav_slide = None;
            a.rad.scroll = 0;
            // radio=0: the tab row without the Radio tab
            a.cfg.radio = false;
            a.page = Page::Media;
            a.snap_tab();
            render(&a, "radio_hidden_tabs");
            a.cfg.radio = true;
            a.rad = RadioUi::default();
        }
        // Next pressed: the old track stays up with a spinner while the player loads
        a.page = Page::Media;
        a.snap_tab();
        a.skip = Some(Skip { t0: Instant::now(), next: true, snap: a.mstate.clone(), art: None });
        a.spin_t = 0.3;
        render(&a, "media_loading");
        a.skip = None;
        // the shelf with files on it, and while a file is dragged over
        a.page = Page::Shelf;
        a.shelf = ["Cargo.toml", "README.md", "docs", "src\\main.rs", "LICENSE"]
            .iter()
            .map(|f| std::env::current_dir().unwrap().join(f).to_string_lossy().into_owned())
            .collect();
        a.load_shelf_icons();
        render(&a, "shelf_full");
        a.shelf_hover = true;
        render(&a, "shelf_drop");
        a.shelf_hover = false;
        a.shelf.clear();
        // each game while it is running
        a.page = Page::Game;
        for k in 0..4 {
            a.hub.pick(k);
            a.hub.click();
            for i in 0..100 {
                let inp = crate::games::Input { x: 150.0 + (i as f32 * 3.0), y: 80.0 + (i as f32 * 0.5).sin() * 40.0, down: i % 50 < 10 };
                a.hub.step(0.016, &inp);
            }
            render(&a, &format!("play{k}"));
        }
        // the app picker: loading, then the real list from Windows with icons
        a.page = Page::Apps;
        a.picking = true;
        a.spin_t = 1.0;
        render(&a, "apps_loading");
        sys::list_start_apps(0);
        for _ in 0..200 {
            if !sys::START_APPS.lock().unwrap().is_empty() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
        a.app_list = Some(sys::START_APPS.lock().unwrap().clone());
        a.ensure_picker_icons();
        render(&a, "apps_picker");
        a.app_filter = "micro".into();
        a.app_scroll = 0;
        a.ensure_picker_icons();
        render(&a, "apps_search");
        a.app_filter.clear();
        a.app_loading = true;
        a.spin_t = 0.7;
        render(&a, "apps_refreshing");
        a.app_filter = "brawl".into();
        a.picker_icons.clear();
        a.ensure_picker_icons();
        render(&a, "apps_brawl");
        a.app_loading = false;
        a.app_filter = "micro".into();
        a.picking = false;
        a.app_filter.clear();
        render(&a, "apps_grid");
        // the collapsed pill, idle and with media (cropped to the pill)
        a.expanded = false;
        a.mstate.has_session = false;
        a.sh = Spring::new(a.col_h());
        a.sw = Spring::new(COL_IDLE_W);
        a.gfx.begin((EXP_W * scale) as i32, (EXP_H * scale) as i32).unwrap();
        let mut hits = Vec::new();
        crate::ui::draw(&a, COL_IDLE_W, a.col_h(), &mut hits);
        let _ = a.gfx.end();
        let (bw, _bh, buf) = a.gfx.snapshot();
        let (pw, ph) = ((COL_IDLE_W * scale) as i32, (a.col_h() * scale) as i32);
        let mut out = Vec::new();
        out.extend_from_slice(&(pw as u32).to_le_bytes());
        out.extend_from_slice(&(ph as u32).to_le_bytes());
        for y in 0..ph {
            let row = (y * bw * 4) as usize;
            out.extend_from_slice(&buf[row..row + (pw * 4) as usize]);
        }
        std::fs::write(format!("{dir}/panel_idle.raw"), out).unwrap();
    }

    /// Draws the frames of the README demo GIF from the real UI code (no screen capture).
    /// PREVIEW_DIR=... cargo test --release preview::render_gif -- --ignored
    #[test]
    #[ignore]
    fn render_gif() {
        unsafe {
            let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        }
        let dir = std::env::var("PREVIEW_DIR").expect("PREVIEW_DIR");
        let scale = 2.0f32;
        let mut a = App::new(HWND::default(), scale).expect("app");
        a.expanded = true;
        a.todos = vec![
            Todo { done: false, text: "Review the pull request".into() },
            Todo { done: false, text: "Reply to Sam".into() },
            Todo { done: true, text: "Buy groceries".into() },
        ];
        a.clips = vec![
            "https://github.com/Akhilesh-Varute/Nock".into(),
            "Standup at 10:30, room 4".into(),
            "cargo build --release".into(),
            "hello@example.com".into(),
        ];
        a.pins = vec!["C:\\Projects\\notes.txt".into()];
        a.stat_cpu = 23;
        a.stat_mem = 61;
        (a.bar_cpu, a.bar_mem) = (0.23, 0.61);
        a.stat_hist = (0..40).map(|i| 0.15 + 0.12 * ((i as f32) * 0.5).sin().abs() + (i as f32 % 7.0) * 0.02).collect();
        a.radios.wifi = Some(true);
        a.radios.bluetooth = Some(false);
        a.stats = Some((23, 61));
        let mut list: Vec<String> = Vec::new();
        let mut n = 0;
        let mut shot = |a: &App, w: f32, h: f32, ms: u32, caption: &str| {
            let (pw, ph) = ((w * scale) as i32, (h * scale) as i32);
            a.gfx.begin(pw, ph).unwrap();
            let mut hits = Vec::new();
            crate::ui::draw(a, w, h, &mut hits);
            let _ = a.gfx.end();
            let (bw, _bh, buf) = a.gfx.snapshot();
            let mut out = Vec::new();
            out.extend_from_slice(&(pw as u32).to_le_bytes());
            out.extend_from_slice(&(ph as u32).to_le_bytes());
            for y in 0..ph {
                let row = (y * bw * 4) as usize;
                out.extend_from_slice(&buf[row..row + (pw * 4) as usize]);
            }
            std::fs::write(format!("{dir}/gif_{n:03}.raw"), out).unwrap();
            list.push(format!("{n:03}|{ms}|{caption}"));
            n += 1;
        };
        let ch = a.col_h();
        let full = |a: &mut App, page: Page| {
            a.page = page;
            a.snap_tab();
            a.expanded = true;
            a.sh = Spring::new(EXP_H);
            a.sw = Spring::new(EXP_W);
        };

        // 1. the idle pill, then it opens
        a.expanded = false;
        a.sh = Spring::new(ch);
        shot(&a, COL_IDLE_W, ch, 1400, "A quiet little clock at the top of your screen...");
        a.expanded = true;
        a.page = Page::Tasks;
        for e in [0.35f32, 0.7, 0.93] {
            let (w, h) = (COL_IDLE_W + (EXP_W - COL_IDLE_W) * e, ch + (EXP_H - ch) * e);
            a.sh = Spring::new(h);
            shot(&a, w, h, 70, "A quiet little clock at the top of your screen...");
        }
        full(&mut a, Page::Tasks);
        shot(&a, EXP_W, EXP_H, 1100, "...that is also your task list and focus timer");

        // 2. quick add: type a task
        let text = "Ship the demo";
        for k in [0usize, 4, 8, 13] {
            a.entering = Some(text.chars().take(k).collect::<String>().encode_utf16().collect());
            shot(&a, EXP_W, EXP_H, if k == 13 { 700 } else { 380 }, "Press Ctrl+Alt+T from any app and type: a task in two seconds");
        }
        a.entering = None;
        a.todos.insert(0, Todo { done: false, text: text.into() });
        shot(&a, EXP_W, EXP_H, 1000, "Press Ctrl+Alt+T from any app and type: a task in two seconds");
        a.todos[1].done = true;
        shot(&a, EXP_W, EXP_H, 1000, "Tick it off when it is done");

        // 3. focus timer on that task
        a.timer_task = Some(text.into());
        a.timer_left_ms = 25 * 60 * 1000;
        a.timer_start = Some(Instant::now());
        shot(&a, EXP_W, EXP_H, 700, "One click starts a focus timer on a task");
        a.timer_start = None;
        a.timer_left_ms = (24 * 60 + 41) * 1000;
        a.timer_start = Some(Instant::now());
        shot(&a, EXP_W, EXP_H, 700, "One click starts a focus timer on a task");
        a.expanded = false;
        a.sh = Spring::new(ch);
        shot(&a, COL_TIMER_W, ch, 1600, "Close the panel: the countdown rides in the notch");
        a.timer_start = None;
        a.timer_left_ms = 25 * 60 * 1000;
        a.timer_task = None;

        // 4. the other tabs
        full(&mut a, Page::Stats);
        shot(&a, EXP_W, EXP_H, 1000, "Live CPU, memory and battery");
        full(&mut a, Page::Clipboard);
        shot(&a, EXP_W, EXP_H, 1300, "Clipboard history with pins and search");
        full(&mut a, Page::Apps);
        a.picking = false;
        shot(&a, EXP_W, EXP_H, 900, "Pin your apps");
        full(&mut a, Page::Game);
        shot(&a, EXP_W, EXP_H, 1100, "...and a quick game for your break");
        std::fs::write(format!("{dir}/frames.txt"), list.join("\n")).unwrap();
    }

    /// Scene frames for the README demo GIF: PREVIEW_DIR=... cargo test --release preview::render_scenes -- --ignored
    #[test]
    #[ignore]
    fn render_scenes() {
        unsafe {
            let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        }
        let dir = std::env::var("PREVIEW_DIR").expect("PREVIEW_DIR");
        let scale = 3.0f32;
        let g = crate::gfx::Gfx::new((400.0 * scale) as i32, (34.0 * scale) as i32, scale).expect("gfx");
        for id in [12usize, 13, 14, 6] {
            let steps = (crate::scene::demo_len(id) * 10.0) as usize + 4;
            for k in 0..steps {
                let t = k as f32 * 0.1;
                let (pw, ph) = ((380.0 * scale) as i32, (32.0 * scale) as i32);
                g.begin(pw, ph).unwrap();
                crate::scene::demo_frame(&g, id, t, 380.0, false);
                let _ = g.end();
                let (bw, _bh, buf) = g.snapshot();
                let mut out = Vec::new();
                out.extend_from_slice(&(pw as u32).to_le_bytes());
                out.extend_from_slice(&(ph as u32).to_le_bytes());
                for y in 0..ph {
                    let row = (y * bw * 4) as usize;
                    out.extend_from_slice(&buf[row..row + (pw * 4) as usize]);
                }
                std::fs::write(format!("{dir}/s{id}_{k:03}.raw"), out).unwrap();
            }
        }
    }


    /// Real-UI pieces for the demo video: the full bar, dropdowns, every page, buddies.
    /// PREVIEW_DIR=... cargo test --release preview::render_demo_assets -- --ignored
    #[test]
    #[ignore]
    fn render_demo_assets() {
        use crate::bar::{Bar, BarAct};
        use crate::pop::Pop;
        unsafe {
            let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        }
        let dir = std::env::var("PREVIEW_DIR").expect("PREVIEW_DIR");
        let scale = 3.0f32;
        let save = |name: &str, w: i32, h: i32, stride: i32, buf: &[u8]| {
            let mut out = Vec::new();
            out.extend_from_slice(&(w as u32).to_le_bytes());
            out.extend_from_slice(&(h as u32).to_le_bytes());
            for y in 0..h {
                let row = (y * stride * 4) as usize;
                out.extend_from_slice(&buf[row..row + (w * 4) as usize]);
            }
            std::fs::write(format!("{dir}/{name}.raw"), out).unwrap();
        };
        let mut a = App::new(HWND::default(), scale).expect("app");
        a.mon = RECT { left: 0, top: 0, right: (1920.0 * scale) as i32, bottom: (1080.0 * scale) as i32 };
        a.cfg.top_bar = true;
        a.hidden = false;
        a.has_volume = true;
        a.volume = 0.62;
        a.brightness = Some(70);
        a.radios.wifi = Some(true);
        a.radios.bluetooth = Some(true);
        a.todos = vec![
            Todo { done: false, text: "Review the pull request".into() },
            Todo { done: false, text: "Reply to Sam".into() },
            Todo { done: true, text: "Buy groceries".into() },
        ];
        a.clips = vec![
            "https://github.com/Akhilesh-Varute/Nock".into(),
            "Standup at 10:30, room 4".into(),
            "cargo build --release".into(),
            "hello@example.com".into(),
        ];
        a.pins = vec!["C:\\Projects\\notes.txt".into()];
        a.mstate.has_session = true;
        a.mstate.title = "Midnight City".into();
        a.mstate.artist = "M83".into();
        a.mstate.app = "Spotify".into();
        a.mstate.playing = true;
        a.mstate.dur_ticks = 243 * 10_000_000;
        a.mstate.pos_ticks = 102 * 10_000_000;
        a.mstate.can_seek = true;
        a.mstate.can_prev = true;
        a.mstate.can_next = true;
        a.stat_cpu = 23;
        a.stat_mem = 61;
        (a.bar_cpu, a.bar_mem) = (0.23, 0.61);
        a.stat_hist = (0..40).map(|i| 0.15 + 0.12 * ((i as f32) * 0.5).sin().abs() + (i as f32 % 7.0) * 0.02).collect();
        a.stats = None;

        // ---- the bar, plain and with each icon hovered / its dropdown open
        a.bar = Bar::new(HWND::default(), a.mon.right, scale);
        {
            let b = a.bar.as_mut().unwrap();
            b.app_name = "Visual Studio Code".into();
            b.battery = Some((82, false));
        }
        for (name, hot) in [("bar_idle", None), ("bar_wifi", Some(BarAct::Wifi)), ("bar_bt", Some(BarAct::Bluetooth)), ("bar_vol", Some(BarAct::Volume)), ("bar_clock", Some(BarAct::Clock))] {
            a.bar.as_mut().unwrap().hot = hot;
            a.render_bar();
            let (bw, _bh, buf) = a.bar.as_ref().unwrap().snapshot();
            save(name, a.mon.right, (crate::bar::BAR_H * scale).round() as i32, bw, &buf);
        }
        // icon centres (logical px) so the video can aim the cursor
        let hits: Vec<String> = a
            .bar
            .as_ref()
            .unwrap()
            .hits
            .iter()
            .map(|(r, k)| {
                let n = match k {
                    BarAct::Wifi => "wifi",
                    BarAct::Bluetooth => "bluetooth",
                    BarAct::Volume => "volume",
                    BarAct::Brightness => "brightness",
                    BarAct::Battery => "battery",
                    BarAct::Clock => "clock",
                    BarAct::Usage => "usage",
                };
                format!("\"{n}\": [{:.1}, {:.1}]", r.cx(), r.cy())
            })
            .collect();

        // ---- dropdowns
        {
            let mut w = sys::WIFI.lock().unwrap();
            w.connected = Some("Home-5G".into());
            w.nets = vec![
                sys::WifiNet { ssid: "Home-5G".into(), signal: 92, secure: true, saved: true, auth: "WPA2-Personal".into() },
                sys::WifiNet { ssid: "Office-Net".into(), signal: 78, secure: true, saved: true, auth: "WPA2-Personal".into() },
                sys::WifiNet { ssid: "Cafe Guest".into(), signal: 64, secure: false, saved: false, auth: "Open".into() },
                sys::WifiNet { ssid: "Neighbour_2.4".into(), signal: 41, secure: true, saved: false, auth: "WPA2-Personal".into() },
            ];
        }
        {
            let mut d = a.radio.devices.lock().unwrap();
            *d = vec![
                crate::radio::BtDevice { name: "Sony WH-1000XM5".into(), connected: true, address: 1 },
                crate::radio::BtDevice { name: "Keychron K3".into(), connected: false, address: 2 },
                crate::radio::BtDevice { name: "Galaxy Buds".into(), connected: false, address: 3 },
                crate::radio::BtDevice { name: "Pixel 8".into(), connected: false, address: 4 },
            ];
        }
        a.pop = Pop::new(HWND::default(), scale);
        for (name, kind) in [("pop_wifi", BarAct::Wifi), ("pop_bt", BarAct::Bluetooth), ("pop_vol", BarAct::Volume), ("pop_bri", BarAct::Brightness), ("pop_battery", BarAct::Battery), ("pop_clock", BarAct::Clock)] {
            a.pop.as_mut().unwrap().kind = Some(kind);
            a.render_pop();
            let (w, h, stride, buf) = a.pop.as_ref().unwrap().demo_snapshot(scale);
            save(name, w, h, stride, &buf);
        }

        // ---- the pill and every page (600 x 250 logical)
        let (pw, ph) = ((EXP_W * scale) as i32, (EXP_H * scale) as i32);
        let page_shot = |a: &App, name: &str| {
            a.gfx.begin(pw, ph).unwrap();
            let mut hits = Vec::new();
            crate::ui::draw(a, EXP_W, EXP_H, &mut hits);
            let _ = a.gfx.end();
            let (bw, _bh, buf) = a.gfx.snapshot();
            save(name, pw, ph, bw, &buf);
            hits
        };
        a.expanded = true;
        a.sw = Spring::new(EXP_W);
        a.sh = Spring::new(EXP_H);
        let mut tabs: Vec<String> = Vec::new();
        for p in PAGES.iter() {
            a.page = *p;
            let hits = page_shot(&a, &format!("page_{}", format!("{p:?}").to_lowercase()));
            if tabs.is_empty() {
                for h in &hits {
                    if let Act::Tab(t) = h.act {
                        tabs.push(format!("\"{}\": [{:.1}, {:.1}]", format!("{t:?}").to_lowercase(), h.r.cx(), h.r.cy()));
                    }
                    if matches!(h.act, Act::Collapse) {
                        tabs.push(format!("\"collapse\": [{:.1}, {:.1}]", h.r.cx(), h.r.cy()));
                    }
                }
            }
        }
        // Today: typing a task, ticking it, a running focus timer
        a.page = Page::Tasks;
        let text = "Ship the demo";
        for (i, k) in [0usize, 4, 8, 13].iter().enumerate() {
            a.entering = Some(text.chars().take(*k).collect::<String>().encode_utf16().collect());
            page_shot(&a, &format!("today_type{i}"));
        }
        a.entering = None;
        a.todos.insert(0, Todo { done: false, text: text.into() });
        page_shot(&a, "today_added");
        a.todos[1].done = true;
        page_shot(&a, "today_ticked");
        a.timer_task = Some(text.into());
        a.timer_left_ms = 24 * 60 * 1000 + 41_000;
        a.timer_start = Some(Instant::now());
        page_shot(&a, "today_timer");
        // the collapsed pills (idle ones show the clock, so no music session yet)
        a.mstate.has_session = false;
        a.expanded = false;
        a.sh = Spring::new(a.col_h());
        let (cw, chh) = ((COL_TIMER_W * scale) as i32, (a.col_h() * scale) as i32);
        a.gfx.begin(cw, chh).unwrap();
        let mut h2 = Vec::new();
        crate::ui::draw(&a, COL_TIMER_W, a.col_h(), &mut h2);
        let _ = a.gfx.end();
        let (bw, _bh, buf) = a.gfx.snapshot();
        save("pill_timer", cw, chh, bw, &buf);
        a.timer_start = None;
        a.timer_left_ms = 25 * 60 * 1000;
        let (iw, ih) = ((COL_IDLE_W * scale) as i32, (a.col_h() * scale) as i32);
        a.gfx.begin(iw, ih).unwrap();
        let mut h3 = Vec::new();
        crate::ui::draw(&a, COL_IDLE_W, a.col_h(), &mut h3);
        let _ = a.gfx.end();
        let (bw, _bh, buf) = a.gfx.snapshot();
        save("pill_idle", iw, ih, bw, &buf);
        // idle glance variants and the focus progress line
        for (kind, name) in [(1u8, "pill_glance_tasks"), (2, "pill_glance_focus")] {
            a.cfg.idle_glance = kind;
            a.focus_today = 42;
            let gw = ((COL_IDLE_W + a.glance_extra_w()) * scale) as i32;
            a.gfx.begin(gw, ih).unwrap();
            let mut hg = Vec::new();
            crate::ui::draw(&a, COL_IDLE_W + a.glance_extra_w(), a.col_h(), &mut hg);
            let _ = a.gfx.end();
            let (bw, _bh, buf) = a.gfx.snapshot();
            save(name, gw, ih, bw, &buf);
        }
        a.cfg.idle_glance = 3;
        a.stats = Some((12, 63));
        let gw = ((COL_IDLE_W + a.glance_extra_w()) * scale) as i32;
        a.gfx.begin(gw, ih).unwrap();
        let mut hg = Vec::new();
        crate::ui::draw(&a, COL_IDLE_W + a.glance_extra_w(), a.col_h(), &mut hg);
        let _ = a.gfx.end();
        let (bw, _bh, buf) = a.gfx.snapshot();
        save("pill_glance_cpu", gw, ih, bw, &buf);
        // next meeting, date page with dots, and the workday line
        {
            let (now, _) = crate::cal::now();
            *crate::cal::EVENTS.lock().unwrap() = vec![crate::cal::Event { start: now + 90 * 60, title: "Quarterly planning review".into(), link: None }];
        }
        a.cfg.idle_glance = 4;
        let shots: [(&str, u8, bool, bool); 4] = [("pill_glance_meeting", 4, false, false), ("pill_cycle_date_dots", 0, true, false), ("pill_day_line", 0, false, true), ("pill_glance_meeting_day", 4, false, true)];
        for (name, kind, cyc, day) in shots {
            a.cfg.idle_glance = kind;
            a.cfg.idle_cycle = cyc;
            a.cycle = 1;
            a.cycle_until = if cyc { Some(Instant::now() + std::time::Duration::from_secs(30)) } else { None };
            a.cfg.day_line = day;
            a.cfg.day_start = 0;
            a.cfg.day_end = 24;
            let gw = ((COL_IDLE_W + a.glance_extra_w()) * scale) as i32;
            a.gfx.begin(gw, ih).unwrap();
            let mut hg = Vec::new();
            crate::ui::draw(&a, COL_IDLE_W + a.glance_extra_w(), a.col_h(), &mut hg);
            let _ = a.gfx.end();
            let (bw, _bh, buf) = a.gfx.snapshot();
            save(name, gw, ih, bw, &buf);
        }
        a.cfg.idle_glance = 0;
        a.cfg.idle_cycle = false;
        a.cfg.day_line = false;
        a.cycle_until = None;
        crate::cal::EVENTS.lock().unwrap().clear();
        // state glyph variants (idle clock, battery, running focus, mic + focus, muted) and the buddy peek
        a.cfg.state_dot = true;
        let states: [(&str, bool, bool, bool, bool); 5] = [
            ("pill_dot_idle", false, false, false, false),
            ("pill_dot_battery", false, true, false, false),
            ("pill_dot_focus", true, false, false, false),
            ("pill_dot_mic", true, false, true, false),
            ("pill_dot_muted", true, false, true, true),
        ];
        for (name, focus, batt, mic, muted) in states {
            a.batt_warned = batt;
            a.call_since = if mic { Some(Instant::now()) } else { None };
            a.mic_muted = muted;
            if focus {
                a.timer_start = Some(Instant::now() - std::time::Duration::from_secs(10 * 60));
                a.timer_total_s = 25 * 60;
            } else {
                a.timer_start = None;
            }
            let ww = if focus { COL_TIMER_W } else { COL_IDLE_W };
            let (pw2, ph2) = ((ww * scale) as i32, (a.col_h() * scale) as i32);
            a.gfx.begin(pw2, ph2).unwrap();
            let mut hd = Vec::new();
            crate::ui::draw(&a, ww, a.col_h(), &mut hd);
            let _ = a.gfx.end();
            let (bw, _bh, buf) = a.gfx.snapshot();
            save(name, pw2, ph2, bw, &buf);
        }
        a.batt_warned = false;
        a.call_since = None;
        a.mic_muted = false;
        a.timer_start = None;
        a.cfg.state_dot = false;
        for (name, buddy) in [("pill_peek_robot", 5u8), ("pill_peek_cat", 2u8)] {
            a.cfg.buddy = buddy;
            a.bpeek = Some(Instant::now() - std::time::Duration::from_millis(700));
            let (pw2, ph2) = ((COL_IDLE_W * scale) as i32, (a.col_h() * scale) as i32);
            a.gfx.begin(pw2, ph2).unwrap();
            let mut hd = Vec::new();
            crate::ui::draw(&a, COL_IDLE_W, a.col_h(), &mut hd);
            let _ = a.gfx.end();
            let (bw, _bh, buf) = a.gfx.snapshot();
            save(name, pw2, ph2, bw, &buf);
        }
        a.bpeek = None;
        a.cfg.buddy = 5;
        a.cfg.idle_glance = 0;
        a.stats = None;
        a.timer_start = Some(Instant::now() - std::time::Duration::from_secs(10 * 60));
        a.timer_total_s = 25 * 60;
        a.timer_left_ms = 25 * 60 * 1000;
        a.gfx.begin(cw, chh).unwrap();
        let mut hf = Vec::new();
        crate::ui::draw(&a, COL_TIMER_W, a.col_h(), &mut hf);
        let _ = a.gfx.end();
        let (bw, _bh, buf) = a.gfx.snapshot();
        save("pill_focus_line", cw, chh, bw, &buf);
        a.timer_start = None;
        a.timer_left_ms = 25 * 60 * 1000;
        a.mstate.has_session = true;
        let (mw, mh) = ((COL_MEDIA_W * scale) as i32, (a.col_h() * scale) as i32);
        a.gfx.begin(mw, mh).unwrap();
        let mut h4 = Vec::new();
        crate::ui::draw(&a, COL_MEDIA_W, a.col_h(), &mut h4);
        let _ = a.gfx.end();
        let (bw, _bh, buf) = a.gfx.snapshot();
        save("pill_media", mw, mh, bw, &buf);
        // the play/pause button: playing and hovered (pause glyph), paused (play glyph)
        for (name, playing, hot) in [("pill_media_hover", true, true), ("pill_media_paused", false, false)] {
            a.mstate.playing = playing;
            a.pill_btn_hot = hot;
            a.gfx.begin(mw, mh).unwrap();
            let mut h5 = Vec::new();
            crate::ui::draw(&a, COL_MEDIA_W, a.col_h(), &mut h5);
            let _ = a.gfx.end();
            let (bw, _bh, buf) = a.gfx.snapshot();
            save(name, mw, mh, bw, &buf);
        }
        a.mstate.playing = true;
        a.pill_btn_hot = false;

        // ---- buddies on a 380 x bar strip
        let g = crate::gfx::Gfx::new((384.0 * scale) as i32, (34.0 * scale) as i32, scale).expect("gfx");
        let (sw, sh) = ((380.0 * scale) as i32, (crate::bar::BAR_H * scale) as i32);
        let buddy_shot = |name: &str, id: u8, mode: u8, tick: u32, dir: f32, bubble: Option<&str>| {
            g.begin(sw, sh).unwrap();
            crate::buddy::demo_frame(&g, id, mode, tick, dir, bubble);
            let _ = g.end();
            let (bw, _bh, buf) = g.snapshot();
            save(name, sw, sh, bw, &buf);
        };
        for k in 0..8u32 {
            buddy_shot(&format!("buddy_cat_walk{k}"), 2, 2, k * 3, 1.0, None);
        }
        for k in 0..8u32 {
            buddy_shot(&format!("buddy_robot_walk{k}"), 5, 2, k * 3, 1.0, None);
        }
        buddy_shot("buddy_robot_sleep", 5, 0, 5, 1.0, None);
        buddy_shot("buddy_robot_dance", 5, 3, 6, 1.0, None);
        buddy_shot("buddy_robot_cheer", 5, 4, 6, 1.0, Some("Nice one."));
        buddy_shot("buddy_cat_sleep", 2, 0, 5, 1.0, None);
        buddy_shot("buddy_cat_cheer", 2, 4, 6, 1.0, Some("\u{2665}"));
        for k in 0..8u32 {
            buddy_shot(&format!("buddy_ronin_walk{k}"), 6, 2, k * 3, 1.0, None);
        }
        buddy_shot("buddy_ronin_say", 6, 1, 4, 1.0, Some("Patience."));
        buddy_shot("buddy_courier_say", 7, 1, 4, 1.0, Some("Delivery's late. Again."));
        buddy_shot("buddy_necro_say", 8, 1, 4, 1.0, Some("Death is a pause."));
        std::fs::write(format!("{dir}/coords.json"), format!("{{\n  \"bar\": {{ {} }},\n  \"tabs\": {{ {} }}\n}}", hits.join(", "), tabs.join(", "))).unwrap();
    }

    /// T8: the tab row with "Radio" as text (every tab, and Yuval's set) at 100 to 175%, and
    /// the Radio tab after a restart: the last station highlighted, the strip ready to play it.
    /// PREVIEW_DIR=... cargo test preview::render_radio_t8 -- --ignored
    #[test]
    #[ignore]
    fn render_radio_t8() {
        unsafe {
            let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        }
        let dir = std::env::var("PREVIEW_DIR").expect("PREVIEW_DIR");
        let save = |name: &str, w: i32, h: i32, stride: i32, buf: &[u8]| {
            let mut out = Vec::new();
            out.extend_from_slice(&(w as u32).to_le_bytes());
            out.extend_from_slice(&(h as u32).to_le_bytes());
            for y in 0..h {
                let row = (y * stride * 4) as usize;
                out.extend_from_slice(&buf[row..row + (w * 4) as usize]);
            }
            std::fs::write(format!("{dir}/{name}.raw"), out).unwrap();
        };
        let station = |n: usize, name: &str| crate::tuner::Station {
            uuid: format!("u{n}"),
            name: name.into(),
            countrycode: "IL".into(),
            codec: "MP3".into(),
            bitrate: 128,
            hls: false,
            tags: String::new(),
            url: format!("https://radio.example/{n}"),
        };
        let names = ["Kan Bet", "Galgalatz", "Radio 103FM", "Kan 88", "Eco 99FM", "Radio Haifa", "Kol Hamusica", "Radio Darom"];
        let draw = |a: &App, name: &str, scale: f32, h: f32| {
            let (pw, ph) = ((EXP_W * scale) as i32, (EXP_H * scale) as i32);
            a.gfx.begin(pw, ph).unwrap();
            let mut hits = Vec::new();
            crate::ui::draw(a, EXP_W, EXP_H, &mut hits);
            let _ = a.gfx.end();
            let (bw, _bh, buf) = a.gfx.snapshot();
            save(name, pw, (h * scale) as i32, bw, &buf);
        };
        for scale in [1.0f32, 1.25, 1.5, 1.75] {
            let mut a = App::new(HWND::default(), scale).expect("app");
            a.expanded = true;
            a.sw = Spring::new(EXP_W);
            a.sh = Spring::new(EXP_H);
            a.page = Page::Media;
            for (set, hidden) in [("all", ""), ("default", "usage"), ("yuval", "today,shelf,games,power")] {
                a.cfg.tabs_hidden = hidden.split(',').filter(|s| !s.is_empty()).map(String::from).collect();
                a.snap_tab();
                draw(&a, &format!("tabrow_{set}_{}pct", (scale * 100.0) as i32), scale, 48.0);
            }
        }
        // the Radio tab after a restart, Yuval's tabs, 100%
        let mut a = App::new(HWND::default(), 1.0).expect("app");
        a.cfg.tabs_hidden = vec!["today".into(), "shelf".into(), "games".into(), "power".into()];
        a.expanded = true;
        a.sw = Spring::new(EXP_W);
        a.sh = Spring::new(EXP_H);
        a.page = Page::Radio;
        a.snap_tab();
        a.rad.favs_loaded = true;
        a.rad.restored = true;
        a.rad.top = Some(names.iter().enumerate().map(|(i, n)| station(i, n)).collect());
        a.rad.favs = vec![station(1, "Galgalatz"), station(3, "Kan 88")];
        // Top: the 6th station, scrolled into view and highlighted; the strip offers it
        a.rad.list = RList::Top;
        a.rad.now = Some(station(5, names[5]));
        a.rad.hl = Some(station(5, names[5]).url);
        a.rad.scroll = radio_scroll_to(a.rad.view(), &station(5, names[5]).url, RADIO_ROWS).unwrap();
        draw(&a, "radio_restored_top", 1.0, EXP_H);
        // Favorites, but the station was removed from them: no highlight, the strip still offers it
        a.rad.list = RList::Favs;
        a.rad.scroll = 0;
        a.rad.hl = None;
        draw(&a, "radio_restored_fav_removed", 1.0, EXP_H);
    }

    /// U8: the tab row with every tab configured (Yuval's config) at 100 to 175%, and the ring
    /// style (a ring per limit) in each state, per-model on and off, at three widths.
    /// PREVIEW_DIR=... cargo test preview::render_usage_u8 -- --ignored
    #[test]
    #[ignore]
    fn render_usage_u8() {
        use crate::bar::{Bar, BAR_H};
        unsafe {
            let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        }
        let dir = std::env::var("PREVIEW_DIR").expect("PREVIEW_DIR");
        let save = |name: &str, x0: i32, w: i32, h: i32, stride: i32, buf: &[u8]| {
            let mut out = Vec::new();
            out.extend_from_slice(&(w as u32).to_le_bytes());
            out.extend_from_slice(&(h as u32).to_le_bytes());
            for y in 0..h {
                let row = ((y * stride + x0) * 4) as usize;
                out.extend_from_slice(&buf[row..row + (w * 4) as usize]);
            }
            std::fs::write(format!("{dir}/{name}.raw"), out).unwrap();
        };
        let now = crate::usage::now_utc();
        // the tab row, every tab configured, Media open; the top 48 px of the panel
        for scale in [1.0f32, 1.25, 1.5, 1.75] {
            let mut a = App::new(HWND::default(), scale).expect("app");
            a.cfg.tabs_hidden.clear();
            a.cfg.usage_style = 1;
            a.usage = crate::usage::fixture("normal", now).unwrap();
            a.expanded = true;
            a.sw = Spring::new(EXP_W);
            a.sh = Spring::new(EXP_H);
            a.page = Page::Media;
            a.snap_tab();
            let (pw, ph) = ((EXP_W * scale) as i32, (EXP_H * scale) as i32);
            a.gfx.begin(pw, ph).unwrap();
            let mut hits = Vec::new();
            crate::ui::draw(&a, EXP_W, EXP_H, &mut hits);
            let _ = a.gfx.end();
            let (bw, _bh, buf) = a.gfx.snapshot();
            save(&format!("tabrow_{}pct", (scale * 100.0) as i32), 0, pw, (48.0 * scale) as i32, bw, &buf);
        }
        // rings
        let scale = 2.0f32;
        let mut a = App::new(HWND::default(), scale).expect("app");
        a.cfg.top_bar = true;
        a.hidden = false;
        a.has_volume = true;
        a.radios.wifi = Some(true);
        a.radios.bluetooth = Some(true);
        a.stats = Some((6, 49));
        a.cfg.usage_style = 3;
        let bar_h = (BAR_H * scale).round() as i32;
        for width in [1440.0f32, 1600.0, 2560.0] {
            a.mon = RECT { left: 0, top: 0, right: (width * scale) as i32, bottom: (900.0 * scale) as i32 };
            let crop_w = ((width / 2.0) * scale) as i32;
            for (theme, light) in [("dark", false), ("light", true)] {
                if light && width < 2000.0 {
                    continue;
                }
                a.bar = Bar::new(HWND::default(), a.mon.right, scale);
                {
                    let b = a.bar.as_mut().unwrap();
                    b.app_name = "Visual Studio Code".into();
                    b.battery = Some((89, false));
                    b.light = light;
                }
                for state in ["keysource", "close", "crit", "stale", "stale15h"] {
                    for (mname, models) in [("models_on", true), ("models_off", false)] {
                        a.cfg.usage_bar_models = models;
                        a.usage = crate::usage::fixture(state, now).unwrap();
                        a.render_bar();
                        let (bw, _bh, buf) = a.bar.as_ref().unwrap().snapshot();
                        save(&format!("{theme}_{}_rings_{state}_{mname}", width as i32), a.mon.right - crop_w, crop_w, bar_h, bw, &buf);
                    }
                }
            }
        }
    }

    /// U7: the chip with per-model limits on and off at three screen widths, and the Usage tab
    /// and tooltip with each source.
    /// PREVIEW_DIR=... cargo test preview::render_usage_u7 -- --ignored
    #[test]
    #[ignore]
    fn render_usage_u7() {
        use crate::bar::{Bar, BarAct, BAR_H};
        use crate::pop::Pop;
        unsafe {
            let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        }
        let dir = std::env::var("PREVIEW_DIR").expect("PREVIEW_DIR");
        let scale = 2.0f32;
        let save = |name: &str, x0: i32, w: i32, h: i32, stride: i32, buf: &[u8]| {
            let mut out = Vec::new();
            out.extend_from_slice(&(w as u32).to_le_bytes());
            out.extend_from_slice(&(h as u32).to_le_bytes());
            for y in 0..h {
                let row = ((y * stride + x0) * 4) as usize;
                out.extend_from_slice(&buf[row..row + (w * 4) as usize]);
            }
            std::fs::write(format!("{dir}/{name}.raw"), out).unwrap();
        };
        let mut a = App::new(HWND::default(), scale).expect("app");
        a.cfg.top_bar = true;
        a.hidden = false;
        a.has_volume = true;
        a.radios.wifi = Some(true);
        a.radios.bluetooth = Some(true);
        a.stats = Some((6, 49));
        let bar_h = (BAR_H * scale).round() as i32;
        let now = crate::usage::now_utc();
        // the right half of the bar: from the notch to the screen edge. With the CPU / RAM
        // read-out on and off (it takes the room the usage chip would use), and at 2560 (Yuval's
        // display) beside the three narrow widths. Light theme at 2560 only.
        for (stats_name, stats) in [("stats", Some((6u32, 49u32))), ("nostats", None)] {
        a.stats = stats;
        for width in [1440.0f32, 1520.0, 1600.0, 2560.0] {
            a.mon = RECT { left: 0, top: 0, right: (width * scale) as i32, bottom: (900.0 * scale) as i32 };
            let crop_w = ((width / 2.0) * scale) as i32;
            for (theme, light) in [("dark", false), ("light", true)] {
                if light && (width < 2000.0 || stats.is_none()) {
                    continue;
                }
                a.bar = Bar::new(HWND::default(), a.mon.right, scale);
                {
                    let b = a.bar.as_mut().unwrap();
                    b.app_name = "Visual Studio Code".into();
                    b.battery = Some((89, false));
                    b.light = light;
                }
                for (sname, style) in [("a_text", 1u8), ("b_bars", 2)] {
                    for (mname, models) in [("models_on", true), ("models_off", false)] {
                        a.cfg.usage_style = style;
                        a.cfg.usage_bar_models = models;
                        a.usage = crate::usage::fixture("keysource", now).unwrap();
                        a.render_bar();
                        let (bw, _bh, buf) = a.bar.as_ref().unwrap().snapshot();
                        save(&format!("{theme}_{}_{stats_name}_{sname}_{mname}", width as i32), a.mon.right - crop_w, crop_w, bar_h, bw, &buf);
                    }
                }
            }
        }
        }
        a.cfg.usage_style = 1;
        a.cfg.usage_bar_models = true;
        a.mon = RECT { left: 0, top: 0, right: (1920.0 * scale) as i32, bottom: (1080.0 * scale) as i32 };
        for (theme, light) in [("dark", false), ("light", true)] {
            a.bar = Bar::new(HWND::default(), a.mon.right, scale);
            a.bar.as_mut().unwrap().light = light;
            a.pop = Pop::new(HWND::default(), scale);
            for state in ["normal", "keysource", "bothfail"] {
                a.usage = crate::usage::fixture(state, now).unwrap();
                {
                    let p = a.pop.as_mut().unwrap();
                    p.kind = Some(BarAct::Usage);
                    p.tip = true;
                }
                a.render_pop();
                let (_w, h, stride, buf) = a.pop.as_ref().unwrap().demo_snapshot(scale);
                save(&format!("{theme}_tooltip_{state}"), 0, (300.0 * scale) as i32, h, stride, &buf);
            }
        }
        // the Usage tab's footer names the source
        a.expanded = true;
        a.sw = Spring::new(EXP_W);
        a.sh = Spring::new(EXP_H);
        a.page = Page::Usage;
        a.snap_tab();
        let (pw, ph) = ((EXP_W * scale) as i32, (EXP_H * scale) as i32);
        for state in ["normal", "keysource", "bothfail"] {
            a.usage = crate::usage::fixture(state, now).unwrap();
            a.gfx.begin(pw, ph).unwrap();
            let mut hits = Vec::new();
            crate::ui::draw(&a, EXP_W, EXP_H, &mut hits);
            let _ = a.gfx.end();
            let (bw, _bh, buf) = a.gfx.snapshot();
            save(&format!("panel_usage_tab_{state}"), 0, pw, ph, bw, &buf);
        }
    }

    /// U5: the loud stale state: chip, tooltip (dark and light) and the Usage tab.
    /// PREVIEW_DIR=... cargo test preview::render_usage_u5 -- --ignored
    #[test]
    #[ignore]
    fn render_usage_u5() {
        use crate::bar::{Bar, BarAct, BAR_H};
        use crate::pop::Pop;
        unsafe {
            let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        }
        let dir = std::env::var("PREVIEW_DIR").expect("PREVIEW_DIR");
        let scale = 2.0f32;
        let save = |name: &str, x0: i32, w: i32, h: i32, stride: i32, buf: &[u8]| {
            let mut out = Vec::new();
            out.extend_from_slice(&(w as u32).to_le_bytes());
            out.extend_from_slice(&(h as u32).to_le_bytes());
            for y in 0..h {
                let row = ((y * stride + x0) * 4) as usize;
                out.extend_from_slice(&buf[row..row + (w * 4) as usize]);
            }
            std::fs::write(format!("{dir}/{name}.raw"), out).unwrap();
        };
        let mut a = App::new(HWND::default(), scale).expect("app");
        a.mon = RECT { left: 0, top: 0, right: (1920.0 * scale) as i32, bottom: (1080.0 * scale) as i32 };
        a.cfg.top_bar = true;
        a.hidden = false;
        a.has_volume = true;
        a.radios.wifi = Some(true);
        a.radios.bluetooth = Some(true);
        a.stats = Some((6, 49));
        let bar_h = (BAR_H * scale).round() as i32;
        let crop_w = (760.0 * scale) as i32;
        let now = crate::usage::now_utc();
        for (theme, light) in [("dark", false), ("light", true)] {
            a.bar = Bar::new(HWND::default(), a.mon.right, scale);
            {
                let b = a.bar.as_mut().unwrap();
                b.app_name = "Visual Studio Code".into();
                b.battery = Some((89, false));
                b.light = light;
            }
            for (sname, style) in [("a_text", 1u8), ("b_bars", 2), ("c_ring", 3)] {
                for state in ["stale", "stale15h"] {
                    a.cfg.usage_style = style;
                    a.usage = crate::usage::fixture(state, now).unwrap();
                    a.render_bar();
                    let (bw, _bh, buf) = a.bar.as_ref().unwrap().snapshot();
                    save(&format!("{theme}_bar_{sname}_{state}"), a.mon.right - crop_w, crop_w, bar_h, bw, &buf);
                }
            }
            a.cfg.usage_style = 1;
            a.pop = Pop::new(HWND::default(), scale);
            for state in ["stale", "stale15h", "nodata"] {
                a.usage = crate::usage::fixture(state, now).unwrap();
                {
                    let p = a.pop.as_mut().unwrap();
                    p.kind = Some(BarAct::Usage);
                    p.tip = true;
                }
                a.render_pop();
                let (_w, h, stride, buf) = a.pop.as_ref().unwrap().demo_snapshot(scale);
                save(&format!("{theme}_tooltip_{state}"), 0, (300.0 * scale) as i32, h, stride, &buf);
            }
        }
        // the Usage tab (always on the black panel)
        a.expanded = true;
        a.sw = Spring::new(EXP_W);
        a.sh = Spring::new(EXP_H);
        a.page = Page::Usage;
        a.snap_tab();
        let (pw, ph) = ((EXP_W * scale) as i32, (EXP_H * scale) as i32);
        for state in ["normal", "stale", "stale15h", "nodata"] {
            a.usage = crate::usage::fixture(state, now).unwrap();
            a.gfx.begin(pw, ph).unwrap();
            let mut hits = Vec::new();
            crate::ui::draw(&a, EXP_W, EXP_H, &mut hits);
            let _ = a.gfx.end();
            let (bw, _bh, buf) = a.gfx.snapshot();
            save(&format!("panel_usage_tab_{state}"), 0, pw, ph, bw, &buf);
        }
    }

    /// U4: the light theme (chip in every state and style, tooltip) and the product split.
    /// PREVIEW_DIR=... cargo test preview::render_usage_u4 -- --ignored
    #[test]
    #[ignore]
    fn render_usage_u4() {
        use crate::bar::{Bar, BarAct, BAR_H};
        use crate::pop::Pop;
        unsafe {
            let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        }
        let dir = std::env::var("PREVIEW_DIR").expect("PREVIEW_DIR");
        let scale = 2.0f32;
        let save = |name: &str, x0: i32, w: i32, h: i32, stride: i32, buf: &[u8]| {
            let mut out = Vec::new();
            out.extend_from_slice(&(w as u32).to_le_bytes());
            out.extend_from_slice(&(h as u32).to_le_bytes());
            for y in 0..h {
                let row = ((y * stride + x0) * 4) as usize;
                out.extend_from_slice(&buf[row..row + (w * 4) as usize]);
            }
            std::fs::write(format!("{dir}/{name}.raw"), out).unwrap();
        };
        let mut a = App::new(HWND::default(), scale).expect("app");
        a.mon = RECT { left: 0, top: 0, right: (1920.0 * scale) as i32, bottom: (1080.0 * scale) as i32 };
        a.cfg.top_bar = true;
        a.hidden = false;
        a.has_volume = true;
        a.radios.wifi = Some(true);
        a.radios.bluetooth = Some(true);
        a.stats = Some((6, 49));
        a.bar = Bar::new(HWND::default(), a.mon.right, scale);
        {
            let b = a.bar.as_mut().unwrap();
            b.app_name = "Visual Studio Code".into();
            b.battery = Some((89, false));
            b.light = true;
        }
        let bar_h = (BAR_H * scale).round() as i32;
        let crop_w = (760.0 * scale) as i32;
        let now = crate::usage::now_utc();
        for (sname, style) in [("a_text", 1u8), ("b_bars", 2), ("c_ring", 3)] {
            for state in ["normal", "close", "crit", "stale"] {
                a.cfg.usage_style = style;
                a.usage = crate::usage::fixture(state, now).unwrap();
                a.render_bar();
                let (bw, _bh, buf) = a.bar.as_ref().unwrap().snapshot();
                save(&format!("light_bar_{sname}_{state}"), a.mon.right - crop_w, crop_w, bar_h, bw, &buf);
            }
        }
        // tooltip, light
        a.cfg.usage_style = 1;
        a.pop = Pop::new(HWND::default(), scale);
        for state in ["normal", "close", "stale"] {
            a.usage = crate::usage::fixture(state, now).unwrap();
            {
                let p = a.pop.as_mut().unwrap();
                p.kind = Some(BarAct::Usage);
                p.tip = true;
            }
            a.render_pop();
            let (_w, h, stride, buf) = a.pop.as_ref().unwrap().demo_snapshot(scale);
            save(&format!("light_tooltip_{state}"), 0, (300.0 * scale) as i32, h, stride, &buf);
        }
        // the Usage tab (the panel has no light variant: it is always black)
        a.expanded = true;
        a.sw = Spring::new(EXP_W);
        a.sh = Spring::new(EXP_H);
        a.page = Page::Usage;
        a.snap_tab();
        let (pw, ph) = ((EXP_W * scale) as i32, (EXP_H * scale) as i32);
        for state in ["normal", "zerosplit", "empty", "stale"] {
            a.usage = crate::usage::fixture(state, now).unwrap();
            a.gfx.begin(pw, ph).unwrap();
            let mut hits = Vec::new();
            crate::ui::draw(&a, EXP_W, EXP_H, &mut hits);
            let _ = a.gfx.end();
            let (bw, _bh, buf) = a.gfx.snapshot();
            save(&format!("panel_usage_tab_{state}"), 0, pw, ph, bw, &buf);
        }
    }

    /// The Claude usage item in every style and state (debug fixtures), the item hovered and
    /// squeezed, its tooltip, and the Usage tab. Debug build only (the fixtures). Tests use
    /// their own scratch data folder (`store::test_root`), never the real settings.
    /// PREVIEW_DIR=... cargo test preview::render_usage -- --ignored
    #[test]
    #[ignore]
    fn render_usage() {
        use crate::bar::{Bar, BarAct, BAR_H};
        use crate::pop::Pop;
        unsafe {
            let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        }
        let dir = std::env::var("PREVIEW_DIR").expect("PREVIEW_DIR");
        let scale = 2.0f32;
        let save = |name: &str, x0: i32, w: i32, h: i32, stride: i32, buf: &[u8]| {
            let mut out = Vec::new();
            out.extend_from_slice(&(w as u32).to_le_bytes());
            out.extend_from_slice(&(h as u32).to_le_bytes());
            for y in 0..h {
                let row = ((y * stride + x0) * 4) as usize;
                out.extend_from_slice(&buf[row..row + (w * 4) as usize]);
            }
            std::fs::write(format!("{dir}/{name}.raw"), out).unwrap();
        };
        let mut a = App::new(HWND::default(), scale).expect("app");
        a.mon = RECT { left: 0, top: 0, right: (1920.0 * scale) as i32, bottom: (1080.0 * scale) as i32 };
        a.cfg.top_bar = true;
        a.hidden = false;
        a.has_volume = true;
        a.volume = 0.6;
        a.radios.wifi = Some(true);
        a.radios.bluetooth = Some(true);
        a.stats = Some((6, 49));
        let new_bar = |a: &mut App| {
            a.bar = Bar::new(HWND::default(), a.mon.right, scale);
            let b = a.bar.as_mut().unwrap();
            b.app_name = "Visual Studio Code".into();
            b.battery = Some((89, false));
            b.light = false;
        };
        new_bar(&mut a);
        let bar_h = (BAR_H * scale).round() as i32;
        // the right-hand part of the bar, where the item sits
        let crop_w = (760.0 * scale) as i32;
        let shot = |a: &App, name: &str| {
            let (bw, _bh, buf) = a.bar.as_ref().unwrap().snapshot();
            save(name, a.mon.right - crop_w, crop_w, bar_h, bw, &buf);
        };
        let now = crate::usage::now_utc();
        for (sname, style) in [("a_text", 1u8), ("b_bars", 2), ("c_ring", 3), ("d_only_when_close", 4)] {
            for state in ["normal", "close", "crit", "stale"] {
                a.cfg.usage_style = style;
                a.usage = crate::usage::fixture(state, now).unwrap();
                a.render_bar();
                shot(&a, &format!("bar_{sname}_{state}"));
            }
        }
        // more states, in the text style
        a.cfg.usage_style = 1;
        for state in ["notstarted", "scoped", "nodata"] {
            a.usage = crate::usage::fixture(state, now).unwrap();
            a.render_bar();
            shot(&a, &format!("bar_a_text_{state}"));
        }
        // hovered
        a.usage = crate::usage::fixture("normal", now).unwrap();
        a.bar.as_mut().unwrap().hot = Some(BarAct::Usage);
        a.render_bar();
        shot(&a, "bar_a_text_hover");
        a.bar.as_mut().unwrap().hot = None;
        // narrower screens: the chip is clipped to the room right of the notch, then left
        // out; the other items never move
        a.cfg.usage_style = 1;
        a.usage = crate::usage::fixture("crit", now).unwrap();
        for width in [1600.0f32, 1520.0, 1440.0, 1400.0, 1366.0, 1280.0] {
            a.mon.right = (width * scale) as i32;
            new_bar(&mut a);
            a.render_bar();
            let (bw, _bh, buf) = a.bar.as_ref().unwrap().snapshot();
            save(&format!("bar_narrow_{width}"), 0, a.mon.right, bar_h, bw, &buf);
        }
        a.mon.right = (1920.0 * scale) as i32;
        new_bar(&mut a);

        // the tooltip
        a.cfg.usage_style = 1;
        a.pop = Pop::new(HWND::default(), scale);
        for state in ["normal", "close", "stale", "notstarted"] {
            a.usage = crate::usage::fixture(state, now).unwrap();
            a.render_bar();
            {
                let p = a.pop.as_mut().unwrap();
                p.kind = Some(BarAct::Usage);
                p.tip = true;
            }
            a.render_pop();
            let (_w, h, stride, buf) = a.pop.as_ref().unwrap().demo_snapshot(scale);
            save(&format!("tooltip_{state}"), 0, (300.0 * scale) as i32, h, stride, &buf);
        }

        // the Usage tab in each state
        a.expanded = true;
        a.sw = Spring::new(EXP_W);
        a.sh = Spring::new(EXP_H);
        a.page = Page::Usage;
        a.snap_tab();
        let (pw, ph) = ((EXP_W * scale) as i32, (EXP_H * scale) as i32);
        for state in ["normal", "close", "crit", "stale", "notstarted", "nodata"] {
            a.usage = crate::usage::fixture(state, now).unwrap();
            a.gfx.begin(pw, ph).unwrap();
            let mut hits = Vec::new();
            crate::ui::draw(&a, EXP_W, EXP_H, &mut hits);
            let _ = a.gfx.end();
            let (bw, _bh, buf) = a.gfx.snapshot();
            save(&format!("panel_usage_tab_{state}"), 0, pw, ph, bw, &buf);
        }
        // with its own button: Games hidden to make room, Usage ticked
        a.cfg.tabs_hidden = vec!["games".into()];
        a.usage = crate::usage::fixture("normal", now).unwrap();
        a.snap_tab();
        a.gfx.begin(pw, ph).unwrap();
        let mut hits = Vec::new();
        crate::ui::draw(&a, EXP_W, EXP_H, &mut hits);
        let _ = a.gfx.end();
        let (bw, _bh, buf) = a.gfx.snapshot();
        save("panel_usage_tab_with_its_tab", 0, pw, ph, bw, &buf);
        a.cfg.tabs_hidden = vec!["usage".into()];
    }
}

/// The state glyph: shape as well as colour tells the states apart.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum DotState {
    /// steady dot
    Idle,
    /// ring: the microphone is in use
    Mic,
    /// red ring: the microphone is muted
    MicMuted,
    /// amber square with a tick: battery low
    Battery,
    /// arc: a focus session runs
    Focus,
}

/// Mic beats battery beats focus beats idle.
pub fn dot_state(mic: bool, muted: bool, battery_low: bool, focus: bool) -> DotState {
    if mic {
        if muted { DotState::MicMuted } else { DotState::Mic }
    } else if battery_low {
        DotState::Battery
    } else if focus {
        DotState::Focus
    } else {
        DotState::Idle
    }
}

/// How far the peeking buddy has risen after `t` seconds: up in 0.25 s, held, down in 0.25 s.
pub fn peek_height(t: f32) -> Option<f32> {
    let ease = |x: f32| x * x * (3.0 - 2.0 * x);
    if t < 0.0 || t >= PEEK_SECS {
        None
    } else if t < 0.25 {
        Some(ease(t / 0.25))
    } else if t < PEEK_SECS - 0.25 {
        Some(1.0)
    } else {
        Some(1.0 - ease((t - (PEEK_SECS - 0.25)) / 0.25))
    }
}

/// Milliseconds until the next peek: 3 to 8 minutes, spread by `seed`.
pub fn peek_delay_ms(seed: u32) -> u32 {
    180_000 + seed.wrapping_mul(2_654_435_761) % 300_000
}

/// Everything the idle glance slot may need to format.
pub struct GlanceIn {
    pub kind: u8,
    pub has_todos: bool,
    pub left: usize,
    pub focus_min: u32,
    pub stats: Option<(u32, u32)>,
    pub meeting: Option<String>,
    pub date: String,
}

/// What the idle glance slot shows and the fixed width it reserves (so numbers never jitter).
/// Kinds: 1 tasks left, 2 focus today, 3 CPU and RAM, 4 next meeting, 5 date.
pub fn glance_text(g: &GlanceIn) -> Option<(String, f32)> {
    match g.kind {
        1 if g.has_todos => Some((format!("{} left", g.left), 64.0)),
        2 => Some((format!("{} min", g.focus_min), 58.0)),
        3 => g.stats.map(|(c, m)| (format!("CPU {c}% RAM {m}%"), 112.0)),
        4 => g.meeting.clone().map(|m| (m, 142.0)),
        5 => Some((g.date.clone(), 76.0)),
        _ => None,
    }
}

/// Cut `s` to at most `max` characters, ending with an ellipsis when it was longer.
pub fn ellipsize(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        s.to_string()
    } else {
        let head: String = s.chars().take(max.saturating_sub(1)).collect();
        format!("{}\u{2026}", head.trim_end())
    }
}

/// "Standup 10:30" (or "Standup 10:30 AM"): `start` is a local epoch in seconds.
pub fn meeting_text(title: &str, start: i64, clock24: bool) -> String {
    let secs = start.rem_euclid(86400);
    let (h, m) = (secs / 3600, secs % 3600 / 60);
    let time = if clock24 {
        format!("{h:02}:{m:02}")
    } else {
        let h12 = match h {
            0 => 12,
            1..=12 => h,
            _ => h - 12,
        };
        format!("{h12}:{m:02} {}", if h < 12 { "AM" } else { "PM" })
    };
    format!("{} {}", ellipsize(title, 11), time)
}

/// The next meeting that starts within `hours` hours from `now` (not one that has begun).
pub fn next_meeting(events: &[crate::cal::Event], now: i64, hours: i64) -> Option<&crate::cal::Event> {
    events.iter().filter(|e| e.start > now && e.start - now <= hours * 3600).min_by_key(|e| e.start)
}

/// "Sun 1 Nov".
pub fn date_text(month: u32, day: u32, wday: u32) -> String {
    const DAYS: [&str; 7] = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];
    const MONTHS: [&str; 12] = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];
    format!("{} {} {}", DAYS[(wday as usize).min(6)], day, MONTHS[(month as usize).clamp(1, 12) - 1])
}

/// How much of the workday [start, end) hours has passed at hh:mm; None outside the workday.
pub fn day_fraction(hh: u32, mm: u32, start: u8, end: u8) -> Option<f32> {
    if end <= start {
        return None;
    }
    let now = hh as u32 * 60 + mm as u32;
    let (s, e) = (start as u32 * 60, end as u32 * 60);
    if now < s || now >= e {
        return None;
    }
    Some((now - s) as f32 / (e - s) as f32)
}

#[cfg(test)]
mod glance_tests {
    use super::*;

    fn g(kind: u8) -> GlanceIn {
        GlanceIn { kind, has_todos: true, left: 3, focus_min: 42, stats: Some((12, 63)), meeting: Some("Standup 10:30".into()), date: "Sun 1 Nov".into() }
    }

    #[test]
    fn formats_each_glance() {
        assert_eq!(glance_text(&g(1)).map(|x| x.0), Some("3 left".to_string()));
        assert_eq!(glance_text(&GlanceIn { has_todos: false, ..g(1) }), None);
        assert_eq!(glance_text(&g(2)).map(|x| x.0), Some("42 min".to_string()));
        assert_eq!(glance_text(&g(3)).map(|x| x.0), Some("CPU 12% RAM 63%".to_string()));
        assert_eq!(glance_text(&GlanceIn { stats: None, ..g(3) }), None);
        assert_eq!(glance_text(&g(4)).map(|x| x.0), Some("Standup 10:30".to_string()));
        assert_eq!(glance_text(&GlanceIn { meeting: None, ..g(4) }), None);
        assert_eq!(glance_text(&g(5)).map(|x| x.0), Some("Sun 1 Nov".to_string()));
        assert_eq!(glance_text(&g(0)), None);
    }

    #[test]
    fn long_meeting_names_are_truncated() {
        assert_eq!(ellipsize("Quarterly planning review", 11), "Quarterly\u{2026}");
        assert_eq!(ellipsize("Standup", 11), "Standup");
        assert_eq!(meeting_text("Quarterly planning review", 10 * 3600 + 30 * 60, true), "Quarterly\u{2026} 10:30");
        assert_eq!(meeting_text("Standup", 15 * 3600 + 5 * 60, false), "Standup 3:05 PM");
        assert_eq!(meeting_text("Sync", 0, false), "Sync 12:00 AM");
    }

    #[test]
    fn picks_the_next_meeting_within_the_window() {
        let ev = |t: i64, s: &str| crate::cal::Event { start: t, title: s.into(), link: None };
        let events = vec![ev(100, "past"), ev(3 * 3600 + 500, "far"), ev(2 * 3600, "soon"), ev(3600, "first")];
        assert_eq!(next_meeting(&events, 200, 3).map(|e| e.title.as_str()), Some("first"));
        assert_eq!(next_meeting(&events, 200, 3).map(|e| e.start), Some(3600));
        assert!(next_meeting(&events[1..2], 200, 1).is_none());
        assert!(next_meeting(&[], 0, 3).is_none());
    }

    #[test]
    fn state_dot_priority_and_peek_timing() {
        assert_eq!(dot_state(false, false, false, false), DotState::Idle);
        assert_eq!(dot_state(false, false, false, true), DotState::Focus);
        assert_eq!(dot_state(false, false, true, true), DotState::Battery);
        assert_eq!(dot_state(true, false, true, true), DotState::Mic);
        assert_eq!(dot_state(true, true, false, false), DotState::MicMuted);
        assert_eq!(peek_height(0.0), Some(0.0));
        assert_eq!(peek_height(0.7), Some(1.0));
        assert!(peek_height(1.4).is_some_and(|k| k < 0.5));
        assert_eq!(peek_height(1.5), None);
        for s in [0u32, 1, 86_399_999, 12_345_678] {
            assert!((180_000..480_000).contains(&peek_delay_ms(s)));
        }
    }

    #[test]
    fn date_and_day_progress() {
        assert_eq!(date_text(11, 1, 0), "Sun 1 Nov");
        assert_eq!(day_fraction(9, 0, 9, 18), Some(0.0));
        assert_eq!(day_fraction(13, 30, 9, 18), Some(0.5));
        assert_eq!(day_fraction(8, 59, 9, 18), None);
        assert_eq!(day_fraction(18, 0, 9, 18), None);
        assert_eq!(day_fraction(10, 0, 18, 9), None);
    }
}

#[cfg(test)]
mod fav_reorder_tests {
    use super::*;

    const TOP: f32 = crate::ui::CONTENT_Y + crate::ui::RADIO_LIST_Y;
    const P: f32 = crate::ui::RADIO_PITCH;

    #[test]
    fn move_item_moves_one_and_keeps_the_rest_in_order() {
        let v0: Vec<u32> = (0..6).collect();
        let mv = |i, j| {
            let mut v = v0.clone();
            move_item(&mut v, i, j);
            v
        };
        assert_eq!(mv(5, 0), [5, 0, 1, 2, 3, 4], "last to first");
        assert_eq!(mv(0, 5), [1, 2, 3, 4, 5, 0], "first to last");
        assert_eq!(mv(1, 3), [0, 2, 3, 1, 4, 5], "down");
        assert_eq!(mv(4, 2), [0, 1, 4, 2, 3, 5], "up");
        assert_eq!(mv(2, 2), v0, "same place");
        assert_eq!(mv(9, 0), v0, "out of range: nothing");
        assert_eq!(mv(0, 99), [1, 2, 3, 4, 5, 0], "past the end lands last");
    }

    #[test]
    fn slots_open_a_gap_where_the_row_lands() {
        assert_eq!(fav_slots(5, 4, 0), [1.0, 2.0, 3.0, 4.0, 0.0]);
        assert_eq!(fav_slots(5, 0, 4), [4.0, 0.0, 1.0, 2.0, 3.0]);
        assert_eq!(fav_slots(5, 2, 2), [0.0, 1.0, 2.0, 3.0, 4.0]);
        // for every move, the slots are a permutation that matches the dropped order
        for n in 1..7 {
            for from in 0..n {
                for to in 0..n {
                    let slots = fav_slots(n, from, to);
                    let mut by_slot: Vec<usize> = (0..n).collect();
                    by_slot.sort_by(|a, b| slots[*a].partial_cmp(&slots[*b]).unwrap());
                    let mut moved: Vec<usize> = (0..n).collect();
                    move_item(&mut moved, from, to);
                    assert_eq!(by_slot, moved, "n {n}, {from} -> {to}");
                }
            }
        }
    }

    #[test]
    fn drop_index_follows_the_pointer_and_the_scroll() {
        let n = 12;
        assert_eq!(fav_drop_index(TOP, TOP, P, 0, n), 0);
        assert_eq!(fav_drop_index(TOP + 14.0, TOP, P, 0, n), 0, "under half a row: same slot");
        assert_eq!(fav_drop_index(TOP + 15.0, TOP, P, 0, n), 1, "past half a row: the next");
        assert_eq!(fav_drop_index(TOP + 2.0 * P, TOP, P, 0, n), 2);
        // scrolled down 8 rows: the first row shown is the 9th favorite
        assert_eq!(fav_drop_index(TOP, TOP, P, 8, n), 8);
        assert_eq!(fav_drop_index(TOP + 3.0 * P, TOP, P, 8, n), 11, "the last row");
        assert_eq!(fav_drop_index(TOP + 9.0 * P, TOP, P, 8, n), 11, "never past the end");
        assert_eq!(fav_drop_index(TOP - 5.0 * P, TOP, P, 0, n), 0, "never before the start");
        // the dragged row follows the pointer but stays on the rows shown
        assert_eq!(fav_row_top(TOP + 40.0, 10.0, TOP, P, 4), TOP + 30.0);
        assert_eq!(fav_row_top(0.0, 10.0, TOP, P, 4), TOP, "clamped at the top");
        assert_eq!(fav_row_top(900.0, 10.0, TOP, P, 4), TOP + 3.0 * P, "clamped at the last row");
        assert_eq!(fav_row_top(900.0, 10.0, TOP, P, 2), TOP + P, "a short list: its last row");
    }

    #[test]
    fn auto_scroll_is_faster_nearer_the_edge() {
        let (top, bottom) = (TOP, TOP + 4.0 * P);
        assert_eq!(fav_autoscroll(top + 2.0 * P, top, bottom), None, "the middle doesn't scroll");
        assert_eq!(fav_autoscroll(top + 24.0, top, bottom), None, "the zone is 24 px");
        assert_eq!(fav_autoscroll(top, top, bottom), Some((false, 70)), "at the top edge: up, fastest");
        assert_eq!(fav_autoscroll(top - 40.0, top, bottom), Some((false, 70)), "past the edge: fastest");
        assert_eq!(fav_autoscroll(bottom, top, bottom), Some((true, 70)), "at the bottom edge: down");
        assert_eq!(fav_autoscroll(bottom + 50.0, top, bottom), Some((true, 70)));
        let mut last = 0;
        for d in [0.0, 6.0, 12.0, 18.0, 23.5] {
            let (down, ms) = fav_autoscroll(bottom - d, top, bottom).unwrap();
            assert!(down);
            assert!(ms > last || d == 0.0, "{d} px from the edge: {ms} ms per row");
            assert_eq!(fav_autoscroll(top + d, top, bottom), Some((false, ms)), "both edges alike");
            last = ms;
        }
        assert!(last <= 320);
    }

    #[test]
    fn a_grip_click_is_not_a_drag() {
        assert!(!grip_drag_starts(10.0, 10.0, 10.0, 10.0));
        assert!(!grip_drag_starts(10.0, 10.0, 13.0, 10.0));
        assert!(!grip_drag_starts(10.0, 10.0, 10.0, 14.0), "exactly 4 px is still a click");
        assert!(grip_drag_starts(10.0, 10.0, 10.0, 14.5));
        assert!(grip_drag_starts(10.0, 10.0, 13.0, 13.0), "diagonal, 4.2 px");
    }

    #[test]
    fn cancel_keeps_the_order_and_a_drop_moves_the_row() {
        let d = FavDrag { from: 4, to: 0, grab: 8.0, y: TOP };
        let mut v: Vec<u32> = (0..6).collect();
        assert!(!fav_commit(&mut v, d, false), "Esc or a lost capture: nothing to save");
        assert_eq!(v, [0, 1, 2, 3, 4, 5]);
        assert!(!fav_commit(&mut v, FavDrag { to: 4, ..d }, true), "dropped where it started");
        assert_eq!(v, [0, 1, 2, 3, 4, 5]);
        assert!(!fav_commit(&mut v, FavDrag { from: 9, ..d }, true), "a stale index changes nothing");
        assert!(fav_commit(&mut v, d, true));
        assert_eq!(v, [4, 0, 1, 2, 3, 5]);
    }

    #[test]
    fn the_playing_marker_moves_with_its_station() {
        let st = |i: usize| crate::tuner::Station {
            uuid: format!("u{i}"),
            name: format!("Station {i}"),
            url: format!("https://s{i}.example/live"),
            ..Default::default()
        };
        let mut rad = RadioUi { list: RList::Favs, favs: (0..6).map(st).collect(), ..Default::default() };
        rad.now = Some(st(1));
        rad.status = RStatus::Playing;
        assert!(fav_commit(&mut rad.favs, FavDrag { from: 1, to: 5, grab: 0.0, y: 0.0 }, true));
        let marked: Vec<usize> = rad.view().iter().enumerate().filter(|(_, s)| rad.is_now(s)).map(|(i, _)| i).collect();
        assert_eq!(marked, [5], "the marker is on the moved row, at its new place");
        assert_eq!(rad.status, RStatus::Playing, "playback is untouched");
    }

    #[test]
    fn rows_slide_in_about_120_ms() {
        let t0 = Instant::now();
        let s = FavSlide { from: vec![0.0, 1.0], to: vec![1.0, 0.0], t0 };
        assert_eq!(s.at(0, t0), 0.0);
        let mid = s.at(0, t0 + std::time::Duration::from_millis(60));
        assert!(mid > 0.5 && mid < 1.0, "eased, past half way at half time: {mid}");
        assert!(!s.done(t0 + std::time::Duration::from_millis(100)));
        let end = t0 + std::time::Duration::from_millis(120);
        assert!(s.done(end));
        assert_eq!((s.at(0, end), s.at(1, end)), (1.0, 0.0));
        assert_eq!(s.at(7, end), 7.0, "a row the slide doesn't know stays in its plain place");
    }
}
