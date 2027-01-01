use std::ffi::OsStr;
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::ptr;

use windows::Win32::Foundation::{
    BOOL, FILETIME, GlobalFree, HANDLE, HWND, MAX_PATH, RECT, SYSTEMTIME,
};
use windows::Win32::Graphics::Dwm::{DWMWA_EXTENDED_FRAME_BOUNDS, DwmGetWindowAttribute};
use windows::Win32::Graphics::Gdi::{
    BI_RGB, BITMAPINFO, BITMAPINFOHEADER, CreateCompatibleDC, CreateDIBSection, DIB_RGB_COLORS,
    DeleteDC, DeleteObject, GdiFlush, HDC, HGDIOBJ, SelectObject,
};
use windows::Win32::Storage::FileSystem::FileTimeToLocalFileTime;
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx,
    CoTaskMemFree, CoUninitialize,
};
use windows::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, GetClipboardData, OpenClipboard, SetClipboardData,
};
use windows::Win32::System::Memory::{GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalUnlock};
use windows::Win32::System::SystemInformation::GetLocalTime;
use windows::Win32::System::Time::FileTimeToSystemTime;
use windows::Win32::UI::Shell::{
    DROPFILES, FOS_FORCEFILESYSTEM, FOS_PICKFOLDERS, FileOpenDialog, IFileOpenDialog, IShellItem,
    KF_FLAG_DEFAULT, SHCreateItemFromParsingName, SHGetKnownFolderPath, SIGDN_FILESYSPATH,
    ShellExecuteW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateIconFromResourceEx, GetWindowRect, HICON, LR_DEFAULTCOLOR, SW_SHOWNORMAL,
    SetWindowDisplayAffinity, WINDOW_DISPLAY_AFFINITY,
};
use windows::core::{GUID, PCWSTR};

pub const CF_HDROP_FORMAT: u32 = 15;
pub const CREATE_NO_WINDOW_FLAG: u32 = 0x0800_0000;

#[repr(C)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Rect {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}

impl Rect {
    pub const fn new(left: i32, top: i32, right: i32, bottom: i32) -> Self {
        Self {
            left,
            top,
            right,
            bottom,
        }
    }

    pub const fn width(&self) -> i32 {
        self.right - self.left
    }

    pub const fn height(&self) -> i32 {
        self.bottom - self.top
    }

    pub const fn contains(&self, x: i32, y: i32) -> bool {
        x >= self.left && x < self.right && y >= self.top && y < self.bottom
    }

    pub fn clip(&self, other: Rect) -> Rect {
        Rect {
            left: self.left.max(other.left),
            top: self.top.max(other.top),
            right: self.right.min(other.right),
            bottom: self.bottom.min(other.bottom),
        }
    }

    pub const fn inflate(&self, n: i32) -> Rect {
        Rect {
            left: self.left - n,
            top: self.top - n,
            right: self.right + n,
            bottom: self.bottom + n,
        }
    }
}

impl From<RECT> for Rect {
    fn from(r: RECT) -> Self {
        Self {
            left: r.left,
            top: r.top,
            right: r.right,
            bottom: r.bottom,
        }
    }
}

impl From<Rect> for RECT {
    fn from(r: Rect) -> Self {
        Self {
            left: r.left,
            top: r.top,
            right: r.right,
            bottom: r.bottom,
        }
    }
}

/// A 32-bit top-down BGRA bitmap that GDI can draw into and we can read/write directly.
pub struct Dib {
    pub dc: HDC,
    pub bits: *mut u8,
    pub width: i32,
    pub height: i32,
    bitmap: HGDIOBJ,
    old: HGDIOBJ,
}

unsafe impl Send for Dib {}

