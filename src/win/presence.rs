//! Discord-compatible Rich Presence over the local IPC named pipe.

use std::fs::{File, OpenOptions};
use std::io::Write;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

#[derive(Clone, Default)]
pub struct Presence {
    pub details: String,
    pub state: String,
}

fn escape(s: &str) -> String {
    s.replace('\\', "\\\\")
        .replace('"', "\\\"")
        .chars()
        .take(120)
        .collect()
}

fn connect(pipe_override: &str) -> Option<File> {
    let custom = pipe_override.trim();
    if !custom.is_empty() {
        return OpenOptions::new().read(true).write(true).open(custom).ok();
    }
    for i in 0..10 {
        if let Ok(f) = OpenOptions::new()
            .read(true)
            .write(true)
            .open(format!(r"\\.\pipe\discord-ipc-{i}"))
        {
            return Some(f);
        }
    }
    None
}

fn send_frame(stream: &mut File, op: u32, json: &str) -> std::io::Result<()> {
    let bytes = json.as_bytes();
    stream.write_all(&op.to_le_bytes())?;
    stream.write_all(&(bytes.len() as u32).to_le_bytes())?;
    stream.write_all(bytes)?;
    stream.flush()
}

/// Starts (or restarts) the presence worker. Reconnects automatically every 5 s.
pub fn spawn(client_id: String, pipe_override: String, shared: Arc<Mutex<Presence>>) {
    let _ = thread::Builder::new()
        .name("taketwo-presence".to_string())
        .spawn(move || {
            let start = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_secs())
                .unwrap_or(0);
            let mut stream: Option<File> = None;
            let mut last = String::new();
            let mut nonce = 1u64;
            loop {
                if stream.is_none() {
                    if let Some(mut s) = connect(&pipe_override) {
                        let hello = format!(
                            r#"{{"v":1,"client_id":"{}"}}"#,
                            escape(&client_id)
                        );
                        if send_frame(&mut s, 0, &hello).is_ok() {
                            stream = Some(s);
                            last.clear();
                        }
                    }
                }
                if let Some(s) = stream.as_mut() {
                    let p = shared.lock().map(|g| g.clone()).unwrap_or_default();
                    let key = format!("{}|{}", p.details, p.state);
                    if key != last {
                        let details = if p.details.is_empty() { "Idle".to_string() } else { p.details.clone() };
                        let state = if p.state.is_empty() { "Taketwo".to_string() } else { p.state.clone() };
                        let payload = format!(
                            r#"{{"cmd":"SET_ACTIVITY","args":{{"pid":{},"activity":{{"details":"{}","state":"{}","timestamps":{{"start":{}}},"assets":{{"large_image":"taketwo","large_text":"Taketwo"}}}}}},"nonce":"{}"}}"#,
                            std::process::id(),
                            escape(&details),
                            escape(&state),
                            start,
                            nonce
                        );
                        nonce += 1;
                        if send_frame(s, 1, &payload).is_ok() {
                            last = key;
                        } else {
                            stream = None;
                        }
                    }
                }
                thread::sleep(Duration::from_secs(5));
            }
        });
}
