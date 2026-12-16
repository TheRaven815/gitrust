//! Build script for `gitrust-app`.
//!
//! On Windows MSVC targets:
//! 1. Synchronizes `app.manifest`'s `<assemblyIdentity version="...">` with `CARGO_PKG_VERSION`
//!    and embeds it into every executable binary (both GUI and headless builds) so `comctl32.dll`
//!    v6 (`TaskDialogIndirect`), `PerMonitorV2` DPI awareness, and `longPathAware` are always active.
//! 2. Compiles `assets/gitrust.ico` (`RT_GROUP_ICON` ID `1`) and a native `VS_VERSION_INFO`
//!    resource (`RT_VERSION` ID `1`) into a single Win32 `.res` object with zero external
//!    dependencies so Windows Explorer, Taskbar, Alt-Tab, Properties -> Details, and GPUI's
//!    `LoadImageW(..., PCWSTR(1), IMAGE_ICON, ...)` all display `GitRust`'s icon and metadata.

use std::env;
use std::fs;
use std::path::{Path, PathBuf};

const RT_ICON: u16 = 3;
const RT_GROUP_ICON: u16 = 14;
const RT_VERSION: u16 = 16;

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=app.manifest");
    println!("cargo:rerun-if-changed=assets/gitrust.ico");
    println!("cargo:rerun-if-env-changed=CARGO_PKG_VERSION");

    let target_os = env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
    let target_env = env::var("CARGO_CFG_TARGET_ENV").unwrap_or_default();

    if target_os == "windows" && target_env == "msvc" {
        let manifest_dir =
            PathBuf::from(env::var("CARGO_MANIFEST_DIR").unwrap_or_else(|_| ".".to_owned()));
        let out_dir = PathBuf::from(env::var("OUT_DIR").expect("OUT_DIR must be set"));
        let pkg_version = env::var("CARGO_PKG_VERSION").unwrap_or_else(|_| "0.0.0".to_owned());
        let version_quad = parse_version_quad(&pkg_version);

        // Always synchronize `app.manifest` with `CARGO_PKG_VERSION`.
        // Under the `gui` feature, `gpui_platform 0.3.0` unconditionally enables `gpui`'s
        // `windows-manifest` feature, which links an `RT_MANIFEST` (ID 1) inside `gpui.lib`;
        // passing `/MANIFEST:EMBED` simultaneously triggers MSVC `CVT1100` (duplicate manifest).
        // Therefore `build.rs` embeds the synced manifest directly on headless builds, while
        // `packaging/package-windows.ps1` replaces the GUI binary's manifest via `mt.exe` so
        // release builds always carry `longPathAware` + `SegmentHeap` + synced version.
        let src_manifest = manifest_dir.join("app.manifest");
        let synced_manifest = out_dir.join("gitrust.manifest");
        write_synced_manifest(&src_manifest, &synced_manifest, version_quad)
            .expect("failed to synchronize app.manifest version");
        if env::var_os("CARGO_FEATURE_GUI").is_none() {
            println!("cargo:rustc-link-arg-bins=/MANIFEST:EMBED");
            println!(
                "cargo:rustc-link-arg-bins=/MANIFESTINPUT:{}",
                synced_manifest.display()
            );
        }

        let ico_path = manifest_dir.join("assets").join("gitrust.ico");
        let res_path = out_dir.join("gitrust-resources.res");
        compile_win32_resources(
            ico_path.exists().then_some(ico_path.as_path()),
            &pkg_version,
            version_quad,
            &res_path,
        )
        .expect("failed to compile Win32 .res resources");
        println!("cargo:rustc-link-arg-bins={}", res_path.display());
    }
}

fn parse_version_quad(pkg_version: &str) -> (u16, u16, u16, u16) {
    let core = pkg_version
        .split(['-', '+'])
        .next()
        .unwrap_or(pkg_version)
        .trim();
    let mut parts = core.split('.').map(|p| p.parse::<u16>().unwrap_or(0));
    let major = parts.next().unwrap_or(0);
    let minor = parts.next().unwrap_or(0);
    let patch = parts.next().unwrap_or(0);
    let build = parts.next().unwrap_or(0);
    (major, minor, patch, build)
}

fn write_synced_manifest(
    src_path: &Path,
    dst_path: &Path,
    (major, minor, patch, build): (u16, u16, u16, u16),
) -> Result<(), String> {
    let raw =
        fs::read_to_string(src_path).map_err(|e| format!("read {}: {e}", src_path.display()))?;
    let target_ver = format!("{major}.{minor}.{patch}.{build}");
    let mut updated = raw.clone();

    // Update only the top-level `<assemblyIdentity ... version="...">` (before `<dependency>`).
    let search_limit = raw.find("<dependency>").unwrap_or(raw.len());
    if let Some(id_pos) = raw[..search_limit].find("<assemblyIdentity")
        && let Some(rel_ver) = raw[id_pos..search_limit].find("version=\"")
    {
        let val_start = id_pos + rel_ver + "version=\"".len();
        if let Some(rel_end) = raw[val_start..search_limit].find('"') {
            let val_end = val_start + rel_end;
            updated = format!("{}{}{}", &raw[..val_start], target_ver, &raw[val_end..]);
        }
    }

    fs::write(dst_path, updated).map_err(|e| format!("write {}: {e}", dst_path.display()))
}

