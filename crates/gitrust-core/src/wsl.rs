//! Lexical path conversion and process construction for repositories hosted by WSL.

use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};
use std::process::Command;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct WslPath {
    pub distro: String,
    pub linux_path: String,
}

impl WslPath {
    pub(crate) fn from_windows(path: &Path) -> Option<Self> {
        let normalized = path.to_str()?.replace('\\', "/");
        let unc = normalized.strip_prefix("//")?;
        let (host, rest) = unc.split_once('/')?;
        let (host, rest) = if host == "?" {
            let (unc, rest) = rest.split_once('/')?;
            if !unc.eq_ignore_ascii_case("UNC") {
                return None;
            }
            rest.split_once('/')?
        } else {
            (host, rest)
        };
        if !host.eq_ignore_ascii_case("wsl.localhost") && !host.eq_ignore_ascii_case("wsl$") {
            return None;
        }
        let (distro, path) = rest.split_once('/').unwrap_or((rest, ""));
        if distro.is_empty() || distro.starts_with('-') || matches!(distro, "." | "..") {
            return None;
        }
        Some(Self {
            distro: distro.to_owned(),
            linux_path: format!("/{}", path.trim_start_matches('/')),
        })
    }

    pub(crate) fn exec(&self, program: &OsStr) -> Command {
        let mut cmd = Command::new("wsl.exe");
        cmd.args([
            "--distribution",
            &self.distro,
            "--cd",
            &self.linux_path,
            "--exec",
        ])
        .arg(program);
        cmd
    }

    pub(crate) fn linux_arg(&self, arg: &OsStr) -> OsString {
        let Some(raw) = arg.to_str() else {
            return arg.to_owned();
        };
        let clean = crate::platform::strip_verbatim_prefix(Path::new(raw));
        if let Some(unc) = Self::from_windows(&clean) {
            if unc.distro.eq_ignore_ascii_case(&self.distro) {
                return unc.linux_path.into();
            }
        } else if let Some(drive) = windows_drive_path(clean.to_str().unwrap_or(raw)) {
            return drive.into();
        }
        arg.to_owned()
    }

    pub(crate) fn repository_path(&self, linux_path: &str) -> PathBuf {
        PathBuf::from(format!(
            r"\\wsl.localhost\{}{}",
            self.distro,
            linux_path.replace('/', "\\")
        ))
    }
}

pub(crate) fn for_repo(path: &Path) -> Option<WslPath> {
    if cfg!(windows) {
        WslPath::from_windows(path)
    } else {
        None
    }
}

pub fn is_wsl_repository_path(path: &Path) -> bool {
    for_repo(path).is_some()
}

pub fn mounted_windows_path(linux_path: &str) -> Option<PathBuf> {
    let (drive, rest) = linux_path
        .strip_prefix("/mnt/")?
        .split_once('/')
        .unwrap_or_else(|| (&linux_path[5..], ""));
    if drive.len() != 1 || !drive.as_bytes()[0].is_ascii_alphabetic() {
        return None;
    }
    Some(PathBuf::from(format!(
        "{}:\\{}",
        drive.to_ascii_uppercase(),
        rest.replace('/', "\\")
    )))
}

fn windows_drive_path(raw: &str) -> Option<String> {
    let [drive, b':', b'\\' | b'/', ..] = raw.as_bytes() else {
        return None;
    };
    if !drive.is_ascii_alphabetic() {
        return None;
    }
    Some(format!(
        "/mnt/{}/{}",
        char::from(drive.to_ascii_lowercase()),
        raw[3..].replace('\\', "/")
    ))
}

/// `wsl.exe` errors can be UTF-16 even though Linux Git emits UTF-8.
pub(crate) fn normalize_diagnostic(bytes: Vec<u8>) -> Vec<u8> {
    let (bytes, little_endian) = if let Some(rest) = bytes.strip_prefix(&[0xff, 0xfe]) {
        (rest, true)
    } else if let Some(rest) = bytes.strip_prefix(&[0xfe, 0xff]) {
        (rest, false)
    } else {
        let mut pairs = bytes.as_chunks::<2>().0.iter().take(16);
        let first = pairs.next();
        let Some(first) = first.filter(|_| bytes.len() >= 4 && bytes.len().is_multiple_of(2))
        else {
            return bytes;
        };
        let little = first[1] == 0 && first[0] != 0;
        let big = first[0] == 0 && first[1] != 0;
        if !(little || big) || !pairs.all(|pair| pair[usize::from(little)] == 0) {
            return bytes;
        }
        (&bytes[..], little)
    };
    let units: Vec<_> = bytes
        .as_chunks::<2>()
        .0
        .iter()
        .map(|pair| {
            let unit = [pair[0], pair[1]];
            if little_endian {
                u16::from_le_bytes(unit)
            } else {
                u16::from_be_bytes(unit)
            }
        })
        .collect();
    String::from_utf16_lossy(&units).trim_matches('\0').into()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_unc_aliases_and_translates_paths_without_touching_disk() {
        for path in [
            r"\\wsl$\Ubuntu\home\user\a repo",
            r"\\wsl.localhost\Ubuntu\home\user\a repo",
            r"\\?\UNC\wsl$\Ubuntu\home\user\a repo",
            r"\\?\UNC\wsl.localhost\Ubuntu\home\user\a repo",
            "//wsl$/Ubuntu/home/user/a repo",
            "//wsl.localhost/Ubuntu/home/user/a repo",
        ] {
            let resolved = WslPath::from_windows(Path::new(path)).unwrap();
            assert_eq!(resolved.distro, "Ubuntu");
            assert_eq!(resolved.linux_path, "/home/user/a repo");
            assert_eq!(
                resolved.linux_arg(OsStr::new(r"C:\a repo\file")),
                "/mnt/c/a repo/file"
            );
            assert_eq!(resolved.linux_arg(OsStr::new(path)), "/home/user/a repo");
        }
        assert!(WslPath::from_windows(Path::new("//wsl$/--help")).is_none());
    }

    #[test]
    fn decodes_wsl_diagnostics_in_both_byte_orders() {
        let text = "WSL: distribution unavailable\r\n";
        let le = text.encode_utf16().flat_map(u16::to_le_bytes).collect();
        let be = text.encode_utf16().flat_map(u16::to_be_bytes).collect();
        assert_eq!(normalize_diagnostic(le), text.as_bytes());
        assert_eq!(normalize_diagnostic(be), text.as_bytes());
    }
}
