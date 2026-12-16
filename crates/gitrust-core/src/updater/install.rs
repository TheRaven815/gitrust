//! Platform-specific update staging, safe ZIP/DMG extraction, signature verification, and relaunch.

use std::fs::File;
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

use serde::Deserialize;

use super::{
    MAX_EXTRACTED_ZIP_BYTES, MAX_UPDATE_METADATA_BYTES, MAX_ZIP_ENTRIES, PreparedUpdate,
    UpdateDownloadProgress, UpdateDownloadStage, UpdateInstallAction,
};
use crate::error::{CoreError, CoreResult};
use crate::git_cli::CancellationToken;
use crate::platform::{configure_background_command, open_with_default_app};
/// Applies a verified [`PreparedUpdate`]: spawns an atomic in-place replace & relaunch helper when
/// running from a writable bundle/portable install, or launches the OS installer/package directly.
pub fn apply_downloaded_update(prepared: &PreparedUpdate) -> CoreResult<UpdateInstallAction> {
    #[cfg(target_os = "macos")]
    if let (Some(staged_app), Some(target_app)) =
        (&prepared.staged_replace_path, &prepared.install_target)
    {
        if !staged_app.is_dir() {
            return Err(CoreError::PathNotFound {
                path: staged_app.clone(),
            });
        }
        verify_macos_app_signature(staged_app)?;
        spawn_macos_replace_and_relaunch(staged_app, target_app, &prepared.package_path)?;
        return Ok(UpdateInstallAction::RestartNow);
    }

    #[cfg(windows)]
    if let (Some(staged_exe), Some(target_exe)) =
        (&prepared.staged_replace_path, &prepared.install_target)
    {
        if !staged_exe.is_file() {
            return Err(CoreError::PathNotFound {
                path: staged_exe.clone(),
            });
        }
        verify_windows_authenticode_signature(staged_exe)?;
        spawn_windows_portable_replace_and_relaunch(staged_exe, target_exe)?;
        return Ok(UpdateInstallAction::RestartNow);
    }

    #[cfg(all(unix, not(target_os = "macos")))]
    {
        if prepared
            .package_path
            .extension()
            .is_some_and(|e| e.eq_ignore_ascii_case("appimage"))
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(
                &prepared.package_path,
                std::fs::Permissions::from_mode(0o755),
            );
        }
    }

    open_with_default_app(&prepared.package_path)?;
    Ok(UpdateInstallAction::OpenedInstaller)
}

pub(super) fn cleanup_old_update_dirs(root: &Path, keep_version: &str) {
    let Ok(entries) = std::fs::read_dir(root) else {
        return;
    };
    for entry in entries.flatten() {
        if entry.file_name().to_string_lossy() != keep_version {
            let path = entry.path();
            if path.is_dir() {
                let _ = std::fs::remove_dir_all(&path);
            } else {
                let _ = std::fs::remove_file(&path);
            }
        }
    }
}

#[allow(unused_variables)]
pub(super) fn prepare_platform_staging(
    package_path: &Path,
    version_dir: &Path,
    asset_size: u64,
    cancel: Option<&CancellationToken>,
    on_progress: &mut impl FnMut(UpdateDownloadProgress),
) -> CoreResult<(Option<PathBuf>, Option<PathBuf>)> {
    if cancel.is_some_and(CancellationToken::is_cancelled) {
        return Err(CoreError::Cancelled {
            reason: "update staging cancelled".to_string(),
        });
    }

    #[cfg(windows)]
    {
        let is_zip = package_path
            .extension()
            .is_some_and(|e| e.eq_ignore_ascii_case("zip"));
        if is_zip && let Some(target_exe) = detect_writable_windows_portable_exe() {
            on_progress(UpdateDownloadProgress {
                downloaded_bytes: asset_size,
                total_bytes: (asset_size > 0).then_some(asset_size),
                percent: Some(100),
                stage: UpdateDownloadStage::Extracting,
            });
            let staged_exe = extract_windows_portable_zip(package_path, version_dir, cancel)?;
            on_progress(UpdateDownloadProgress {
                downloaded_bytes: asset_size,
                total_bytes: (asset_size > 0).then_some(asset_size),
                percent: Some(100),
                stage: UpdateDownloadStage::VerifyingSignature,
            });
            verify_windows_authenticode_signature(&staged_exe)?;
            return Ok((Some(staged_exe), Some(target_exe)));
        }
        Ok((None, None))
    }

    #[cfg(target_os = "macos")]
    {
        let is_dmg = package_path
            .extension()
            .is_some_and(|e| e.eq_ignore_ascii_case("dmg"));
        if is_dmg {
            on_progress(UpdateDownloadProgress {
                downloaded_bytes: asset_size,
                total_bytes: (asset_size > 0).then_some(asset_size),
                percent: Some(100),
                stage: UpdateDownloadStage::Extracting,
            });
            let staged = extract_macos_app_from_dmg(package_path, version_dir, cancel)?;
            on_progress(UpdateDownloadProgress {
                downloaded_bytes: asset_size,
                total_bytes: (asset_size > 0).then_some(asset_size),
                percent: Some(100),
                stage: UpdateDownloadStage::VerifyingSignature,
            });
            verify_macos_app_signature(&staged)?;
            let target = detect_writable_macos_app_bundle();
            return Ok((Some(staged), target));
        }
        Ok((None, None))
    }

    #[cfg(all(not(windows), not(target_os = "macos")))]
    {
        Ok((None, None))
    }
}