impl Dib {
    pub fn new(width: i32, height: i32) -> Result<Self, String> {
        let w = width.max(1);
        let h = height.max(1);
        unsafe {
            let dc = CreateCompatibleDC(HDC::default());
            if dc.is_invalid() {
                return Err("Windows could not create a capture DC.".to_string());
            }
            let bmi = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: w,
                    biHeight: -h, // top-down
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB.0,
                    ..Default::default()
                },
                ..Default::default()
            };
            let mut bits: *mut std::ffi::c_void = ptr::null_mut();
            let bmp = match CreateDIBSection(dc, &bmi, DIB_RGB_COLORS, &mut bits, None, 0) {
                Ok(b) if !b.is_invalid() && !bits.is_null() => b,
                _ => {
                    let _ = DeleteDC(dc);
                    return Err("Windows could not create a capture buffer.".to_string());
                }
            };
            let bitmap = HGDIOBJ(bmp.0);
            let old = SelectObject(dc, bitmap);
            Ok(Self {
                dc,
                bits: bits as *mut u8,
                width: w,
                height: h,
                bitmap,
                old,
            })
        }
    }

    pub fn as_slice(&self) -> &[u8] {
        unsafe { std::slice::from_raw_parts(self.bits, (self.width * self.height * 4) as usize) }
    }

    pub fn as_mut_slice(&mut self) -> &mut [u8] {
        unsafe {
            std::slice::from_raw_parts_mut(self.bits, (self.width * self.height * 4) as usize)
        }
    }

    pub fn flush_and_opaque_vec(&self) -> Vec<u8> {
        unsafe {
            let _ = GdiFlush();
        }
        let mut px = self.as_slice().to_vec();
        for a in px.iter_mut().skip(3).step_by(4) {
            *a = 255;
        }
        px
    }
}

impl Drop for Dib {
    fn drop(&mut self) {
        unsafe {
            let _ = SelectObject(self.dc, self.old);
            let _ = DeleteObject(self.bitmap);
            let _ = DeleteDC(self.dc);
        }
    }
}

pub fn to_wide(s: impl AsRef<OsStr>) -> Vec<u16> {
    s.as_ref().encode_wide().chain(std::iter::once(0)).collect()
}

pub fn from_wide_nul(buf: &[u16]) -> String {
    let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    String::from_utf16_lossy(&buf[..end])
}

pub fn known_folder(id: &GUID) -> Option<PathBuf> {
    unsafe {
        let pwstr = SHGetKnownFolderPath(id, KF_FLAG_DEFAULT, HANDLE::default()).ok()?;
        let mut len = 0usize;
        while *pwstr.0.add(len) != 0 {
            len += 1;
        }
        let slice = std::slice::from_raw_parts(pwstr.0, len);
        let os = std::ffi::OsString::from_wide(slice);
        CoTaskMemFree(Some(pwstr.0 as *const _));
        Some(PathBuf::from(os))
    }
}

pub fn local_appdata_dir() -> PathBuf {
    // FOLDERID_LocalAppData: {F1B32785-6FBA-4FCF-9D55-7B8E7F157091}
    const FOLDERID_LOCAL_APPDATA: GUID = GUID::from_u128(0xF1B32785_6FBA_4FCF_9D55_7B8E7F157091);
    known_folder(&FOLDERID_LOCAL_APPDATA)
        .or_else(|| std::env::var_os("LOCALAPPDATA").map(PathBuf::from))
        .unwrap_or_else(|| PathBuf::from("."))
}

pub fn my_videos_dir() -> PathBuf {
    // FOLDERID_Videos: {18989B1D-99B5-455B-841C-AB7C74E4DDFC}
    const FOLDERID_VIDEOS: GUID = GUID::from_u128(0x18989B1D_99B5_455B_841C_AB7C74E4DDFC);
    known_folder(&FOLDERID_VIDEOS).unwrap_or_else(|| {
        std::env::var_os("USERPROFILE")
            .map(|p| PathBuf::from(p).join("Videos"))
            .unwrap_or_else(|| PathBuf::from("Videos"))
    })
}

pub fn downloads_dir() -> Option<PathBuf> {
    // FOLDERID_Downloads: {374DE290-123F-4565-9164-39C4925E467B}
    const FOLDERID_DOWNLOADS: GUID = GUID::from_u128(0x374DE290_123F_4565_9164_39C4925E467B);
    known_folder(&FOLDERID_DOWNLOADS)
}

#[repr(C)]
struct RtlOsVersionInfoExW {
    os_version_info_size: u32,
    major_version: u32,
    minor_version: u32,
    build_number: u32,
    platform_id: u32,
    csd_version: [u16; 128],
    service_pack_major: u16,
    service_pack_minor: u16,
    suite_mask: u16,
    product_type: u8,
    reserved: u8,
}

#[link(name = "ntdll")]
unsafe extern "system" {
    fn RtlGetVersion(lpVersionInformation: *mut RtlOsVersionInfoExW) -> i32;
}

pub fn windows_build_number() -> u32 {
    unsafe {
        let mut info: RtlOsVersionInfoExW = std::mem::zeroed();
        info.os_version_info_size = std::mem::size_of::<RtlOsVersionInfoExW>() as u32;
        if RtlGetVersion(&mut info) == 0 {
            info.build_number
        } else {
            19041
        }
    }
}

