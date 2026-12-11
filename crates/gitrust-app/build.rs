//! Build script for `gitrust-app`.
//!
//! On Windows MSVC targets:
//! 1. Embeds `app.manifest` so `comctl32.dll` v6 (`TaskDialogIndirect`), `PerMonitorV2` DPI
//!    awareness, and long-path support are active at startup.
//! 2. Compiles `assets/gitrust.ico` into a native Win32 `.res` resource (`RT_GROUP_ICON` ID `1`)
//!    with zero external dependencies so Windows Explorer, Taskbar, Alt-Tab, and GPUI's
//!    `LoadImageW(..., PCWSTR(1), IMAGE_ICON, ...)` all display the `GitRust` icon automatically.

use std::env;
use std::fs;
use std::path::{Path, PathBuf};

const RT_ICON: u16 = 3;
const RT_GROUP_ICON: u16 = 14;

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=app.manifest");
    println!("cargo:rerun-if-changed=assets/gitrust.ico");

    let target_os = env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
    let target_env = env::var("CARGO_CFG_TARGET_ENV").unwrap_or_default();

    if target_os == "windows" && target_env == "msvc" {
        let manifest_dir =
            PathBuf::from(env::var("CARGO_MANIFEST_DIR").unwrap_or_else(|_| ".".to_owned()));
        // Under the `gui` feature, `gpui 0.3.0` already embeds its Win32 manifest
        // (`comctl32` v6, `PerMonitorV2`, `SegmentHeap`) via `gpui.lib`; only embed our
        // standalone `app.manifest` for headless (`--no-default-features`) builds to avoid
        // duplicate `RT_MANIFEST` (`CVT1100`) linker errors.
        if env::var_os("CARGO_FEATURE_GUI").is_none() {
            let manifest_path = manifest_dir.join("app.manifest");
            println!("cargo:rustc-link-arg-bins=/MANIFEST:EMBED");
            println!(
                "cargo:rustc-link-arg-bins=/MANIFESTINPUT:{}",
                manifest_path.display()
            );
        }

        let ico_path = manifest_dir.join("assets").join("gitrust.ico");
        if ico_path.exists() {
            let out_dir = PathBuf::from(env::var("OUT_DIR").expect("OUT_DIR must be set"));
            let res_path = out_dir.join("gitrust-icon.res");
            compile_ico_to_win32_res(&ico_path, &res_path)
                .expect("failed to compile assets/gitrust.ico into Win32 .res");
            println!("cargo:rustc-link-arg-bins={}", res_path.display());
        }
    }
}

/// Converts a standard `.ico` file into a 32-bit Win32 `.res` object containing `RT_ICON` entries
/// (`1..=N`) and a single `RT_GROUP_ICON` resource at ID `1`.
fn compile_ico_to_win32_res(ico_path: &Path, res_path: &Path) -> Result<(), String> {
    let ico = fs::read(ico_path).map_err(|e| format!("read {}: {e}", ico_path.display()))?;
    if ico.len() < 6 {
        return Err("ico file too short for ICONDIR header".to_owned());
    }
    let reserved = u16::from_le_bytes([ico[0], ico[1]]);
    let ico_type = u16::from_le_bytes([ico[2], ico[3]]);
    let count = u16::from_le_bytes([ico[4], ico[5]]);
    if reserved != 0 || ico_type != 1 || count == 0 {
        return Err("invalid ICO header".to_owned());
    }
    let dir_end = 6usize + usize::from(count) * 16;
    if ico.len() < dir_end {
        return Err("ico file truncated inside ICONDIRENTRY table".to_owned());
    }

    let mut res = Vec::with_capacity(ico.len() + 256);
    // Standard empty 32-byte Win32 `.res` header sentinel.
    write_res_entry(&mut res, 0, 0, 0, &[]);

    let mut grp_dir = Vec::with_capacity(6 + usize::from(count) * 14);
    grp_dir.extend_from_slice(&0u16.to_le_bytes());
    grp_dir.extend_from_slice(&1u16.to_le_bytes());
    grp_dir.extend_from_slice(&count.to_le_bytes());

    for idx in 0..usize::from(count) {
        let off = 6 + idx * 16;
        let bytes_in_res =
            u32::from_le_bytes([ico[off + 8], ico[off + 9], ico[off + 10], ico[off + 11]]) as usize;
        let image_offset =
            u32::from_le_bytes([ico[off + 12], ico[off + 13], ico[off + 14], ico[off + 15]])
                as usize;
        let image_end = image_offset
            .checked_add(bytes_in_res)
            .ok_or_else(|| "ico image offset overflow".to_owned())?;
        if image_end > ico.len() {
            return Err(format!("ico entry {idx} exceeds file size"));
        }

        let icon_id = u16::try_from(idx + 1).map_err(|_| "too many icon frames".to_owned())?;
        write_res_entry(
            &mut res,
            RT_ICON,
            icon_id,
            0x1030,
            &ico[image_offset..image_end],
        );

        // GRPICONDIRENTRY = first 12 bytes of ICONDIRENTRY + 2-byte resource ID.
        grp_dir.extend_from_slice(&ico[off..off + 12]);
        grp_dir.extend_from_slice(&icon_id.to_le_bytes());
    }

    // Group icon ID `1` is used by Windows Explorer and GPUI's `LoadImageW(..., 1, IMAGE_ICON)`.
    write_res_entry(&mut res, RT_GROUP_ICON, 1, 0x1030, &grp_dir);

    fs::write(res_path, res).map_err(|e| format!("write {}: {e}", res_path.display()))
}

fn write_res_entry(out: &mut Vec<u8>, res_type: u16, res_id: u16, mem_flags: u16, data: &[u8]) {
    let data_size = u32::try_from(data.len()).expect("resource payload fits in u32");
    out.extend_from_slice(&data_size.to_le_bytes());
    out.extend_from_slice(&32u32.to_le_bytes()); // HeaderSize
    out.extend_from_slice(&0xFFFFu16.to_le_bytes());
    out.extend_from_slice(&res_type.to_le_bytes());
    out.extend_from_slice(&0xFFFFu16.to_le_bytes());
    out.extend_from_slice(&res_id.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes()); // DataVersion
    out.extend_from_slice(&mem_flags.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes()); // LanguageId (neutral)
    out.extend_from_slice(&0u32.to_le_bytes()); // Version
    out.extend_from_slice(&0u32.to_le_bytes()); // Characteristics
    out.extend_from_slice(data);
    while !out.len().is_multiple_of(4) {
        out.push(0);
    }
}
