use std::cmp::Ordering;
use std::fs::{self, File};
use std::io::{Read, Write};
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::thread;
use std::time::Duration;

use sha2::{Digest, Sha256};
use windows::Win32::Foundation::{CloseHandle, LocalFree, WAIT_OBJECT_0};
use windows::Win32::Security::Cryptography::{CRYPT_INTEGER_BLOB, CryptUnprotectData};
use windows::Win32::Storage::FileSystem::{
    GetFileVersionInfoSizeW, GetFileVersionInfoW, VS_FIXEDFILEINFO, VerQueryValueW,
};
use windows::Win32::System::Threading::{OpenProcess, PROCESS_SYNCHRONIZE, WaitForSingleObject};
use windows::core::PCWSTR;

use super::log::{Log, home_dir};
use super::native::{CREATE_NO_WINDOW_FLAG, downloads_dir, to_wide};

const REPO: &str = "https://api.github.com/repos/Crisp3Sounds/taketwo";
const PACKAGE: &str = "Taketwo.zip";
const PROGRAM: &str = "Taketwo.exe";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Version {
    pub major: u32,
    pub minor: u32,
    pub build: u32,
}

impl Version {
    pub const fn new(major: u32, minor: u32, build: u32) -> Self {
        Self {
            major,
            minor,
            build,
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        let trimmed = s.trim().trim_start_matches(['v', 'V']);
        let parts: Vec<&str> = trimmed.split('.').collect();
        if parts.len() < 2 || parts.len() > 4 {
            return None;
        }
        let major = parts[0].parse::<u32>().ok()?;
        let minor = parts[1].parse::<u32>().ok()?;
        let build = if parts.len() >= 3 {
            parts[2].parse::<u32>().ok()?
        } else {
            0
        };
        Some(Self {
            major,
            minor,
            build,
        })
    }
}

impl Ord for Version {
    fn cmp(&self, other: &Self) -> Ordering {
        (self.major, self.minor, self.build).cmp(&(other.major, other.minor, other.build))
    }
}

impl PartialOrd for Version {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl std::fmt::Display for Version {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}.{}.{}", self.major, self.minor, self.build)
    }
}

#[derive(Debug, Clone)]
pub struct Update {
    pub version: Version,
    pub url: Option<String>,
    pub sha256: Option<String>,
    pub size: u64,
    pub local_zip: Option<PathBuf>,
    pub key: Option<String>,
}

pub struct Updater;

impl Updater {
    pub const CURRENT: Version = Version::new(1, 4, 0);

    fn staging_dir() -> PathBuf {
        home_dir().join("update")
    }

    fn key_file() -> PathBuf {
        home_dir().join("github.key")
    }

    /// A GitHub key saved by versions 1.2.0 and 1.2.1. Only used if the repository can't be seen without one.
    fn saved_key() -> Option<String> {
        let path = Self::key_file();
        if !path.exists() {
            return None;
        }
        let bytes = match fs::read(&path) {
            Ok(b) if !b.is_empty() => b,
            _ => return None,
        };
        unsafe {
            let mut input = CRYPT_INTEGER_BLOB {
                cbData: bytes.len() as u32,
                pbData: bytes.as_ptr() as *mut u8,
            };
            let mut output = CRYPT_INTEGER_BLOB::default();
            if CryptUnprotectData(&mut input, None, None, None, None, 0, &mut output).is_err() {
                Log::write("GitHub key could not be read");
                return None;
            }
            let slice = std::slice::from_raw_parts(output.pbData, output.cbData as usize);
            let text = String::from_utf8(slice.to_vec()).ok();
            let _ = LocalFree(windows::Win32::Foundation::HLOCAL(output.pbData as *mut _));
            text.filter(|s| !s.trim().is_empty())
        }
    }

    fn builder() -> ureq::AgentBuilder {
        let builder = ureq::AgentBuilder::new()
            .timeout_connect(Duration::from_secs(20))
            .timeout_read(Duration::from_secs(60))
            .user_agent(&format!("Taketwo/{}", Self::CURRENT));
        match ureq::native_tls::TlsConnector::new() {
            Ok(tls) => builder.tls_connector(std::sync::Arc::new(tls)),
            Err(e) => {
                Log::write(format!("Could not set up HTTPS: {e}"));
                builder
            }
        }
    }

