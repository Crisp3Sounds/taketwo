//! The private pipe that carries a recording to FFmpeg. A big buffer rides out moments when the encoder is slow.

use super::{Handle, Result, wide};
use std::{io, sync::{Arc, Weak}, time::{Duration, Instant}};
use windows::Win32::{
    Foundation::{CloseHandle, ERROR_IO_PENDING, ERROR_PIPE_CONNECTED, HANDLE, WAIT_OBJECT_0},
    Storage::FileSystem::{FILE_FLAG_FIRST_PIPE_INSTANCE, FILE_FLAG_OVERLAPPED, FlushFileBuffers, PIPE_ACCESS_OUTBOUND, WriteFile},
    System::{
        IO::{CancelIoEx, GetOverlappedResult, OVERLAPPED},
        Pipes::{ConnectNamedPipe, CreateNamedPipeW, PIPE_REJECT_REMOTE_CLIENTS, PIPE_TYPE_BYTE, PIPE_WAIT},
        Threading::{CreateEventW, WaitForSingleObject},
    },
};

struct Owned(Handle);

impl Owned {
    fn get(&self) -> HANDLE {
        HANDLE(self.0.0 as _)
    }
}

impl Drop for Owned {
    fn drop(&mut self) {
        let _ = unsafe { CloseHandle(self.get()) };
    }
}

pub struct Pipe {
    pipe: Arc<Owned>,
    event: Owned,
}

/// Stops a write that is stuck, from another thread. It must not keep the pipe open: closing it is how FFmpeg learns the recording is over.
pub struct Stopper(Weak<Owned>);

impl Stopper {
    pub fn stop(&self) {
        if let Some(p) = self.0.upgrade() {
            let _ = unsafe { CancelIoEx(p.get(), None) };
        }
    }
}

impl Pipe {
    pub fn new(name: &str, buffer: u32) -> Result<Self> {
        unsafe {
            let flags = PIPE_ACCESS_OUTBOUND | FILE_FLAG_OVERLAPPED | FILE_FLAG_FIRST_PIPE_INSTANCE;
            let h = CreateNamedPipeW(&wide(name), flags, PIPE_TYPE_BYTE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS, 1, buffer, 0, 0, None);
            if h.is_invalid() {
                return Err(windows::core::Error::from_thread().into());
            }
            let pipe = Owned(Handle(h.0 as _));
            let event = Owned(Handle(CreateEventW(None, true, false, None)?.0 as _));
            Ok(Self { pipe: Arc::new(pipe), event })
        }
    }

    pub fn stopper(&self) -> Stopper {
        Stopper(Arc::downgrade(&self.pipe))
    }

    /// Waits for FFmpeg to open its end. Gives up when `lost` says it is gone.
    pub fn connect(&self, patience: Duration, mut lost: impl FnMut() -> bool) -> io::Result<()> {
        let end = Instant::now() + patience;
        let mut o = OVERLAPPED { hEvent: self.event.get(), ..Default::default() };
        unsafe {
            match ConnectNamedPipe(self.pipe.get(), Some(&mut o)) {
                Ok(()) => return Ok(()),
                Err(e) if e.code() == ERROR_PIPE_CONNECTED.to_hresult() => return Ok(()),
                Err(e) if e.code() == ERROR_IO_PENDING.to_hresult() => {}
                Err(e) => return Err(io::Error::other(e)),
            }
            while WaitForSingleObject(self.event.get(), 5) != WAIT_OBJECT_0 {
                if lost() || Instant::now() > end {
                    let _ = CancelIoEx(self.pipe.get(), Some(&o));
                    let mut n = 0;
                    let _ = GetOverlappedResult(self.pipe.get(), &o, &mut n, true); // `o` must stay put until Windows lets go of it
                    return Err(io::ErrorKind::NotConnected.into());
                }
            }
        }
        Ok(())
    }

    /// Returns once FFmpeg has read everything.
    pub fn drain(&self) {
        let _ = unsafe { FlushFileBuffers(self.pipe.get()) };
    }
}

impl io::Write for Pipe {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        let mut o = OVERLAPPED { hEvent: self.event.get(), ..Default::default() };
        let mut n = 0;
        unsafe {
            match WriteFile(self.pipe.get(), Some(data), None, Some(&mut o)) {
                Err(e) if e.code() != ERROR_IO_PENDING.to_hresult() => return Err(io::Error::other(e)),
                _ => GetOverlappedResult(self.pipe.get(), &o, &mut n, true).map_err(io::Error::other)?,
            }
        }
        Ok(n as usize)
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}