/// Compiles optional `.ico` (`RT_ICON` + `RT_GROUP_ICON` ID 1) and `VS_VERSION_INFO`
/// (`RT_VERSION` ID 1) into a single 32-bit Win32 `.res` object.
fn compile_win32_resources(
    ico_path: Option<&Path>,
    pkg_version: &str,
    version_quad: (u16, u16, u16, u16),
    res_path: &Path,
) -> Result<(), String> {
    let mut res = Vec::with_capacity(4096);
    // Standard empty 32-byte Win32 `.res` header sentinel.
    write_res_entry(&mut res, 0, 0, 0, 0, &[]);

    if let Some(ico_file) = ico_path {
        append_ico_resources(&mut res, ico_file)?;
    }

    let version_blob = build_vs_version_info(pkg_version, version_quad);
    write_res_entry(&mut res, RT_VERSION, 1, 0x0030, 0x0409, &version_blob);

    fs::write(res_path, res).map_err(|e| format!("write {}: {e}", res_path.display()))
}

/// Appends `RT_ICON` (`1..=N`) and `RT_GROUP_ICON` (ID `1`) entries from a standard `.ico` file.
fn append_ico_resources(res: &mut Vec<u8>, ico_path: &Path) -> Result<(), String> {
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
            res,
            RT_ICON,
            icon_id,
            0x1030,
            0,
            &ico[image_offset..image_end],
        );

        // GRPICONDIRENTRY = first 12 bytes of ICONDIRENTRY + 2-byte resource ID.
        grp_dir.extend_from_slice(&ico[off..off + 12]);
        grp_dir.extend_from_slice(&icon_id.to_le_bytes());
    }

    // Group icon ID `1` is used by Windows Explorer and GPUI's `LoadImageW(..., 1, IMAGE_ICON)`.
    write_res_entry(res, RT_GROUP_ICON, 1, 0x1030, 0, &grp_dir);
    Ok(())
}

/// Builds a binary Win32 `VS_VERSIONINFO` structure (UTF-16LE, 32-bit aligned) with
/// `VS_FIXEDFILEINFO`, `StringFileInfo` (`040904b0`), and `VarFileInfo` (`Translation`).
fn build_vs_version_info(
    pkg_version: &str,
    (major, minor, patch, build): (u16, u16, u16, u16),
) -> Vec<u8> {
    let ver_high = (u32::from(major) << 16) | u32::from(minor);
    let ver_low = (u32::from(patch) << 16) | u32::from(build);
    let dotted_quad = format!("{major}.{minor}.{patch}.{build}");

    // VS_FIXEDFILEINFO (52 bytes)
    let mut fixed = Vec::with_capacity(52);
    fixed.extend_from_slice(&0xFEEF_04BDu32.to_le_bytes()); // dwSignature
    fixed.extend_from_slice(&0x0001_0000u32.to_le_bytes()); // dwStrucVersion
    fixed.extend_from_slice(&ver_high.to_le_bytes()); // dwFileVersionMS
    fixed.extend_from_slice(&ver_low.to_le_bytes()); // dwFileVersionLS
    fixed.extend_from_slice(&ver_high.to_le_bytes()); // dwProductVersionMS
    fixed.extend_from_slice(&ver_low.to_le_bytes()); // dwProductVersionLS
    fixed.extend_from_slice(&0x0000_003Fu32.to_le_bytes()); // dwFileFlagsMask (VS_FFI_FILEFLAGSMASK)
    fixed.extend_from_slice(&0u32.to_le_bytes()); // dwFileFlags
    fixed.extend_from_slice(&0x0004_0004u32.to_le_bytes()); // dwFileOS (VOS_NT_WINDOWS32)
    fixed.extend_from_slice(&0x0000_0001u32.to_le_bytes()); // dwFileType (VFT_APP)
    fixed.extend_from_slice(&0u32.to_le_bytes()); // dwFileSubtype
    fixed.extend_from_slice(&0u32.to_le_bytes()); // dwFileDateMS
    fixed.extend_from_slice(&0u32.to_le_bytes()); // dwFileDateLS

    let string_entries: [(&str, &str); 8] = [
        ("CompanyName", "GitRust Contributors"),
        (
            "FileDescription",
            "GitRust — Native Rust Desktop Git Client",
        ),
        ("FileVersion", &dotted_quad),
        ("InternalName", "gitrust-app"),
        ("LegalCopyright", "MIT License — GitRust Contributors"),
        ("OriginalFilename", "gitrust-app.exe"),
        ("ProductName", "GitRust"),
        ("ProductVersion", pkg_version),
    ];

    let mut string_children = Vec::new();
    for (k, v) in string_entries {
        pad_to_4(&mut string_children);
        string_children.extend_from_slice(&encode_version_string_node(k, v));
    }
    let string_table = encode_version_block("040904b0", 1, &[], &string_children);
    let string_file_info = encode_version_block("StringFileInfo", 1, &[], &string_table);

    // Translation: English-US (0x0409) + Unicode (0x04B0)
    let mut translation_val = Vec::with_capacity(4);
    translation_val.extend_from_slice(&0x0409u16.to_le_bytes());
    translation_val.extend_from_slice(&0x04B0u16.to_le_bytes());
    let var_node = encode_version_block("Translation", 0, &translation_val, &[]);
    let var_file_info = encode_version_block("VarFileInfo", 1, &[], &var_node);

    let mut root_children = Vec::with_capacity(string_file_info.len() + var_file_info.len() + 8);
    root_children.extend_from_slice(&string_file_info);
    pad_to_4(&mut root_children);
    root_children.extend_from_slice(&var_file_info);

    encode_version_block("VS_VERSION_INFO", 0, &fixed, &root_children)
}

