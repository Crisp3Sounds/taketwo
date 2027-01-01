use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::PathBuf;
use std::sync::{Mutex, OnceLock};

use super::native::{format_log_now, local_appdata_dir};

pub fn home_dir() -> &'static PathBuf {
    static HOME: OnceLock<PathBuf> = OnceLock::new();
    HOME.get_or_init(|| local_appdata_dir().join("Taketwo"))
}

pub fn session_dir() -> &'static PathBuf {
    static SESSION: OnceLock<PathBuf> = OnceLock::new();
    SESSION.get_or_init(|| home_dir().join("session"))
}

pub struct Log;

impl Log {
    pub fn write(text: impl AsRef<str>) {
        static GATE: Mutex<()> = Mutex::new(());
        let Ok(_guard) = GATE.lock() else {
            return;
        };
        let home = home_dir();
        let _ = fs::create_dir_all(home);
        let file = home.join("log.txt");
        if let Ok(meta) = fs::metadata(&file) {
            if meta.len() > 1_000_000 {
                let _ = fs::remove_file(&file);
            }
        }
        if let Ok(mut f) = OpenOptions::new().create(true).append(true).open(&file) {
            let _ = writeln!(f, "{} {}", format_log_now(), text.as_ref());
        }
    }
}
