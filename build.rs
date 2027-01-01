use std::env;
use std::path::{Path, PathBuf};
use std::process::Command;

fn find_windres() -> Option<PathBuf> {
    if Command::new("windres").arg("--version").output().is_ok() {
        return Some(PathBuf::from("windres"));
    }
    for candidate in [
        r"C:\msys64\ucrt64\bin\windres.exe",
        r"C:\msys64\mingw64\bin\windres.exe",
        r"C:\msys64\clang64\bin\windres.exe",
    ] {
        let p = Path::new(candidate);
        if p.exists() {
            return Some(p.to_path_buf());
        }
    }
    None
}

fn main() {
    println!("cargo:rerun-if-changed=taketwo.rc");
    println!("cargo:rerun-if-changed=app.manifest");
    println!("cargo:rerun-if-changed=Assets/icon.ico");

    let out_dir = PathBuf::from(env::var("OUT_DIR").unwrap());
    let target_env = env::var("CARGO_CFG_TARGET_ENV").unwrap_or_default();

    if target_env == "gnu" {
        if let Some(windres) = find_windres() {
            let obj = out_dir.join("taketwo_res.o");
            let mut cmd = Command::new(&windres);
            if let Some(bin_dir) = windres.parent() {
                if !bin_dir.as_os_str().is_empty() {
                    let cur_path = env::var_os("PATH").unwrap_or_default();
                    let mut new_path = bin_dir.as_os_str().to_os_string();
                    new_path.push(";");
                    new_path.push(cur_path);
                    cmd.env("PATH", new_path);
                }
            }
            let status = cmd
                .args(["taketwo.rc", "-O", "coff", "-o"])
                .arg(&obj)
                .status()
                .expect("failed to execute windres");
            assert!(status.success(), "windres failed");
            println!("cargo:rustc-link-arg-bins={}", obj.display());
        } else {
            println!("cargo:warning=windres not found; skipping Windows resource embedding");
        }
    } else if target_env == "msvc" {
        let res = out_dir.join("taketwo.res");
        match find_rc() {
            Some(rc) => {
                let status = Command::new(&rc)
                    .arg("/fo")
                    .arg(&res)
                    .arg("taketwo.rc")
                    .status()
                    .unwrap_or_else(|e| panic!("failed to execute {}: {e}", rc.display()));
                assert!(status.success(), "rc.exe failed");
                println!("cargo:rustc-link-arg-bins={}", res.display());
            }
            None => {
                // Do not fail the build on machines without the Windows SDK resource compiler
                // (for example CI runners before Visual Studio tools are on PATH).
                println!(
                    "cargo:warning=rc.exe not found; building without the Windows icon/version resource"
                );
            }
        }
    }
}

/// Locates the Windows resource compiler: PATH, Windows Kits SDK, or Visual Studio Build Tools.
fn find_rc() -> Option<PathBuf> {
    if Command::new("rc").arg("/?").output().is_ok() {
        return Some(PathBuf::from("rc"));
    }
    let sdk_roots = [
        r"C:\Program Files (x86)\Windows Kits\10\bin",
        r"C:\Program Files\Windows Kits\10\bin",
    ];
    let mut best: Option<(String, PathBuf)> = None;
    for root in sdk_roots {
        if let Ok(entries) = std::fs::read_dir(root) {
            for entry in entries.flatten() {
                let candidate = entry.path().join("x64").join("rc.exe");
                if candidate.exists() {
                    let version = entry.file_name().to_string_lossy().into_owned();
                    if best.as_ref().is_none_or(|(v, _)| *v < version) {
                        best = Some((version, candidate));
                    }
                }
            }
        }
    }
    if let Some((_, path)) = best {
        return Some(path);
    }
    // Visual Studio / Build Tools installation (vswhere ships with the VS installer).
    let vswhere = r"C:\Program Files (x86)\Microsoft Visual Studio\Installer\vswhere.exe";
    if let Ok(output) = Command::new(vswhere)
        .args([
            "-latest",
            "-products",
            "*",
            "-requires",
            "Microsoft.VisualStudio.Component.VC.Tools.x86.x64",
            "-property",
            "installationPath",
        ])
        .output()
    {
        let root = String::from_utf8_lossy(&output.stdout).trim().to_string();
        if !root.is_empty() {
            let tools = PathBuf::from(root).join("VC").join("Tools").join("MSVC");
            if let Ok(versions) = std::fs::read_dir(tools) {
                let mut best: Option<(String, PathBuf)> = None;
                for entry in versions.flatten() {
                    let candidate = entry
                        .path()
                        .join("bin")
                        .join("Hostx64")
                        .join("x64")
                        .join("rc.exe");
                    if candidate.exists() {
                        let version = entry.file_name().to_string_lossy().into_owned();
                        if best.as_ref().is_none_or(|(v, _)| *v < version) {
                            best = Some((version, candidate));
                        }
                    }
                }
                if let Some((_, path)) = best {
                    return Some(path);
                }
            }
        }
    }
    None
}
