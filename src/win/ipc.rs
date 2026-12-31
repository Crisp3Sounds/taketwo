use std::ffi::c_void;
use std::thread;
use std::time::Duration;

use windows::Win32::Foundation::{CloseHandle, GENERIC_READ, GENERIC_WRITE, HANDLE};
use windows::Win32::Storage::FileSystem::{
    CreateFileW, FILE_ATTRIBUTE_NORMAL, FILE_SHARE_NONE, FlushFileBuffers, OPEN_EXISTING,
    PIPE_ACCESS_DUPLEX, ReadFile, WriteFile,
};
use windows::Win32::System::Pipes::{
    ConnectNamedPipe, CreateNamedPipeW, DisconnectNamedPipe, PIPE_READMODE_BYTE, PIPE_TYPE_BYTE,
    PIPE_WAIT,
};
use windows::core::PCWSTR;

use super::native::to_wide;

const PIPE_NAME: &str = r"\\.\pipe\taketwo-ctl-v1";
const MAX_LINE: usize = 8192;

/// Starts the local control pipe used by the command-line interface.
/// `handler` receives one command line and returns the reply text.
pub fn spawn_server<F>(handler: F)
where
    F: Fn(String) -> String + Send + 'static,
{
    let _ = thread::Builder::new()
        .name("taketwo-ctl".to_string())
        .spawn(move || unsafe {
            let wide = to_wide(PIPE_NAME);
            loop {
                let handle: HANDLE = CreateNamedPipeW(
                    PCWSTR(wide.as_ptr()),
                    PIPE_ACCESS_DUPLEX,
                    PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT,
                    4,
                    4096,
                    4096,
                    0,
                    None,
                );
                if handle.is_invalid() {
                    thread::sleep(Duration::from_millis(500));
                    continue;
                }
                let connected = match ConnectNamedPipe(handle, None) {
                    Ok(()) => true,
                    Err(e) => {
                        e.code() == windows::Win32::Foundation::ERROR_PIPE_CONNECTED.to_hresult()
                    }
                };
                if connected {
                    let response = match read_line(handle) {
                        Ok(Some(line)) if !line.trim().is_empty() => {
                            let reply = handler(line);
                            if reply.ends_with('\n') {
                                reply
                            } else {
                                format!("{reply}\n")
                            }
                        }
                        _ => "Error: empty command\n".to_string(),
                    };
                    let bytes = response.as_bytes();
                    let mut written = 0u32;
                    let _ = WriteFile(handle, Some(bytes), Some(&mut written), None);
                    let _ = FlushFileBuffers(handle);
                    let _ = DisconnectNamedPipe(handle);
                }
                let _ = CloseHandle(handle);
            }
        });
}

unsafe fn read_line(handle: HANDLE) -> Result<Option<String>, String> {
    unsafe {
        let mut out: Vec<u8> = Vec::new();
        let mut buf = [0u8; 1024];
        loop {
            let mut read = 0u32;
            if ReadFile(handle, Some(&mut buf), Some(&mut read), None).is_err() {
                return Err("read failed".to_string());
            }
            if read == 0 {
                break;
            }
            for &b in &buf[..read as usize] {
                if b == b'\n' {
                    return Ok(Some(String::from_utf8_lossy(&out).into_owned()));
                }
                if b != b'\r' {
                    out.push(b);
                }
                if out.len() >= MAX_LINE {
                    return Ok(Some(String::from_utf8_lossy(&out).into_owned()));
                }
            }
        }
        if out.is_empty() {
            Ok(None)
        } else {
            Ok(Some(String::from_utf8_lossy(&out).into_owned()))
        }
    }
}

/// Sends one command line to the running Taketwo instance and returns its reply.
pub fn send(line: &str) -> Result<String, String> {
    unsafe {
        let wide = to_wide(PIPE_NAME);
        let mut handle: Option<HANDLE> = None;
        let mut last_err = String::new();
        for _ in 0..12 {
            match CreateFileW(
                PCWSTR(wide.as_ptr()),
                (GENERIC_READ | GENERIC_WRITE).0,
                FILE_SHARE_NONE,
                None,
                OPEN_EXISTING,
                FILE_ATTRIBUTE_NORMAL,
                None,
            ) {
                Ok(h) if !h.is_invalid() => {
                    handle = Some(h);
                    break;
                }
                Ok(_) => last_err = "Taketwo control pipe is unavailable.".to_string(),
                Err(e) => {
                    last_err = e.message();
                    // ERROR_PIPE_BUSY = 231: all pipe instances are busy; wait briefly.
                    if e.code().0 != 0x8007_00E7u32 as i32 {
                        break;
                    }
                    thread::sleep(Duration::from_millis(50));
                }
            }
        }
        let Some(h) = handle else {
            return Err(if last_err.is_empty() {
                "Taketwo is not running.".to_string()
            } else {
                last_err
            });
        };
        let msg = format!("{}\n", line.replace(['\r', '\n'], " ").trim());
        let mut written = 0u32;
        let send_res = WriteFile(h, Some(msg.as_bytes()), Some(&mut written), None);
        if let Err(e) = send_res {
            let _ = CloseHandle(h);
            return Err(e.message());
        }
        // Replies can span several lines (for example `presets`); the server closes the
        // pipe after writing, so read until EOF rather than stopping at the first newline.
        let mut out: Vec<u8> = Vec::new();
        let mut buf = [0u8; 4096];
        loop {
            let mut read = 0u32;
            if ReadFile(h, Some(&mut buf), Some(&mut read), None).is_err() {
                break;
            }
            if read == 0 {
                break;
            }
            out.extend_from_slice(&buf[..read as usize]);
            if out.len() > 1 << 20 {
                break;
            }
        }
        let _ = CloseHandle(h);
        let text = String::from_utf8_lossy(&out)
            .trim_end_matches(['\r', '\n'])
            .to_string();
        Ok(text)
    }
}

#[allow(dead_code)]
fn _keep_imports(_: *const c_void) {}
