//! Immediate-mode drawing of the pill and the expanded panel. Every frame the
//! visible controls re-register themselves in `hits`, which `App` uses for
//! hover and click handling. All coordinates are logical (DPI-independent).

use crate::app::*;
use crate::gfx::*;
use crate::store::{clip_kind_of, preview, ClipKind};
use crate::sys;

const BLACK: Color = Color(0.0, 0.0, 0.0, 1.0);
const T1: Color = Color::white(0.96);
const T2: Color = Color::white(0.62);
const T3: Color = Color::white(0.38);
const SURF: Color = Color::white(0.09);
const HOVER: Color = Color::white(0.17);

/// How far the page area sits below the top of the open panel (the tab row is above it).
pub const CONTENT_Y: f32 = 40.0;
/// Top of the Radio tab's station list (content coordinates) and the row pitch.
pub const RADIO_LIST_Y: f32 = 88.0;
pub const RADIO_PITCH: f32 = 29.0;

pub fn draw(a: &App, w: f32, h: f32, hits: &mut Vec<Hit>) {
    let g = &a.gfx;
    let t = a.t_expand();
    let rad = a.col_rad() + (36.0 - a.col_rad()) * t;

    // Body. It starts above the window so the top corners are clipped away and
    // the shape hangs flush from the top edge of the screen like a notch.
    // Click squish, heartbeat and hover jiggle nudge it by a pixel or two.
    let beat = a.beat_factor();
    let inset = (a.squish * a.squish * 3.0).max(beat * 2.0);
    let body = Rect::new(inset, -rad, w - 2.0 * inset, h + rad - inset);
    g.fill_rrect(body, rad, BLACK);
    g.stroke_rrect(
        Rect::new(body.x + 0.5, -rad, body.w - 1.0, body.h - 0.5),
        rad,
        Color::white(0.10),
        1.0,
    );
    if t > 0.05 && a.page == Page::Media && a.mstate.has_track() {
        // the panel takes a warm tint from the album art
        g.fill_rrect(body, rad, a.accent.fade(0.10 * t));
    }
    if beat > 0.01 {
        g.stroke_rrect(body, rad, Color(1.0, 0.4, 0.5, 0.85 * beat), 2.5);
    }
    if a.level > 0.01 && t < 0.05 {
        // music glow: the pill's rim and fill breathe with the output level
        g.fill_rrect(body, rad, a.accent.fade(0.03 + 0.15 * a.level));
        g.stroke_rrect(body, rad, a.accent.fade(0.2 + 0.7 * a.level), 1.0 + 2.2 * a.level);
    }

    if a.alerting() && t < 0.05 {
        let pulse = 0.5 + 0.5 * (a.eq_phase * 0.9).sin();
        // important hints get their own strong colour so they read from the corner of the eye
        let (tint, base) = match a.alert_msg {
            "Meeting" => (Color(0.20, 0.45, 1.0, 1.0), 0.55),
            "Battery low" => (Color(1.0, 0.50, 0.10, 1.0), 0.55),
            "Take a break" => (Color(0.12, 0.72, 0.62, 1.0), 0.50),
            _ => (a.accent, 0.25),
        };
        g.fill_rrect(Rect::new(0.0, -rad, w, h + rad), rad, tint.fade(base + (0.95 - base) * 0.5 * pulse));
    }
    let c_alpha = (1.0 - t * 3.2).clamp(0.0, 1.0);
    let e_alpha = ((t - 0.45) / 0.55).clamp(0.0, 1.0);
    if c_alpha > 0.0 {
        draw_collapsed(a, w, c_alpha);
    }
    if e_alpha > 0.0 {
        draw_expanded(a, e_alpha, hits);
    }
    if let Some(ct) = a.confetti_t() {
        draw_confetti(a, w, h, ct);
    }
}
/// Confetti burst from the pill (or panel) after the focus timer ends: pure
/// functions of time, so there is no particle state to keep.
fn draw_confetti(a: &App, w: f32, h: f32, t: f32) {
    let g = &a.gfx;
    const COLORS: [Color; 6] = [
        Color(1.0, 0.45, 0.5, 1.0),
        Color(1.0, 0.8, 0.3, 1.0),
        Color(0.5, 0.9, 0.6, 1.0),
        Color(0.45, 0.75, 1.0, 1.0),
        Color(0.8, 0.6, 1.0, 1.0),
        Color(1.0, 1.0, 1.0, 1.0),
    ];
    let fade = (1.0 - (t - 2.4).max(0.0) / 0.6).clamp(0.0, 1.0);
    for i in 0..40u32 {
        let r = |k: u32| {
            let mut x = (i + 1).wrapping_mul(2654435761).wrapping_add(k.wrapping_mul(40503));
            x ^= x >> 15;
            x = x.wrapping_mul(2246822519);
            x ^= x >> 13;
            (x % 1000) as f32 / 1000.0
        };
        let x = w * (0.2 + 0.6 * r(1)) + (r(2) - 0.5) * 150.0 * t;
        let y = h * 0.5 - (30.0 + 80.0 * r(3)) * t + 0.5 * 220.0 * t * t;
        if y > h + 6.0 || x < -4.0 || x > w + 4.0 {
            continue;
        }
        let spin = (t * (6.0 + 8.0 * r(4)) + r(5) * 6.0).sin().abs();
        let c = COLORS[(r(6) * 6.0) as usize % 6];
        g.fill_rrect(Rect::new(x, y, 2.0 + 3.0 * spin, 4.0 - 2.0 * spin), 0.5, c.fade(fade));
    }
}


// ------------------------------------------------------------- collapsed ----

fn draw_collapsed(a: &App, w: f32, ca: f32) {
    let g = &a.gfx;
    let f = &g.fonts;
    let m = &a.mstate;
    let ch = a.col_h();
    let timer = a.timer_running();

    if a.alerting() {
        let white = Color(1.0, 1.0, 1.0, ca);
        let amber = Color(1.0, 0.72, 0.2, ca);
        let mut label = match (a.alert_msg, a.alert_start) {
            ("Meeting", Some(start)) if !a.alert_label.is_empty() => {
                let mins = (start - crate::cal::now().0 + 59).div_euclid(60);
                format!("{} {}", a.alert_label, if mins > 0 { format!("{mins}m") } else { "now".to_string() })
            }
            _ => a.alert_msg.to_string(),
        };
        let mut col = white;
        if let Some(sw) = a.alert_swatch {
            let (cx, cy) = (w / 2.0 - 52.0, ch / 2.0);
            g.fill_circle(cx, cy, 7.0, Color::white(0.35 * ca));
            g.fill_circle(cx, cy, 6.0, Color(sw.0, sw.1, sw.2, ca));
        } else if a.alert_msg == "Battery low" {
            col = amber;
            if let Some(s) = sys::battery_info().filter(|b| !b.plugged).and_then(|b| b.secs_left) {
                label = format!("Battery low {}", if s >= 3600 { format!("{}h{:02}m", s / 3600, s % 3600 / 60) } else { format!("{}m", s / 60) });
            }
            g.icon('\u{E850}', Rect::new(w / 2.0 - 66.0, 0.0, 20.0, ch), &f.icon14, amber);
        } else if a.alert_msg == "Meeting" {
            g.icon('\u{E787}', Rect::new(16.0, 0.0, 20.0, ch), &f.icon14, white);
        } else if a.alert_msg == "Look away" {
            // a drawn eye
            let (ex, ey) = (w / 2.0 - 50.0, ch / 2.0);
            g.fill_rrect(Rect::new(ex - 8.0, ey - 5.0, 16.0, 10.0), 5.0, Color(1.0, 1.0, 1.0, ca));
            g.fill_circle(ex, ey, 3.4, Color(0.25, 0.55, 0.9, ca));
            g.fill_circle(ex, ey, 1.5, Color(0.0, 0.0, 0.0, ca));
        } else if a.alert_msg == "Drink water" {
            // a drawn water drop
            let (dx, dy) = (w / 2.0 - 52.0, ch / 2.0 + 1.0);
            g.fill_circle(dx, dy + 2.0, 5.0, Color(0.45, 0.8, 1.0, ca));
            g.fill_poly(&[(dx - 4.4, dy), (dx + 4.4, dy), (dx, dy - 8.0)], Color(0.45, 0.8, 1.0, ca));
        } else {
            g.icon('\u{E916}', Rect::new(w / 2.0 - 58.0, 0.0, 20.0, ch), &f.icon14, white);
        }
        let tx = if a.alert_msg == "Meeting" { 44.0 } else if a.alert_msg == "Battery low" { w / 2.0 - 42.0 } else { w / 2.0 - 34.0 };
        g.text(&label, Rect::new(tx, 0.0, (w - tx - 14.0).max(118.0), ch), &f.body, col, Align::Left);
        return;
    }

    if let (Some(t0), false) = (a.call_since, timer) {
        let mins = t0.elapsed().as_secs() / 60;
        let (cx, cy) = (w / 2.0 - 40.0, ch / 2.0);
        g.fill_circle(cx - 12.0, cy, 3.0, Color(1.0, 0.3, 0.3, ca));
        let muted = a.mic_muted;
        let red = Color(1.0, 0.3, 0.3, ca);
        g.icon('\u{E720}', Rect::new(cx - 6.0, 0.0, 18.0, ch), &f.icon14, if muted { red } else { T1.fade(ca) });
        if muted {
            g.fill_poly(&[(cx - 4.0, cy + 7.0), (cx - 2.0, cy + 8.5), (cx + 10.0, cy - 7.0), (cx + 8.0, cy - 8.5)], red);
        }
        let txt = if a.mic_muted { "Muted".to_string() } else if mins == 0 { "Mic on".to_string() } else { format!("Mic {}m", mins) };
        g.text(&txt, Rect::new(cx + 16.0, 0.0, 80.0, ch), &f.small, T1.fade(ca), Align::Left);
        return;
    }

    if m.has_track() {
        let ar = Rect::new(8.0, (ch - 22.0) / 2.0, 22.0, 22.0);
        match &a.art {
            Some(bmp) => g.draw_bitmap(bmp, ar, 6.0, ca),
            None => {
                g.fill_rrect(ar, 6.0, Color::white(0.14 * ca));
                g.text("\u{266A}", ar, &f.small, T2.fade(ca), Align::Center);
            }
        }
        // equaliser bars on the right; that end is also the play/pause button: hovered
        // it shows what a click does, and paused it always shows the play glyph
        let bx = w - 10.0 - 20.0;
        if a.pill_btn_hot || !m.playing {
            draw_pill_button(a, w, ch, ca);
        } else {
            draw_bars(a, bx, ch / 2.0, ca);
        }
        let mut right = bx - 8.0;
        if timer {
            let r = Rect::new(right - 50.0, 0.0, 50.0, ch);
            g.text(
                &fmt_time(a.timer_remaining_ms() as f64 / 1000.0),
                r,
                &f.small,
                T1.fade(ca),
                Align::Right,
            );
            right -= 58.0;
        }
        let title = if m.title.is_empty() {
            "Unknown"
        } else {
            &m.title
        };
        let label = if m.artist.is_empty() {
            title.to_string()
        } else {
            format!("{}  \u{00B7}  {}", title, m.artist)
        };
        g.text(
            &label,
            Rect::new(38.0, 0.0, (right - 38.0 - 4.0).max(10.0), ch),
            &f.small,
            T1.fade(ca),
            Align::Left,
        );
    } else if timer {
        g.icon('\u{E916}', Rect::new(w / 2.0 - 36.0, 0.0, 18.0, ch), &f.icon14, T1.fade(ca));
        g.text(
            &fmt_time(a.timer_remaining_ms() as f64 / 1000.0),
            Rect::new(w / 2.0 - 14.0, 0.0, 56.0, ch),
            &f.small,
            T1.fade(ca),
            Align::Left,
        );
    } else {
        let (_, _, _, _, hh, mm, _, _) = sys::local_time();
        let label = if a.cfg.clock_24h {
            format!("{:02}:{:02}", hh, mm)
        } else {
            let (h12, ampm) = match hh {
                0 => (12, "AM"),
                1..=11 => (hh, "AM"),
                12 => (12, "PM"),
                _ => (hh - 12, "PM"),
            };
            format!("{}:{:02} {}", h12, mm, ampm)
        };
        const DAYS: [&str; 7] = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];
        let (_, _, day, wday, ..) = sys::local_time();
        // date | time, centred as a pair; the time is the bold part
        let (dw, tw) = (50.0, if a.cfg.clock_24h { 44.0 } else { 70.0 });
        let glance = a.glance();
        let gw = glance.as_ref().map_or(0.0, |(_, gw)| gw + 16.0);
        let x0 = (w - (dw + 15.0 + tw + gw)) / 2.0;
        g.text(&format!("{} {}", DAYS[(wday as usize).min(6)], day), Rect::new(x0, 0.0, dw, ch), &f.small, T3.fade(ca), Align::Right);
        g.fill_rrect(Rect::new(x0 + dw + 7.0, ch / 2.0 - 7.0, 1.0, 14.0), 0.5, Color::white(0.18 * ca));
        g.text(&label, Rect::new(x0 + dw + 15.0, 0.0, tw, ch), &f.menu, T1.fade(ca), Align::Left);
        if let Some((txt, gwid)) = glance {
            // optional glance: separator, then secondary-colour text (tasks get a small checkbox)
            let sx = x0 + dw + 15.0 + tw + 7.0;
            g.fill_rrect(Rect::new(sx, ch / 2.0 - 7.0, 1.0, 14.0), 0.5, Color::white(0.18 * ca));
            let mut gx = sx + 9.0;
            let kind = a.glance_kind();
            if kind == 1 {
                g.icon('\u{E73A}', Rect::new(gx, 0.0, 16.0, ch), &f.icon14, T2.fade(ca));
                gx += 19.0;
            }
            // the next meeting is dimmer than the other glances
            let gcol = if kind == 4 { Color(0.55, 0.53, 0.49, ca) } else { T2.fade(ca) };
            g.text(&txt, Rect::new(gx, 0.0, gwid, ch), &f.small, gcol, Align::Left);
        }
        if a.cycle_dots() {
            // page dots while cycling: the active page in blue, the others grey
            let active = a.cycle as usize % 4;
            for i in 0..4 {
                let c = if i == active { Color(DEFAULT_ACCENT.0, DEFAULT_ACCENT.1, DEFAULT_ACCENT.2, ca) } else { Color(0.267, 0.267, 0.267, ca) };
                g.fill_circle(w / 2.0 - 12.0 + i as f32 * 8.0, ch - 4.0, 2.0, c);
            }
        } else if a.cfg.day_line {
            let (_, _, _, _, hh, mm, _, _) = sys::local_time();
            if let Some(frac) = crate::app::day_fraction(hh, mm, a.cfg.day_start, a.cfg.day_end) {
                let (x, len, y) = (14.0, (w - 28.0).max(1.0), ch - 5.0);
                g.fill_rrect(Rect::new(x, y, len, 2.0), 1.0, Color(0.15, 0.15, 0.165, ca));
                g.fill_rrect(Rect::new(x, y, (len * frac).max(2.0), 2.0), 1.0, Color(0.55, 0.53, 0.49, ca));
            }
        }
    }

    if timer && a.cfg.idle_focus_bar {
        draw_focus_line(a, w, ch, ca);
    }
    if a.cfg.state_dot && !m.has_track() {
        draw_state_dot(a, ch, ca);
    }
    if let Some(k) = a.peek_k() {
        use crate::buddy::BuddyKind;
        if let Some(kind @ (BuddyKind::Robot | BuddyKind::Cat)) = BuddyKind::from_id(a.cfg.buddy) {
            crate::buddy::draw_peek(g, kind, w - 26.0, ch, k, a.peek_t());
        }
    }
}

