//! The top bar: a thin full-width strip that the notch
//! hangs from. Left: name of the app you are in. Right: Wi-Fi, Bluetooth,
//! volume, battery and the date/time. Redrawn only on events (foreground change,
//! radio change, once a minute), never on a fast timer.

use windows::Win32::Foundation::*;
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::WindowsAndMessaging::*;

use crate::app::*;
use crate::gfx::*;
use crate::sys;

pub const BAR_H: f32 = 30.0;

/// Colours for the dark and light variants. The notch itself stays black.
#[derive(Clone, Copy)]
pub(crate) struct Theme {
    pub bg: Color,
    pub line: Color,
    pub t1: Color,
    pub t2: Color,
    pub hover: Color,
}

pub(crate) fn theme(light: bool) -> Theme {
    if light {
        Theme {
            bg: Color(0.96, 0.96, 0.97, 0.66),
            line: Color(0.0, 0.0, 0.0, 0.14),
            t1: Color(0.07, 0.07, 0.08, 0.96),
            t2: Color(0.07, 0.07, 0.08, 0.50),
            hover: Color(0.0, 0.0, 0.0, 0.10),
        }
    } else {
        Theme {
            bg: Color(0.05, 0.05, 0.06, 0.62),
            line: Color(1.0, 1.0, 1.0, 0.10),
            t1: Color::white(0.96),
            t2: Color::white(0.55),
            hover: Color::white(0.16),
        }
    }
}
const WM_MOUSELEAVE: u32 = 0x02A3;

#[derive(Clone, Copy, PartialEq)]
pub enum BarAct {
    Wifi,
    Bluetooth,
    Volume,
    Brightness,
    Battery,
    Clock,
    /// The Claude usage item: hover for the tooltip, click for the Usage tab.
    Usage,
}

pub struct Bar {
    pub hwnd: HWND,
    gfx: Gfx,
    pub hits: Vec<(Rect, BarAct)>,
    /// left edge of the leftmost right-side item (stats included): buddy and scenes stay left of it
    pub left_x: f32,
    pub hot: Option<BarAct>,
    tracking: bool,
    pub app_name: String,
    pub battery: Option<(u8, bool)>,
    pub light: bool,
}

impl Bar {
    #[cfg(test)]
    pub fn snapshot(&self) -> (i32, i32, Vec<u8>) {
        self.gfx.snapshot()
    }

    pub fn new(hwnd: HWND, mon_w_px: i32, scale: f32) -> Option<Bar> {
        let gfx = Gfx::new(mon_w_px.max(200), (BAR_H * scale).ceil() as i32 + 2, scale).ok()?;
        Some(Bar {
            hwnd,
            gfx,
            hits: Vec::new(),
            left_x: f32::MAX,
            hot: None,
            tracking: false,
            app_name: String::new(),
            battery: None,
            light: sys::light_theme(),
        })
    }
}

const DAYS: [&str; 7] = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];
const MONTHS: [&str; 12] = [
    "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
];

impl App {
    pub fn is_bar(&self, h: HWND) -> bool {
        self.bar.as_ref().map(|b| b.hwnd == h).unwrap_or(false)
    }

    /// Fade the top bar window (0..1).
    pub fn set_bar_alpha(&self, a: f32) {
        if let Some(b) = &self.bar {
            b.gfx.set_alpha(b.hwnd, a);
        }
    }

    pub fn bar_visible(&self) -> bool {
        self.cfg.top_bar && !self.hidden
    }

    pub fn rebuild_bar(&mut self) {
        let Some(old) = self.bar.take() else { return };
        let w = self.mon.right - self.mon.left;
        let mut nb = Bar::new(old.hwnd, w, self.scale);
        if let Some(nb) = nb.as_mut() {
            nb.app_name = old.app_name;
            nb.battery = old.battery;
            nb.light = old.light;
        }
        self.bar = nb;
    }