#[cfg(windows)]
fn detect_writable_windows_portable_exe() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    let lower = exe.to_string_lossy().to_ascii_lowercase();
    // Never self-replace when running inside a Cargo development build tree.
    if lower.contains(r"\target\debug\") || lower.contains(r"\target\release\") {
        return None;
    }
    let dir = exe.parent()?;
    let probe = dir.join(format!(".gitrust-upd-probe-{}", std::process::id()));
    if std::fs::write(&probe, b"ok").is_ok() {
        let _ = std::fs::remove_file(&probe);
        Some(exe)
    } else {
        None
    }
}

#[cfg(windows)]
fn extract_windows_portable_zip(
    zip_path: &Path,
    version_dir: &Path,
    cancel: Option<&CancellationToken>,
) -> CoreResult<PathBuf> {
    let extract_dir = version_dir.join("extracted");
    extract_zip_safely_with_limit(zip_path, &extract_dir, MAX_EXTRACTED_ZIP_BYTES, cancel)?;
    let candidate = extract_dir.join("gitrust.exe");
    let is_regular = std::fs::symlink_metadata(&candidate).is_ok_and(|m| m.file_type().is_file());
    if is_regular {
        Ok(candidate)
    } else {
        Err(CoreError::PathNotFound { path: candidate })
    }
}

#[cfg_attr(not(windows), allow(dead_code))]
struct ZipCdEntry {
    name: String,
    compression_method: u16,
    crc32: u32,
    compressed_size: u64,
    uncompressed_size: u64,
    local_header_offset: u64,
    is_dir: bool,
}

#[cfg_attr(not(windows), allow(dead_code))]
fn read_u16_le(bytes: &[u8], off: usize) -> CoreResult<u16> {
    let slice = bytes
        .get(off..off + 2)
        .ok_or_else(|| CoreError::invalid_input("truncated ZIP header"))?;
    Ok(u16::from_le_bytes([slice[0], slice[1]]))
}

#[cfg_attr(not(windows), allow(dead_code))]
fn read_u32_le(bytes: &[u8], off: usize) -> CoreResult<u32> {
    let slice = bytes
        .get(off..off + 4)
        .ok_or_else(|| CoreError::invalid_input("truncated ZIP header"))?;
    Ok(u32::from_le_bytes([slice[0], slice[1], slice[2], slice[3]]))
}

#[cfg_attr(not(windows), allow(dead_code))]
fn find_zip_eocd(file: &mut File, file_len: u64) -> CoreResult<(usize, u64, u64)> {
    if file_len < 22 {
        return Err(CoreError::invalid_input("invalid ZIP archive: too small"));
    }
    let search_len = file_len.min(65_535 + 22) as usize;
    let start_pos = file_len - search_len as u64;
    file.seek(SeekFrom::Start(start_pos))
        .map_err(|e| CoreError::io("seeking ZIP end of central directory", e))?;
    let mut tail = vec![0u8; search_len];
    file.read_exact(&mut tail)
        .map_err(|e| CoreError::io("reading ZIP end of central directory", e))?;

    let mut pos = tail.len().saturating_sub(22);
    loop {
        if tail.get(pos..pos + 4) == Some(&[0x50, 0x4b, 0x05, 0x06]) {
            let comment_len = usize::from(read_u16_le(&tail, pos + 20)?);
            if pos + 22 + comment_len == tail.len() {
                let entry_count = usize::from(read_u16_le(&tail, pos + 10)?);
                let cd_size = u64::from(read_u32_le(&tail, pos + 12)?);
                let cd_offset = u64::from(read_u32_le(&tail, pos + 16)?);
                if entry_count == usize::from(u16::MAX)
                    || cd_size == u64::from(u32::MAX)
                    || cd_offset == u64::from(u32::MAX)
                {
                    return Err(CoreError::invalid_input(
                        "ZIP64 update archives are not supported",
                    ));
                }
                return Ok((entry_count, cd_offset, cd_size));
            }
        }
        if pos == 0 {
            break;
        }
        pos -= 1;
    }
    Err(CoreError::invalid_input(
        "invalid ZIP archive: missing end of central directory record",
    ))
}