/// The state glyph at the left of the idle and timer notch. Shape differs by state, not just colour.
fn draw_state_dot(a: &App, ch: f32, ca: f32) {
    let g = &a.gfx;
    let (cx, cy) = (13.0, ch / 2.0);
    let blue = Color(DEFAULT_ACCENT.0, DEFAULT_ACCENT.1, DEFAULT_ACCENT.2, ca);
    match a.dot_state() {
        DotState::Idle => g.fill_circle(cx, cy, 3.0, blue),
        DotState::Mic | DotState::MicMuted => {
            let c = if a.dot_state() == DotState::MicMuted { Color(1.0, 0.3, 0.3, ca) } else { blue };
            g.fill_circle(cx, cy, 4.2, c);
            g.fill_circle(cx, cy, 2.6, BLACK);
        }
        DotState::Battery => {
            let amber = Color(1.0, 0.72, 0.2, ca);
            g.fill_rrect(Rect::new(cx - 4.0, cy - 4.0, 8.0, 8.0), 1.8, amber);
            g.fill_rrect(Rect::new(cx - 0.55, cy - 2.6, 1.1, 3.2), 0.5, BLACK);
            g.fill_circle(cx, cy + 2.0, 0.6, BLACK);
        }
        DotState::Focus => {
            let done = focus_fraction(a.timer_total_s, a.timer_remaining_ms());
            let col = if a.break_mode { Color(0.12, 0.72, 0.62, ca) } else { blue };
            let steps = 28;
            let pt = |i: usize| {
                let ang = -std::f32::consts::FRAC_PI_2 + i as f32 / steps as f32 * std::f32::consts::TAU;
                (cx + 4.4 * ang.cos(), cy + 4.4 * ang.sin())
            };
            for i in 0..steps {
                g.line(pt(i), pt(i + 1), 1.6, Color(0.2, 0.2, 0.22, ca));
            }
            for i in 0..((done * steps as f32).round() as usize).min(steps) {
                g.line(pt(i), pt(i + 1), 1.8, col);
            }
        }
    }
}

/// How much of a timer session has passed, 0 to 1.
pub fn focus_fraction(total_s: u32, remaining_ms: i64) -> f32 {
    let total = (total_s as f32 * 1000.0).max(1.0);
    (1.0 - remaining_ms as f32 / total).clamp(0.0, 1.0)
}

/// A 2 px line along the inside bottom edge of the pill: how much of the focus session has passed.
fn draw_focus_line(a: &App, w: f32, ch: f32, ca: f32) {
    let g = &a.gfx;
    let done = focus_fraction(a.timer_total_s, a.timer_remaining_ms());
    let (x, len, y) = (14.0, (w - 28.0).max(1.0), ch - 5.0);
    g.fill_rrect(Rect::new(x, y, len, 2.0), 1.0, Color(0.15, 0.15, 0.165, ca));
    if done > 0.0 {
        // the existing blue; breaks use the teal of the break nudge
        let c = if a.break_mode { Color(0.12, 0.72, 0.62, ca) } else { Color(DEFAULT_ACCENT.0, DEFAULT_ACCENT.1, DEFAULT_ACCENT.2, ca) };
        g.fill_rrect(Rect::new(x, y, (len * done).max(2.0), 2.0), 1.0, c);
    }
}

/// The collapsed pill's play/pause glyph, centred where the bars sit: two bars
/// (pause) while playing, a triangle (play) while paused. The shape says it, not colour.
fn draw_pill_button(a: &App, w: f32, ch: f32, ca: f32) {
    let g = &a.gfx;
    let r = crate::app::pill_button_rect(w, ch);
    let (cx, cy) = (w - 10.0 - 20.0 + 9.75, ch / 2.0);
    if a.pill_btn_hot {
        g.fill_circle(cx, cy, 11.0, Color::white(0.14 * ca));
    }
    let col = Color(1.0, 1.0, 1.0, ca * if a.pill_btn_hot { 1.0 } else { 0.85 });
    if a.mstate.playing {
        g.fill_rrect(Rect::new(cx - 4.5, cy - 6.0, 3.2, 12.0), 1.2, col);
        g.fill_rrect(Rect::new(cx + 1.3, cy - 6.0, 3.2, 12.0), 1.2, col);
    } else {
        g.fill_poly(&[(cx - 3.5, cy - 6.5), (cx - 3.5, cy + 6.5), (cx + 6.5, cy)], col);
    }
    debug_assert!(r.contains(cx, cy));
}

fn draw_bars(a: &App, x: f32, cy: f32, ca: f32) {
    let g = &a.gfx;
    let playing = a.mstate.playing;
    let col = a.accent.fade(ca * if playing { 1.0 } else { 0.45 });
    for i in 0..4 {
        let hgt = if playing && a.cfg.eq_animation {
            4.0 + 10.0 * (0.5 + 0.5 * (a.eq_phase + i as f32 * 1.7).sin())
        } else if playing {
            [9.0, 13.0, 8.0, 11.0][i]
        } else {
            [5.0, 8.0, 6.0, 4.0][i]
        };
        let bx = x + i as f32 * 5.5;
        g.fill_rrect(Rect::new(bx, cy - hgt * 0.5, 3.0, hgt), 1.5, col);
    }
}

// -------------------------------------------------------------- expanded ----

fn hot(a: &App, act: Act) -> bool {
    a.hot == Some(act)
}

/// How hovered a control is, 0..1 (eases in and out instead of snapping).
fn hot_k(a: &App, act: Act) -> f32 {
    a.hover.iter().find(|(x, _)| *x == act).map_or(0.0, |(_, v)| *v)
}

fn mix(a: Color, b: Color, t: f32) -> Color {
    let t = t.clamp(0.0, 1.0);
    Color(a.0 + (b.0 - a.0) * t, a.1 + (b.1 - a.1) * t, a.2 + (b.2 - a.2) * t, a.3 + (b.3 - a.3) * t)
}

/// The hover squash of the collapsed pill, same keyframes as the website's notch:
/// wide and short, then narrow and tall, then back. `jiggle` runs 1 -> 0.
pub fn squash(jiggle: f32) -> (f32, f32) {
    let p = 1.0 - jiggle.clamp(0.0, 1.0);
    let (a, b, t) = if p < 0.3 {
        ((1.0, 1.0), (1.05, 0.92), p / 0.3)
    } else if p < 0.6 {
        ((1.05, 0.92), (0.98, 1.04), (p - 0.3) / 0.3)
    } else {
        ((0.98, 1.04), (1.0, 1.0), (p - 0.6) / 0.4)
    };
    let k = t * t * (3.0 - 2.0 * t);
    (a.0 + (b.0 - a.0) * k, a.1 + (b.1 - a.1) * k)
}

/// The tab's label. The Radio tab has an icon instead (see `radio_glyph`).
fn tab_label(p: Page) -> &'static str {
    match p {
        Page::Media => "Media",
        Page::Radio => "",
        Page::Controls => "Controls",
        Page::Tasks => "Today",
        Page::Stats => "Stats",
        Page::Clipboard => "Clipboard",
        Page::Shelf => "Shelf",
        Page::Apps => "Apps",
        Page::Game => "Games",
        Page::Power => "Power",
        Page::Usage => "Usage",
    }
}

/// The tab row: from right of the pin to left of the collapse button.
const TAB_ROW: (f32, f32) = (46.0, EXP_W - 46.0);
/// The smallest gap between two tabs.
const TAB_MIN_GAP: f32 = 2.0;

/// Every tab button's width (in `PAGES` order): its label measured with the font the row is
/// drawn in (`small`), at this Gfx's scale, plus padding. The Radio tab is an icon.
/// (U3 guessed the text width from letter counts; real labels were wider, so a row the
/// picker allowed ran onto the pin and the collapse button.)
pub fn measure_tabs(g: &Gfx) -> [f32; 11] {
    let mut w = [0.0; 11];
    for (i, p) in crate::app::PAGES.iter().enumerate() {
        w[i] = if *p == Page::Radio { 32.0 } else { g.text_width(tab_label(*p), &g.fonts.small).ceil() + 16.0 };
    }
    w
}

/// A tab's button width from [`measure_tabs`].
pub type TabPx = [f32; 11];

fn tab_w(px: &TabPx, p: Page) -> f32 {
    px[crate::app::PAGES.iter().position(|q| *q == p).unwrap_or(0)]
}

/// Each tab's width in the row.
fn tab_widths(pages: &[Page], px: &TabPx) -> Vec<f32> {
    pages.iter().map(|p| tab_w(px, *p)).collect()
}

/// Do these tabs fit the row at the smallest gap, clear of the pin and collapse buttons?
pub fn tab_row_fits(pages: &[Page], px: &TabPx) -> bool {
    let total: f32 = tab_widths(pages, px).iter().sum::<f32>() + TAB_MIN_GAP * (pages.len().max(1) as f32 - 1.0);
    total <= TAB_ROW.1 - TAB_ROW.0 + 0.01
}

/// The tabs that are drawn: `shown` (from config) with tabs dropped from the end until the
/// row fits. The first always stays. Config is left as it is.
pub fn fit_row(shown: &[Page], px: &TabPx) -> Vec<Page> {
    let mut row = shown.to_vec();
    while row.len() > 1 && !tab_row_fits(&row, px) {
        row.pop();
    }
    row
}

/// The name a tab has in the tray's Tabs menu (the Radio tab's button is an icon).
pub fn tab_menu_label(p: Page) -> &'static str {
    match p {
        Page::Radio => "Radio",
        _ => tab_label(p),
    }
}

/// Where each of these tabs sits in the top row, in the same order.
pub fn tab_rects(pages: &[Page], px: &TabPx) -> Vec<Rect> {
    let widths = tab_widths(pages, px);
    let total: f32 = widths.iter().sum();
    let (left, right) = TAB_ROW;
    let gap = ((right - left - total) / (pages.len().max(2) as f32 - 1.0)).clamp(TAB_MIN_GAP, 12.0);
    let used = total + gap * (pages.len().max(1) as f32 - 1.0);
    let mut x = left + (right - left - used) / 2.0;
    widths
        .iter()
        .map(|w| {
            let r = Rect::new(x, 8.0, *w, 28.0);
            x += w + gap;
            r
        })
        .collect()
}

