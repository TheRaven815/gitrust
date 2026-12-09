//! Build script for `gitrust-app`.
//!
//! Embeds the Windows application manifest (`app.manifest`) on Windows MSVC
//! targets so `comctl32.dll` v6 is loaded at process startup (required for
//! `TaskDialogIndirect` imported by GPUI) alongside `PerMonitorV2` DPI
//! awareness and long-path support.

use std::env;
use std::path::PathBuf;

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=app.manifest");

    let target_os = env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
    let target_env = env::var("CARGO_CFG_TARGET_ENV").unwrap_or_default();

    if target_os == "windows" && target_env == "msvc" {
        let manifest_dir =
            PathBuf::from(env::var("CARGO_MANIFEST_DIR").unwrap_or_else(|_| ".".to_owned()));
        let manifest_path = manifest_dir.join("app.manifest");

        println!("cargo:rustc-link-arg-bins=/MANIFEST:EMBED");
        println!(
            "cargo:rustc-link-arg-bins=/MANIFESTINPUT:{}",
            manifest_path.display()
        );
    }
}