#[cfg_attr(not(windows), allow(dead_code))]
fn parse_zip_central_directory(file: &mut File, file_len: u64) -> CoreResult<Vec<ZipCdEntry>> {
    let (entry_count, cd_offset, cd_size) = find_zip_eocd(file, file_len)?;
    if entry_count > MAX_ZIP_ENTRIES {
        return Err(CoreError::invalid_input(format!(
            "ZIP archive contains too many entries ({entry_count} > {MAX_ZIP_ENTRIES})"
        )));
    }
    if cd_offset.saturating_add(cd_size) > file_len || cd_size > MAX_UPDATE_METADATA_BYTES {
        return Err(CoreError::invalid_input(
            "ZIP central directory bounds are invalid",
        ));
    }
    file.seek(SeekFrom::Start(cd_offset))
        .map_err(|e| CoreError::io("seeking ZIP central directory", e))?;
    let mut cd_buf = vec![0u8; cd_size as usize];
    file.read_exact(&mut cd_buf)
        .map_err(|e| CoreError::io("reading ZIP central directory", e))?;

    let mut entries = Vec::with_capacity(entry_count);
    let mut off = 0usize;
    for _ in 0..entry_count {
        if cd_buf.get(off..off + 4) != Some(&[0x50, 0x4b, 0x01, 0x02]) || off + 46 > cd_buf.len() {
            return Err(CoreError::invalid_input(
                "corrupted ZIP central directory entry",
            ));
        }
        let version_made_by = read_u16_le(&cd_buf, off + 4)?;
        let flags = read_u16_le(&cd_buf, off + 8)?;
        if flags & 0x0001 != 0 {
            return Err(CoreError::invalid_input(
                "encrypted ZIP update entries are not supported",
            ));
        }
        let compression_method = read_u16_le(&cd_buf, off + 10)?;
        let crc32 = read_u32_le(&cd_buf, off + 16)?;
        let compressed_size = u64::from(read_u32_le(&cd_buf, off + 20)?);
        let uncompressed_size = u64::from(read_u32_le(&cd_buf, off + 24)?);
        let name_len = usize::from(read_u16_le(&cd_buf, off + 28)?);
        let extra_len = usize::from(read_u16_le(&cd_buf, off + 30)?);
        let comment_len = usize::from(read_u16_le(&cd_buf, off + 32)?);
        let external_attr = read_u32_le(&cd_buf, off + 38)?;
        let local_header_offset = u64::from(read_u32_le(&cd_buf, off + 42)?);

        // Reject Unix symlinks (`S_IFLNK = 0o120000`) to prevent symlink-based Zip Slip escapes.
        if (version_made_by >> 8) == 3 && ((external_attr >> 16) & 0o170_000) == 0o120_000 {
            return Err(CoreError::invalid_input(
                "refusing symbolic link entry in update ZIP archive",
            ));
        }

        let name_start = off + 46;
        let name_end = name_start + name_len;
        let next_off = name_end + extra_len + comment_len;
        if next_off > cd_buf.len() {
            return Err(CoreError::invalid_input(
                "truncated ZIP central directory filename",
            ));
        }
        let name = std::str::from_utf8(&cd_buf[name_start..name_end])
            .map_err(|_| CoreError::invalid_input("non-UTF-8 filename in update ZIP archive"))?
            .to_string();
        let is_dir = name.ends_with('/') || name.ends_with('\\');

        entries.push(ZipCdEntry {
            name,
            compression_method,
            crc32,
            compressed_size,
            uncompressed_size,
            local_header_offset,
            is_dir,
        });
        off = next_off;
    }
    Ok(entries)
}

#[cfg_attr(not(windows), allow(dead_code))]
pub(super) fn is_windows_reserved_device_name(component: &str) -> bool {
    let stem = component.split('.').next().unwrap_or(component);
    matches!(
        stem.to_ascii_uppercase().as_str(),
        "CON"
            | "PRN"
            | "AUX"
            | "NUL"
            | "COM1"
            | "COM2"
            | "COM3"
            | "COM4"
            | "COM5"
            | "COM6"
            | "COM7"
            | "COM8"
            | "COM9"
            | "LPT1"
            | "LPT2"
            | "LPT3"
            | "LPT4"
            | "LPT5"
            | "LPT6"
            | "LPT7"
            | "LPT8"
            | "LPT9"
    )
}

/// Strictly validates a ZIP entry path against Zip Slip traversal, absolute paths, drive letters,
/// NTFS Alternate Data Streams (`:`), control characters, and reserved Windows device names.
#[cfg_attr(not(windows), allow(dead_code))]
pub(super) fn validate_zip_entry_relative_path(raw_name: &str) -> CoreResult<PathBuf> {
    if raw_name.is_empty()
        || raw_name.starts_with('/')
        || raw_name.starts_with('\\')
        || raw_name.contains(':')
        || raw_name.chars().any(char::is_control)
    {
        return Err(CoreError::invalid_input(format!(
            "unsafe ZIP entry path `{raw_name}`"
        )));
    }
    let trimmed = raw_name.trim_end_matches(['/', '\\']);
    if trimmed.is_empty() {
        return Err(CoreError::invalid_input(format!(
            "unsafe empty ZIP entry path `{raw_name}`"
        )));
    }
    let mut rel = PathBuf::new();
    for segment in trimmed.split(['/', '\\']) {
        if segment.is_empty()
            || segment == "."
            || segment == ".."
            || segment.ends_with(['.', ' '])
            || is_windows_reserved_device_name(segment)
        {
            return Err(CoreError::invalid_input(format!(
                "unsafe ZIP entry path `{raw_name}`"
            )));
        }
        rel.push(segment);
    }
    Ok(rel)
}