    /// Show/hide the bar window to match settings, then repaint it.
    pub fn sync_bar(&mut self) {
        let vis = self.bar_visible();
        if let Some(b) = &self.bar {
            unsafe {
                let _ = ShowWindow(b.hwnd, if vis { SW_SHOWNOACTIVATE } else { SW_HIDE });
            }
        }
        if vis {
            self.refresh_bar_data();
            self.render_bar();
            self.raise_windows();
        }
        self.sync_buddy();
    }

    /// Keep both windows topmost, the notch above the bar.
    pub fn raise_windows(&self) {
        unsafe {
            let flags = SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE;
            if let Some(b) = &self.bar {
                let _ = SetWindowPos(b.hwnd, Some(HWND_TOPMOST), 0, 0, 0, 0, flags);
            }
            if let Some(st) = &self.stage {
                if st.active {
                    let _ = SetWindowPos(st.hwnd, Some(HWND_TOPMOST), 0, 0, 0, 0, flags);
                }
            }
            if let Some(bd) = &self.buddy {
                if bd.shown && !self.scene_active() {
                    let _ = SetWindowPos(bd.hwnd, Some(HWND_TOPMOST), 0, 0, 0, 0, flags);
                }
            }
            if let Some(p) = &self.pop {
                if p.kind.is_some() {
                    let _ = SetWindowPos(p.hwnd, Some(HWND_TOPMOST), 0, 0, 0, 0, flags);
                }
            }
            let _ = SetWindowPos(self.hwnd, Some(HWND_TOPMOST), 0, 0, 0, 0, flags);
        }
    }

    /// Refresh the cheap-to-read values (called on events and once a minute).
    pub fn refresh_bar_data(&mut self) {
        self.read_volume();
        let _ = self.radio.tx.send(crate::radio::Req::Refresh);
        let batt = sys::battery();
        let light = sys::light_theme();
        let fg = sys::foreground_app_name(&[self.hwnd]);
        if let Some((pct, charging)) = batt {
            self.buddy_battery(pct, charging);
        }
        if let Some(b) = self.bar.as_mut() {
            b.battery = batt;
            b.light = light;
            if let Some(n) = fg {
                b.app_name = n;
            }
        }
    }

    /// Windows switched light/dark (or another system setting changed).
    pub fn on_theme_change(&mut self) {
        if !self.bar_visible() {
            return;
        }
        let light = sys::light_theme();
        let changed = self.bar.as_ref().map(|b| b.light != light).unwrap_or(false);
        if changed {
            if let Some(b) = self.bar.as_mut() {
                b.light = light;
            }
            self.render_bar();
        }
    }

    pub fn on_bar_foreground(&mut self) {
        if !self.bar_visible() {
            return;
        }
        let bh = self.bar.as_ref().map(|b| b.hwnd);
        let mut skip = vec![self.hwnd];
        skip.extend(bh);
        if let Some(n) = sys::foreground_app_name(&skip) {
            if let Some(b) = self.bar.as_mut() {
                if b.app_name == n {
                    return;
                }
                b.app_name = n;
            }
            self.render_bar();
        }
    }

    pub fn render_bar(&mut self) {
        draw_window(self, "bar", Self::draw_bar, |a| a.bar.as_mut().is_some_and(|b| b.gfx.recreate()));
    }