pub fn now_local_systemtime() -> SYSTEMTIME {
    unsafe { GetLocalTime() }
}

pub fn format_log_now() -> String {
    let st = now_local_systemtime();
    format!(
        "{:04}-{:02}-{:02} {:02}:{:02}:{:02}",
        st.wYear, st.wMonth, st.wDay, st.wHour, st.wMinute, st.wSecond
    )
}

pub fn format_session_stamp() -> String {
    let st = now_local_systemtime();
    format!(
        "{:04}{:02}{:02}-{:02}{:02}{:02}-{:03}",
        st.wYear, st.wMonth, st.wDay, st.wHour, st.wMinute, st.wSecond, st.wMilliseconds
    )
}

pub fn file_creation_systemtime(path: &Path) -> SYSTEMTIME {
    use std::os::windows::fs::MetadataExt;
    if let Ok(meta) = std::fs::metadata(path) {
        let ticks = meta.creation_time();
        let ft = FILETIME {
            dwLowDateTime: (ticks & 0xFFFF_FFFF) as u32,
            dwHighDateTime: (ticks >> 32) as u32,
        };
        let mut local_ft = FILETIME::default();
        let mut st = SYSTEMTIME::default();
        unsafe {
            if FileTimeToLocalFileTime(&ft, &mut local_ft).is_ok()
                && FileTimeToSystemTime(&local_ft, &mut st).is_ok()
            {
                return st;
            }
        }
    }
    now_local_systemtime()
}

pub fn format_recording_stem(master: &Path) -> String {
    let st = file_creation_systemtime(master);
    format!(
        "Recording {:04}-{:02}-{:02} {:02}-{:02}-{:02}",
        st.wYear, st.wMonth, st.wDay, st.wHour, st.wMinute, st.wSecond
    )
}

pub fn format_still_stem(prefix: &str) -> String {
    let st = now_local_systemtime();
    format!(
        "{prefix} {:04}-{:02}-{:02} {:02}-{:02}-{:02}",
        st.wYear, st.wMonth, st.wDay, st.wHour, st.wMinute, st.wSecond
    )
}

pub fn format_short_datetime(path: &Path) -> String {
    let st = file_creation_systemtime(path);
    format!(
        "{:04}-{:02}-{:02} {:02}:{:02}",
        st.wYear, st.wMonth, st.wDay, st.wHour, st.wMinute
    )
}

pub fn window_frame(hwnd: HWND) -> Rect {
    unsafe {
        let mut r = RECT::default();
        if DwmGetWindowAttribute(
            hwnd,
            DWMWA_EXTENDED_FRAME_BOUNDS,
            &mut r as *mut _ as *mut _,
            std::mem::size_of::<RECT>() as u32,
        )
        .is_ok()
            && (r.right - r.left) > 0
        {
            return r.into();
        }
        let _ = GetWindowRect(hwnd, &mut r);
        r.into()
    }
}

pub fn set_exclude_from_capture(hwnd: HWND, exclude: bool) {
    unsafe {
        // WDA_EXCLUDEFROMCAPTURE = 0x11, WDA_NONE = 0x00
        let _ = SetWindowDisplayAffinity(
            hwnd,
            WINDOW_DISPLAY_AFFINITY(if exclude { 0x11 } else { 0 }),
        );
    }
}

/// Copies the saved file itself onto the Windows clipboard (CF_HDROP), just like pressing Ctrl+C in Explorer.
pub fn put_file_on_clipboard(hwnd: HWND, file: &Path) -> bool {
    put_media_on_clipboard(hwnd, file, None)
}

const CF_UNICODETEXT: u32 = 13;

pub fn clipboard_text(hwnd: HWND) -> Option<String> {
    use windows::Win32::Foundation::HGLOBAL;
    use windows::Win32::System::Memory::GlobalSize;
    unsafe {
        OpenClipboard(hwnd).ok()?;
        let text = GetClipboardData(CF_UNICODETEXT).ok().and_then(|handle| {
            let mem = HGLOBAL(handle.0);
            // Bound the read even if the producer omitted the terminator.
            let len = (GlobalSize(mem) / 2).min(8193);
            let ptr = GlobalLock(mem).cast::<u16>();
            if ptr.is_null() {
                return None;
            }
            let units = std::slice::from_raw_parts(ptr, len);
            let result = units
                .iter()
                .position(|&u| u == 0)
                .and_then(|end| String::from_utf16(&units[..end]).ok());
            let _ = GlobalUnlock(mem);
            result
        });
        let _ = CloseClipboard();
        text
    }
}

