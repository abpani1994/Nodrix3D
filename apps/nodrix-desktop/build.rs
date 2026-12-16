//! Embeds the Windows icon and version info into nodrix.exe.
//!
//! Uses `windres` (MinGW) for the GNU target and `rc.exe` (Windows SDK) for
//! MSVC. If the tool is missing the build still succeeds, just without the
//! icon, so contributors are never blocked by it.

use std::path::PathBuf;
use std::process::Command;

fn main() {
    println!("cargo:rerun-if-changed=assets/nodrix.rc");
    println!("cargo:rerun-if-changed=assets/nodrix.ico");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    let ver = std::env::var("CARGO_PKG_VERSION").unwrap();
    let mut parts: Vec<&str> = ver.split(['.', '-']).take(3).collect();
    parts.resize(3, "0");
    let ver_num = format!("{},0", parts.join(","));
    let ver_str = format!("\\\"{ver}\\\"");
    let out = PathBuf::from(std::env::var("OUT_DIR").unwrap());
    let rc = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").unwrap()).join("assets/nodrix.rc");
    let env = std::env::var("CARGO_CFG_TARGET_ENV").unwrap_or_default();

    let (ok, obj) = if env == "msvc" {
        let res = out.join("nodrix.res");
        let ok = Command::new("rc.exe")
            .args(["/nologo", &format!("/dNODRIX_VER={ver_num}"), &format!("/dNODRIX_VER_STR=\"{ver}\""), "/fo"])
            .arg(&res)
            .arg(&rc)
            .status()
            .is_ok_and(|s| s.success());
        (ok, res)
    } else {
        let o = out.join("nodrix_res.o");
        let ok = Command::new("windres")
            .args(["-O", "coff", &format!("-DNODRIX_VER={ver_num}"), &format!("-DNODRIX_VER_STR={ver_str}"), "-i"])
            .arg(&rc)
            .arg("-o")
            .arg(&o)
            .status()
            .is_ok_and(|s| s.success());
        (ok, o)
    };
    if ok {
        println!("cargo:rustc-link-arg-bins={}", obj.display());
    } else {
        println!("cargo:warning=could not compile Windows resources; nodrix.exe will have no icon");
    }
}