    fn draw_bar(&mut self) -> Result<(), Lost> {
        if !self.bar_visible() {
            return Ok(());
        }
        let scale = self.scale;
        let mon_w = self.mon.right - self.mon.left;
        let (pw, ph) = (mon_w, (BAR_H * scale).round() as i32);
        let w = pw as f32 / scale;
        let (wifi, bt) = (self.radios.wifi, self.radios.bluetooth);
        let (vol, muted, has_vol) = (self.volume, self.muted, self.has_volume);
        let clock24 = self.cfg.clock_24h;
        let clock_style = self.cfg.clock_style;
        let stats = self.stats;
        let usage_view = crate::usage::bar_view(&self.usage, self.cfg.usage_style, self.cfg.usage_warn, self.cfg.usage_crit, crate::usage::now_utc(), self.cfg.usage_bar_models);
        let accent = self.accent;
        let active = self.pop_kind();
        // connecting: the icon breathes while a Wi-Fi / Bluetooth attempt is running
        let wifi_busy = sys::WIFI.lock().map(|w| w.busy.is_some()).unwrap_or(false);
        let bt_busy = self.bt_busy.is_some();
        let pulse = 0.62 + 0.38 * (self.link_phase as f32 * 0.42).sin();
        let Some(bar) = self.bar.as_mut() else { return Ok(()) };
        let g = &bar.gfx;
        let f = &g.fonts;
        let is_hot = |a: BarAct| bar.hot == Some(a) || active == Some(a);
        g.begin_frame(pw, ph)?;
        let mut hits: Vec<(Rect, BarAct)> = Vec::new();
        let th = theme(bar.light);
        g.fill_rrect(Rect::new(0.0, 0.0, w, BAR_H), 0.0, th.bg);
        g.fill_rrect(Rect::new(0.0, BAR_H - 1.0, w, 1.0), 0.0, th.line);

        // left: app name (kept clear of the notch in the middle)
        let name_w = (w / 2.0 - 170.0).max(40.0);
        g.text(
            &bar.app_name,
            Rect::new(14.0, 0.0, name_w, BAR_H),
            &f.menu,
            th.t1,
            Align::Left,
        );

        // right: laid out right-to-left
        let (_, mo, day, wd, hh, mm, _, _) = sys::local_time();
        let time = if clock24 {
            format!("{:02}:{:02}", hh, mm)
        } else {
            let h12 = match hh % 12 {
                0 => 12,
                n => n,
            };
            format!("{}:{:02} {}", h12, mm, if hh < 12 { "AM" } else { "PM" })
        };
        let clock = format!(
            "{} {} {}  {}",
            DAYS[(wd % 7) as usize],
            day,
            MONTHS[((mo.max(1) - 1) % 12) as usize],
            time
        );
        let mut x = w - 10.0;
        let item_y = 4.0;
        let item_h = BAR_H - 8.0;
        let mut item = |width: f32| {
            x -= width;
            Rect::new(x, item_y, width, item_h)
        };

        let r = item(if clock24 { 128.0 } else { 148.0 });
        draw_hover(g, th.hover, r, is_hot(BarAct::Clock));
        match clock_style {
            1 | 2 => {
                // date on the left, an analog or binary clock on the right
                let date = format!("{} {} {}", DAYS[(wd % 7) as usize], day, MONTHS[((mo.max(1) - 1) % 12) as usize]);
                g.text(&date, Rect::new(r.x, r.y, r.w - 34.0, r.h), &f.small, th.t1, Align::Right);
                let (cx, cy) = (r.x + r.w - 15.0, r.y + r.h / 2.0);
                if clock_style == 1 {
                    g.fill_circle(cx, cy, 10.0, th.t1.fade(0.14));
                    g.fill_circle(cx, cy, 9.0, th.bg);
                    let a_h = ((hh % 12) as f32 + mm as f32 / 60.0) * std::f32::consts::TAU / 12.0;
                    let a_m = mm as f32 * std::f32::consts::TAU / 60.0;
                    g.line((cx, cy), (cx + a_h.sin() * 5.0, cy - a_h.cos() * 5.0), 1.8, th.t1);
                    g.line((cx, cy), (cx + a_m.sin() * 7.5, cy - a_m.cos() * 7.5), 1.2, accent);
                    g.fill_circle(cx, cy, 1.2, th.t1);
                } else {
                    // binary-coded decimal: columns are tens/ones of hours and minutes
                    let digits = [hh / 10, hh % 10, mm / 10, mm % 10];
                    for (c, d) in digits.iter().enumerate() {
                        for bit in 0..4u32 {
                            let on = (d >> (3 - bit)) & 1 == 1;
                            let col = if on { accent } else { th.t1.fade(0.16) };
                            g.fill_circle(cx - 9.0 + c as f32 * 6.0, cy - 7.5 + bit as f32 * 5.0, 1.9, col);
                        }
                    }
                }
            }
            3 => {
                // hours until Friday 00:00
                let days = (5 + 7 - wd % 7) % 7;
                let text = if wd % 7 == 5 {
                    "It's Friday!".to_string()
                } else {
                    let left = days * 1440 - (hh * 60 + mm);
                    format!("{}d {}h to Friday", left / 1440, (left % 1440) / 60)
                };
                g.text(&text, r, &f.small, th.t1, Align::Center);
            }
            _ => g.text(&clock, r, &f.small, th.t1, Align::Center),
        }
        hits.push((r, BarAct::Clock));

        if let Some((pct, charging)) = bar.battery {
            let r = item(66.0);
            draw_hover(g, th.hover, r, is_hot(BarAct::Battery));
            let col = if charging {
                Color(0.45, 0.85, 0.5, 1.0)
            } else if pct <= 20 {
                Color(1.0, 0.45, 0.4, 1.0)
            } else {
                th.t1
            };
            g.icon('\u{E83F}', Rect::new(r.x + 4.0, r.y, 20.0, r.h), &f.icon14, col);
            g.text(
                &format!("{}%", pct),
                Rect::new(r.x + 24.0, r.y, 40.0, r.h),
                &f.small,
                th.t1,
                Align::Left,
            );
            hits.push((r, BarAct::Battery));
        }

        if has_vol {
            let r = item(30.0);
            draw_hover(g, th.hover, r, is_hot(BarAct::Volume));
            let glyph = if muted || vol <= 0.001 { '\u{E74F}' } else { '\u{E767}' };
            g.icon(glyph, r, &f.icon14, th.t1);
            hits.push((r, BarAct::Volume));
        }

        {
            // always shown: the slider works even if Windows would not tell us the
            // current level (we can still set it)
            let r = item(30.0);
            draw_hover(g, th.hover, r, is_hot(BarAct::Brightness));
            g.icon('\u{E706}', r, &f.icon14, th.t1);
            hits.push((r, BarAct::Brightness));
        }

        for (state, glyph, act) in [
            (bt, '\u{E702}', BarAct::Bluetooth),
            (wifi, '\u{E701}', BarAct::Wifi),
        ] {
            if state.is_none() {
                continue;
            }
            let r = item(30.0);
            draw_hover(g, th.hover, r, is_hot(act));
            let mut col = if state == Some(true) { accent } else { th.t2 };
            let busy = match act {
                BarAct::Wifi => wifi_busy,
                _ => bt_busy,
            };
            if busy {
                col = Color(accent.0, accent.1, accent.2, pulse);
            }
            g.icon(glyph, r, &f.icon14, col);
            hits.push((r, act));
        }

        if let Some((cpu, mem)) = stats {
            // read-out only: not clickable, so it is not in `hits`
            let r = item(118.0);
            g.text(&format!("CPU {cpu}%  RAM {mem}%"), r, &f.small, th.t2, Align::Center);
        }

        // Claude usage, left of CPU / RAM. It only takes the room right of the notch, so it
        // never pushes another item off; when that room is short it uses a shorter form
        // ("! 5h 93% · 20m", "! 5h 93%", "! 93%"), and below the shortest it is left out.
        if let Some(full) = &usage_view {
            let room = x - USAGE_GAP - (w / 2.0 + NOTCH_CLEAR);
            if let Some(v) = crate::usage::fit(full, room, |v| usage_width(g, v)) {
                let cw = usage_width(g, &v);
                let r = Rect::new(x - USAGE_GAP - cw, item_y + 1.0, cw, item_h - 2.0);
                draw_usage(g, &v, r, bar.hot == Some(BarAct::Usage), bar.light);
                hits.push((r, BarAct::Usage));
                x = r.x;
            }
        }
        bar.left_x = x;

        g.end_frame()?;
        bar.hits = hits;
        let _ = g.present(bar.hwnd, self.mon.left, self.mon.top, pw, ph);
        Ok(())
    }

