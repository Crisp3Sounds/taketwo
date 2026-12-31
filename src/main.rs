#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use windows::Win32::UI::WindowsAndMessaging::{MB_ICONERROR, MB_OK, MessageBoxW};
use windows::core::PCWSTR;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if let Some(first) = args.first() {
        match first.as_str() {
            "--replace" if args.len() >= 3 => {
                let pid = args[2].parse::<u32>().unwrap_or(0);
                taketwo::win::updater::Updater::replace(&args[1], pid);
                return;
            }
            _ => {}
        }
    }

    let notice = if args.iter().any(|a| a == "--updated") {
        Some("Updated to the newest version.")
    } else if args.iter().any(|a| a == "--update-failed") {
        Some("The update could not be installed. The previous version is still here.")
    } else {
        None
    };

    if let Err(e) = taketwo::win::app::run(notice) {
        taketwo::win::log::Log::write(format!("Startup failed: {e}"));
        let title = taketwo::win::native::to_wide("Taketwo");
        let body = taketwo::win::native::to_wide(format!("Taketwo could not start.\n\n{e}"));
        unsafe {
            MessageBoxW(
                None,
                PCWSTR(body.as_ptr()),
                PCWSTR(title.as_ptr()),
                MB_OK | MB_ICONERROR,
            );
        }
    }
}