fn encode_version_string_node(key: &str, value: &str) -> Vec<u8> {
    let mut val_utf16 = Vec::with_capacity((value.len() + 1) * 2);
    for unit in value.encode_utf16() {
        val_utf16.extend_from_slice(&unit.to_le_bytes());
    }
    val_utf16.extend_from_slice(&0u16.to_le_bytes());
    let val_words = u16::try_from(val_utf16.len() / 2).expect("version string fits in u16");

    let mut out = Vec::with_capacity(64 + val_utf16.len());
    out.extend_from_slice(&0u16.to_le_bytes()); // wLength placeholder
    out.extend_from_slice(&val_words.to_le_bytes()); // wValueLength (in UTF-16 code units for wType=1)
    out.extend_from_slice(&1u16.to_le_bytes()); // wType = 1 (text)
    push_utf16_z(&mut out, key);
    pad_to_4(&mut out);
    out.extend_from_slice(&val_utf16);

    let total_len = u16::try_from(out.len()).expect("version string node fits in u16");
    out[0..2].copy_from_slice(&total_len.to_le_bytes());
    out
}

fn encode_version_block(key: &str, w_type: u16, value_bytes: &[u8], children: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(64 + value_bytes.len() + children.len());
    let val_len = u16::try_from(value_bytes.len()).expect("version block value fits in u16");
    out.extend_from_slice(&0u16.to_le_bytes()); // wLength placeholder
    out.extend_from_slice(&val_len.to_le_bytes()); // wValueLength (in bytes for binary / 0 for containers)
    out.extend_from_slice(&w_type.to_le_bytes());
    push_utf16_z(&mut out, key);
    pad_to_4(&mut out);
    if !value_bytes.is_empty() {
        out.extend_from_slice(value_bytes);
        pad_to_4(&mut out);
    }
    if !children.is_empty() {
        out.extend_from_slice(children);
    }

    let total_len = u16::try_from(out.len()).expect("version block fits in u16");
    out[0..2].copy_from_slice(&total_len.to_le_bytes());
    out
}

fn push_utf16_z(out: &mut Vec<u8>, s: &str) {
    for unit in s.encode_utf16() {
        out.extend_from_slice(&unit.to_le_bytes());
    }
    out.extend_from_slice(&0u16.to_le_bytes());
}

fn pad_to_4(out: &mut Vec<u8>) {
    while !out.len().is_multiple_of(4) {
        out.push(0);
    }
}

fn write_res_entry(
    out: &mut Vec<u8>,
    res_type: u16,
    res_id: u16,
    mem_flags: u16,
    lang_id: u16,
    data: &[u8],
) {
    let data_size = u32::try_from(data.len()).expect("resource payload fits in u32");
    out.extend_from_slice(&data_size.to_le_bytes());
    out.extend_from_slice(&32u32.to_le_bytes()); // HeaderSize
    out.extend_from_slice(&0xFFFFu16.to_le_bytes());
    out.extend_from_slice(&res_type.to_le_bytes());
    out.extend_from_slice(&0xFFFFu16.to_le_bytes());
    out.extend_from_slice(&res_id.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes()); // DataVersion
    out.extend_from_slice(&mem_flags.to_le_bytes());
    out.extend_from_slice(&lang_id.to_le_bytes()); // LanguageId
    out.extend_from_slice(&0u32.to_le_bytes()); // Version
    out.extend_from_slice(&0u32.to_le_bytes()); // Characteristics
    out.extend_from_slice(data);
    pad_to_4(out);
}