    // ------------------------------------------------------------- input --

    pub fn bar_msg(&mut self, hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
        let lo = (lp.0 & 0xffff) as i16 as i32;
        let hi = ((lp.0 >> 16) & 0xffff) as i16 as i32;
        match msg {
            WM_MOUSEMOVE => {
                let s = self.scale;
                let (px, py) = (lo as f32 / s, hi as f32 / s);
                let mut hot = None;
                if let Some(b) = self.bar.as_mut() {
                    hot = b.hits.iter().find(|(r, _)| r.contains(px, py)).map(|h| h.1);
                    if !b.tracking {
                        let mut t = TRACKMOUSEEVENT {
                            cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                            dwFlags: TME_LEAVE,
                            hwndTrack: hwnd,
                            dwHoverTime: 0,
                        };
                        unsafe {
                            if TrackMouseEvent(&mut t).is_ok() {
                                b.tracking = true;
                            }
                        }
                    }
                }
                self.set_bar_hot(hot);
                self.buddy_pointer(px);
                LRESULT(0)
            }
            m if m == WM_MOUSELEAVE => {
                if let Some(b) = self.bar.as_mut() {
                    b.tracking = false;
                }
                self.set_bar_hot(None);
                LRESULT(0)
            }
            WM_LBUTTONUP => {
                let s = self.scale;
                let (px, py) = (lo as f32 / s, hi as f32 / s);
                if self.buddy_click(px, py) {
                    return LRESULT(0);
                }
                let hit = self
                    .bar
                    .as_ref()
                    .and_then(|b| b.hits.iter().find(|(r, _)| r.contains(px, py)).copied());
                if let Some((r, act)) = hit {
                    let anchor = self.mon.left + (r.cx() * self.scale).round() as i32;
                    self.bar_click(act, anchor);
                }
                LRESULT(0)
            }
            WM_MOUSEACTIVATE => LRESULT(MA_NOACTIVATE as isize),
            _ => unsafe { DefWindowProcW(hwnd, msg, wp, lp) },
        }
    }

