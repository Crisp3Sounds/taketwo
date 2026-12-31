//! Console companion for Taketwo.
//!
//! Windows GUI programs are not waited on (and their stdout is not captured)
//! by PowerShell/cmd, so this small console-subsystem binary forwards commands
//! to the running `Taketwo.exe` (starting it hidden in the tray if needed) and
//! prints the reply. Place it next to `Taketwo.exe`.

use std::io::Write;
use std::path::PathBuf;
use std::process::Command;
use std::thread;
use std::time::{Duration, Instant};

use taketwo::core::cli::{self, Cli};
use taketwo::win::ipc;
use taketwo::win::updater::Updater;

fn gui_exe() -> Result<PathBuf, String> {
    let mut path = std::env::current_exe().map_err(|e| e.to_string())?;
    path.set_file_name(if cfg!(debug_assertions) {
        "Taketwo.exe"
    } else {
        "Taketwo.exe"
    });
    if !path.exists() {
        return Err(format!(
            "Taketwo.exe was not found next to this tool ({}).",
            path.display()
        ));
    }
    Ok(path)
}

fn report(reply: String) -> i32 {
    println!("{reply}");
    if reply.starts_with("Error:") { 1 } else { 0 }
}

fn control(line: &str) -> i32 {
    if let Ok(reply) = ipc::send(line) {
        return report(reply);
    }
    let exe = match gui_exe() {
        Ok(p) => p,
        Err(e) => {
            eprintln!("Error: {e}");
            return 1;
        }
    };
    if let Err(e) = Command::new(&exe).arg("--background").spawn() {
        eprintln!("Error: could not start Taketwo: {e}");
        return 1;
    }
    let start = Instant::now();
    let mut last_err;
    loop {
        match ipc::send(line) {
            Ok(reply) => return report(reply),
            Err(e) => last_err = e,
        }
        if start.elapsed() > Duration::from_secs(10) {
            break;
        }
        thread::sleep(Duration::from_millis(120));
    }
    eprintln!("Error: could not reach Taketwo ({last_err})");
    1
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let code = match cli::parse(&args) {
        Ok(Cli::Help) => {
            print!("{}", cli::HELP);
            0
        }
        Ok(Cli::Version) => {
            println!("Taketwo {}", Updater::CURRENT);
            0
        }
        Ok(Cli::Gui) | Ok(Cli::Hidden) => {
            let hidden = matches!(cli::parse(&args), Ok(Cli::Hidden));
            match gui_exe() {
                Ok(exe) => {
                    let mut cmd = Command::new(exe);
                    if hidden {
                        cmd.arg("--background");
                    }
                    match cmd.spawn() {
                        Ok(_) => {
                            if hidden {
                                println!("Taketwo started in the tray.");
                            } else {
                                println!("Taketwo started.");
                            }
                            0
                        }
                        Err(e) => {
                            eprintln!("Error: could not start Taketwo: {e}");
                            1
                        }
                    }
                }
                Err(e) => {
                    eprintln!("Error: {e}");
                    1
                }
            }
        }
        Ok(Cli::Send(line)) => control(&line),
        Err(e) => {
            eprintln!("{e}");
            2
        }
    };
    let _ = std::io::stdout().flush();
    std::process::exit(code);
}
