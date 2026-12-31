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
        let status = Command::new("rc")
            .arg("/fo")
            .arg(&res)
            .arg("taketwo.rc")
            .status()
            .expect("failed to execute rc.exe");
        assert!(status.success(), "rc.exe failed");
        println!("cargo:rustc-link-arg-bins={}", res.display());
    }
}