    fn set_bar_hot(&mut self, hot: Option<BarAct>) {
        let changed = match self.bar.as_mut() {
            Some(b) if b.hot != hot => {
                b.hot = hot;
                true
            }
            _ => false,
        };
        if changed {
            self.render_bar();
            self.bar_hover_changed(hot);
        }
    }

    /// Screen x of the centre of a bar item (for placing a dropdown or tooltip).
    pub fn bar_anchor(&self, act: BarAct) -> Option<i32> {
        let b = self.bar.as_ref()?;
        let r = b.hits.iter().find(|(_, a)| *a == act)?.0;
        Some(self.mon.left + (r.cx() * self.scale).round() as i32)
    }

    fn bar_click(&mut self, act: BarAct, anchor: i32) {
        if act == BarAct::Usage {
            self.open_usage_page();
            return;
        }
        self.open_pop(act, anchor);
    }
}

// ------------------------------------------------------------ usage item --

/// Room kept free on each side of the screen's centre for the notch (the app name keeps the
/// same distance on the left).
const NOTCH_CLEAR: f32 = 170.0;
/// Gap between the usage chip and the item to its right.
const USAGE_GAP: f32 = 6.0;
const CHIP_PAD: f32 = 8.0;
const MINI_BAR_W: f32 = 36.0;
const MINI_BAR_H: f32 = 6.0;
const RING_D: f32 = 16.0;
/// Style c: between a ring and its text, and between one limit and the next.
const RING_TEXT_GAP: f32 = 5.0;
const RING_GAP: f32 = 10.0;