fn draw_expanded(a: &App, ca: f32, hits: &mut Vec<Hit>) {
    let g = &a.gfx;
    let f = &g.fonts;

    // top row: pin, labelled tabs, collapse. The pages sit below it.
    let pin = Rect::new(12.0, 8.0, 28.0, 28.0);
    hits.push(Hit { r: pin, act: Act::Pin });
    let pc = if a.pinned { a.accent } else if hot(a, Act::Pin) { T1 } else { T3 };
    g.icon('\u{E718}', pin, &f.icon14, pc.fade(ca));

    let chev = Rect::new(EXP_W - 40.0, 8.0, 28.0, 28.0);
    hits.push(Hit { r: chev, act: Act::Collapse });
    g.icon('\u{E70E}', chev, &f.icon14, (if hot(a, Act::Collapse) { T1 } else { T3 }).fade(ca));

    // the active-tab highlight slides from tab to tab; each label takes the accent
    // colour in proportion to how much of the highlight is behind it
    let pages = a.row_pages();
    let rects = tab_rects(&pages, &a.tab_px());
    let pill = Rect::new(a.tab_x, 8.0, a.tab_w, 28.0);
    if a.tab_w > 0.5 {
        g.fill_rrect(pill, 14.0, a.accent.fade(0.20 * ca));
    }
    for (i, p) in pages.iter().enumerate() {
        let r = rects[i];
        let act = Act::Tab(*p);
        hits.push(Hit { r, act });
        let k = hot_k(a, act);
        if a.page != *p {
            g.fill_rrect(r, 14.0, Color::white(0.07 * k * ca));
        }
        let covered = ((pill.x + pill.w).min(r.x + r.w) - pill.x.max(r.x)).max(0.0) / r.w;
        let col = mix(mix(T3, T2, k), a.accent, covered);
        if *p == Page::Radio {
            radio_glyph(g, r.cx(), r.cy(), col.fade(ca));
        } else {
            g.text(tab_label(*p), r, &f.small, col.fade(ca), Align::Center);
        }
    }

    // the page itself, moved below the tab row; its hit boxes move with it
    let start = hits.len();
    let draw_page = |p: Page, ca: f32, hits: &mut Vec<Hit>| match p {
        Page::Media => page_media(a, ca, hits),
        Page::Controls => page_controls(a, ca, hits),
        Page::Clipboard => page_clipboard(a, ca, hits),
        Page::Apps => page_apps(a, ca, hits),
        Page::Shelf => page_shelf(a, ca, hits),
        Page::Tasks => page_tasks(a, ca, hits),
        Page::Stats => page_stats(a, ca),
        Page::Power => page_power(a, ca, hits),
        Page::Radio => page_radio(a, ca, hits),
        Page::Usage => page_usage(a, ca, hits),
        Page::Game => {
            let (ox, oy) = ((EXP_W - crate::game::W) / 2.0, 14.0);
            if a.hub.is_playing() {
                hits.push(Hit { r: Rect::new(ox, oy, crate::game::W, crate::game::H), act: Act::GameClick });
                a.hub.draw(g, ox, oy, ca);
                let r = Rect::new(ox + crate::game::W / 2.0 - 36.0, oy + 3.0, 72.0, 18.0);
                hits.push(Hit { r, act: Act::GameBack });
                g.fill_rrect(r, 9.0, (if hot(a, Act::GameBack) { HOVER } else { Color(0.0, 0.0, 0.0, 0.35) }).fade(ca));
                g.text("\u{2039} Games", r, &f.tiny, T1.fade(ca), Align::Center);
            } else {
                let hot_tile = (0..4).find(|i| hot(a, Act::GamePick(*i)));
                a.hub.draw_hub(g, ox, oy, ca, hot_tile);
                for (i, r) in crate::games::Hub::tiles(ox, oy).iter().enumerate() {
                    hits.push(Hit { r: *r, act: Act::GamePick(i) });
                }
            }
        }
    };
    if a.page_t < 1.0 {
        // cross-fade: the old page drifts up and fades out (not clickable), the new one rises in
        let k = 1.0 - (1.0 - a.page_t).powi(3);
        let mut gone = Vec::new();
        g.shifted(0.0, CONTENT_Y - 6.0 * k, || draw_page(a.prev_page, ca * (1.0 - k), &mut gone));
        g.shifted(0.0, CONTENT_Y + 8.0 * (1.0 - k), || draw_page(a.page, ca * k, hits));
    } else {
        g.shifted(0.0, CONTENT_Y, || draw_page(a.page, ca, hits));
    }
    for h in &mut hits[start..] {
        h.r.y += CONTENT_Y;
    }
}

// ----------------------------------------------------------------- media ----

fn page_media(a: &App, ca: f32, hits: &mut Vec<Hit>) {
    let g = &a.gfx;
    let f = &g.fonts;
    // a Previous / Next press that is still loading: keep showing the old track
    let loading = a.skip_loading();
    let m = loading.map_or(&a.mstate, |s| &s.snap);
    let art = loading.map_or(&a.art, |s| &s.art);

    if !m.has_track() {
        g.icon(
            '\u{E768}',
            Rect::new(0.0, 56.0, EXP_W, 40.0),
            &f.icon22,
            T3.fade(ca),
        );
        g.text(
            "Nothing playing",
            Rect::new(0.0, 98.0, EXP_W, 24.0),
            &f.body,
            T2.fade(ca),
            Align::Center,
        );
        g.text(
            "Start music or a video and it shows up here",
            Rect::new(0.0, 122.0, EXP_W, 20.0),
            &f.small,
            T3.fade(ca),
            Align::Center,
        );
        return;
    }

    // artwork
    let ar = Rect::new(28.0, 22.0, 132.0, 132.0);
    match art {
        Some(bmp) => g.draw_bitmap(bmp, ar, 16.0, ca),
        None => {
            g.fill_rrect(ar, 16.0, Color::white(0.10 * ca));
            g.text("\u{266A}", ar, &f.big, T3.fade(ca), Align::Center);
        }
    }
    if loading.is_some() {
        g.fill_rrect(ar, 16.0, Color(0.0, 0.0, 0.0, 0.5 * ca));
        spinner(g, ar.cx(), ar.cy(), 18.0, a.spin_t, a.accent, ca);
    }

    let tx = 182.0;
    let tw = EXP_W - tx - 56.0;
    let title = if m.title.is_empty() {
        "Unknown title"
    } else {
        &m.title
    };
    g.text(
        title,
        Rect::new(tx, 22.0, tw, 26.0),
        &f.title,
        T1.fade(ca),
        Align::Left,
    );
    let sub = match loading {
        Some(s) if s.next => "Loading next track\u{2026}",
        Some(_) => "Loading previous track\u{2026}",
        None if m.artist.is_empty() => &m.album,
        None => &m.artist,
    };
    g.text(
        sub,
        Rect::new(tx, 49.0, tw, 22.0),
        &f.body,
        (if loading.is_some() { a.accent } else { T2 }).fade(ca),
        Align::Left,
    );
    if !m.app.is_empty() {
        g.text(
            &m.app,
            Rect::new(tx, 72.0, tw, 18.0),
            &f.tiny,
            T3.fade(ca),
            Align::Left,
        );
    }

    // progress
    let (pos, dur) = if loading.is_some() { (0.0, 0.0) } else { m.progress(sys::filetime_now()) };
    let frac = match a.seek_frac {
        Some(fr) => fr,
        None if dur > 0.0 => (pos / dur) as f32,
        None => 0.0,
    };
    let shown = if a.seek_frac.is_some() {
        frac as f64 * dur
    } else {
        pos
    };
    let bar = Rect::new(tx, 104.0, EXP_W - tx - 28.0, 18.0);
    // a live source (internet radio, duration none or over a day): no bar, no times
    if loading.is_some() || !m.is_live() {
        slider(a, bar, frac, Act::Seek, a.accent, ca, hits, dur > 0.0 && m.can_seek);
        g.text(
            &fmt_time(shown),
            Rect::new(tx, 122.0, 70.0, 16.0),
            &f.tiny,
            T3.fade(ca),
            Align::Left,
        );
    }
    if dur > 0.0 {
        g.text(
            &fmt_time(dur),
            Rect::new(bar.x + bar.w - 70.0, 122.0, 70.0, 16.0),
            &f.tiny,
            T3.fade(ca),
            Align::Right,
        );
    }

    // transport
    let cx = tx + (EXP_W - tx - 28.0) / 2.0;
    let cy = 168.0;
    let prev = Rect::new(cx - 92.0, cy - 20.0, 40.0, 40.0);
    let play = Rect::new(cx - 26.0, cy - 26.0, 52.0, 52.0);
    let next = Rect::new(cx + 52.0, cy - 20.0, 40.0, 40.0);
    hits.push(Hit {
        r: prev,
        act: Act::Prev,
    });
    hits.push(Hit {
        r: play,
        act: Act::PlayPause,
    });
    hits.push(Hit {
        r: next,
        act: Act::Next,
    });
    for (r, act, glyph, ok) in [(prev, Act::Prev, '\u{E892}', m.can_prev), (next, Act::Next, '\u{E893}', m.can_next)] {
        if hot(a, act) {
            g.fill_rrect(r, 20.0, Color::white(0.10 * ca));
        }
        g.icon(glyph, r, &f.icon18, (if ok { T1 } else { T3 }).fade(ca));
    }
    let big = if hot(a, Act::PlayPause) { 1.0 } else { 0.92 };
    g.fill_circle(play.cx(), play.cy(), 24.0, Color::white(big * ca));
    let glyph = if m.playing { '\u{E769}' } else { '\u{E768}' };
    g.icon(glyph, play, &f.icon22, Color(0.0, 0.0, 0.0, ca));
}

// -------------------------------------------------------------- controls ----

/// One rounded tile: round icon, title, small state line. `on` fills it with the accent.
#[allow(clippy::too_many_arguments)]
fn tile(a: &App, ca: f32, hits: &mut Vec<Hit>, r: Rect, act: Act, glyph: char, title: &str, sub: &str, on: bool) {
    let g = &a.gfx;
    let f = &g.fonts;
    hits.push(Hit { r, act });
    let hovered = hot(a, act);
    let bg = if on { a.accent } else if hovered { HOVER } else { SURF };
    g.fill_rrect(r, 18.0, bg.fade(ca));
    if on && hovered {
        g.fill_rrect(r, 18.0, Color::white(0.10 * ca));
    }
    let ic = Rect::new(r.x + 12.0, r.y + (r.h - 34.0) / 2.0, 34.0, 34.0);
    let tint = match glyph { '\u{E722}' => Color(0.98, 0.45, 0.55, 1.0), '\u{E7F4}' => C_MEM, '\u{E767}' => C_UP, '\u{E774}' => C_CPU, '\u{E83F}' => C_BAT, _ => T1 };
    g.fill_circle(ic.cx(), ic.cy(), 17.0, (if on { Color(0.0, 0.0, 0.0, 0.14) } else { tint.fade(0.16) }).fade(ca));
    g.icon(glyph, ic, &f.icon14, (if on { BLACK } else { tint }).fade(ca));
    let (tc, sc) = if on { (BLACK, Color(0.0, 0.0, 0.0, 0.65)) } else { (T1, T3) };
    // title and state line stacked, centred beside the icon
    let ty = r.y + (r.h - 44.0) / 2.0;
    g.text(title, Rect::new(r.x + 56.0, ty, r.w - 64.0, 22.0), &f.body, tc.fade(ca), Align::Left);
    g.text(sub, Rect::new(r.x + 56.0, ty + 24.0, r.w - 64.0, 18.0), &f.tiny, sc.fade(ca), Align::Left);
}

fn page_controls(a: &App, ca: f32, hits: &mut Vec<Hit>) {
    // Wi-Fi, Bluetooth, sound and brightness live in the top bar and Windows' own
    // quick settings, so this page is shortcuts to the screenshot tool and the
    // Settings pages people actually go looking for.
    let (w, h, gap) = (270.0, 54.0, 12.0);
    let (x0, y0) = (24.0, 6.0);
    let at = |col: f32, row: f32| Rect::new(x0 + col * (w + gap), y0 + row * (h + 8.0), w, h);
    tile(a, ca, hits, at(0.0, 0.0), Act::Quick(2), '\u{E722}', "Screenshot", "Snip a region", false);
    tile(a, ca, hits, at(1.0, 0.0), Act::OpenSettings(0), '\u{E7F4}', "Display", "Resolution, scale, night light", false);
    tile(a, ca, hits, at(0.0, 1.0), Act::OpenSettings(1), '\u{E767}', "Sound", "Output, devices, volume mixer", false);
    tile(a, ca, hits, at(1.0, 1.0), Act::OpenSettings(2), '\u{E774}', "Network", "Wi-Fi, Ethernet, VPN", false);
    tile(a, ca, hits, at(0.0, 2.0), Act::OpenSettings(3), '\u{E83F}', "Power & battery", "Sleep, plan, battery saver", false);
    tile(a, ca, hits, at(1.0, 2.0), Act::OpenSettings(4), '\u{E713}', "All settings", "Open Windows Settings", false);
}

// ----------------------------------------------------------------- power ----