#[cfg_attr(not(windows), allow(dead_code))]
fn extract_single_zip_file_entry(
    file: &mut File,
    entry: &ZipCdEntry,
    dest_path: &Path,
    remaining_budget: u64,
) -> CoreResult<u64> {
    file.seek(SeekFrom::Start(entry.local_header_offset))
        .map_err(|e| CoreError::io("seeking ZIP local file header", e))?;
    let mut lh = [0u8; 30];
    file.read_exact(&mut lh)
        .map_err(|e| CoreError::io("reading ZIP local file header", e))?;
    if lh[0..4] != [0x50, 0x4b, 0x03, 0x04] {
        return Err(CoreError::invalid_input(
            "corrupted ZIP local file header signature",
        ));
    }
    let lh_name_len = u64::from(read_u16_le(&lh, 26)?);
    let lh_extra_len = u64::from(read_u16_le(&lh, 28)?);
    let data_offset = entry
        .local_header_offset
        .checked_add(30 + lh_name_len + lh_extra_len)
        .ok_or_else(|| CoreError::invalid_input("ZIP local header offset overflow"))?;
    file.seek(SeekFrom::Start(data_offset))
        .map_err(|e| CoreError::io("seeking ZIP entry data", e))?;

    let mut limited = file.take(entry.compressed_size);
    let mut out_file =
        File::create(dest_path).map_err(|e| CoreError::io("creating extracted ZIP file", e))?;

    let mut crc = flate2::Crc::new();
    let mut written = 0u64;
    let mut copy_with_limits = |reader: &mut dyn Read| -> CoreResult<()> {
        let mut buf = vec![0u8; 32 * 1024];
        loop {
            let n = reader
                .read(&mut buf)
                .map_err(|e| CoreError::io("decompressing update ZIP entry", e))?;
            if n == 0 {
                break;
            }
            written = written.saturating_add(n as u64);
            if written > remaining_budget || written > entry.uncompressed_size {
                return Err(CoreError::invalid_input(
                    "ZIP entry exceeded declared or maximum allowed uncompressed size",
                ));
            }
            crc.update(&buf[..n]);
            out_file
                .write_all(&buf[..n])
                .map_err(|e| CoreError::io("writing extracted update file", e))?;
        }
        Ok(())
    };

    match entry.compression_method {
        0 => copy_with_limits(&mut limited)?,
        8 => {
            let mut decoder = flate2::read::DeflateDecoder::new(&mut limited);
            copy_with_limits(&mut decoder)?;
        }
        other => {
            return Err(CoreError::invalid_input(format!(
                "unsupported ZIP compression method {other}"
            )));
        }
    }

    if written != entry.uncompressed_size {
        return Err(CoreError::invalid_input(format!(
            "ZIP entry `{}` size mismatch (expected {}, got {written})",
            entry.name, entry.uncompressed_size
        )));
    }
    if crc.sum() != entry.crc32 {
        return Err(CoreError::invalid_input(format!(
            "ZIP entry `{}` CRC-32 checksum mismatch",
            entry.name
        )));
    }
    out_file
        .flush()
        .map_err(|e| CoreError::io("flushing extracted update file", e))?;
    Ok(written)
}