// Colours from the design board. Blue and amber only, plus a symbol: no red / green.
const U_TEXT: Color = Color::rgb(0xe6, 0xe8, 0xec);
const U_CHIP: Color = Color::rgb(0x2f, 0x34, 0x40);
const U_FILL: Color = Color::rgb(0x5b, 0x9b, 0xff);
const U_TRACK: Color = Color::rgb(0x34, 0x39, 0x44);
/// The ring's track: lighter than the bar track, or it vanishes on the chip (design board).
const U_RING_TRACK: Color = Color::rgb(0x44, 0x4a, 0x57);
const U_AMBER: Color = Color::rgb(0xf2, 0xa9, 0x3b);
const U_CLOSE_CHIP: Color = Color::rgb(0x3a, 0x2f, 0x1c);
const U_CRIT_TEXT: Color = Color::rgb(0x1b, 0x13, 0x00);
const U_STALE_TEXT: Color = Color::rgb(0x8a, 0x90, 0x9c);
const U_STALE_CHIP: Color = Color::rgb(0x26, 0x29, 0x30);

// Light theme (Windows light mode): light chips with dark text; amber text gets darker to
// read on light (6.4:1), the critical chip keeps its amber fill with dark text. Every text
// pair is at least 4.5:1 (docs/results/usage-U4.md).
const L_TEXT: Color = Color::rgb(0x1f, 0x23, 0x28);
const L_CHIP: Color = Color::rgb(0xdf, 0xe3, 0xea);
const L_FILL: Color = Color::rgb(0x3d, 0x7b, 0xe0);
const L_TRACK: Color = Color::rgb(0xc4, 0xca, 0xd3);
const L_RING_TRACK: Color = Color::rgb(0xb5, 0xbc, 0xc7);
const L_AMBER_TEXT: Color = Color::rgb(0x7a, 0x4a, 0x00);
const L_CLOSE_CHIP: Color = Color::rgb(0xfb, 0xec, 0xd2);
const L_STALE_TEXT: Color = Color::rgb(0x5b, 0x62, 0x70);
const L_STALE_CHIP: Color = Color::rgb(0xe9, 0xec, 0xf0);

/// The chip's colours for the bar's theme.
struct ChipPalette {
    fill: Color,
    track: Color,
    ring_track: Color,
    stale_fill: Color,
}

fn chip_palette(light: bool) -> ChipPalette {
    if light {
        ChipPalette { fill: L_FILL, track: L_TRACK, ring_track: L_RING_TRACK, stale_fill: L_STALE_TEXT }
    } else {
        ChipPalette { fill: U_FILL, track: U_TRACK, ring_track: U_RING_TRACK, stale_fill: U_STALE_TEXT }
    }
}

/// (text colour, chip colour) for a state. Stale wins over the level.
pub(crate) fn usage_colors(v: &crate::usage::BarView, light: bool) -> (Color, Color) {
    use crate::usage::Level;
    // the ring style marks each limit on its own: the chip stays the normal one
    let level = if matches!(v.shape, crate::usage::Shape::Rings(_)) && v.level == Level::Close { Level::Normal } else { v.level };
    match (v.stale, level, light) {
        (true, _, false) => (U_STALE_TEXT, U_STALE_CHIP),
        (true, _, true) => (L_STALE_TEXT, L_STALE_CHIP),
        (_, Level::Normal, false) => (U_TEXT, U_CHIP),
        (_, Level::Normal, true) => (L_TEXT, L_CHIP),
        (_, Level::Close, false) => (U_AMBER, U_CLOSE_CHIP),
        (_, Level::Close, true) => (L_AMBER_TEXT, L_CLOSE_CHIP),
        (_, Level::Crit, _) => (U_CRIT_TEXT, U_AMBER),
    }
}

fn usage_font<'a>(g: &'a Gfx, v: &crate::usage::BarView) -> &'a Font {
    if v.stale {
        &g.fonts.small_italic
    } else if v.level == crate::usage::Level::Crit {
        &g.fonts.small_bold
    } else {
        &g.fonts.small
    }
}

/// The chip's natural width.
fn usage_width(g: &Gfx, v: &crate::usage::BarView) -> f32 {
    use crate::usage::Shape;
    let f = usage_font(g, v);
    let tw = |s: &str| g.text_width(s, f);
    let inner = match &v.shape {
        Shape::Text => tw(&v.label()),
        Shape::Rings(items) => {
            let each: f32 = items.iter().map(|i| RING_D + RING_TEXT_GAP + tw(&i.text)).sum();
            each + RING_GAP * (items.len().max(1) - 1) as f32 + tw(&v.suffix)
        }
        Shape::Bars(bars) => {
            let each: f32 = bars.iter().map(|(name, ..)| tw(name) + 4.0 + MINI_BAR_W).sum();
            tw(&v.prefix) + each + 8.0 * (bars.len().max(1) - 1) as f32 + tw(&v.suffix)
        }
    };
    (inner + 2.0 * CHIP_PAD).ceil()
}