/// Copies plain Unicode text to the clipboard (CF_UNICODETEXT).
pub fn put_text_on_clipboard(hwnd: HWND, text: &str) -> bool {
    let wide: Vec<u16> = text.encode_utf16().chain(std::iter::once(0)).collect();
    let bytes = wide.len() * 2;
    for tries in 0..=5 {
        unsafe {
            if OpenClipboard(hwnd).is_ok() {
                let _ = EmptyClipboard();
                let mut ok = false;
                if let Ok(hmem) = GlobalAlloc(GMEM_MOVEABLE, bytes) {
                    let ptr = GlobalLock(hmem) as *mut u8;
                    if !ptr.is_null() {
                        ptr::copy_nonoverlapping(wide.as_ptr() as *const u8, ptr, bytes);
                        let _ = GlobalUnlock(hmem);
                        if SetClipboardData(CF_UNICODETEXT, HANDLE(hmem.0)).is_ok() {
                            ok = true;
                        } else {
                            let _ = GlobalFree(hmem);
                        }
                    } else {
                        let _ = GlobalFree(hmem);
                    }
                }
                let _ = CloseClipboard();
                if ok {
                    return true;
                }
            }
        }
        if tries < 5 {
            std::thread::sleep(std::time::Duration::from_millis(150));
        }
    }
    false
}

/// Puts a file (CF_HDROP) and optionally a BGRA bitmap (CF_DIB) on the clipboard.
pub fn put_media_on_clipboard(
    hwnd: HWND,
    file: &Path,
    image: Option<(&[u8], usize, usize)>,
) -> bool {
    let wide: Vec<u16> = file
        .as_os_str()
        .encode_wide()
        .chain([0u16, 0u16]) // double-null terminated list
        .collect();
    let dropfiles_size = std::mem::size_of::<DROPFILES>();
    let total_bytes = dropfiles_size + wide.len() * 2;

    let dib: Option<Vec<u8>> = image.and_then(|(bgra, w, h)| {
        if w == 0 || h == 0 || bgra.len() < w * h * 4 || w > 32767 || h > 32767 {
            return None;
        }
        let mut out = vec![0u8; 40 + w * h * 4];
        out[0..4].copy_from_slice(&40u32.to_le_bytes());
        out[4..8].copy_from_slice(&(w as i32).to_le_bytes());
        out[8..12].copy_from_slice(&(h as i32).to_le_bytes()); // bottom-up
        out[12..14].copy_from_slice(&1u16.to_le_bytes());
        out[14..16].copy_from_slice(&32u16.to_le_bytes());
        out[16..20].copy_from_slice(&0u32.to_le_bytes()); // BI_RGB
        out[20..24].copy_from_slice(&((w * h * 4) as u32).to_le_bytes());
        for y in 0..h {
            let src_row = &bgra[(h - 1 - y) * w * 4..(h - y) * w * 4];
            let dst_row = &mut out[40 + y * w * 4..40 + (y + 1) * w * 4];
            for (s, d) in src_row.chunks_exact(4).zip(dst_row.chunks_exact_mut(4)) {
                d[0] = s[0];
                d[1] = s[1];
                d[2] = s[2];
                d[3] = 255;
            }
        }
        Some(out)
    });

    for tries in 0..=5 {
        unsafe {
            if OpenClipboard(hwnd).is_ok() {
                let _ = EmptyClipboard();
                let mut ok = false;
                if let Ok(hmem) = GlobalAlloc(GMEM_MOVEABLE, total_bytes) {
                    let ptr = GlobalLock(hmem) as *mut u8;
                    if !ptr.is_null() {
                        ptr::write_bytes(ptr, 0, total_bytes);
                        let df = ptr as *mut DROPFILES;
                        (*df).pFiles = dropfiles_size as u32;
                        (*df).fWide = BOOL(1);
                        ptr::copy_nonoverlapping(
                            wide.as_ptr() as *const u8,
                            ptr.add(dropfiles_size),
                            wide.len() * 2,
                        );
                        let _ = GlobalUnlock(hmem);
                        if SetClipboardData(CF_HDROP_FORMAT, HANDLE(hmem.0)).is_ok() {
                            ok = true;
                        } else {
                            let _ = GlobalFree(hmem);
                        }
                    } else {
                        let _ = GlobalFree(hmem);
                    }
                }
                if let Some(ref bytes) = dib {
                    if let Ok(hmem) = GlobalAlloc(GMEM_MOVEABLE, bytes.len()) {
                        let ptr = GlobalLock(hmem) as *mut u8;
                        if !ptr.is_null() {
                            ptr::copy_nonoverlapping(bytes.as_ptr(), ptr, bytes.len());
                            let _ = GlobalUnlock(hmem);
                            const CF_DIB: u32 = 8;
                            if SetClipboardData(CF_DIB, HANDLE(hmem.0)).is_ok() {
                                ok = true;
                            } else {
                                let _ = GlobalFree(hmem);
                            }
                        } else {
                            let _ = GlobalFree(hmem);
                        }
                    }
                }
                let _ = CloseClipboard();
                if ok {
                    return true;
                }
            }
        }
        if tries < 5 {
            std::thread::sleep(std::time::Duration::from_millis(150));
        }
    }
    false
}

