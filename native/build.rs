use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

fn main() {
    println!("cargo:rerun-if-changed=assets/AppIcon.ico");

    let target_os = env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
    if target_os != "windows" {
        return;
    }

    let target_arch = env::var("CARGO_CFG_TARGET_ARCH").unwrap_or_default();
    let manifest_dir = match env::var_os("CARGO_MANIFEST_DIR") {
        Some(dir) => PathBuf::from(dir),
        None => {
            println!("cargo:warning=CARGO_MANIFEST_DIR not set; skipping Windows application icon");
            return;
        }
    };
    let out_dir = match env::var_os("OUT_DIR") {
        Some(dir) => PathBuf::from(dir),
        None => {
            println!("cargo:warning=OUT_DIR not set; skipping Windows application icon");
            return;
        }
    };

    let ico_path = manifest_dir.join("assets").join("AppIcon.ico");
    if !ico_path.is_file() {
        println!(
            "cargo:warning=Windows icon not found at {}; skipping Windows application icon",
            ico_path.display()
        );
        return;
    }

    let Some(rc_exe) = find_rc_exe(&target_arch) else {
        println!("cargo:warning=rc.exe not found; skipping Windows application icon");
        return;
    };

    let rc_path = out_dir.join("app_icon.rc");
    let res_path = out_dir.join("app_icon.res");
    let ico_escaped = ico_path.to_string_lossy().replace('\\', "/");
    let rc_contents = format!("1 ICON \"{ico_escaped}\"\n");

    if let Err(err) = fs::write(&rc_path, rc_contents) {
        println!("cargo:warning=failed to write {}: {err}", rc_path.display());
        return;
    }

    let status = Command::new(&rc_exe)
        .arg("/nologo")
        .arg("/fo")
        .arg(&res_path)
        .arg(&rc_path)
        .status();

    match status {
        Ok(exit) if exit.success() => {
            println!(
                "cargo:rustc-link-arg-bin=diff-tool-native={}",
                res_path.display()
            );
        }
        Ok(exit) => {
            println!("cargo:warning=rc.exe exited with {exit}; skipping Windows application icon");
        }
        Err(err) => {
            println!(
                "cargo:warning=failed to run {}: {err}; skipping Windows application icon",
                rc_exe.display()
            );
        }
    }
}

fn find_rc_exe(target_arch: &str) -> Option<PathBuf> {
    let sdk_arch = match target_arch {
        "aarch64" => "arm64",
        _ => "x64",
    };

    if let Some(path_var) = env::var_os("PATH") {
        for dir in env::split_paths(&path_var) {
            let candidate = dir.join("rc.exe");
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }

    for var in ["WindowsSdkVerBinPath", "WindowsSdkDir"] {
        if let Some(base) = env::var_os(var) {
            let base = PathBuf::from(base);
            if let Some(found) = find_rc_in_dir(&base, sdk_arch) {
                return Some(found);
            }
            let bin_dir = base.join("bin");
            if let Some(found) = find_rc_in_sdk_bin(&bin_dir, sdk_arch) {
                return Some(found);
            }
        }
    }

    let default_bin = Path::new(r"C:\Program Files (x86)\Windows Kits\10\bin");
    find_rc_in_sdk_bin(default_bin, sdk_arch)
}

fn find_rc_in_dir(dir: &Path, sdk_arch: &str) -> Option<PathBuf> {
    let candidate = dir.join(sdk_arch).join("rc.exe");
    if candidate.is_file() {
        return Some(candidate);
    }
    let direct = dir.join("rc.exe");
    direct.is_file().then_some(direct)
}

fn find_rc_in_sdk_bin(bin_dir: &Path, sdk_arch: &str) -> Option<PathBuf> {
    let entries = fs::read_dir(bin_dir).ok()?;
    let mut versions: Vec<PathBuf> = entries
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .filter(|path| path.is_dir())
        .collect();
    versions.sort_by(|a, b| b.file_name().cmp(&a.file_name()));

    for version in versions {
        if let Some(found) = find_rc_in_dir(&version, sdk_arch) {
            return Some(found);
        }
    }
    None
}