fn page_power(a: &App, ca: f32, hits: &mut Vec<Hit>) {
    let g = &a.gfx;
    let f = &g.fonts;
    let armed = |k: u8| matches!(a.power_confirm, Some((p, t)) if p == k && t.elapsed().as_secs_f32() < 3.5);
    let items: [(char, &str, Act, u8); 4] = [
        ('\u{E72E}', "Lock", Act::Quick(3), 0),
        ('\u{E708}', "Sleep", Act::Quick(4), 0),
        ('\u{E777}', "Restart", Act::PowerRestart, 1),
        ('\u{E7E8}', "Shut down", Act::PowerShutdown, 2),
    ];
    let (w, gap) = (129.0, 12.0);
    for (i, (glyph, label, act, k)) in items.iter().enumerate() {
        let r = Rect::new(24.0 + i as f32 * (w + gap), 28.0, w, 130.0);
        hits.push(Hit { r, act: *act });
        let danger = *k != 0 && armed(*k);
        // colour says how serious it is: calm blue and violet, amber for restart, red for shut down
        let tint = [C_CPU, C_UP, C_MEM, Color(1.0, 0.42, 0.45, 1.0)][i];
        let bg = if danger { Color(0.85, 0.25, 0.28, 1.0) } else if hot(a, *act) { HOVER } else { SURF };
        g.fill_rrect(r, 20.0, bg.fade(ca));
        if !danger {
            g.fill_rrect(r, 20.0, tint.fade((if hot(a, *act) { 0.14 } else { 0.07 }) * ca));
            g.fill_circle(r.cx(), r.y + 42.0, 24.0, tint.fade(0.16 * ca));
        }
        g.icon(*glyph, Rect::new(r.x, r.y + 22.0, r.w, 40.0), &f.icon22, (if danger { Color::white(1.0) } else { tint }).fade(ca));
        g.text(label, Rect::new(r.x, r.y + 70.0, r.w, 24.0), &f.body, (if danger { Color::white(1.0) } else { T1 }).fade(ca), Align::Center);
        if *k != 0 {
            g.text(
                if danger { "Click again to confirm" } else { "Asks to confirm" },
                Rect::new(r.x + 4.0, r.y + 96.0, r.w - 8.0, 20.0),
                &f.tiny,
                (if danger { Color::white(0.95) } else { T3 }).fade(ca),
                Align::Center,
            );
        }
    }
}

// ----------------------------------------------------------------- stats ----

/// Per-metric colours, so each stat reads at a glance.
const C_CPU: Color = Color(0.30, 0.78, 0.98, 1.0);
const C_MEM: Color = Color(0.98, 0.70, 0.20, 1.0);
const C_BAT: Color = Color(0.40, 0.85, 0.50, 1.0);
const C_UP: Color = Color(0.72, 0.58, 1.0, 1.0);
const C_FOC: Color = Color(1.0, 0.58, 0.42, 1.0);

/// One inset tile: coloured icon + dim label, bold value, thin bar underneath.
#[allow(clippy::too_many_arguments)]
fn stat_tile(g: &Gfx, r: Rect, glyph: char, label: &str, value: &str, note: &str, frac: Option<f32>, col: Color, ca: f32) {
    let f = &g.fonts;
    g.fill_rrect(r, 20.0, SURF.fade(ca));
    g.icon(glyph, Rect::new(r.x + 14.0, r.y + 12.0, 22.0, 22.0), &f.icon14, col.fade(ca));
    g.text(label, Rect::new(r.x + 42.0, r.y + 12.0, 120.0, 22.0), &f.small, T3.fade(ca), Align::Left);
    g.text(note, Rect::new(r.x + r.w - 150.0, r.y + 12.0, 136.0, 22.0), &f.tiny, T3.fade(ca), Align::Right);
    g.text(value, Rect::new(r.x + 16.0, r.y + 36.0, r.w - 32.0, 34.0), &f.big, T1.fade(ca), Align::Left);
    if let Some(fr) = frac {
        let bar = Rect::new(r.x + 16.0, r.y + r.h - 18.0, r.w - 32.0, 5.0);
        g.fill_rrect(bar, 2.5, Color::white(0.10 * ca));
        g.fill_rrect(Rect::new(bar.x, bar.y, (bar.w * fr.clamp(0.0, 1.0)).max(5.0), bar.h), 2.5, col.fade(ca));
    }
}

// Usage tab colours (design board 2). Blue and amber only: no red / green.
const U_BLUE: Color = Color::rgb(0x5b, 0x9b, 0xff);
const U_TRACK: Color = Color::rgb(0x34, 0x39, 0x44);
const U_AMBER: Color = Color::rgb(0xf2, 0xa9, 0x3b);
const U_PRODUCT: Color = Color::rgb(0x8f, 0xb6, 0xff);
const U_TICK: Color = Color::rgb(0xe6, 0xe8, 0xec);
/// The stale bar: amber text on dark amber (6.6:1).
const U_STALE_BAR: Color = Color::rgb(0x3a, 0x2f, 0x1c);
/// Numbers, bars and ticks of stale data.
const STALE_DIM: f32 = 0.4;
/// How far the stale bar pushes the rest of the tab down.
const STALE_BAR_H: f32 = 28.0;

/// The Usage tab: one meter per limit (left), this week by product (right), the refresh
/// button (bottom). Stale data gets a full-width amber bar under the header and its numbers,
/// bars and ticks dimmed. Reads `a.usage` only.
fn page_usage(a: &App, ca: f32, hits: &mut Vec<Hit>) {
    use crate::usage::{meters, shown_products, stale_banner, tab_title, updated_text, Level};
    let g = &a.gfx;
    let f = &g.fonts;
    let now = crate::usage::now_utc();
    let snap = a.usage.snap.as_ref();
    let stale = a.usage.stale(now);
    // stale: the numbers stay, at 40%
    let dim = if stale.is_some() { STALE_DIM } else { 1.0 };
    let num = T1;
    let (l, lw) = (24.0, 316.0);
    let (rx, rw) = (364.0, EXP_W - 24.0 - 364.0);

    // header: plan left, "updated N min ago" right (when stale the bar below says how old)
    g.text(&tab_title(snap), Rect::new(l, 0.0, 300.0, 20.0), &f.menu, T1.fade(ca), Align::Left);
    if let (Some(s), None) = (snap, stale) {
        g.text(&updated_text(s.fetched_at, now), Rect::new(EXP_W - 24.0 - 220.0, 0.0, 220.0, 20.0), &f.tiny, T2.fade(ca), Align::Right);
    }

    // the stale bar, full width: "? Data from 15 h ago · Run Claude Code once to refresh the sign-in"
    let off = match stale {
        Some(r) => {
            let bar = Rect::new(l, 22.0, EXP_W - 2.0 * l, 22.0);
            g.fill_rrect(bar, 6.0, U_STALE_BAR.fade(ca));
            let text = stale_banner(r, a.usage.key_error, snap.map(|s| s.fetched_at), now);
            let inner = bar.w - 20.0;
            let font = if g.text_width(&text, &f.small) <= inner { &f.small } else { &f.tiny };
            g.text(&text, Rect::new(bar.x + 10.0, bar.y, inner, bar.h), font, U_AMBER.fade(ca), Align::Left);
            STALE_BAR_H
        }
        None => 0.0,
    };

    // an answer with no limits in it reads the same as no answer yet
    match snap.filter(|s| !s.limits.is_empty()) {
        None => {
            let msg = if a.usage.error.is_some() { "No usage data yet" } else { "Loading usage\u{2026}" };
            g.text(msg, Rect::new(l, 40.0 + off, lw, 22.0), &f.small, T2.fade(ca), Align::Left);
        }
        Some(s) => {
            let ms = meters(s, a.cfg.usage_warn, a.cfg.usage_crit, now, stale.is_some(), crate::usage::local_offset_at);
            let has_forecast = ms.iter().any(|m| m.forecast.is_some());
            let top = 21.0 + off;
            let bottom = 167.0 - if has_forecast { 14.0 } else { 0.0 };
            let full_h = 44.0;
            let compact = ms.len() as f32 * full_h > bottom - top + 0.5;
            let row_h = if compact { 26.0 } else { full_h };
            let fit = (((bottom - top) / row_h).floor() as usize).max(1);
            let shown = if ms.len() > fit { fit - 1 } else { ms.len() };
            let mut y = top;
            for m in ms.iter().take(shown) {
                let warm = m.level != Level::Normal;
                let fill = if warm { U_AMBER } else { U_BLUE };
                let pct_col = if warm && stale.is_none() { U_AMBER } else { num };
                if compact {
                    g.text(&m.name, Rect::new(l, y, 112.0, 16.0), &f.small, num.fade(ca), Align::Left);
                    // an ended window's "–" is narrow: its longer text may use the room
                    let pct_w = if m.pct == crate::usage::DASH { 16.0 } else { 48.0 };
                    g.text(&m.reset, Rect::new(l + 112.0, y, lw - 112.0 - pct_w, 16.0), &f.tiny, T2.fade(ca), Align::Left);
                    g.text(&m.pct, Rect::new(l + lw - 48.0, y, 48.0, 16.0), &f.small, pct_col.fade(dim * ca), Align::Right);
                } else {
                    g.text(&m.name, Rect::new(l, y, lw - 80.0, 18.0), &f.small, num.fade(ca), Align::Left);
                    g.text(&m.pct, Rect::new(l + lw - 80.0, y - 1.0, 80.0, 20.0), &f.title, pct_col.fade(dim * ca), Align::Right);
                }
                let bar_y = y + if compact { 17.0 } else { 20.0 };
                let bar_h = if compact { 6.0 } else { 8.0 };
                let track = Rect::new(l, bar_y, lw, bar_h);
                g.fill_rrect(track, bar_h / 2.0, U_TRACK.fade(ca));
                if m.frac > 0.0 {
                    let fw = (lw * m.frac).max(bar_h);
                    g.fill_rrect(Rect::new(l, bar_y, fw, bar_h), bar_h / 2.0, fill.fade(dim * ca));
                }
                // the pace tick: where an even pace would put you now
                if let Some(t) = m.tick {
                    let tx = (l + lw * t - 1.0).clamp(l, l + lw - 2.0);
                    g.fill_rrect(Rect::new(tx, bar_y - 3.0, 2.0, bar_h + 6.0), 1.0, U_TICK.fade(dim * ca));
                }
                if !compact {
                    g.text(&m.reset, Rect::new(l, bar_y + bar_h + 2.0, lw, 14.0), &f.tiny, T2.fade(ca), Align::Left);
                }
                y += row_h;
                if let Some(fc) = &m.forecast {
                    g.text(fc, Rect::new(l, y - 2.0, lw, 14.0), &f.tiny, T2.fade(dim * ca), Align::Left);
                    y += 14.0;
                }
            }
            if shown < ms.len() {
                g.text(&format!("+{} more", ms.len() - shown), Rect::new(l, y, lw, 14.0), &f.tiny, T2.fade(ca), Align::Left);
            }
            // legend
            let ly = 168.0;
            g.fill_rrect(Rect::new(l + 1.0, ly + 1.0, 2.0, 12.0), 1.0, U_TICK.fade(ca));
            g.text("white tick = where an even pace would put you", Rect::new(l + 10.0, ly, lw - 10.0, 14.0), &f.tiny, T2.fade(ca), Align::Left);

            // this week by product: rows at 0% are left out, and the section when all are
            let products = shown_products(s);
            if !products.is_empty() {
                g.text("This week by product", Rect::new(rx, 24.0 + off, rw, 18.0), &f.small, T1.fade(ca), Align::Left);
            }
            let mut py = 46.0 + off;
            // with the stale bar there is room for three
            for p in products.iter().take(if off > 0.0 { 3 } else { 4 }) {
                g.text(&p.name, Rect::new(rx, py, rw - 44.0, 14.0), &f.tiny, T2.fade(ca), Align::Left);
                g.text(&format!("{:.0}%", p.percent), Rect::new(rx + rw - 44.0, py, 44.0, 14.0), &f.tiny, num.fade(dim * ca), Align::Right);
                let tr = Rect::new(rx, py + 16.0, rw, 4.0);
                g.fill_rrect(tr, 2.0, U_TRACK.fade(ca));
                let frac = (p.percent / 100.0).clamp(0.0, 1.0);
                if frac > 0.0 {
                    g.fill_rrect(Rect::new(rx, py + 16.0, (rw * frac).max(4.0), 4.0), 2.0, U_PRODUCT.fade(dim * ca));
                }
                py += 23.0;
            }
        }
    }

    // footer: source and the refresh button (off for 5 s after a click)
    let source = snap.map(|s| s.source).unwrap_or_default();
    g.text(&format!("{} \u{00B7} every 2 min", source.text()), Rect::new(l, 182.0, 360.0, 18.0), &f.tiny, T2.fade(ca), Align::Left);
    let btn = Rect::new(EXP_W - 24.0 - 76.0, 179.0, 76.0, 24.0);
    let ready = a.usage_refresh_ready();
    if ready {
        hits.push(Hit { r: btn, act: Act::UsageRefresh });
    }
    let bg = if ready && hot(a, Act::UsageRefresh) { HOVER } else { SURF };
    g.fill_rrect(btn, 8.0, bg.fade(ca));
    g.text("Refresh", btn, &f.small, (if ready { T1 } else { T3 }).fade(ca), Align::Center);
}

