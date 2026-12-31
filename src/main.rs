#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use std::process::Command;
use std::thread;
use std::time::{Duration, Instant};

use taketwo::core::cli::{self, Cli};
use taketwo::win::updater::Updater;
use windows::Win32::Storage::FileSystem::WriteFile;
use windows::Win32::System::Console::{
    ATTACH_PARENT_PROCESS, AttachConsole, GetStdHandle, STD_OUTPUT_HANDLE, WriteConsoleW,
};
use windows::Win32::UI::WindowsAndMessaging::{MB_ICONERROR, MB_OK, MessageBoxW};
use windows::core::PCWSTR;

/// Writes to the parent console when launched from cmd/PowerShell, or to the
/// redirected stdout handle when piped to a file or another command.
fn console_print(text: &str) {
    unsafe {
        let _ = AttachConsole(ATTACH_PARENT_PROCESS);
        let Ok(handle) = GetStdHandle(STD_OUTPUT_HANDLE) else {
            return;
        };
        let wide: Vec<u16> = text.encode_utf16().collect();
        let mut written = 0u32;
        if WriteConsoleW(handle, &wide, Some(&mut written), None).is_err() {
            let mut written = 0u32;
            let _ = WriteFile(handle, Some(text.as_bytes()), Some(&mut written), None);
        }
    }
}

fn run_gui(notice: Option<&str>, hidden: bool) {
    if let Err(e) = taketwo::win::app::run(notice, hidden) {
        taketwo::win::log::Log::write(format!("Startup failed: {e}"));
        if !hidden {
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
}

fn main() {
    let raw: Vec<String> = std::env::args().skip(1).collect();

    // Updater hand-over mode, used internally when installing an update.
    if raw.first().map(String::as_str) == Some("--replace") && raw.len() >= 3 {
        let pid = raw[2].parse::<u32>().unwrap_or(0);
        Updater::replace(&raw[1], pid);
        return;
    }

    let notice: Option<&'static str> = if raw.iter().any(|a| a == "--updated") {
        Some("Updated to the newest version.")
    } else if raw.iter().any(|a| a == "--update-failed") {
        Some("The update could not be installed. The previous version is still here.")
    } else {
        None
    };
    let args: Vec<String> = raw
        .into_iter()
        .filter(|a| a != "--updated" && a != "--update-failed")
        .collect();

    match cli::parse(&args) {
        Ok(Cli::Gui) => run_gui(notice, false),
        Ok(Cli::Hidden) => run_gui(notice, true),
        Ok(Cli::Help) => console_print(cli::HELP),
        Ok(Cli::Version) => console_print(&format!("Taketwo {}\n", Updater::CURRENT)),
        Ok(Cli::Send(line)) => {
            if let Ok(reply) = taketwo::win::ipc::send(&line) {
                let failed = reply.starts_with("Error:");
                console_print(&format!("{reply}\n"));
                if failed {
                    std::process::exit(1);
                }
                return;
            }
            // No running instance answered: start one in the tray and retry.
            let Ok(exe) = std::env::current_exe() else {
                console_print("Error: cannot find the Taketwo executable.\n");
                std::process::exit(1);
            };
            if let Err(e) = Command::new(exe).arg("--background").spawn() {
                console_print(&format!("Error: could not start Taketwo: {e}\n"));
                std::process::exit(1);
            }
            let start = Instant::now();
            let mut last_err;
            loop {
                match taketwo::win::ipc::send(&line) {
                    Ok(reply) => {
                        let failed = reply.starts_with("Error:");
                        console_print(&format!("{reply}\n"));
                        if failed {
                            std::process::exit(1);
                        }
                        return;
                    }
                    Err(e) => last_err = e,
                }
                if start.elapsed() > Duration::from_secs(10) {
                    break;
                }
                thread::sleep(Duration::from_millis(120));
            }
            console_print(&format!("Error: could not reach Taketwo ({last_err})\n"));
            std::process::exit(1);
        }
        Err(e) => {
            console_print(&format!("{e}\n"));
            std::process::exit(2);
        }
    }
}