/// Safely extracts a ZIP archive into `extract_dir` in pure Rust with strict Zip Slip canonical
/// containment, symlink rejection, CRC-32 verification, and total uncompressed byte capping.
#[cfg_attr(not(windows), allow(dead_code))]
pub(super) fn extract_zip_safely_with_limit(
    zip_path: &Path,
    extract_dir: &Path,
    max_total_bytes: u64,
    cancel: Option<&CancellationToken>,
) -> CoreResult<()> {
    if cancel.is_some_and(CancellationToken::is_cancelled) {
        return Err(CoreError::Cancelled {
            reason: "update extraction cancelled".to_string(),
        });
    }
    let _ = std::fs::remove_dir_all(extract_dir);
    std::fs::create_dir_all(extract_dir)
        .map_err(|e| CoreError::io("creating update extraction directory", e))?;
    let canonical_root = std::fs::canonicalize(extract_dir)
        .map_err(|e| CoreError::io("canonicalizing update extraction directory", e))?;

    let mut zip_file =
        File::open(zip_path).map_err(|e| CoreError::io("opening update ZIP archive", e))?;
    let file_len = zip_file
        .metadata()
        .map_err(|e| CoreError::io("reading update ZIP metadata", e))?
        .len();
    let entries = parse_zip_central_directory(&mut zip_file, file_len)?;

    let mut total_written = 0u64;
    for entry in &entries {
        if cancel.is_some_and(CancellationToken::is_cancelled) {
            let _ = std::fs::remove_dir_all(extract_dir);
            return Err(CoreError::Cancelled {
                reason: "update extraction cancelled".to_string(),
            });
        }
        let rel = match validate_zip_entry_relative_path(&entry.name) {
            Ok(p) => p,
            Err(err) => {
                let _ = std::fs::remove_dir_all(extract_dir);
                return Err(err);
            }
        };
        let dest_path = canonical_root.join(&rel);
        if entry.is_dir {
            std::fs::create_dir_all(&dest_path)
                .map_err(|e| CoreError::io("creating extracted ZIP subdirectory", e))?;
            let canon_dir = std::fs::canonicalize(&dest_path)
                .map_err(|e| CoreError::io("canonicalizing extracted ZIP subdirectory", e))?;
            if !canon_dir.starts_with(&canonical_root) {
                let _ = std::fs::remove_dir_all(extract_dir);
                return Err(CoreError::invalid_input(format!(
                    "ZIP entry `{}` escaped extraction directory",
                    entry.name
                )));
            }
            continue;
        }
        let Some(parent) = dest_path.parent() else {
            let _ = std::fs::remove_dir_all(extract_dir);
            return Err(CoreError::invalid_input(
                "ZIP entry has no parent directory",
            ));
        };
        std::fs::create_dir_all(parent)
            .map_err(|e| CoreError::io("creating parent directory for ZIP entry", e))?;
        let canon_parent = std::fs::canonicalize(parent)
            .map_err(|e| CoreError::io("canonicalizing parent directory for ZIP entry", e))?;
        if !canon_parent.starts_with(&canonical_root) {
            let _ = std::fs::remove_dir_all(extract_dir);
            return Err(CoreError::invalid_input(format!(
                "ZIP entry `{}` escaped extraction directory",
                entry.name
            )));
        }

        let remaining = max_total_bytes.saturating_sub(total_written);
        match extract_single_zip_file_entry(&mut zip_file, entry, &dest_path, remaining) {
            Ok(written) => total_written = total_written.saturating_add(written),
            Err(err) => {
                let _ = std::fs::remove_dir_all(extract_dir);
                return Err(err);
            }
        }
    }
    Ok(())
}

/// Parsed Authenticode signature metadata returned by Windows `Get-AuthenticodeSignature`.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(not(windows), allow(dead_code))]
pub(super) struct WindowsAuthenticodeInfo {
    pub(super) status: String,
    pub(super) thumbprint: Option<String>,
    pub(super) subject: Option<String>,
}

#[cfg_attr(not(windows), allow(dead_code))]
pub(super) fn parse_windows_authenticode_json(
    raw_json: &str,
) -> CoreResult<WindowsAuthenticodeInfo> {
    #[derive(Deserialize)]
    struct RawSig {
        #[serde(rename = "Status")]
        status: String,
        #[serde(rename = "Thumbprint")]
        thumbprint: Option<String>,
        #[serde(rename = "Subject")]
        subject: Option<String>,
    }
    let parsed: RawSig =
        serde_json::from_str(raw_json.trim()).map_err(|e| CoreError::Serialization {
            context: "parsing Windows Authenticode signature output".to_string(),
            detail: e.to_string(),
        })?;
    Ok(WindowsAuthenticodeInfo {
        status: parsed.status.trim().to_string(),
        thumbprint: parsed
            .thumbprint
            .map(|s| s.trim().to_ascii_uppercase())
            .filter(|s| !s.is_empty()),
        subject: parsed
            .subject
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty()),
    })
}

/// Validates a candidate Windows update binary's Authenticode signature against the currently
/// running binary:
/// - Always rejects tampered / untrusted signatures (`HashMismatch`, `NotTrusted`, etc.).
/// - When the running binary is validly signed, requires the update to also be `Valid` and signed
///   by the same certificate thumbprint or publisher subject (preventing unsigned or third-party
///   replacement).
#[cfg_attr(not(windows), allow(dead_code))]
pub(super) fn validate_windows_authenticode_match(
    current: Option<&WindowsAuthenticodeInfo>,
    candidate: &WindowsAuthenticodeInfo,
) -> CoreResult<()> {
    let cand_valid = candidate.status.eq_ignore_ascii_case("Valid");
    let cand_not_signed = candidate.status.eq_ignore_ascii_case("NotSigned");
    if !cand_valid && !cand_not_signed {
        return Err(CoreError::invalid_input(format!(
            "Windows Authenticode verification failed with status `{}`",
            candidate.status
        )));
    }

    if let Some(cur) = current
        && cur.status.eq_ignore_ascii_case("Valid")
    {
        if !cand_valid {
            return Err(CoreError::invalid_input(
                "refusing unsigned Windows update package when current installation is Authenticode-signed",
            ));
        }
        let thumb_matches = cur
            .thumbprint
            .as_deref()
            .zip(candidate.thumbprint.as_deref())
            .is_some_and(|(a, b)| a.eq_ignore_ascii_case(b));
        let subject_matches = cur
            .subject
            .as_deref()
            .zip(candidate.subject.as_deref())
            .is_some_and(|(a, b)| a == b);
        if !thumb_matches && !subject_matches {
            return Err(CoreError::invalid_input(
                "Windows Authenticode signer identity does not match the current installation",
            ));
        }
    }
    Ok(())
}

