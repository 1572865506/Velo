//! 编译 Windows 资源（图标 + 版本信息）。其他平台直接跳过，不影响 cargo check/build。

use std::path::PathBuf;
use std::process::Command;

fn find_rc() -> Option<PathBuf> {
    let kits = std::env::var_os("ProgramFiles(x86)")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(r"C:\Program Files (x86)"));
    let bin = kits.join("Windows Kits").join("10").join("bin");
    let mut versions: Vec<PathBuf> = std::fs::read_dir(bin)
        .ok()?
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.is_dir())
        .collect();
    // 用最新的 SDK
    versions.sort();
    for v in versions.into_iter().rev() {
        let rc = v.join("x64").join("rc.exe");
        if rc.exists() {
            return Some(rc);
        }
    }
    // PATH 里可能也有
    for dir in std::env::var_os("PATH").unwrap_or_default().to_string_lossy().split(';') {
        let rc = PathBuf::from(dir).join("rc.exe");
        if rc.exists() {
            return Some(rc);
        }
    }
    None
}

fn main() {
    println!("cargo:rerun-if-changed=assets/velo.rc");
    println!("cargo:rerun-if-changed=assets/velo.ico");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    let Some(rc) = find_rc() else {
        println!("cargo:warning=未找到 Windows SDK rc.exe，跳过图标资源编译");
        return;
    };
    let out_dir = PathBuf::from(std::env::var("OUT_DIR").unwrap());
    let res = out_dir.join("velo.res");
    let status = Command::new(rc)
        .current_dir("assets")
        .arg("/nologo")
        .arg("/fo")
        .arg(&res)
        .arg("velo.rc")
        .status();
    match status {
        Ok(s) if s.success() => {
            println!("cargo:rustc-link-arg={}", res.display());
        }
        other => println!("cargo:warning=资源编译失败：{other:?}"),
    }
}