fn page_stats(a: &App, ca: f32) {
    let g = &a.gfx;
    let (w, h, gap) = (280.0, 92.0, 12.0);
    let at = |c: f32, r: f32| Rect::new(14.0 + c * (w + gap), 6.0 + r * (h + gap), w, h);
    stat_tile(g, at(0.0, 0.0), '\u{E9D9}', "CPU", &format!("{}%", a.stat_cpu), "", Some(a.bar_cpu), C_CPU, ca);
    stat_tile(g, at(1.0, 0.0), '\u{E964}', "Memory", &format!("{}%", a.stat_mem), "", Some(a.bar_mem), C_MEM, ca);
    // CPU history beside the value
    let r = at(0.0, 0.0);
    let n = a.stat_hist.len();
    for (i, v) in a.stat_hist.iter().enumerate() {
        let bh = 2.0 + v.clamp(0.0, 1.0) * 22.0;
        g.fill_rrect(Rect::new(r.x + r.w - 16.0 - (n - i) as f32 * 4.6, r.y + 62.0 - bh, 3.0, bh), 1.5, C_CPU.fade(((i + 1) as f32 / n.max(1) as f32) * 0.7 * ca));
    }
    match sys::battery_info() {
        Some(b) => {
            let state = if b.charging { "Charging" } else if b.plugged { "Plugged in" } else { "On battery" };
            let col = if b.percent <= 20 && !b.charging { Color(1.0, 0.45, 0.4, 1.0) } else { C_BAT };
            stat_tile(g, at(0.0, 1.0), '\u{E83F}', "Battery", &format!("{}%", b.percent), state, Some(b.percent as f32 / 100.0), col, ca);
        }
        None => stat_tile(g, at(0.0, 1.0), '\u{E83F}', "Power", "Plugged in", "No battery", None, C_BAT, ca),
    }
    let up = sys::uptime_secs();
    let (d, hh, m) = (up / 86400, (up % 86400) / 3600, (up % 3600) / 60);
    let text = if d > 0 { format!("{d}d {hh}h {m}m") } else { format!("{hh}h {m}m") };
    stat_tile(g, at(1.0, 1.0), '\u{E916}', "Uptime", &text, "", None, C_UP, ca);
}

// ------------------------------------------------------------- clipboard ----

fn page_clipboard(a: &App, ca: f32, hits: &mut Vec<Hit>) {
    let g = &a.gfx;
    let f = &g.fonts;
    let view = a.clip_view();

    let total = a.pins.len() + a.clips.len();
    let head = if total == 0 {
        "Clipboard".to_string()
    } else {
        format!("Clipboard  \u{00B7}  {}", total)
    };
    g.text(&head, Rect::new(28.0, 12.0, 200.0, 24.0), &f.small, C_MEM.fade(ca), Align::Left);
    if !a.clips.is_empty() {
        let r = Rect::new(EXP_W - 112.0, 12.0, 64.0, 24.0);
        hits.push(Hit { r, act: Act::ClipClear });
        if hot(a, Act::ClipClear) {
            g.fill_rrect(r, 12.0, Color::white(0.10 * ca));
        }
        g.text("Clear", r, &f.small, C_PINK.fade(ca), Align::Center);
    }
    // search chip: click, type to filter, Enter keeps it, Esc clears it
    let sr = Rect::new(EXP_W - 252.0, 12.0, 132.0, 24.0);
    let typing = a.entry_search;
    if typing || !a.clip_filter.is_empty() {
        let mut t = a.clip_filter.clone();
        if typing {
            t.push('\u{2502}');
        }
        g.fill_rrect(sr, 12.0, Color::white(0.14 * ca));
        g.text(&t, Rect::new(sr.x + 10.0, sr.y, sr.w - 30.0, sr.h), &f.small, T1.fade(ca), Align::Left);
        if !typing {
            let x = Rect::new(sr.x + sr.w - 24.0, sr.y, 24.0, sr.h);
            hits.push(Hit { r: sr, act: Act::ClipSearch });
            hits.push(Hit { r: x, act: Act::ClipSearchClear });
            g.icon('\u{E711}', x, &f.icon14, (if hot(a, Act::ClipSearchClear) { T1 } else { T2 }).fade(ca));
        }
    } else {
        hits.push(Hit { r: sr, act: Act::ClipSearch });
        if hot(a, Act::ClipSearch) {
            g.fill_rrect(sr, 12.0, Color::white(0.10 * ca));
        }
        g.icon('\u{E721}', Rect::new(sr.x + 4.0, sr.y, 24.0, sr.h), &f.icon14, T3.fade(ca));
        g.text("Search", Rect::new(sr.x + 30.0, sr.y, sr.w - 34.0, sr.h), &f.small, T3.fade(ca), Align::Left);
    }

    if view.is_empty() {
        let (l1, l2) = if a.clip_filter.is_empty() {
            ("Copy something and it will appear here.", "Click an item to paste it. Click the star to pin it as a saved snippet.")
        } else {
            ("No matches.", "Press Esc in the search box to clear the filter.")
        };
        g.text(l1, Rect::new(0.0, 80.0, EXP_W, 24.0), &f.body, T3.fade(ca), Align::Center);
        g.text(l2, Rect::new(0.0, 104.0, EXP_W, 20.0), &f.small, T3.fade(ca * 0.8), Align::Center);
        return;
    }

    for row in 0..CLIP_ROWS {
        let idx = a.clip_scroll + row;
        let Some((text, pinned)) = view.get(idx) else { break };
        let r = Rect::new(24.0, 40.0 + row as f32 * 31.0, EXP_W - 48.0, 28.0);
        let act = Act::ClipItem(idx);
        hits.push(Hit { r, act });
        let pin = Rect::new(r.x + r.w - 32.0, r.y, 30.0, r.h);
        let pact = Act::ClipPin(idx);
        hits.push(Hit { r: pin, act: pact });
        let (kind, kc) = clip_kind(text);
        if hot(a, act) || hot(a, pact) {
            g.fill_rrect(r, 10.0, Color::white(0.12 * ca));
        } else {
            g.fill_rrect(r, 10.0, Color::white(0.04 * ca));
        }
        g.fill_rrect(r, 10.0, kc.fade(0.06 * ca));
        // a round chip in the colour of the kind of thing copied
        let chip = Rect::new(r.x + 6.0, r.y + 3.0, 22.0, 22.0);
        g.fill_circle(chip.cx(), chip.cy(), 11.0, kc.fade(0.20 * ca));
        g.icon(kind, chip, &f.icon14, kc.fade(ca));
        g.text(&preview(text), Rect::new(r.x + 38.0, r.y, r.w - 76.0, r.h), &f.body, T1.fade(ca), Align::Left);
        let (glyph, col) = if *pinned {
            ('\u{E735}', C_GOLD)
        } else if hot(a, pact) {
            ('\u{E734}', T1)
        } else {
            ('\u{E734}', T3)
        };
        g.icon(glyph, pin, &f.icon14, col.fade(ca * if *pinned || hot(a, act) || hot(a, pact) { 1.0 } else { 0.6 }));
    }

    // scroll bar: the thumb's size shows how much of the list is on screen, its place where you are
    if view.len() > CLIP_ROWS {
        let (top, h) = (40.0, CLIP_ROWS as f32 * 31.0 - 3.0);
        let track = Rect::new(EXP_W - 17.0, top, 4.0, h);
        g.fill_rrect(track, 2.0, Color::white(0.07 * ca));
        let thumb_h = (h * CLIP_ROWS as f32 / view.len() as f32).max(18.0);
        let frac = a.clip_scroll as f32 / (view.len() - CLIP_ROWS) as f32;
        g.fill_rrect(Rect::new(track.x, top + (h - thumb_h) * frac.clamp(0.0, 1.0), 4.0, thumb_h), 2.0, C_MEM.fade(0.8 * ca));
    }
}

const C_GOLD: Color = Color(1.0, 0.82, 0.28, 1.0);
const C_PINK: Color = Color(1.0, 0.50, 0.62, 1.0);

/// What kind of thing was copied: an icon and a colour for its row.
fn clip_kind(s: &str) -> (char, Color) {
    match clip_kind_of(s) {
        ClipKind::Link => ('\u{E71B}', C_CPU),
        ClipKind::Mail => ('\u{E715}', C_BAT),
        ClipKind::Path => ('\u{E8B7}', C_MEM),
        ClipKind::Code => ('\u{E943}', C_PINK),
        ClipKind::Text => ('\u{E8A5}', C_UP),
    }
}

// ------------------------------------------------------------------ apps ----

fn spinner(g: &Gfx, cx: f32, cy: f32, r: f32, t: f32, col: Color, ca: f32) {
    for i in 0..10 {
        let ang = t * 6.0 - i as f32 * 0.55;
        g.fill_circle(cx + r * ang.cos(), cy + r * ang.sin(), 3.4 - i as f32 * 0.25, col.fade((1.0 - i as f32 / 10.0) * ca));
    }
}

fn page_apps(a: &App, ca: f32, hits: &mut Vec<Hit>) {
    if a.picking {
        page_app_picker(a, ca, hits);
        return;
    }
    let g = &a.gfx;
    let f = &g.fonts;
    let (cols, tw, th) = (6usize, 88.0, 86.0);
    let gap = (EXP_W - 56.0 - cols as f32 * tw) / (cols as f32 - 1.0);
    let cell = |i: usize| {
        let (c, r) = (i % cols, i / cols);
        Rect::new(28.0 + c as f32 * (tw + gap), 6.0 + r as f32 * (th + 8.0), tw, th)
    };
    for (i, e) in a.apps.iter().enumerate().take(12) {
        let rect = cell(i);
        let act = Act::Launch(i);
        hits.push(Hit { r: rect, act });
        let x = Rect::new(rect.x + rect.w - 22.0, rect.y + 3.0, 19.0, 19.0);
        let xact = Act::AppUnpin(i);
        hits.push(Hit { r: x, act: xact });
        let over = hot(a, act) || hot(a, xact);
        let k = hot_k(a, act).max(hot_k(a, xact));
        g.fill_rrect(rect, 16.0, Color::white((0.05 + 0.07 * k) * ca));
        let ic = Rect::new(rect.cx() - 18.0, rect.y + 10.0, 36.0, 36.0);
        match a.app_icons.get(i).and_then(|b| b.as_ref()) {
            Some(bmp) => g.draw_bitmap(bmp, ic, 0.0, ca),
            None => {
                let hue = name_color(&e.name);
                g.fill_circle(ic.cx(), ic.cy(), 18.0, hue.fade(ca));
                let letter: String = e.name.chars().next().map(|c| c.to_uppercase().collect()).unwrap_or_default();
                g.text(&letter, ic, &g.fonts.title, Color(0.0, 0.0, 0.0, 0.75 * ca), Align::Center);
            }
        }
        g.text(&e.name, Rect::new(rect.x + 4.0, rect.y + 52.0, rect.w - 8.0, 24.0), &f.tiny, T2.fade(ca), Align::Center);
        if over {
            // unpin
            g.fill_circle(x.cx(), x.cy(), 8.5, Color(0.0, 0.0, 0.0, 0.75 * ca));
            g.icon('\u{E711}', x, &f.icon14, (if hot(a, xact) { Color(1.0, 0.5, 0.5, 1.0) } else { T1 }).fade(ca));
        }
    }
    if a.apps.len() < 12 {
        let rect = cell(a.apps.len());
        hits.push(Hit { r: rect, act: Act::AppAdd });
        let on = hot(a, Act::AppAdd);
        g.fill_rrect(rect, 16.0, Color::white((if on { 0.12 } else { 0.04 }) * ca));
        g.stroke_rrect(rect, 16.0, Color::white((if on { 0.35 } else { 0.14 }) * ca), 1.0);
        g.fill_circle(rect.cx(), rect.y + 28.0, 18.0, a.accent.fade((if on { 0.4 } else { 0.22 }) * ca));
        g.icon('\u{E710}', Rect::new(rect.cx() - 18.0, rect.y + 10.0, 36.0, 36.0), &f.icon14, a.accent.fade(ca));
        g.text("Add app", Rect::new(rect.x + 4.0, rect.y + 52.0, rect.w - 8.0, 24.0), &f.tiny, T2.fade(ca), Align::Center);
    }
}

