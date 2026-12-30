pub mod audio;
pub mod clipboard;
pub mod ffmpeg;
pub mod grab;
pub mod input;
pub mod log;
pub mod pipe;
pub mod player;
pub mod recorder;
pub mod settings;
pub mod shell;
pub mod targets;

use windows::core::HSTRING;

/// Any problem, in words that can be shown to a person.
pub type Result<T, E = Problem> = std::result::Result<T, E>;

#[derive(Debug, Clone)]
pub struct Problem(pub String);

impl std::fmt::Display for Problem {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl From<&str> for Problem {
    fn from(s: &str) -> Self {
        Self(s.into())
    }
}

impl From<String> for Problem {
    fn from(s: String) -> Self {
        Self(s)
    }
}

impl From<windows::core::Error> for Problem {
    fn from(e: windows::core::Error) -> Self {
        Self(format!("{} (0x{:08X})", e.message().trim_end_matches('.'), e.code().0))
    }
}

impl From<std::io::Error> for Problem {
    fn from(e: std::io::Error) -> Self {
        Self(e.to_string())
    }
}

/// Text up to the first zero, as Windows fills it into fixed buffers.
pub fn text(wide: &[u16]) -> String {
    String::from_utf16_lossy(&wide[..wide.iter().position(|&c| c == 0).unwrap_or(wide.len())])
}

pub fn wide(s: impl AsRef<std::ffi::OsStr>) -> HSTRING {
    HSTRING::from(s.as_ref())
}

/// A window handle that may be passed between threads. Windows itself allows this for everything done with it here.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Hash, Default)]
pub struct Handle(pub isize);

impl Handle {
    pub fn window(self) -> windows::Win32::Foundation::HWND {
        windows::Win32::Foundation::HWND(self.0 as _)
    }
    pub fn monitor(self) -> windows::Win32::Graphics::Gdi::HMONITOR {
        windows::Win32::Graphics::Gdi::HMONITOR(self.0 as _)
    }
}