/// Opens the native modern Windows folder picker dialog.
pub fn pick_folder(hwnd: HWND, title: &str, initial: Option<&Path>) -> Option<PathBuf> {
    unsafe {
        let co_hr = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let should_uninit = co_hr.is_ok();
        let result = (|| -> Option<PathBuf> {
            let dialog: IFileOpenDialog =
                CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER).ok()?;
            let mut opts = dialog.GetOptions().ok()?;
            opts |= FOS_PICKFOLDERS | FOS_FORCEFILESYSTEM;
            dialog.SetOptions(opts).ok()?;

            let title_w = to_wide(title);
            let _ = dialog.SetTitle(PCWSTR(title_w.as_ptr()));

            if let Some(dir) = initial {
                if dir.exists() {
                    let dir_w = to_wide(dir);
                    if let Ok(item) = SHCreateItemFromParsingName::<_, _, IShellItem>(
                        PCWSTR(dir_w.as_ptr()),
                        None,
                    ) {
                        let _ = dialog.SetFolder(&item);
                    }
                }
            }

            dialog.Show(hwnd).ok()?;
            let item = dialog.GetResult().ok()?;
            let pwstr = item.GetDisplayName(SIGDN_FILESYSPATH).ok()?;
            let mut len = 0usize;
            while *pwstr.0.add(len) != 0 && len < MAX_PATH as usize * 16 {
                len += 1;
            }
            let slice = std::slice::from_raw_parts(pwstr.0, len);
            let path = PathBuf::from(std::ffi::OsString::from_wide(slice));
            CoTaskMemFree(Some(pwstr.0 as *const _));
            Some(path)
        })();

        if should_uninit {
            CoUninitialize();
        }
        result
    }
}

pub fn open_shell(path: &Path) {
    unsafe {
        let verb = to_wide("open");
        let file = to_wide(path);
        let _ = ShellExecuteW(
            HWND::default(),
            PCWSTR(verb.as_ptr()),
            PCWSTR(file.as_ptr()),
            PCWSTR::null(),
            PCWSTR::null(),
            SW_SHOWNORMAL,
        );
    }
}

pub fn show_in_explorer(file: &Path) {
    let arg = format!("/select,\"{}\"", file.display());
    let _ = Command::new("explorer.exe").raw_arg(&arg).spawn();
}

/// Picks the best size out of an `.ico` file and creates a Win32 `HICON`.
pub fn load_ico_hicon(ico: &[u8], want: i32) -> Option<HICON> {
    if ico.len() < 6 {
        return None;
    }
    let count = u16::from_le_bytes([ico[4], ico[5]]) as usize;
    if count == 0 || ico.len() < 6 + count * 16 {
        return None;
    }
    let mut best = 0usize;
    let mut best_score = i32::MAX;
    for i in 0..count {
        let mut w = ico[6 + i * 16] as i32;
        if w == 0 {
            w = 256;
        }
        let score = if w >= want { w - want } else { 1000 + want - w };
        if score < best_score {
            best = i;
            best_score = score;
        }
    }
    let base = 6 + best * 16;
    let size =
        u32::from_le_bytes([ico[base + 8], ico[base + 9], ico[base + 10], ico[base + 11]]) as usize;
    let at = u32::from_le_bytes([
        ico[base + 12],
        ico[base + 13],
        ico[base + 14],
        ico[base + 15],
    ]) as usize;
    if at + size > ico.len() {
        return None;
    }
    unsafe {
        CreateIconFromResourceEx(
            &ico[at..at + size],
            true,
            0x0003_0000,
            want,
            want,
            LR_DEFAULTCOLOR,
        )
        .ok()
    }
}