fn page_shelf(a: &App, ca: f32, hits: &mut Vec<Hit>) {
    let g = &a.gfx;
    let f = &g.fonts;
    let area = Rect::new(20.0, 2.0, EXP_W - 40.0, 202.0);
    if a.shelf_hover {
        // a file is being dragged over the notch
        g.fill_rrect(area, 18.0, a.accent.fade(0.14 * ca));
        g.stroke_rrect(area, 18.0, a.accent.fade(0.9 * ca), 2.0);
        g.text("Drop to add to the shelf", area, &f.body, T1.fade(ca), Align::Center);
        return;
    }
    if a.shelf.is_empty() {
        g.stroke_rrect(area, 18.0, Color::white(0.14 * ca), 1.0);
        g.icon('\u{E896}', Rect::new(area.cx() - 20.0, 62.0, 40.0, 40.0), &f.icon22, a.accent.fade(ca));
        g.text("Drop files here to keep them handy", Rect::new(area.x, 108.0, area.w, 24.0), &f.body, T1.fade(ca), Align::Center);
        g.text("Drag them back out into any app. Click one to open it.", Rect::new(area.x, 132.0, area.w, 22.0), &f.small, T3.fade(ca), Align::Center);
        return;
    }
    let (cols, tw, th) = (6usize, 88.0, 86.0);
    let gap = (EXP_W - 56.0 - cols as f32 * tw) / (cols as f32 - 1.0);
    for (i, path) in a.shelf.iter().enumerate() {
        let (c, r) = (i % cols, i / cols);
        let rect = Rect::new(28.0 + c as f32 * (tw + gap), 4.0 + r as f32 * (th + 6.0), tw, th);
        let act = Act::ShelfItem(i);
        hits.push(Hit { r: rect, act });
        let x = Rect::new(rect.x + rect.w - 22.0, rect.y + 3.0, 19.0, 19.0);
        let xact = Act::ShelfDel(i);
        hits.push(Hit { r: x, act: xact });
        let over = hot(a, act) || hot(a, xact);
        let k = hot_k(a, act).max(hot_k(a, xact));
        g.fill_rrect(rect, 16.0, Color::white((0.05 + 0.07 * k) * ca));
        let ic = Rect::new(rect.cx() - 18.0, rect.y + 10.0, 36.0, 36.0);
        let name = std::path::Path::new(path).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| path.clone());
        match a.shelf_icons.get(i).and_then(|b| b.as_ref()) {
            Some(bmp) => g.draw_bitmap(bmp, ic, 0.0, ca),
            None => g.icon('\u{E8A5}', ic, &f.icon22, T2.fade(ca)),
        }
        g.text(&name, Rect::new(rect.x + 4.0, rect.y + 52.0, rect.w - 8.0, 24.0), &f.tiny, T2.fade(ca), Align::Center);
        if over {
            g.fill_circle(x.cx(), x.cy(), 8.5, Color(0.0, 0.0, 0.0, 0.75 * ca));
            g.icon('\u{E711}', x, &f.icon14, (if hot(a, xact) { Color(1.0, 0.5, 0.5, 1.0) } else { T1 }).fade(ca));
        }
    }
    let clear = Rect::new(EXP_W - 24.0 - 78.0, 190.0, 78.0, 18.0);
    hits.push(Hit { r: clear, act: Act::ShelfClear });
    g.text("Clear all", clear, &f.tiny, (if hot(a, Act::ShelfClear) { T1 } else { T3 }).fade(ca), Align::Right);
}

fn page_app_picker(a: &App, ca: f32, hits: &mut Vec<Hit>) {
    let g = &a.gfx;
    let f = &g.fonts;
    g.text("Add an app", Rect::new(28.0, 4.0, 160.0, 26.0), &f.body, T1.fade(ca), Align::Left);
    // search chip (click, then type) and Done
    let done = Rect::new(EXP_W - 24.0 - 76.0, 4.0, 76.0, 26.0);
    hits.push(Hit { r: done, act: Act::AppDone });
    g.fill_rrect(done, 13.0, (if hot(a, Act::AppDone) { Color::white(1.0) } else { Color::white(0.92) }).fade(ca));
    g.text("Done", done, &f.small, Color(0.0, 0.0, 0.0, ca), Align::Center);
    let sr = Rect::new(done.x - 12.0 - 210.0, 4.0, 210.0, 26.0);
    let typing = a.entry_search;
    if typing || !a.app_filter.is_empty() {
        let mut t = a.app_filter.clone();
        if typing {
            t.push('\u{2502}');
        }
        g.fill_rrect(sr, 13.0, Color::white(0.14 * ca));
        g.text(&t, Rect::new(sr.x + 12.0, sr.y, sr.w - 16.0, sr.h), &f.small, T1.fade(ca), Align::Left);
    } else {
        g.fill_rrect(sr, 13.0, Color::white((if hot(a, Act::AppSearch) { 0.12 } else { 0.07 }) * ca));
        g.icon('\u{E721}', Rect::new(sr.x + 6.0, sr.y, 24.0, sr.h), &f.icon14, T3.fade(ca));
        g.text("Search apps", Rect::new(sr.x + 34.0, sr.y, sr.w - 40.0, sr.h), &f.small, T3.fade(ca), Align::Left);
    }
    hits.push(Hit { r: sr, act: Act::AppSearch });
    let rf = Rect::new(sr.x - 36.0, 4.0, 26.0, 26.0);
    hits.push(Hit { r: rf, act: Act::AppRefresh });
    g.fill_rrect(rf, 13.0, Color::white((if hot(a, Act::AppRefresh) { 0.14 } else { 0.07 }) * ca));
    let deg = if a.app_loading { a.spin_t * 360.0 } else { 0.0 };
    g.rotated(rf.cx(), rf.cy(), deg, || g.icon('\u{E72C}', rf, &f.icon14, (if a.app_loading { a.accent } else { T2 }).fade(ca)));
    if a.app_loading && a.app_list.is_some() {
        g.text("Updating\u{2026}", Rect::new(130.0, 4.0, 100.0, 26.0), &f.tiny, T3.fade(ca), Align::Left);
    }

    let list = Rect::new(24.0, 40.0, EXP_W - 48.0, PICK_ROWS as f32 * 32.0);
    let Some(_) = &a.app_list else {
        // still asking Windows for the list; after 15 s offer to try again
        if a.app_load_t0.is_some_and(|t| t.elapsed().as_secs() >= 15) {
            g.text("Windows is taking longer than usual to list your apps.", Rect::new(0.0, 84.0, EXP_W, 24.0), &f.body, T2.fade(ca), Align::Center);
            let r = Rect::new(EXP_W / 2.0 - 60.0, 120.0, 120.0, 32.0);
            hits.push(Hit { r, act: Act::AppRetry });
            g.fill_rrect(r, 16.0, Color::white((if hot(a, Act::AppRetry) { 1.0 } else { 0.92 }) * ca));
            g.text("Try again", r, &f.small, Color(0.0, 0.0, 0.0, ca), Align::Center);
        } else {
            spinner(g, EXP_W / 2.0, 100.0, 16.0, a.spin_t, a.accent, ca);
            g.text("Finding your apps\u{2026}", Rect::new(0.0, 126.0, EXP_W, 22.0), &f.small, T2.fade(ca), Align::Center);
        }
        return;
    };
    let view = a.app_view();
    if view.is_empty() {
        g.text(
            if a.app_filter.is_empty() { "No apps found" } else { "No apps match that search" },
            Rect::new(0.0, 90.0, EXP_W, 24.0),
            &f.body,
            T3.fade(ca),
            Align::Center,
        );
        return;
    }
    for row in 0..PICK_ROWS {
        let idx = a.app_scroll + row;
        let Some((name, id)) = view.get(idx) else { break };
        let r = Rect::new(list.x, list.y + row as f32 * 32.0, list.w - 10.0, 28.0);
        let target = format!("shell:AppsFolder\\{id}");
        let pinned = a.apps.iter().any(|p| p.target == target);
        let act = Act::AppPick(idx);
        if !pinned {
            hits.push(Hit { r, act });
        }
        let on = hot(a, act) && !pinned;
        g.fill_rrect(r, 10.0, Color::white((if on { 0.12 } else if row % 2 == 0 { 0.05 } else { 0.0 }) * ca));
        let ic = Rect::new(r.x + 10.0, r.y + 3.0, 22.0, 22.0);
        match a.picker_icons.iter().find(|(k, _)| k == id).and_then(|(_, b)| b.as_ref()) {
            Some(bmp) => g.draw_bitmap(bmp, ic, 0.0, ca),
            None => {
                g.fill_circle(ic.cx(), ic.cy(), 11.0, name_color(name).fade(ca));
                let letter: String = name.chars().next().map(|c| c.to_uppercase().collect()).unwrap_or_default();
                g.text(&letter, ic, &f.tiny, Color(0.0, 0.0, 0.0, 0.75 * ca), Align::Center);
            }
        }
        g.text(name, Rect::new(r.x + 44.0, r.y, r.w - 150.0, r.h), &f.body, (if pinned { T3 } else { T1 }).fade(ca), Align::Left);
        let (label, col) = if pinned { ("\u{2713} Pinned", T3) } else if on { ("Pin to panel", a.accent) } else { ("", T3) };
        g.text(label, Rect::new(r.x + r.w - 130.0, r.y, 120.0, r.h), &f.small, col.fade(ca), Align::Right);
    }
    // a thin scroll bar when there is more than fits
    if view.len() > PICK_ROWS {
        let track = Rect::new(list.x + list.w - 5.0, list.y, 3.0, PICK_ROWS as f32 * 32.0 - 4.0);
        g.fill_rrect(track, 1.5, Color::white(0.08 * ca));
        let hgt = track.h * PICK_ROWS as f32 / view.len() as f32;
        let y = track.y + (track.h - hgt) * a.app_scroll as f32 / (view.len() - PICK_ROWS) as f32;
        g.fill_rrect(Rect::new(track.x, y, 3.0, hgt), 1.5, Color::white(0.3 * ca));
    }
}

// ----------------------------------------------------------------- radio ----

// States are never told apart by red against green: each one has its own shape and words,
// and the colours differ in brightness (amber and blue against grey).
/// Problems: an amber warning triangle beside the words.
const C_WARN: Color = Color(1.0, 0.74, 0.26, 1.0);
/// Playing: blue level bars beside the word "Playing".
const C_LIVE: Color = Color(0.36, 0.66, 1.0, 1.0);

/// The Radio tab icon, drawn from plain shapes: a small set with a speaker, a dial and an aerial.
fn radio_glyph(g: &Gfx, cx: f32, cy: f32, col: Color) {
    let body = Rect::new(cx - 8.5, cy - 3.0, 17.0, 11.0);
    g.stroke_rrect(body, 2.5, col, 1.4);
    g.fill_circle(cx - 3.8, cy + 2.5, 2.4, col);
    g.line((cx + 1.2, cy + 0.6), (cx + 5.4, cy + 0.6), 1.2, col);
    g.line((cx + 1.2, cy + 4.2), (cx + 5.4, cy + 4.2), 1.2, col);
    g.line((cx - 5.0, cy - 3.0), (cx + 4.5, cy - 8.0), 1.3, col);
    g.fill_circle(cx + 4.8, cy - 8.2, 1.2, col);
}

/// An amber triangle with an exclamation mark (problems).
fn warn_glyph(g: &Gfx, cx: f32, cy: f32, s: f32, col: Color, ca: f32) {
    g.fill_poly(&[(cx, cy - s * 0.55), (cx + s * 0.6, cy + s * 0.48), (cx - s * 0.6, cy + s * 0.48)], col.fade(ca));
    g.line((cx, cy - s * 0.18), (cx, cy + s * 0.14), (s * 0.13).max(1.2), BLACK.fade(ca));
    g.fill_circle(cx, cy + s * 0.31, (s * 0.07).max(0.8), BLACK.fade(ca));
}

/// An amber ring with a slash through it (no network). Not the warning triangle, so it
/// reads as "waiting for the network", not as a failed station.
fn no_net_glyph(g: &Gfx, cx: f32, cy: f32, col: Color, ca: f32) {
    g.stroke_rrect(Rect::new(cx - 5.0, cy - 5.0, 10.0, 10.0), 5.0, col.fade(ca), 1.5);
    g.line((cx - 3.4, cy + 3.4), (cx + 3.4, cy - 3.4), 1.5, col.fade(ca));
}

/// Three level bars (playing).
fn live_glyph(g: &Gfx, x: f32, cy: f32, col: Color, ca: f32) {
    for (i, h) in [6.0f32, 10.0, 7.5].iter().enumerate() {
        g.fill_rrect(Rect::new(x + i as f32 * 3.6, cy + 5.0 - h, 2.4, *h), 1.0, col.fade(ca));
    }
}

/// Three dots (connecting, buffering).
fn wait_glyph(g: &Gfx, x: f32, cy: f32, col: Color, ca: f32) {
    for i in 0..3 {
        g.fill_circle(x + 1.5 + i as f32 * 4.0, cy, 1.4, col.fade(ca));
    }
}

/// "MP3 · 128 kbps", "HLS", "AAC".
fn codec_text(st: &crate::tuner::Station) -> String {
    let c = st.codec_label();
    match (c.is_empty(), st.bitrate_label()) {
        (false, Some(b)) => format!("{c} \u{00B7} {b}"),
        (true, Some(b)) => b,
        _ => c,
    }
}

