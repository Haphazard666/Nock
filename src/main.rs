#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

#[cfg(windows)]
mod app;
#[cfg(windows)]
mod bar;
#[cfg(windows)]
mod buddy;
mod cal;
mod cast;
mod game;
mod games;
mod skins;
mod pixdata;
#[cfg(windows)]
mod scene;
#[cfg(windows)]
mod shelf;
mod gfx;
#[cfg(windows)]
mod pop;
#[cfg(windows)]
mod media;
#[cfg(windows)]
mod radio;
mod store;
#[cfg(windows)]
mod sys;
// Nock Radio: the station directory client and the player behind the Radio tab.
#[cfg(windows)]
mod tuner;
#[cfg(windows)]
mod ui;
// Claude plan usage: the data behind the usage bar item and tab.
#[cfg(windows)]
mod json;
#[cfg(windows)]
mod usage;
// U9: the browser extension's native messaging host (the claude.ai session key).
#[cfg(windows)]
mod keyhost;
#[cfg(not(windows))]
#[path = "sys_linux.rs"]
mod sys;
#[cfg(windows)]
mod gfx_win;
#[cfg(not(windows))]
mod gfx_linux;

#[cfg(windows)]
include!("win_main.rs");

#[cfg(not(windows))]
mod linux_main;
#[cfg(not(windows))]
mod media_linux;
#[cfg(not(windows))]
mod linux_pop;

#[cfg(not(windows))]
fn main() {
    linux_main::run();
}
