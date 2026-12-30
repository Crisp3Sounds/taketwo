//! Copies a file itself, as if you had pressed Ctrl+C on it in its folder.

use super::{Result, log, wide};
use std::{path::Path, time::Duration};
use windows::{
    Win32::{
        Foundation::{GlobalFree, HANDLE},
        System::{
            DataExchange::{CloseClipboard, EmptyClipboard, OpenClipboard, RegisterClipboardFormatW, SetClipboardData},
            Memory::{GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalUnlock},
            Ole::{CF_HDROP, DROPEFFECT_COPY},
        },
        UI::Shell::{CFSTR_PREFERREDDROPEFFECT, DROPFILES},
    },
    core::Error,
};

pub fn copy_file(file: &Path) -> bool {
    for last in [false, false, false, false, false, true] {
        match put(file) {
            Ok(()) => return true,
            Err(e) if last => log::write(format_args!("Copy: {e}")),
            Err(_) => std::thread::sleep(Duration::from_millis(150)), // another program is using the clipboard
        }
    }
    false
}

fn put(file: &Path) -> Result<()> {
    let head = DROPFILES { pFiles: size_of::<DROPFILES>() as u32, fWide: true.into(), ..Default::default() };
    let mut list = unsafe { std::slice::from_raw_parts((&raw const head).cast::<u8>(), size_of::<DROPFILES>()) }.to_vec();
    list.extend(wide(file).iter().flat_map(|c| c.to_le_bytes()));
    list.extend([0; 4]); // the end of this name, then the end of the list
    unsafe {
        OpenClipboard(None)?;
        let done = (|| {
            EmptyClipboard()?;
            give(CF_HDROP.0.into(), &list)?;
            give(RegisterClipboardFormatW(CFSTR_PREFERREDDROPEFFECT), &DROPEFFECT_COPY.0.to_le_bytes())
        })();
        let _ = CloseClipboard();
        done
    }
}

unsafe fn give(format: u32, data: &[u8]) -> Result<()> {
    unsafe {
        let h = GlobalAlloc(GMEM_MOVEABLE, data.len())?;
        let p = GlobalLock(h);
        if p.is_null() {
            let _ = GlobalFree(Some(h));
            return Err(Error::from_thread().into());
        }
        std::ptr::copy_nonoverlapping(data.as_ptr(), p.cast(), data.len());
        let _ = GlobalUnlock(h);
        if let Err(e) = SetClipboardData(format, Some(HANDLE(h.0))) {
            let _ = GlobalFree(Some(h));
            return Err(e.into());
        }
        Ok(())
    }
}