fn page_radio(a: &App, ca: f32, hits: &mut Vec<Hit>) {
    let g = &a.gfx;
    let f = &g.fonts;
    let rad = &a.rad;

    // ---- now playing strip: play/stop, the station, and a status line with its own shape
    let strip = Rect::new(24.0, 0.0, EXP_W - 48.0, 46.0);
    g.fill_rrect(strip, 16.0, SURF.fade(ca));
    let btn = Rect::new(strip.x + 7.0, strip.y + 6.0, 34.0, 34.0);
    let playing = rad.active() && rad.status != RStatus::Paused;
    if rad.now.is_some() {
        hits.push(Hit { r: btn, act: Act::RadioToggle });
        let k = if hot(a, Act::RadioToggle) { 1.0 } else { 0.9 };
        g.fill_circle(btn.cx(), btn.cy(), 16.0, Color::white(k * ca));
        g.icon(if playing { '\u{E71A}' } else { '\u{E768}' }, btn, &f.icon14, BLACK.fade(ca));
    } else {
        g.fill_circle(btn.cx(), btn.cy(), 16.0, Color::white(0.10 * ca));
        g.icon('\u{E768}', btn, &f.icon14, T3.fade(ca));
    }
    let tx = strip.x + 52.0;
    let tw = strip.w - 60.0;
    let name = rad.now.as_ref().map_or("Radio", |s| s.name.as_str());
    g.text(name, Rect::new(tx, strip.y + 4.0, tw, 22.0), &f.body, (if rad.now.is_some() { T1 } else { T2 }).fade(ca), Align::Left);
    let line = Rect::new(tx + 16.0, strip.y + 25.0, tw - 16.0, 17.0);
    let gy = line.cy();
    match &rad.status {
        RStatus::Error(e) => {
            warn_glyph(g, tx + 5.5, gy, 11.0, C_WARN, ca);
            g.text(e, line, &f.tiny, C_WARN.fade(ca), Align::Left);
        }
        RStatus::Playing => {
            live_glyph(g, tx, gy, C_LIVE, ca);
            let mut t = String::from("Playing");
            if let Some(s) = &rad.now {
                for part in [s.countrycode.clone(), codec_text(s)] {
                    if !part.is_empty() {
                        t.push_str(&format!("  \u{00B7}  {part}"));
                    }
                }
            }
            g.text(&t, line, &f.tiny, T2.fade(ca), Align::Left);
        }
        RStatus::NoNetwork => {
            no_net_glyph(g, tx + 5.5, gy, C_WARN, ca);
            g.text("No network", line, &f.tiny, C_WARN.fade(ca), Align::Left);
        }
        RStatus::Connecting | RStatus::Reconnecting | RStatus::Buffering => {
            wait_glyph(g, tx, gy, T2, ca);
            let t = match rad.status {
                RStatus::Connecting => "Connecting...",
                RStatus::Reconnecting => "Reconnecting...",
                _ => "Buffering...",
            };
            g.text(t, line, &f.tiny, T2.fade(ca), Align::Left);
        }
        RStatus::Paused => {
            for dx in [1.0f32, 5.5] {
                g.fill_rrect(Rect::new(tx + dx, gy - 4.5, 2.6, 9.0), 1.0, T2.fade(ca));
            }
            g.text("Paused", line, &f.tiny, T2.fade(ca), Align::Left);
        }
        RStatus::Idle if rad.now.is_some() => {
            g.fill_rrect(Rect::new(tx + 1.0, gy - 4.0, 8.0, 8.0), 1.5, T3.fade(ca));
            g.text("Stopped", line, &f.tiny, T3.fade(ca), Align::Left);
        }
        RStatus::Idle => {
            g.text("Pick a station below to play it", Rect::new(tx, line.y, tw, line.h), &f.tiny, T3.fade(ca), Align::Left);
        }
    }

    // ---- list switcher: Top / Search / Favorites (the shown one is brighter and filled)
    let y = 54.0;
    let top_label = match &rad.country {
        Some(cc) => format!("Top {cc}"),
        None => "Top".to_string(),
    };
    let fav_label = if rad.favs.is_empty() { "Favorites".to_string() } else { format!("Favorites {}", rad.favs.len()) };
    let mut x = 24.0;
    for (list, label, w) in [(RList::Top, top_label, 66.0), (RList::Search, "Search".to_string(), 66.0), (RList::Favs, fav_label, 96.0)] {
        let r = Rect::new(x, y, w, 26.0);
        let act = Act::RadioList(list);
        hits.push(Hit { r, act });
        let on = rad.list == list;
        let k = hot_k(a, act);
        g.fill_rrect(r, 13.0, Color::white((if on { 0.16 } else { 0.07 * k }) * ca));
        g.text(&label, r, &f.small, (if on { T1 } else { mix(T3, T2, k) }).fade(ca), Align::Center);
        x += w + 6.0;
    }
    // search box: click, type, Enter searches
    let sr = Rect::new(EXP_W - 24.0 - 262.0, y, 262.0, 26.0);
    let typing = a.entry_search && a.page == Page::Radio;
    hits.push(Hit { r: sr, act: Act::RadioSearch });
    if typing || !rad.query.is_empty() {
        let mut t = rad.query.clone();
        if typing {
            t.push('\u{2502}');
        }
        g.fill_rrect(sr, 13.0, Color::white(0.14 * ca));
        g.text(&t, Rect::new(sr.x + 12.0, sr.y, sr.w - 40.0, sr.h), &f.small, T1.fade(ca), Align::Left);
        if !typing {
            let xr = Rect::new(sr.x + sr.w - 26.0, sr.y, 26.0, sr.h);
            hits.push(Hit { r: xr, act: Act::RadioSearchClear });
            g.icon('\u{E711}', xr, &f.icon14, (if hot(a, Act::RadioSearchClear) { T1 } else { T2 }).fade(ca));
        }
    } else {
        g.fill_rrect(sr, 13.0, Color::white((if hot(a, Act::RadioSearch) { 0.12 } else { 0.07 }) * ca));
        g.icon('\u{E721}', Rect::new(sr.x + 6.0, sr.y, 24.0, sr.h), &f.icon14, T3.fade(ca));
        g.text("Name, genre, or country code like DE", Rect::new(sr.x + 32.0, sr.y, sr.w - 38.0, sr.h), &f.small, T3.fade(ca), Align::Left);
    }

    // ---- the list
    let list = Rect::new(24.0, RADIO_LIST_Y, EXP_W - 48.0, RADIO_ROWS as f32 * RADIO_PITCH);
    let mid = |l1: &str, l2: &str| {
        g.text(l1, Rect::new(0.0, list.y + 22.0, EXP_W, 22.0), &f.body, T2.fade(ca), Align::Center);
        g.text(l2, Rect::new(0.0, list.y + 46.0, EXP_W, 20.0), &f.small, T3.fade(ca), Align::Center);
    };
    if rad.loading() {
        spinner(g, EXP_W / 2.0, list.y + 34.0, 14.0, a.spin_t, a.accent, ca);
        g.text("Loading stations\u{2026}", Rect::new(0.0, list.y + 60.0, EXP_W, 20.0), &f.small, T2.fade(ca), Align::Center);
        return;
    }
    if rad.failed() {
        let msg = "Station list unavailable, try again later";
        let w = 290.0;
        warn_glyph(g, EXP_W / 2.0 - w / 2.0 + 8.0, list.y + 27.0, 14.0, C_WARN, ca);
        g.text(msg, Rect::new(EXP_W / 2.0 - w / 2.0 + 22.0, list.y + 16.0, w, 22.0), &f.body, C_WARN.fade(ca), Align::Left);
        let r = Rect::new(EXP_W / 2.0 - 55.0, list.y + 52.0, 110.0, 28.0);
        hits.push(Hit { r, act: Act::RadioRetry });
        g.fill_rrect(r, 14.0, Color::white((if hot(a, Act::RadioRetry) { 1.0 } else { 0.92 }) * ca));
        g.text("Try again", r, &f.small, BLACK.fade(ca), Align::Center);
        return;
    }
    let view = rad.view();
    if view.is_empty() {
        match rad.list {
            RList::Search if rad.searched.is_empty() => mid("Search the world's radio stations", "Type a name, a genre like jazz, or a country code like DE, then press Enter"),
            RList::Search => mid(&format!("No stations found for \u{201C}{}\u{201D}", rad.searched), "Try another name, a genre, or a two-letter country code"),
            RList::Favs => mid("No favorites yet", "Click the star on a station to keep it here"),
            RList::Top => mid("No stations found", "Try a search instead"),
        }
        return;
    }
    // Favorites rows get a grip and can be dragged into a new order
    let favs = rad.list == RList::Favs;
    let dragged = if favs { a.fav_drag_view() } else { None };
    let slide = if favs { a.fav_slide.as_ref() } else { None };
    let now_t = std::time::Instant::now();
    let row_rect = |y: f32| Rect::new(list.x, y, list.w - 10.0, 27.0);
    // one station row; `lifted` is the row being dragged (drawn last, no hit targets)
    let draw_row = |hits: &mut Vec<Hit>, idx: usize, st: &crate::tuner::Station, r: Rect, stripe: bool, lifted: bool| {
        let act = Act::RadioPlay(idx);
        let sact = Act::RadioStar(idx);
        let gact = Act::RadioGrip(idx);
        let star = Rect::new(r.x + r.w - 32.0, r.y, 30.0, r.h);
        let grip = Rect::new(r.x, r.y, FAV_GRIP_W, r.h);
        if !lifted && dragged.is_none() {
            hits.push(Hit { r, act });
            hits.push(Hit { r: star, act: sact });
            if favs {
                hits.push(Hit { r: grip, act: gact });
            }
        }
        let now = rad.is_now(st);
        let over = hot(a, act) || hot(a, sact) || hot(a, gact);
        if lifted {
            // lifted: a soft shadow under a lighter row with a thin outline (brightness and shape, not hue)
            g.fill_rrect(Rect::new(r.x + 1.0, r.y + 3.0, r.w, r.h), 10.0, Color(0.0, 0.0, 0.0, 0.45 * ca));
            g.fill_rrect(r, 10.0, Color(0.16, 0.16, 0.17, ca));
            g.fill_rrect(r, 10.0, if now { a.accent.fade(0.22 * ca) } else { Color::white(0.10 * ca) });
            g.stroke_rrect(r, 10.0, Color::white(0.38 * ca), 1.0);
        } else {
            let bg = if now { a.accent.fade(0.18) } else if over { Color::white(0.12) } else if stripe { Color::white(0.05) } else { Color::white(0.0) };
            g.fill_rrect(r, 10.0, bg.fade(ca));
        }
        // Favorites: a 2 x 3 dot grip at the far left, dim, brighter on hover or while dragged
        let dx = if favs { FAV_GRIP_W - 6.0 } else { 0.0 };
        if favs {
            let gc = Color::white(if lifted || hot(a, gact) { 0.85 } else if over { 0.45 } else { 0.25 });
            let (cx, cy) = (grip.cx(), grip.cy());
            for (ox, oy) in [(-2.5, -4.5), (2.5, -4.5), (-2.5, 0.0), (2.5, 0.0), (-2.5, 4.5), (2.5, 4.5)] {
                g.fill_circle(cx + ox, cy + oy, 1.4, gc.fade(ca));
            }
        }
        // left: level bars on the station playing, a play triangle on the one under the pointer
        let (gx, gy) = (r.x + 10.0 + dx, r.cy());
        if now {
            live_glyph(g, gx, gy, C_LIVE, ca);
        } else if hot(a, act) {
            g.fill_poly(&[(gx, gy - 5.0), (gx + 8.5, gy), (gx, gy + 5.0)], T1.fade(ca));
        }
        g.text(&st.name, Rect::new(r.x + 30.0 + dx, r.y, r.w - 30.0 - dx - 200.0, r.h), &f.body, T1.fade(ca), Align::Left);
        g.text(&st.countrycode, Rect::new(r.x + r.w - 196.0, r.y, 30.0, r.h), &f.tiny, T2.fade(ca), Align::Center);
        g.text(&codec_text(st), Rect::new(r.x + r.w - 160.0, r.y, 124.0, r.h), &f.tiny, T3.fade(ca), Align::Left);
        // a filled star for favorites, an outline for the rest
        let (glyph, col, alpha) = if rad.is_fav(st) {
            ('\u{E735}', C_GOLD, 1.0)
        } else if hot(a, sact) {
            ('\u{E734}', T1, 1.0)
        } else {
            ('\u{E734}', T3, if over { 1.0 } else { 0.6 })
        };
        g.icon(glyph, star, &f.icon14, col.fade(ca * alpha));
    };
    if let Some(sl) = slide {
        // rows easing between slots (drag, drop or cancel): draw every row at its slot,
        // clipped to the list so rows moving in or out of view don't spill over
        let clip = Rect::new(list.x - 2.0, list.y - 1.0, list.w + 4.0, list.h);
        g.clipped(clip, || {
            for (k, st) in view.iter().enumerate() {
                if dragged.is_some_and(|(i, _)| i == k) {
                    continue;
                }
                let y = list.y + (sl.at(k, now_t) - rad.scroll as f32) * RADIO_PITCH;
                if y <= list.y - RADIO_PITCH || y >= list.y + list.h {
                    continue;
                }
                let stripe = ((sl.to.get(k).copied().unwrap_or(k as f32) - rad.scroll as f32).round() as i32).rem_euclid(2) == 0;
                draw_row(hits, k, st, row_rect(y), stripe, false);
            }
        });
        if let Some((i, top)) = dragged {
            if let Some(st) = view.get(i) {
                draw_row(hits, i, st, row_rect(top), false, true);
            }
        }
    } else {
        for row in 0..RADIO_ROWS {
            let idx = rad.scroll + row;
            let Some(st) = view.get(idx) else { break };
            draw_row(hits, idx, st, row_rect(list.y + row as f32 * RADIO_PITCH), row % 2 == 0, false);
        }
    }
    if view.len() > RADIO_ROWS {
        let track = Rect::new(list.x + list.w - 5.0, list.y, 3.0, RADIO_ROWS as f32 * RADIO_PITCH - 2.0);
        g.fill_rrect(track, 1.5, Color::white(0.08 * ca));
        let hgt = (track.h * RADIO_ROWS as f32 / view.len() as f32).max(14.0);
        let yy = track.y + (track.h - hgt) * rad.scroll as f32 / (view.len() - RADIO_ROWS) as f32;
        g.fill_rrect(Rect::new(track.x, yy, 3.0, hgt), 1.5, Color::white(0.3 * ca));
    }
}