#[cfg(windows)]
fn query_windows_authenticode(path: &Path) -> CoreResult<WindowsAuthenticodeInfo> {
    let mut cmd = std::process::Command::new("powershell.exe");
    configure_background_command(&mut cmd);
    cmd.args([
        "-NoProfile",
        "-NonInteractive",
        "-Command",
        "$s = Get-AuthenticodeSignature -LiteralPath $env:GITRUST_SIG_PATH; [PSCustomObject]@{ Status = $s.Status.ToString(); Thumbprint = if ($s.SignerCertificate) { $s.SignerCertificate.Thumbprint } else { $null }; Subject = if ($s.SignerCertificate) { $s.SignerCertificate.Subject } else { $null } } | ConvertTo-Json -Compress",
    ])
    .env("GITRUST_SIG_PATH", path)
    .stdin(std::process::Stdio::null());
    let output = cmd
        .output()
        .map_err(|e| CoreError::io("verifying Windows Authenticode signature", e))?;
    if !output.status.success() {
        return Err(CoreError::invalid_input(format!(
            "Windows Authenticode check failed: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        )));
    }
    let stdout = String::from_utf8_lossy(&output.stdout);
    parse_windows_authenticode_json(&stdout)
}

#[cfg(windows)]
fn verify_windows_authenticode_signature(staged_exe: &Path) -> CoreResult<()> {
    let candidate = query_windows_authenticode(staged_exe)?;
    let current = std::env::current_exe()
        .ok()
        .and_then(|exe| query_windows_authenticode(&exe).ok());
    validate_windows_authenticode_match(current.as_ref(), &candidate)
}

#[cfg_attr(not(windows), allow(dead_code))]
pub(super) const WINDOWS_PORTABLE_UPDATE_SCRIPT: &str = r#"
param([int]$ParentPid, [string]$SourceExe, [string]$TargetExe)
for ($i = 0; $i -lt 120; $i++) {
    if (-not (Get-Process -Id $ParentPid -ErrorAction SilentlyContinue)) { break }
    Start-Sleep -Milliseconds 250
}
if (Get-Process -Id $ParentPid -ErrorAction SilentlyContinue) {
    exit 0
}
function Invoke-WithRetry([scriptblock]$Action, [int]$MaxAttempts = 10) {
    for ($attempt = 1; $attempt -le $MaxAttempts; $attempt++) {
        try {
            & $Action
            return
        } catch {
            if ($attempt -ge $MaxAttempts) { throw }
            $delayMs = [Math]::Min(1500, 200 * $attempt)
            Start-Sleep -Milliseconds $delayMs
        }
    }
}
$Backup = "$TargetExe.old"
try {
    if (Test-Path -LiteralPath $Backup) {
        Invoke-WithRetry { Remove-Item -LiteralPath $Backup -Force -ErrorAction Stop } 5
    }
    if (Test-Path -LiteralPath $TargetExe) {
        Invoke-WithRetry { Move-Item -LiteralPath $TargetExe -Destination $Backup -Force -ErrorAction Stop } 10
    }
    Invoke-WithRetry { Copy-Item -LiteralPath $SourceExe -Destination $TargetExe -Force -ErrorAction Stop } 10
    Start-Process -FilePath $TargetExe
    Start-Sleep -Seconds 2
    if (Test-Path -LiteralPath $Backup) {
        Remove-Item -LiteralPath $Backup -Force -ErrorAction SilentlyContinue
    }
} catch {
    if (-not (Test-Path -LiteralPath $TargetExe) -and (Test-Path -LiteralPath $Backup)) {
        try {
            Invoke-WithRetry { Move-Item -LiteralPath $Backup -Destination $TargetExe -Force -ErrorAction Stop } 5
        } catch {
            # Best-effort rollback on exit.
        }
    }
    exit 1
}
"#;

#[cfg(windows)]
fn spawn_windows_portable_replace_and_relaunch(
    staged_exe: &Path,
    target_exe: &Path,
) -> CoreResult<()> {
    let script_path = staged_exe
        .parent()
        .unwrap_or_else(|| Path::new("."))
        .join("apply_gitrust_update.ps1");
    std::fs::write(&script_path, WINDOWS_PORTABLE_UPDATE_SCRIPT)
        .map_err(|e| CoreError::io("writing Windows update relaunch script", e))?;

    let mut cmd = std::process::Command::new("powershell.exe");
    configure_background_command(&mut cmd);
    cmd.args([
        "-NoProfile",
        "-NonInteractive",
        "-ExecutionPolicy",
        "Bypass",
        "-File",
    ])
    .arg(&script_path)
    .arg(std::process::id().to_string())
    .arg(staged_exe)
    .arg(target_exe)
    .stdin(std::process::Stdio::null())
    .stdout(std::process::Stdio::null())
    .stderr(std::process::Stdio::null());

    cmd.spawn()
        .map_err(|e| CoreError::io("spawning Windows update relaunch helper", e))?;
    Ok(())
}

#[cfg(target_os = "macos")]
struct MacMountGuard(PathBuf);

#[cfg(target_os = "macos")]
impl Drop for MacMountGuard {
    fn drop(&mut self) {
        let _ = std::process::Command::new("hdiutil")
            .args(["detach", "-quiet", "-force"])
            .arg(&self.0)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status();
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[cfg(target_os = "macos")]
fn extract_macos_app_from_dmg(
    dmg_path: &Path,
    version_dir: &Path,
    cancel: Option<&CancellationToken>,
) -> CoreResult<PathBuf> {
    let mount_dir = version_dir.join(format!("mount-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&mount_dir);
    std::fs::create_dir_all(&mount_dir)
        .map_err(|e| CoreError::io("creating DMG mount directory", e))?;

    let attach = std::process::Command::new("hdiutil")
        .args([
            "attach",
            "-nobrowse",
            "-readonly",
            "-noverify",
            "-noautoopen",
            "-mountpoint",
        ])
        .arg(&mount_dir)
        .arg(dmg_path)
        .stdin(std::process::Stdio::null())
        .output()
        .map_err(|e| CoreError::io("mounting DMG update image", e))?;
    if !attach.status.success() {
        let _ = std::fs::remove_dir_all(&mount_dir);
        return Err(CoreError::invalid_input(format!(
            "failed to mount DMG: {}",
            String::from_utf8_lossy(&attach.stderr).trim()
        )));
    }
    let _guard = MacMountGuard(mount_dir.clone());

    if cancel.is_some_and(CancellationToken::is_cancelled) {
        return Err(CoreError::Cancelled {
            reason: "update extraction cancelled".to_string(),
        });
    }

    let source_app = mount_dir.join("GitRust.app");
    if !source_app.is_dir() {
        return Err(CoreError::PathNotFound { path: source_app });
    }
    let staged_app = version_dir.join("GitRust.app");
    let _ = std::fs::remove_dir_all(&staged_app);

    let ditto = std::process::Command::new("ditto")
        .arg(&source_app)
        .arg(&staged_app)
        .stdin(std::process::Stdio::null())
        .output()
        .map_err(|e| CoreError::io("copying GitRust.app from DMG", e))?;
    if !ditto.status.success() {
        return Err(CoreError::invalid_input(format!(
            "failed to copy GitRust.app: {}",
            String::from_utf8_lossy(&ditto.stderr).trim()
        )));
    }
    Ok(staged_app)
}

/// Parsed `codesign -dvv` signing identity metadata for a macOS `.app` bundle.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub(super) struct MacOsCodesignIdentity {
    pub(super) adhoc: bool,
    pub(super) team_id: Option<String>,
    pub(super) identifier: Option<String>,
    pub(super) authorities: Vec<String>,
}

#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub(super) fn parse_macos_codesign_identity(codesign_output: &str) -> MacOsCodesignIdentity {
    let mut id = MacOsCodesignIdentity::default();
    for raw_line in codesign_output.lines() {
        let line = raw_line.trim();
        if let Some(sig) = line.strip_prefix("Signature=") {
            if sig.trim().eq_ignore_ascii_case("adhoc") {
                id.adhoc = true;
            }
        } else if let Some(team) = line.strip_prefix("TeamIdentifier=") {
            let trimmed = team.trim();
            if !trimmed.is_empty() && !trimmed.eq_ignore_ascii_case("not set") {
                id.team_id = Some(trimmed.to_string());
            }
        } else if let Some(bundle_id) = line.strip_prefix("Identifier=") {
            let trimmed = bundle_id.trim();
            if !trimmed.is_empty() {
                id.identifier = Some(trimmed.to_string());
            }
        } else if let Some(auth) = line.strip_prefix("Authority=") {
            let trimmed = auth.trim();
            if !trimmed.is_empty() {
                id.authorities.push(trimmed.to_string());
            }
        }
    }
    id
}

/// Validates a candidate macOS `.app` bundle's signing identity:
/// - Always rejects ad-hoc signatures (`codesign -s -`), missing `TeamIdentifier`, or empty
///   certificate authority chains.
/// - When the currently running `.app` bundle has a `TeamIdentifier` / bundle `Identifier`,
///   requires the candidate update bundle to match both exactly.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub(super) fn validate_macos_codesign_match(
    current: Option<&MacOsCodesignIdentity>,
    candidate: &MacOsCodesignIdentity,
) -> CoreResult<()> {
    if candidate.adhoc {
        return Err(CoreError::invalid_input(
            "refusing ad-hoc signed macOS update bundle",
        ));
    }
    let Some(cand_team) = candidate.team_id.as_deref() else {
        return Err(CoreError::invalid_input(
            "macOS update bundle is missing a valid Apple TeamIdentifier",
        ));
    };
    if candidate.authorities.is_empty() {
        return Err(CoreError::invalid_input(
            "macOS update bundle has no valid code-signing authority chain",
        ));
    }
    if let Some(cur) = current {
        if let Some(cur_team) = cur.team_id.as_deref()
            && cur_team != cand_team
        {
            return Err(CoreError::invalid_input(format!(
                "macOS update TeamIdentifier `{cand_team}` does not match running app `{cur_team}`"
            )));
        }
        if let (Some(cur_id), Some(cand_id)) =
            (cur.identifier.as_deref(), candidate.identifier.as_deref())
            && cur_id != cand_id
        {
            return Err(CoreError::invalid_input(format!(
                "macOS update bundle Identifier `{cand_id}` does not match running app `{cur_id}`"
            )));
        }
    }
    Ok(())
}

#[cfg(target_os = "macos")]
fn query_macos_codesign_identity(app_bundle: &Path) -> CoreResult<MacOsCodesignIdentity> {
    let output = std::process::Command::new("codesign")
        .args(["-dvv"])
        .arg(app_bundle)
        .stdin(std::process::Stdio::null())
        .output()
        .map_err(|e| CoreError::io("inspecting macOS code signature identity", e))?;
    if !output.status.success() {
        return Err(CoreError::invalid_input(format!(
            "macOS code signature inspection failed: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        )));
    }
    let combined = format!(
        "{}\n{}",
        String::from_utf8_lossy(&output.stderr),
        String::from_utf8_lossy(&output.stdout),
    );
    Ok(parse_macos_codesign_identity(&combined))
}

#[cfg(target_os = "macos")]
fn detect_running_macos_app_bundle() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    let mut cur = exe.parent();
    while let Some(dir) = cur {
        if dir.extension().is_some_and(|e| e == "app") {
            return Some(dir.to_path_buf());
        }
        cur = dir.parent();
    }
    None
}

#[cfg(target_os = "macos")]
fn verify_macos_app_signature(app_bundle: &Path) -> CoreResult<()> {
    let output = std::process::Command::new("codesign")
        .args(["--verify", "--deep", "--strict"])
        .arg(app_bundle)
        .stdin(std::process::Stdio::null())
        .output()
        .map_err(|e| CoreError::io("verifying macOS code signature", e))?;
    if !output.status.success() {
        return Err(CoreError::invalid_input(format!(
            "macOS code signature verification failed: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        )));
    }
    let candidate = query_macos_codesign_identity(app_bundle)?;
    let current = detect_running_macos_app_bundle()
        .and_then(|running| query_macos_codesign_identity(&running).ok());
    validate_macos_codesign_match(current.as_ref(), &candidate)
}

#[cfg(target_os = "macos")]
fn detect_writable_macos_app_bundle() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    let mut cur = exe.parent();
    while let Some(dir) = cur {
        if dir.extension().is_some_and(|e| e == "app") {
            let parent = dir.parent()?;
            let probe = parent.join(format!(".gitrust-upd-probe-{}", std::process::id()));
            if std::fs::write(&probe, b"ok").is_ok() {
                let _ = std::fs::remove_file(&probe);
                return Some(dir.to_path_buf());
            }
            return None;
        }
        cur = dir.parent();
    }
    None
}

#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub(super) const MACOS_REPLACE_UPDATE_SCRIPT: &str = r#"
PID="$1"; STAGED="$2"; TARGET="$3"; DMG="$4"
BACKUP="${TARGET}.old.$$"
i=0
while kill -0 "$PID" 2>/dev/null && [ "$i" -lt 120 ]; do
  sleep 0.25
  i=$((i + 1))
done
if kill -0 "$PID" 2>/dev/null; then
  exit 0
fi
if mv "$TARGET" "$BACKUP" && ditto "$STAGED" "$TARGET"; then
  rm -rf "$BACKUP" "$STAGED" "$DMG"
  open -n "$TARGET"
else
  [ ! -e "$TARGET" ] && [ -e "$BACKUP" ] && mv "$BACKUP" "$TARGET"
  exit 1
fi
"#;

#[cfg(target_os = "macos")]
fn spawn_macos_replace_and_relaunch(
    staged_app: &Path,
    target_app: &Path,
    dmg_path: &Path,
) -> CoreResult<()> {
    std::process::Command::new("/bin/sh")
        .arg("-c")
        .arg(MACOS_REPLACE_UPDATE_SCRIPT)
        .arg("gitrust-updater")
        .arg(std::process::id().to_string())
        .arg(staged_app)
        .arg(target_app)
        .arg(dmg_path)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .map_err(|e| CoreError::io("spawning macOS update helper", e))?;
    Ok(())
}