    fn agent() -> ureq::Agent {
        // Handle redirects manually so the Bearer header never leaks off the GitHub API.
        Self::builder().redirects(0).build()
    }

    /// Returns `(newest_update_found, plain_sentence_when_github_could_not_answer)`.
    pub fn check() -> (Option<Update>, Option<String>) {
        let local = Self::in_downloads();
        let mut online: Option<Update> = None;
        let mut problem: Option<String> = None;

        let agent = Self::agent();
        let endpoint = format!("{REPO}/releases/latest");
        let mut key: Option<String> = None;

        let ask = |k: Option<&str>| {
            let mut req = agent.get(&endpoint);
            if let Some(token) = k {
                req = req.set("Authorization", &format!("Bearer {token}"));
            }
            req.call()
        };

        let mut resp = ask(None);
        if matches!(resp, Err(ureq::Error::Status(404, _))) {
            if let Some(saved) = Self::saved_key() {
                resp = ask(Some(&saved));
                key = Some(saved);
            }
        }

        match resp {
            Ok(r) => {
                if let Ok(body) = r.into_string() {
                    if let Ok(root) = serde_json::from_str::<serde_json::Value>(&body) {
                        if let Some(v) = root
                            .get("tag_name")
                            .and_then(|t| t.as_str())
                            .and_then(Version::parse)
                            .filter(|&v| v > Self::CURRENT)
                        {
                            if let Some(assets) = root.get("assets").and_then(|a| a.as_array()) {
                                for a in assets {
                                    if a.get("name").and_then(|n| n.as_str()) == Some(PACKAGE) {
                                        let url = a
                                            .get("url")
                                            .and_then(|u| u.as_str())
                                            .unwrap_or_default();
                                        let digest = a
                                            .get("digest")
                                            .and_then(|d| d.as_str())
                                            .unwrap_or_default();
                                        let size =
                                            a.get("size").and_then(|s| s.as_u64()).unwrap_or(0);
                                        let expected_prefix =
                                            format!("{REPO}/releases/assets/").to_ascii_lowercase();
                                        if url.to_ascii_lowercase().starts_with(&expected_prefix)
                                            && digest.starts_with("sha256:")
                                        {
                                            online = Some(Update {
                                                version: v,
                                                url: Some(url.to_string()),
                                                sha256: Some(digest[7..].to_string()),
                                                size,
                                                local_zip: None,
                                                key: key.clone(),
                                            });
                                        } else {
                                            Log::write(format!(
                                                "Update {v} ignored: unexpected address or no checksum."
                                            ));
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }
            Err(ureq::Error::Status(404 | 401, _)) => {
                problem = Some("No updates are available online right now".to_string());
            }
            Err(ureq::Error::Status(403 | 429, _)) => {
                problem = Some("GitHub is busy. Try again in an hour".to_string());
            }
            Err(e) => {
                Log::write(format!("Update check: {e}"));
                problem = Some("Couldn't reach GitHub to check for updates".to_string());
            }
        }

        if let Some(ref loc) = local {
            if online.as_ref().is_none_or(|on| loc.version >= on.version) {
                return (local, None);
            }
        }
        let prob = if online.is_none() { problem } else { None };
        (online, prob)
    }

    fn in_downloads() -> Option<Update> {
        let folder = downloads_dir()?;
        let entries = fs::read_dir(folder).ok()?;
        let mut best: Option<Update> = None;

        for entry in entries.flatten() {
            let path = entry.path();
            let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
                continue;
            };
            if !name.to_ascii_lowercase().starts_with("taketwo")
                || !name.to_ascii_lowercase().ends_with(".zip")
            {
                continue;
            }
            let Ok(file) = File::open(&path) else {
                continue;
            };
            let Ok(mut archive) = zip::ZipArchive::new(file) else {
                continue;
            };
            let mut found_ver: Option<Version> = None;
            for i in 0..archive.len() {
                let Ok(mut zf) = archive.by_index(i) else {
                    continue;
                };
                let entry_file_name = Path::new(zf.name())
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or("");
                if entry_file_name == "version.txt" && zf.size() <= 100 {
                    let mut text = String::new();
                    if zf.read_to_string(&mut text).is_ok() {
                        found_ver = Version::parse(&text);
                    }
                    break;
                }
            }
            if let Some(v) = found_ver {
                let threshold = best.as_ref().map_or(Self::CURRENT, |b| b.version);
                if v > threshold {
                    let size = fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
                    best = Some(Update {
                        version: v,
                        url: None,
                        sha256: None,
                        size,
                        local_zip: Some(path),
                        key: None,
                    });
                }
            }
        }
        best
    }

    /// Downloads and checks the new version, then hands over to it. The caller must quit straight afterwards.
    pub fn install(u: &Update, mut progress: impl FnMut(f64)) -> Result<(), (bool, String)> {
        let target = std::env::current_exe().map_err(|e| (false, e.to_string()))?;
        let folder = target
            .parent()
            .ok_or((false, "Invalid app folder".to_string()))?;

        // Probe folder write permissions
        let probe = folder.join(".taketwo-write-test");
        if fs::write(&probe, b"").is_err() {
            return Err((
                true,
                "Windows won't let Taketwo change files in its folder. Move Taketwo somewhere like Documents, then try again.".to_string(),
            ));
        }
        let _ = fs::remove_file(&probe);

        let staging = Self::staging_dir();
        let _ = fs::create_dir_all(&staging);
        let zip_path = u.local_zip.clone().unwrap_or_else(|| staging.join(PACKAGE));

        if let Some(ref url) = u.url {
            let agent = Self::agent();
            let mut req = agent.get(url).set("Accept", "application/octet-stream");
            if let Some(ref token) = u.key {
                req = req.set("Authorization", &format!("Bearer {token}"));
            }
            let mut resp = req.call().map_err(|e| (false, e.to_string()))?;
            if (300..400).contains(&resp.status()) {
                if let Some(loc) = resp.header("Location").map(String::from) {
                    // Drop Authorization header when redirected to GitHub file storage
                    resp = Self::builder()
                        .build()
                        .get(&loc)
                        .call()
                        .map_err(|e| (false, e.to_string()))?;
                }
            }

            let mut reader = resp.into_reader();
            let mut to = File::create(&zip_path).map_err(|e| (false, e.to_string()))?;
            let mut hasher = Sha256::new();
            let mut buf = vec![0u8; 1 << 17];
            let mut done = 0u64;
            loop {
                let n = reader.read(&mut buf).map_err(|e| (false, e.to_string()))?;
                if n == 0 {
                    break;
                }
                hasher.update(&buf[..n]);
                to.write_all(&buf[..n])
                    .map_err(|e| (false, e.to_string()))?;
                done += n as u64;
                progress(done as f64 / u.size.max(1) as f64);
            }
            drop(to);

            let hex = hex_encode(&hasher.finalize());
            if let Some(ref expected) = u.sha256 {
                if !hex.eq_ignore_ascii_case(expected) {
                    let _ = fs::remove_file(&zip_path);
                    return Err((true, "The download was damaged. Try again.".to_string()));
                }
            }
        }

        let next = staging.join("Taketwo-new.exe");
        {
            let file = File::open(&zip_path).map_err(|e| (false, e.to_string()))?;
            let mut archive = zip::ZipArchive::new(file).map_err(|e| (false, e.to_string()))?;
            let mut extracted = false;
            for i in 0..archive.len() {
                let Ok(mut zf) = archive.by_index(i) else {
                    continue;
                };
                let entry_name = Path::new(zf.name())
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or("");
                if entry_name == PROGRAM {
                    let mut out = File::create(&next).map_err(|e| (false, e.to_string()))?;
                    std::io::copy(&mut zf, &mut out).map_err(|e| (false, e.to_string()))?;
                    extracted = true;
                    break;
                }
            }
            if !extracted {
                return Err((true, "That update file has no Taketwo in it.".to_string()));
            }
        }

        match read_exe_version_info(&next) {
            Some((prod, ver)) if prod == "Taketwo" && ver == u.version => {}
            _ => {
                let _ = fs::remove_file(&next);
                return Err((
                    true,
                    "That update file isn't the version it says it is.".to_string(),
                ));
            }
        }

        Command::new(&next)
            .args([
                "--replace",
                &target.to_string_lossy(),
                &std::process::id().to_string(),
            ])
            .creation_flags(CREATE_NO_WINDOW_FLAG)
            .spawn()
            .map_err(|e| (false, e.to_string()))?;

        Ok(())
    }

    /// Runs in the new version: puts itself where the old one was and starts it from there.
    pub fn replace(target_str: &str, old_pid: u32) {
        let target = PathBuf::from(target_str);
        let backup = PathBuf::from(format!("{target_str}.old"));
        let incoming = PathBuf::from(format!("{target_str}.new"));
        let mut result = "--updated";

        let swap = (|| -> Result<(), String> {
            wait_for_pid_exit(old_pid, 120_000);
            let self_exe = std::env::current_exe().map_err(|e| e.to_string())?;
            fs::copy(&self_exe, &incoming).map_err(|e| e.to_string())?;

            let mut moved = false;
            for tries in 0..=40 {
                let _ = fs::remove_file(&backup);
                match fs::rename(&target, &backup) {
                    Ok(()) => {
                        moved = true;
                        break;
                    }
                    Err(_) if tries < 40 => thread::sleep(Duration::from_millis(250)),
                    Err(e) => return Err(e.to_string()),
                }
            }
            if !moved {
                return Err("Could not move old executable".to_string());
            }

            if let Err(e) = fs::rename(&incoming, &target) {
                let _ = fs::rename(&backup, &target);
                return Err(e.to_string());
            }
            Ok(())
        })();

        if let Err(e) = swap {
            Log::write(format!("Update: {e}"));
            result = "--update-failed";
        }

        let pid_s = std::process::id().to_string();
        if let Err(e) = Command::new(&target).args([result, &pid_s]).spawn() {
            Log::write(format!("New version would not start, going back: {e}"));
            if backup.exists() {
                let _ = fs::remove_file(&target);
                let _ = fs::rename(&backup, &target);
                let _ = Command::new(&target).arg("--update-failed").spawn();
            }
        }
    }

    /// Removes what an update leaves behind.
    pub fn clean_up() {
        let Ok(target) = std::env::current_exe() else {
            return;
        };
        let t = target.to_string_lossy();
        let old = PathBuf::from(format!("{t}.old"));
        let new = PathBuf::from(format!("{t}.new"));
        let staging = Self::staging_dir();

        for _ in 0..20 {
            let mut ok = true;
            if old.exists() && fs::remove_file(&old).is_err() {
                ok = false;
            }
            if new.exists() && fs::remove_file(&new).is_err() {
                ok = false;
            }
            if staging.exists() && fs::remove_dir_all(&staging).is_err() {
                ok = false;
            }
            if ok {
                return;
            }
            thread::sleep(Duration::from_millis(500));
        }
    }
}

fn wait_for_pid_exit(pid: u32, timeout_ms: u32) {
    unsafe {
        if let Ok(h) = OpenProcess(PROCESS_SYNCHRONIZE, false, pid) {
            let _ = WaitForSingleObject(h, timeout_ms);
            let _ = CloseHandle(h);
        }
    }
    let _ = WAIT_OBJECT_0;
}

fn hex_encode(bytes: &[u8]) -> String {
    let mut s = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        use std::fmt::Write;
        let _ = write!(&mut s, "{b:02x}");
    }
    s
}

fn read_exe_version_info(exe: &Path) -> Option<(String, Version)> {
    unsafe {
        let w = to_wide(exe);
        let mut handle = 0u32;
        let size = GetFileVersionInfoSizeW(PCWSTR(w.as_ptr()), Some(&mut handle));
        if size == 0 {
            return None;
        }
        let mut data = vec![0u8; size as usize];
        GetFileVersionInfoW(
            PCWSTR(w.as_ptr()),
            handle,
            size,
            data.as_mut_ptr() as *mut _,
        )
        .ok()?;

        let root_w = to_wide("\\");
        let mut fixed_ptr: *mut std::ffi::c_void = std::ptr::null_mut();
        let mut fixed_len = 0u32;
        if !VerQueryValueW(
            data.as_ptr() as *const _,
            PCWSTR(root_w.as_ptr()),
            &mut fixed_ptr,
            &mut fixed_len,
        )
        .as_bool()
            || fixed_ptr.is_null()
            || (fixed_len as usize) < std::mem::size_of::<VS_FIXEDFILEINFO>()
        {
            return None;
        }
        let fixed = &*(fixed_ptr as *const VS_FIXEDFILEINFO);
        let ver = Version::new(
            (fixed.dwFileVersionMS >> 16) & 0xFFFF,
            fixed.dwFileVersionMS & 0xFFFF,
            (fixed.dwFileVersionLS >> 16) & 0xFFFF,
        );

        // Query Translation table (or fallback to 040904b0 / 000004b0)
        let mut product_name = None;
        let trans_w = to_wide("\\VarFileInfo\\Translation");
        let mut trans_ptr: *mut std::ffi::c_void = std::ptr::null_mut();
        let mut trans_len = 0u32;
        let mut candidates = Vec::new();
        if VerQueryValueW(
            data.as_ptr() as *const _,
            PCWSTR(trans_w.as_ptr()),
            &mut trans_ptr,
            &mut trans_len,
        )
        .as_bool()
            && !trans_ptr.is_null()
            && trans_len >= 4
        {
            let lang_cp = std::slice::from_raw_parts(trans_ptr as *const u16, 2);
            candidates.push(format!("{:04x}{:04x}", lang_cp[0], lang_cp[1]));
        }
        candidates.push("040904b0".to_string());
        candidates.push("000004b0".to_string());

        for lc in candidates {
            let q = to_wide(format!("\\StringFileInfo\\{lc}\\ProductName"));
            let mut s_ptr: *mut std::ffi::c_void = std::ptr::null_mut();
            let mut s_len = 0u32;
            if VerQueryValueW(
                data.as_ptr() as *const _,
                PCWSTR(q.as_ptr()),
                &mut s_ptr,
                &mut s_len,
            )
            .as_bool()
                && !s_ptr.is_null()
                && s_len > 0
            {
                let wide = std::slice::from_raw_parts(s_ptr as *const u16, s_len as usize);
                let end = wide.iter().position(|&c| c == 0).unwrap_or(wide.len());
                product_name = Some(String::from_utf16_lossy(&wide[..end]));
                break;
            }
        }

        Some((product_name?, ver))
    }
}

#[cfg(test)]
mod tests {
    use super::Version;

    #[test]
    fn parses_release_tags() {
        assert_eq!(Version::parse("v1.3.0"), Some(Version::new(1, 3, 0)));
        assert_eq!(Version::parse("1.2.2\n"), Some(Version::new(1, 2, 2)));
        assert_eq!(Version::parse("V2.0"), Some(Version::new(2, 0, 0)));
        assert_eq!(Version::parse("1.2.3.4").map(|v| v.build), Some(3));
        assert_eq!(Version::parse("nightly"), None);
        assert_eq!(Version::parse("1"), None);
    }

    #[test]
    fn orders_versions_numerically() {
        assert!(Version::new(1, 3, 0) > Version::new(1, 2, 22));
        assert!(Version::new(1, 10, 0) > Version::new(1, 9, 9));
        assert!(Version::new(2, 0, 0) > Version::new(1, 99, 99));
        assert_eq!(Version::new(1, 3, 0).to_string(), "1.3.0");
        assert_eq!(Version::parse("v1.4.0").unwrap(), super::Updater::CURRENT);
    }
}