// ----------------------------------------------------------------- tasks ----

fn page_tasks(a: &App, ca: f32, hits: &mut Vec<Hit>) {
    let g = &a.gfx;
    let f = &g.fonts;

    // ---- cards
    for (r, c) in [(Rect::new(14.0, 2.0, 208.0, 198.0), C_FOC), (Rect::new(230.0, 2.0, 190.0, 198.0), C_BAT), (Rect::new(428.0, 2.0, 158.0, 198.0), C_UP)] {
        g.fill_rrect(r, 20.0, Color::white(0.05 * ca));
        g.fill_rrect(r, 20.0, c.fade(0.07 * ca));
    }

    // ---- focus timer
    let title = if a.break_mode {
        "Break".to_string()
    } else if let Some(t) = &a.timer_task {
        let short: String = t.chars().take(20).collect();
        format!("Focus \u{00B7} {short}")
    } else {
        "Focus timer".to_string()
    };
    g.text(
        &title,
        Rect::new(28.0, 12.0, 185.0, 22.0),
        &f.small,
        (if a.break_mode { a.accent } else { C_FOC }).fade(ca),
        Align::Left,
    );
    g.text(
        &format!("Today: {} min focus \u{00B7} {} done", a.focus_today, a.done_today),
        Rect::new(28.0, 176.0, 190.0, 16.0),
        &f.tiny,
        T3.fade(ca),
        Align::Left,
    );
    let left = a.timer_remaining_ms();
    let done = !a.timer_running() && left == 0;
    let face = match (&a.entering, a.entry_timer) {
        (Some(buf), true) => format!("{}\u{2502} min", String::from_utf16_lossy(buf)),
        _ => fmt_time(left as f64 / 1000.0),
    };
    g.text(
        &face,
        Rect::new(28.0, 34.0, 175.0, 52.0),
        &f.big,
        (if done && !a.entry_timer { C_FOC } else { T1 }).fade(ca),
        Align::Left,
    );
    if a.entry_timer {
        g.text(
            "Enter to start \u{00B7} Esc to cancel",
            Rect::new(28.0, 76.0, 190.0, 16.0),
            &f.tiny,
            T3.fade(ca),
            Align::Left,
        );
    }
    if done {
        g.text(
            "Time's up",
            Rect::new(110.0, 12.0, 90.0, 22.0),
            &f.small,
            C_FOC.fade(ca),
            Align::Right,
        );
    }
    for (i, mins) in [5u32, 15, 25, 50].iter().enumerate() {
        let r = Rect::new(28.0 + i as f32 * 38.0, 94.0, 34.0, 26.0);
        let act = Act::TimerPreset(*mins);
        hits.push(Hit { r, act });
        let sel = a.timer_total_s == mins * 60;
        let bg = if hot(a, act) {
            HOVER
        } else if sel {
            C_FOC.fade(0.28)
        } else {
            SURF
        };
        g.fill_rrect(r, 13.0, bg.fade(ca));
        g.text(
            &format!("{}m", mins),
            r,
            &f.small,
            (if sel { C_FOC } else { T2 }).fade(ca),
            Align::Center,
        );
    }
    // custom length: type minutes
    let cr = Rect::new(28.0 + 4.0 * 38.0, 94.0, 34.0, 26.0);
    hits.push(Hit { r: cr, act: Act::TimerCustom });
    g.fill_rrect(cr, 13.0, (if hot(a, Act::TimerCustom) || a.entry_timer { HOVER } else { SURF }).fade(ca));
    g.icon('\u{E70F}', cr, &f.icon14, T2.fade(ca));
    let sb = Rect::new(28.0, 130.0, 108.0, 36.0);
    hits.push(Hit {
        r: sb,
        act: Act::TimerToggle,
    });
    g.fill_rrect(
        sb,
        18.0,
        C_FOC.fade((if hot(a, Act::TimerToggle) { 1.0 } else { 0.9 }) * ca),
    );
    g.text(
        if a.timer_running() { "Pause" } else { "Start" },
        sb,
        &f.body,
        Color(0.0, 0.0, 0.0, ca),
        Align::Center,
    );
    let rb = Rect::new(144.0, 130.0, 36.0, 36.0);
    hits.push(Hit {
        r: rb,
        act: Act::TimerReset,
    });
    g.fill_rrect(
        rb,
        18.0,
        (if hot(a, Act::TimerReset) { HOVER } else { SURF }).fade(ca),
    );
    g.icon('\u{E72C}', rb, &f.icon14, T1.fade(ca));

    // ---- to-do
    let tx = 240.0;
    let tw = 170.0;
    g.text(
        "To-do",
        Rect::new(tx, 12.0, 100.0, 22.0),
        &f.small,
        C_BAT.fade(ca),
        Align::Left,
    );
    for (i, t) in a.todos.iter().enumerate() {
        let y = 38.0 + i as f32 * 28.0;
        let row = Rect::new(tx, y, tw, 26.0);
        let cb = Rect::new(tx, y, 26.0, 26.0);
        let del = Rect::new(tx + tw - 24.0, y, 24.0, 26.0);
        let fb = Rect::new(tx + tw - 50.0, y, 24.0, 26.0);
        if !t.done {
            hits.push(Hit { r: fb, act: Act::TodoFocus(i) });
        }
        hits.push(Hit {
            r: cb,
            act: Act::TodoToggle(i),
        });
        hits.push(Hit {
            r: del,
            act: Act::TodoDel(i),
        });
        let over = hot(a, Act::TodoToggle(i)) || hot(a, Act::TodoDel(i)) || hot(a, Act::TodoFocus(i));
        if over {
            g.fill_rrect(row, 9.0, Color::white(0.07 * ca));
        }
        let glyph = if t.done { '\u{E73A}' } else { '\u{E739}' };
        let gc = if t.done { C_BAT } else { T2 };
        g.icon(glyph, cb, &f.icon14, gc.fade(ca));
        g.text(
            &t.text,
            Rect::new(tx + 30.0, y, tw - 30.0 - 26.0, 26.0),
            &f.small,
            (if t.done { T3 } else { T1 }).fade(ca),
            Align::Left,
        );
        if over {
            g.fill_rrect(Rect::new(tx + tw - 52.0, y + 1.0, 52.0, 24.0), 8.0, Color(0.117, 0.117, 0.117, 1.0).fade(ca));
        }
        if !t.done {
            g.icon(
                '\u{E768}',
                fb,
                &f.icon14,
                (if hot(a, Act::TodoFocus(i)) { a.accent } else { T3 }).fade(ca * if over { 1.0 } else { 0.0 }),
            );
        }
        g.icon(
            '\u{E711}',
            del,
            &f.icon14,
            (if hot(a, Act::TodoDel(i)) { T1 } else { T3 }).fade(ca * if over { 1.0 } else { 0.0 }),
        );
    }
    let y = 38.0 + a.todos.len() as f32 * 28.0;
    if let (Some(buf), false) = (&a.entering, a.entry_timer) {
        let r = Rect::new(tx, y, tw, 26.0);
        g.fill_rrect(r, 9.0, Color::white(0.14 * ca));
        let mut s = String::from_utf16_lossy(buf);
        s.push('\u{2502}'); // caret
        g.text(
            &s,
            Rect::new(r.x + 10.0, r.y, r.w - 16.0, r.h),
            &f.small,
            T1.fade(ca),
            Align::Left,
        );
        g.text(
            "Enter to add \u{00B7} Esc to cancel",
            Rect::new(tx, y + 28.0, tw, 18.0),
            &f.tiny,
            T3.fade(ca),
            Align::Left,
        );
    } else if a.todos.len() < MAX_TODO {
        let r = Rect::new(tx, y, tw, 26.0);
        hits.push(Hit {
            r,
            act: Act::TodoAdd,
        });
        if hot(a, Act::TodoAdd) {
            g.fill_rrect(r, 9.0, Color::white(0.07 * ca));
        }
        g.icon(
            '\u{E710}',
            Rect::new(tx, y, 26.0, 26.0),
            &f.icon14,
            C_BAT.fade(ca),
        );
        g.text(
            "Add task",
            Rect::new(tx + 30.0, y, 140.0, 26.0),
            &f.small,
            T3.fade(ca),
            Align::Left,
        );
    }

    // ---- calendar
    draw_calendar(a, ca);
}

fn draw_calendar(a: &App, ca: f32) {
    let g = &a.gfx;
    let f = &g.fonts;
    let (year, month, day, wday, ..) = sys::local_time();
    const MONTHS: [&str; 12] = [
        "January",
        "February",
        "March",
        "April",
        "May",
        "June",
        "July",
        "August",
        "September",
        "October",
        "November",
        "December",
    ];
    let x0 = 432.0;
    let cw = 20.0;
    g.text(
        &format!("{} {}", MONTHS[(month as usize - 1).min(11)], year),
        Rect::new(x0 - 4.0, 12.0, cw * 7.0 + 8.0, 22.0),
        &f.small,
        C_UP.fade(ca),
        Align::Center,
    );
    for (i, d) in ["S", "M", "T", "W", "T", "F", "S"].iter().enumerate() {
        g.text(
            d,
            Rect::new(x0 + i as f32 * cw, 36.0, cw, 18.0),
            &f.tiny,
            C_UP.fade(0.55 * ca),
            Align::Center,
        );
    }
    let first = first_weekday(day, wday);
    let dim = days_in_month(year, month);
    for d in 1..=dim {
        let slot = first + d - 1;
        let (c, r) = (slot % 7, slot / 7);
        let cell = Rect::new(x0 + c as f32 * cw, 56.0 + r as f32 * 20.0, cw, 20.0);
        if d == day {
            g.fill_circle(cell.cx(), cell.cy(), 9.5, C_UP.fade(ca));
            g.text(
                &d.to_string(),
                cell,
                &f.tiny,
                Color(0.0, 0.0, 0.0, ca),
                Align::Center,
            );
        } else {
            let col = if c == 0 || c == 6 { T3 } else { T2 };
            g.text(&d.to_string(), cell, &f.tiny, col.fade(ca), Align::Center);
        }
    }
}

pub(crate) use crate::cal::{days_in_month, first_of_month, first_weekday};

// --------------------------------------------------------------- helpers ----

fn slider(
    a: &App,
    r: Rect,
    frac: f32,
    act: Act,
    fill: Color,
    ca: f32,
    hits: &mut Vec<Hit>,
    enabled: bool,
) {
    let g = &a.gfx;
    let track = Rect::new(r.x, r.cy() - 3.0, r.w, 6.0);
    g.fill_rrect(track, 3.0, Color::white(0.16 * ca));
    let fw = (r.w * frac.clamp(0.0, 1.0)).max(0.0);
    // progress shows even when the app does not allow seeking; only the knob and clicks need `enabled`
    if fw > 0.5 {
        g.fill_rrect(Rect::new(r.x, track.y, fw, 6.0), 3.0, fill.fade(ca));
    }
    if enabled {
        hits.push(Hit { r, act });
        if hot(a, act) || a.seek_frac.is_some() && act == Act::Seek {
            g.fill_circle(r.x + fw, r.cy(), 7.0, Color::white(ca));
        }
    }
}

pub use crate::cal::fmt_time;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn focus_fraction_is_clamped() {
        assert_eq!(focus_fraction(1500, 1_500_000), 0.0);
        assert!((focus_fraction(1500, 750_000) - 0.5).abs() < 1e-6);
        assert_eq!(focus_fraction(1500, 0), 1.0);
        assert_eq!(focus_fraction(1500, -5), 1.0);
        assert_eq!(focus_fraction(0, 0), 1.0);
    }

    #[test]
    fn previews_collapse_whitespace_and_truncate() {
        assert_eq!(preview("a \n\t b   c"), "a b c");
        assert_eq!(preview(&"x".repeat(500)).chars().count(), 160);
    }
}
