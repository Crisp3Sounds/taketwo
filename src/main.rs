#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

#[cfg(windows)]
mod app;
#[cfg(windows)]
mod editor;
#[cfg(windows)]
mod selftest;
#[cfg(windows)]
mod win;

#[cfg(windows)]
fn main() {
    let first = std::env::args().nth(1);
    if first.as_deref() == Some("--self-test") {
        std::process::exit(selftest::run());
    }
    app::run(first.as_deref() == Some("--background"));
}

#[cfg(not(windows))]
fn main() {
    eprintln!("Taketwo only runs on Windows.");
}
