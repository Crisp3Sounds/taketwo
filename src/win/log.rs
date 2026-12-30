use super::ffmpeg::home;
use std::{fs, io::Write, sync::Mutex};
use windows::Win32::System::SystemInformation::GetLocalTime;

/// The time now as year, month, day, hour, minute, second and millisecond.
pub fn now() -> [u16; 7] {
    let t = unsafe { GetLocalTime() };
    [t.wYear, t.wMonth, t.wDay, t.wHour, t.wMinute, t.wSecond, t.wMilliseconds]
}

pub fn write(text: impl std::fmt::Display) {
    static GATE: Mutex<()> = Mutex::new(());
    let _one = GATE.lock();
    let _ = fs::create_dir_all(home());
    let file = home().join("log.txt");
    if fs::metadata(&file).is_ok_and(|m| m.len() > 1_000_000) {
        let _ = fs::remove_file(&file);
    }
    let [y, mo, d, h, mi, s, _] = now();
    if let Ok(mut f) = fs::OpenOptions::new().create(true).append(true).open(file) {
        let _ = write!(f, "{y:04}-{mo:02}-{d:02} {h:02}:{mi:02}:{s:02} {text}\r\n");
    }
}