/// Paint the chip into `r` (its natural width, from `usage_width`).
fn draw_usage(g: &Gfx, v: &crate::usage::BarView, r: Rect, hot: bool, light: bool) {
    use crate::usage::Shape;
    let (fg, chip) = usage_colors(v, light);
    let pal = chip_palette(light);
    let f = usage_font(g, v);
    g.fill_rrect(r, 5.0, chip);
    if hot {
        g.fill_rrect(r, 5.0, if light { Color(0.0, 0.0, 0.0, 0.06) } else { Color::white(0.08) });
    }
    let inner = Rect::new(r.x + CHIP_PAD, r.y, (r.w - 2.0 * CHIP_PAD).max(0.0), r.h);
    g.clipped(inner, || match &v.shape {
        Shape::Text => g.text(&v.label(), inner, f, fg, Align::Left),
        Shape::Rings(items) => {
            // each limit: its ring, then its text; amber where that limit is at warn or over
            let warm_text = if light { L_AMBER_TEXT } else { U_AMBER };
            let mut x = inner.x;
            for (i, it) in items.iter().enumerate() {
                if i > 0 {
                    x += RING_GAP;
                }
                let (cx, cy) = (x + RING_D / 2.0, inner.cy());
                let ring = if v.stale { pal.stale_fill } else if it.warm { U_AMBER } else { pal.fill };
                g.stroke_arc(cx, cy, 6.0, 1.0, 2.5, pal.ring_track);
                if it.frac > 0.0 {
                    g.stroke_arc(cx, cy, 6.0, it.frac, 2.5, ring);
                }
                x += RING_D + RING_TEXT_GAP;
                let w = g.text_width(&it.text, f);
                let col = if it.warm && !v.stale { warm_text } else { fg };
                g.text(&it.text, Rect::new(x, inner.y, w + 1.0, inner.h), f, col, Align::Left);
                x += w;
            }
            let w = g.text_width(&v.suffix, f);
            g.text(&v.suffix, Rect::new(x, inner.y, w + 1.0, inner.h), f, fg, Align::Left);
        }
        Shape::Bars(bars) => {
            // one run of text at `x`, moving `x` past it
            let put = |s: &str, x: &mut f32| {
                let w = g.text_width(s, f);
                g.text(s, Rect::new(*x, inner.y, w + 1.0, inner.h), f, fg, Align::Left);
                *x += w;
            };
            let mut x = inner.x;
            put(&v.prefix, &mut x);
            for (i, (name, frac, warm)) in bars.iter().enumerate() {
                if i > 0 {
                    x += 8.0;
                }
                put(name, &mut x);
                x += 4.0;
                let track = Rect::new(x, inner.cy() - MINI_BAR_H / 2.0, MINI_BAR_W, MINI_BAR_H);
                g.fill_rrect(track, MINI_BAR_H / 2.0, pal.track);
                let fill_c = if v.stale { pal.stale_fill } else if *warm { U_AMBER } else { pal.fill };
                let fw = (MINI_BAR_W * frac).max(if *frac > 0.0 { MINI_BAR_H } else { 0.0 });
                if fw > 0.0 {
                    g.fill_rrect(Rect::new(track.x, track.y, fw, MINI_BAR_H), MINI_BAR_H / 2.0, fill_c);
                }
                x += MINI_BAR_W;
            }
            put(&v.suffix, &mut x);
        }
    });
}

fn draw_hover(g: &Gfx, c: Color, r: Rect, on: bool) {
    if on {
        g.fill_rrect(r, 6.0, c);
    }
}
