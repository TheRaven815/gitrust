//! Platform-specific abstractions: Windows hardening (`CREATE_NO_WINDOW`, verbatim path stripping,
//! junction detection, `MAX_PATH` diagnostics) and injection-safe OS integration launchers.

use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use crate::error::{CoreError, CoreResult};

/// Win32 process creation flag that suppresses console window flashes for background subprocesses.
#[cfg(windows)]
pub const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// Win32 process creation flag that opens a new interactive console window for console shells/editors.
#[cfg(windows)]
pub const CREATE_NEW_CONSOLE: u32 = 0x0000_0010;

/// Win32 file attribute bit for directories.
#[cfg(windows)]
const FILE_ATTRIBUTE_DIRECTORY: u32 = 0x0000_0010;

/// Win32 file attribute bit for reparse points (NTFS junctions, symlinks, mount points).
#[cfg(windows)]
const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0000_0400;

/// Configures a background [`Command`] so it never flashes a console window on Windows.
pub fn configure_background_command(cmd: &mut Command) {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    #[cfg(not(windows))]
    {
        let _ = cmd;
    }
}

/// Strips Windows verbatim path prefixes (`\\?\C:\...`, `\\?\UNC\server\share\...`) so external
/// tools like Git/MSYS2 receive clean standard paths.
#[cfg(windows)]
pub fn strip_verbatim_prefix(path: &Path) -> PathBuf {
    use std::ffi::OsString;
    use std::os::windows::ffi::{OsStrExt, OsStringExt};

    const PREFIX: &[u16] = &[92, 92, 63, 92];
    let units: Vec<_> = path.as_os_str().encode_wide().collect();
    let Some(rest) = units.strip_prefix(PREFIX) else {
        return path.to_path_buf();
    };
    if matches!(rest, [85 | 117, 78 | 110, 67 | 99, 92, ..]) {
        let unc: Vec<_> = [92, 92]
            .into_iter()
            .chain(rest[4..].iter().copied())
            .collect();
        return OsString::from_wide(&unc).into();
    }
    if matches!(rest, [65..=90 | 97..=122, 58, 92, ..]) {
        return OsString::from_wide(rest).into();
    }
    path.to_path_buf()
}

#[cfg(not(windows))]
pub fn strip_verbatim_prefix(path: &Path) -> PathBuf {
    let raw = path.to_string_lossy();
    strip_verbatim_prefix_str(&raw).map_or_else(|| path.to_path_buf(), PathBuf::from)
}

/// Pure string helper for stripping Windows verbatim prefixes (cross-platform testable).
#[cfg(any(test, not(windows)))]
pub(crate) fn strip_verbatim_prefix_str(raw: &str) -> Option<String> {
    if let Some(unc_rest) = raw
        .strip_prefix(r"\\?\UNC\")
        .or_else(|| raw.strip_prefix(r"\\?\unc\"))
    {
        return Some(format!(r"\\{unc_rest}"));
    }
    if let Some(local_rest) = raw.strip_prefix(r"\\?\") {
        return Some(local_rest.to_string());
    }
    None
}

/// Normalizes a filesystem path for passing as a working directory or argument to Git.
pub fn normalize_path_for_git(path: &Path) -> PathBuf {
    strip_verbatim_prefix(path)
}

/// Converts a filesystem path into a POSIX-style forward-slash string suitable for Git pathspecs.
pub fn path_to_git_posix(path: &Path) -> String {
    let clean = strip_verbatim_prefix(path);
    let raw = clean.to_string_lossy();
    if cfg!(windows) || raw.contains('\\') {
        raw.replace('\\', "/")
    } else {
        raw.into_owned()
    }
}

/// Normalizes a path string for longest-prefix matching (case-insensitive on Windows, forward-slash
/// separators, no trailing slash except root).
pub fn normalize_prefix_key(path: &Path) -> String {
    if let Some(wsl) = crate::wsl::for_repo(path) {
        return format!(
            "//wsl.localhost/{}{}",
            wsl.distro.to_ascii_lowercase(),
            wsl.linux_path.trim_end_matches('/')
        );
    }
    let clean = strip_verbatim_prefix(path);
    let mut s = clean.to_string_lossy().replace('\\', "/");
    while s.len() > 1 && s.ends_with('/') && !(s.len() == 3 && s.as_bytes()[1] == b':') {
        s.pop();
    }
    #[cfg(windows)]
    {
        s.make_ascii_lowercase();
    }
    s
}

/// Checks whether a Git or OS stderr message indicates Windows' 260-character `MAX_PATH` limit.
pub fn is_windows_max_path_error(stderr: &str, path: Option<&Path>) -> bool {
    let lower = stderr.to_ascii_lowercase();
    if lower.contains("filename too long")
        || lower.contains("the filename or extension is too long")
        || lower.contains("path too long")
        || lower.contains("os error 206")
    {
        return true;
    }

    if let Some(p) = path {
        let len = strip_verbatim_prefix(p).as_os_str().len();
        if len >= 248 && (lower.contains("os error 3") || lower.contains("unable to create file")) {
            return true;
        }
    }

    false
}

/// Produces a specialized [`CoreError::WindowsPathTooLong`] if `stderr` matches a `MAX_PATH` error.
pub fn diagnose_windows_max_path(path: Option<&Path>, stderr: &str) -> Option<CoreError> {
    if is_windows_max_path_error(stderr, path) {
        Some(CoreError::WindowsPathTooLong {
            path: path.map(strip_verbatim_prefix),
            detail: stderr.trim().to_string(),
        })
    } else {
        None
    }
}

/// Returns `true` if `path` is a directory junction, mount point, or directory symlink that should
/// NOT be recursed into during repository/folder scans (preventing infinite directory cycles).
pub fn is_reparse_or_symlink_dir(path: &Path) -> bool {
    let Ok(meta) = std::fs::symlink_metadata(path) else {
        return false;
    };

    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        let attrs = meta.file_attributes();
        let is_dir = (attrs & FILE_ATTRIBUTE_DIRECTORY) != 0;
        let is_reparse = (attrs & FILE_ATTRIBUTE_REPARSE_POINT) != 0;
        is_dir && is_reparse
    }

    #[cfg(not(windows))]
    {
        meta.file_type().is_symlink()
    }
}

/// Returns `true` if `path` is any symlink or Windows reparse point (file symlink, directory
/// symlink, junction, or mount point) without following it.
pub fn is_symlink_or_reparse(path: &Path) -> bool {
    let Ok(meta) = std::fs::symlink_metadata(path) else {
        return false;
    };

    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        meta.file_type().is_symlink()
            || (meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT) != 0
    }

    #[cfg(not(windows))]
    {
        meta.file_type().is_symlink()
    }
}

/// Validates a single safe filename/ID segment (e.g., shelf IDs), rejecting path separators,
/// traversal segments (`.` / `..`), drive letters, NUL bytes, and control characters.
pub fn validate_safe_single_segment<'a>(segment: &'a str, label: &str) -> CoreResult<&'a str> {
    let trimmed = segment.trim();
    if trimmed.is_empty()
        || trimmed == "."
        || trimmed == ".."
        || trimmed.contains('/')
        || trimmed.contains('\\')
        || trimmed.contains(':')
        || trimmed.bytes().any(|b| b == 0 || b < 0x20 || b == 0x7f)
    {
        return Err(CoreError::invalid_input(format!(
            "invalid {label} `{segment}`"
        )));
    }
    Ok(trimmed)
}

/// Validates a repository-relative worktree path, rejecting absolute paths, drive prefixes,
/// parent traversal (`..`), NUL bytes, and any `.git` metadata component.
pub fn validate_worktree_relative_path(rel_path: &str) -> CoreResult<PathBuf> {
    if rel_path.is_empty() || rel_path.contains('\0') {
        return Err(CoreError::invalid_input(
            "worktree path cannot be empty or contain NUL",
        ));
    }
    // Normalize backslashes so Windows-style traversal like `..\secret` is caught on all OSes.
    let normalized = rel_path.replace('\\', "/");
    if normalized.starts_with('/') || normalized.starts_with("//") {
        return Err(CoreError::invalid_input(format!(
            "worktree path `{rel_path}` must be relative"
        )));
    }
    let path = Path::new(&normalized);
    if path.is_absolute() {
        return Err(CoreError::invalid_input(format!(
            "worktree path `{rel_path}` must be relative"
        )));
    }

    let mut clean = PathBuf::new();
    for comp in path.components() {
        match comp {
            std::path::Component::Normal(part) => {
                let text = part.to_string_lossy();
                if text.eq_ignore_ascii_case(".git") {
                    return Err(CoreError::invalid_input(format!(
                        "worktree path `{rel_path}` cannot target `.git` metadata"
                    )));
                }
                // Reject Windows drive prefixes disguised inside relative paths (e.g. `C:foo`).
                if text.len() >= 2 && text.as_bytes()[1] == b':' {
                    return Err(CoreError::invalid_input(format!(
                        "worktree path `{rel_path}` contains a drive prefix"
                    )));
                }
                clean.push(part);
            }
            std::path::Component::CurDir => {}
            std::path::Component::ParentDir
            | std::path::Component::RootDir
            | std::path::Component::Prefix(_) => {
                return Err(CoreError::invalid_input(format!(
                    "worktree path `{rel_path}` escapes repository root"
                )));
            }
        }
    }

    if clean.as_os_str().is_empty() {
        return Err(CoreError::invalid_input(format!(
            "worktree path `{rel_path}` resolves to repository root"
        )));
    }
    Ok(clean)
}

/// Resolves an **existing** file or directory inside `repo_root`, ensuring its canonical target
/// stays strictly inside `canonicalize(repo_root)`.
pub fn resolve_existing_inside_root(repo_root: &Path, rel_path: &str) -> CoreResult<PathBuf> {
    let clean_rel = validate_worktree_relative_path(rel_path)?;
    let canon_root = std::fs::canonicalize(repo_root)
        .map_err(|e| CoreError::io("canonicalizing repository root", e))?;
    let candidate = repo_root.join(&clean_rel);
    let canon_target = std::fs::canonicalize(&candidate)
        .map_err(|e| CoreError::io(format!("resolving worktree path `{rel_path}`"), e))?;
    if !canon_target.starts_with(&canon_root) {
        return Err(CoreError::invalid_input(format!(
            "path `{rel_path}` resolves outside repository root"
        )));
    }
    Ok(canon_target)
}

/// Resolves a path inside `repo_root` while verifying that **no ancestor directory** inside
/// `repo_root` is a symlink/junction/reparse point and that the existing ancestor canonicalizes
/// within `repo_root`. Does NOT reject a symlink at the final leaf itself (useful for safely
/// unlinking an untracked symlink without following it).
pub fn resolve_path_no_symlink_ancestors(repo_root: &Path, rel_path: &str) -> CoreResult<PathBuf> {
    let clean_rel = validate_worktree_relative_path(rel_path)?;
    let canon_root = std::fs::canonicalize(repo_root)
        .map_err(|e| CoreError::io("canonicalizing repository root", e))?;

    let mut cur = repo_root.to_path_buf();
    let components: Vec<_> = clean_rel.components().collect();
    let parent_count = components.len().saturating_sub(1);

    for comp in &components[..parent_count] {
        cur.push(comp.as_os_str());
        if cur.exists() || is_symlink_or_reparse(&cur) {
            if is_symlink_or_reparse(&cur) {
                return Err(CoreError::invalid_input(format!(
                    "path `{rel_path}` traverses a symbolic link or junction"
                )));
            }
            let canon_ancestor = std::fs::canonicalize(&cur)
                .map_err(|e| CoreError::io(format!("verifying ancestor for `{rel_path}`"), e))?;
            if !canon_ancestor.starts_with(&canon_root) {
                return Err(CoreError::invalid_input(format!(
                    "path `{rel_path}` escapes repository root"
                )));
            }
        }
    }

    if let Some(leaf) = components.last() {
        cur.push(leaf.as_os_str());
    }
    Ok(cur)
}

/// Resolves a write target inside `repo_root`, rejecting any symlink/junction along its ancestors
/// OR at the final leaf itself so writes can never escape `repo_root` or overwrite symlink targets.
pub fn resolve_nofollow_leaf(repo_root: &Path, rel_path: &str) -> CoreResult<PathBuf> {
    let full = resolve_path_no_symlink_ancestors(repo_root, rel_path)?;
    if is_symlink_or_reparse(&full) {
        return Err(CoreError::invalid_input(format!(
            "refusing to follow symbolic link or junction at `{rel_path}`"
        )));
    }
    Ok(full)
}

/// Alias for [`resolve_nofollow_leaf`] for creating or updating a target path inside `repo_root`.
pub fn resolve_new_target_inside_root(repo_root: &Path, rel_path: &str) -> CoreResult<PathBuf> {
    resolve_nofollow_leaf(repo_root, rel_path)
}

/// Safely checks (without following symlinks/junctions) whether `dir` itself or any nested
/// subdirectory contains a `.git` entry (preventing destructive `remove_dir_all` on nested repos).
///
/// Fails closed: if the directory tree exceeds the traversal budget (`2_048` directories), returns
/// `true` so callers never destructively delete or move an unverified subtree.
pub fn contains_nested_git(dir: &Path) -> bool {
    const MAX_DIRS_TO_CHECK: usize = 2_048;
    contains_nested_git_with_limit(dir, MAX_DIRS_TO_CHECK)
}

fn contains_nested_git_with_limit(dir: &Path, max_dirs: usize) -> bool {
    let mut queue = std::collections::VecDeque::new();
    queue.push_back(dir.to_path_buf());
    let mut visited = 0usize;

    while let Some(current) = queue.pop_front() {
        if visited >= max_dirs {
            // Fail closed: we could not finish verifying the full subtree, so treat it as
            // potentially containing a nested repository rather than allowing destructive ops.
            return true;
        }
        visited += 1;

        if is_symlink_or_reparse(&current) {
            continue;
        }
        let dot_git = current.join(".git");
        if std::fs::symlink_metadata(&dot_git).is_ok() {
            return true;
        }
        let Ok(entries) = std::fs::read_dir(&current) else {
            continue;
        };
        for entry in entries.flatten() {
            let Ok(ft) = entry.file_type() else {
                continue;
            };
            if ft.is_symlink() {
                continue;
            }
            if ft.is_dir() {
                let path = entry.path();
                if !is_reparse_or_symlink_dir(&path) {
                    queue.push_back(path);
                }
            }
        }
    }

    false
}

/// Directories skipped during nested repository scans and project file searches
/// to avoid slow or redundant traversals through build artifacts and dependencies.
pub const IGNORED_SCAN_DIRS: &[&str] = &[
    ".git",
    "node_modules",
    "target",
    ".venv",
    "venv",
    "__pycache__",
    "dist",
    "build",
    ".next",
    ".nuxt",
    ".cargo",
    "vendor",
    "bower_components",
    "out",
    "bin",
    "obj",
    "coverage",
    "Pods",
    "DerivedData",
    "CMakeFiles",
    "site-packages",
    "__pypackages__",
    "dist-newstyle",
    "bazel-out",
    "_build",
];

/// Returns `true` if `name` matches any directory in [`IGNORED_SCAN_DIRS`] (ASCII case-insensitive).
#[must_use]
pub fn is_ignored_dir_name(name: &str) -> bool {
    IGNORED_SCAN_DIRS
        .iter()
        .any(|ignored| name.eq_ignore_ascii_case(ignored))
}

/// Supported external terminal presets for opening a repository directory safely.
#[derive(Debug, Default, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TerminalKind {
    #[default]
    Auto,
    WindowsTerminal,
    PowerShell7,
    PowerShell,
    GitBash,
    Cmd,
    MacTerminal,
    ITerm2,
    Ghostty,
    LinuxDefault,
    Alacritty,
    Kitty,
    GnomeTerminal,
    Konsole,
    Custom(String),
}

/// Discovered external terminal entry for the Settings selector.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DetectedTerminal {
    pub kind: TerminalKind,
    pub display_name: &'static str,
    pub installed: bool,
}

/// Discovered external editor entry for the Settings selector.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DetectedEditor {
    pub id: &'static str,
    pub display_name: &'static str,
    pub command: String,
    pub installed: bool,
}

/// Builds an OS terminal launch [`Command`] anchored to `dir` via [`Command::current_dir`].
///
/// Crucially, `dir` is NEVER interpolated into a shell command string (such as `cmd /C cd ...`),
/// making it immune to Windows shell metacharacters (`&`, `%`, `!`, `^`, quotes, spaces).
#[allow(clippy::too_many_lines)]
pub fn build_terminal_command(dir: &Path, terminal: &TerminalKind) -> CoreResult<Command> {
    let clean_dir = strip_verbatim_prefix(dir);
    #[cfg(windows)]
    if matches!(terminal, TerminalKind::Auto)
        && let Some(wsl) = crate::wsl::for_repo(&clean_dir)
    {
        use std::os::windows::process::CommandExt;
        let mut cmd = Command::new("wsl.exe");
        cmd.args(["--distribution", &wsl.distro, "--cd", &wsl.linux_path])
            .creation_flags(CREATE_NEW_CONSOLE);
        return Ok(cmd);
    }
    if !clean_dir.is_dir() {
        return Err(CoreError::PathNotFound { path: clean_dir });
    }

    let mut cmd = match terminal {
        TerminalKind::Custom(program) => {
            let parts = split_command_args(program);
            let Some((bin, extra_args)) = parts.split_first() else {
                return Err(CoreError::invalid_input("custom terminal program is empty"));
            };
            let mut c = Command::new(bin);
            c.args(extra_args);
            c
        }
        #[cfg(windows)]
        TerminalKind::Auto => {
            if command_exists_in_path("wt.exe") {
                let mut c = Command::new("wt.exe");
                c.args(["-d", "."]);
                c
            } else if command_exists_in_path("pwsh.exe") {
                Command::new("pwsh.exe")
            } else {
                Command::new("powershell.exe")
            }
        }
        #[cfg(windows)]
        TerminalKind::WindowsTerminal => {
            let mut c = Command::new("wt.exe");
            c.args(["-d", "."]);
            c
        }
        #[cfg(windows)]
        TerminalKind::PowerShell7 => Command::new("pwsh.exe"),
        #[cfg(windows)]
        TerminalKind::PowerShell => {
            if command_exists_in_path("pwsh.exe") {
                Command::new("pwsh.exe")
            } else {
                Command::new("powershell.exe")
            }
        }
        #[cfg(windows)]
        TerminalKind::GitBash => {
            let bin = find_windows_git_bash().unwrap_or_else(|| "git-bash.exe".to_string());
            Command::new(bin)
        }
        #[cfg(windows)]
        TerminalKind::Cmd => {
            let mut c = Command::new("cmd.exe");
            c.args(["/d", "/v:off"]);
            c
        }
        #[cfg(target_os = "macos")]
        TerminalKind::Auto | TerminalKind::MacTerminal => {
            let mut c = Command::new("open");
            c.args(["-a", "Terminal"]);
            c.arg(&clean_dir);
            c
        }
        #[cfg(target_os = "macos")]
        TerminalKind::ITerm2 => {
            let mut c = Command::new("open");
            c.args(["-a", "iTerm"]);
            c.arg(&clean_dir);
            c
        }
        #[cfg(target_os = "macos")]
        TerminalKind::Ghostty => {
            let mut c = Command::new("open");
            c.args(["-a", "Ghostty"]);
            c.arg(&clean_dir);
            c
        }
        #[cfg(all(unix, not(target_os = "macos")))]
        TerminalKind::Auto | TerminalKind::LinuxDefault => {
            let candidate = [
                "ghostty",
                "x-terminal-emulator",
                "gnome-terminal",
                "konsole",
                "alacritty",
                "kitty",
                "xterm",
            ]
            .into_iter()
            .find(|bin| command_exists_in_path(bin))
            .unwrap_or("x-terminal-emulator");
            Command::new(candidate)
        }
        #[cfg(all(unix, not(target_os = "macos")))]
        TerminalKind::Ghostty => Command::new("ghostty"),
        #[cfg(all(unix, not(target_os = "macos")))]
        TerminalKind::Alacritty => Command::new("alacritty"),
        #[cfg(all(unix, not(target_os = "macos")))]
        TerminalKind::Kitty => Command::new("kitty"),
        #[cfg(all(unix, not(target_os = "macos")))]
        TerminalKind::GnomeTerminal => Command::new("gnome-terminal"),
        #[cfg(all(unix, not(target_os = "macos")))]
        TerminalKind::Konsole => Command::new("konsole"),
        #[allow(unreachable_patterns)]
        _ => {
            return Err(CoreError::invalid_input(format!(
                "terminal preset `{terminal:?}` is not supported on this OS"
            )));
        }
    };

    cmd.current_dir(&clean_dir);
    cmd.env("PATH", crate::git_env::enriched_path());
    #[cfg(windows)]
    if is_windows_console_terminal(cmd.get_program()) {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(CREATE_NEW_CONSOLE);
    }
    #[cfg(not(windows))]
    cmd.stdin(Stdio::null());
    Ok(cmd)
}

/// Opens a terminal window rooted in `dir` without shell metacharacter injection.
pub fn open_in_terminal(dir: &Path, terminal: &TerminalKind) -> CoreResult<()> {
    let mut cmd = build_terminal_command(dir, terminal)?;
    cmd.spawn()
        .map_err(|e| CoreError::io("launching external terminal", e))?;
    Ok(())
}

/// Reveals `path` in the operating system's native file manager (Explorer / Finder / xdg-open).
pub fn reveal_in_file_manager(path: &Path) -> CoreResult<()> {
    let clean = strip_verbatim_prefix(path);
    if !clean.exists() {
        return Err(CoreError::PathNotFound { path: clean });
    }

    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;

        let mut cmd = Command::new("explorer.exe");
        if clean.is_dir() {
            cmd.arg(&clean);
        } else {
            // Explorer requires `/select,"<path>"` without cmd.exe shell parsing.
            // Strip any embedded double-quote (impossible in valid NTFS paths anyway).
            let escaped = clean.to_string_lossy().replace('"', "");
            cmd.raw_arg(format!("/select,\"{escaped}\""));
        }
        cmd.stdin(Stdio::null())
            .spawn()
            .map_err(|e| CoreError::io("revealing path in Windows Explorer", e))?;
        Ok(())
    }

    #[cfg(target_os = "macos")]
    {
        Command::new("open")
            .arg("-R")
            .arg(&clean)
            .stdin(Stdio::null())
            .spawn()
            .map_err(|e| CoreError::io("revealing path in Finder", e))?;
        Ok(())
    }

    #[cfg(all(unix, not(target_os = "macos")))]
    {
        let target = if clean.is_dir() {
            clean.as_path()
        } else {
            clean.parent().unwrap_or(clean.as_path())
        };
        Command::new("xdg-open")
            .arg(target)
            .stdin(Stdio::null())
            .spawn()
            .map_err(|e| CoreError::io("revealing path via xdg-open", e))?;
        Ok(())
    }
}

/// Opens a file or folder with the operating system's default registered application.
pub fn open_with_default_app(path: &Path) -> CoreResult<()> {
    let clean = strip_verbatim_prefix(path);
    if !clean.exists() {
        return Err(CoreError::PathNotFound { path: clean });
    }

    #[cfg(windows)]
    {
        // Invoke explorer.exe directly with the path argument — bypasses `cmd /C start`
        // completely so characters like `&`, `%`, `!`, `^` cannot trigger shell injection.
        Command::new("explorer.exe")
            .arg(&clean)
            .stdin(Stdio::null())
            .spawn()
            .map_err(|e| CoreError::io("opening path with default Windows application", e))?;
        Ok(())
    }

    #[cfg(target_os = "macos")]
    {
        Command::new("open")
            .arg(&clean)
            .stdin(Stdio::null())
            .spawn()
            .map_err(|e| CoreError::io("opening path with macOS open", e))?;
        Ok(())
    }

    #[cfg(all(unix, not(target_os = "macos")))]
    {
        Command::new("xdg-open")
            .arg(&clean)
            .stdin(Stdio::null())
            .spawn()
            .map_err(|e| CoreError::io("opening path via xdg-open", e))?;
        Ok(())
    }
}

/// Builds an injection-safe external editor [`Command`] for `path`.
///
/// If `editor` is `None` or blank, probes installed popular editors via
/// [`detect_installed_editors`]. Supports custom commands with extra arguments (e.g.
/// `"code --reuse-window"` or `"/opt/nvim/bin/nvim"`) without spawning a shell. Returns
/// `Ok(None)` if no editor is configured or installed so callers can fall back to
/// [`open_with_default_app`].
pub fn build_editor_command(path: &Path, editor: Option<&str>) -> CoreResult<Option<Command>> {
    let clean = strip_verbatim_prefix(path);
    if !clean.exists() {
        return Err(CoreError::PathNotFound { path: clean });
    }

    let chosen = editor
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .or_else(detect_installed_editor);

    let Some(raw_cmd) = chosen else {
        return Ok(None);
    };

    let parts = split_command_args(&raw_cmd);
    let Some((program, extra_args)) = parts.split_first() else {
        return Ok(None);
    };

    let mut cmd = Command::new(program);
    cmd.args(extra_args);
    cmd.arg(&clean);
    if is_console_editor_program(cmd.get_program()) {
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            cmd.creation_flags(CREATE_NEW_CONSOLE);
        }
    } else {
        cmd.stdin(Stdio::null());
        configure_background_command(&mut cmd);
    }
    Ok(Some(cmd))
}

/// Opens a repository folder or file in the user's preferred external editor, falling back to the
/// OS default registered application if no code editor is found.
pub fn open_in_external_editor(path: &Path, editor: Option<&str>) -> CoreResult<()> {
    if let Some(mut cmd) = build_editor_command(path, editor)? {
        cmd.spawn()
            .map_err(|e| CoreError::io("launching external editor", e))?;
        Ok(())
    } else {
        open_with_default_app(path)
    }
}

/// Detects popular desktop code editors installed on the current system (VS Code, Cursor,
/// Windsurf, Zed, `JetBrains` IDEs, Sublime Text, Neovim) by checking `PATH` and standard OS
/// install locations.
#[allow(clippy::too_many_lines)]
pub fn detect_installed_editors() -> Vec<DetectedEditor> {
    struct EditorSpec {
        id: &'static str,
        name: &'static str,
        win_bins: &'static [&'static str],
        unix_bins: &'static [&'static str],
        win_local_paths: &'static [&'static str],
        mac_app: Option<&'static str>,
    }

    const SPECS: &[EditorSpec] = &[
        EditorSpec {
            id: "vscode",
            name: "Visual Studio Code",
            win_bins: &["Code.exe", "code.exe", "code.cmd"],
            unix_bins: &["code"],
            win_local_paths: &[
                r"Programs\Microsoft VS Code\Code.exe",
                r"Microsoft VS Code\Code.exe",
            ],
            mac_app: Some("/Applications/Visual Studio Code.app"),
        },
        EditorSpec {
            id: "cursor",
            name: "Cursor",
            win_bins: &["Cursor.exe", "cursor.exe", "cursor.cmd"],
            unix_bins: &["cursor"],
            win_local_paths: &[r"Programs\cursor\Cursor.exe"],
            mac_app: Some("/Applications/Cursor.app"),
        },
        EditorSpec {
            id: "windsurf",
            name: "Windsurf",
            win_bins: &["Windsurf.exe", "windsurf.exe", "windsurf.cmd"],
            unix_bins: &["windsurf"],
            win_local_paths: &[r"Programs\Windsurf\Windsurf.exe"],
            mac_app: Some("/Applications/Windsurf.app"),
        },
        EditorSpec {
            id: "zed",
            name: "Zed",
            win_bins: &["zed.exe"],
            unix_bins: &["zed"],
            win_local_paths: &[r"Programs\Zed\Zed.exe"],
            mac_app: Some("/Applications/Zed.app"),
        },
        EditorSpec {
            id: "rustrover",
            name: "JetBrains RustRover",
            win_bins: &["rustrover64.exe", "rustrover.cmd", "rustrover.bat"],
            unix_bins: &["rustrover"],
            win_local_paths: &[],
            mac_app: Some("/Applications/RustRover.app"),
        },
        EditorSpec {
            id: "idea",
            name: "IntelliJ IDEA",
            win_bins: &["idea64.exe", "idea.cmd", "idea.bat"],
            unix_bins: &["idea"],
            win_local_paths: &[],
            mac_app: Some("/Applications/IntelliJ IDEA.app"),
        },
        EditorSpec {
            id: "webstorm",
            name: "JetBrains WebStorm",
            win_bins: &["webstorm64.exe", "webstorm.cmd", "webstorm.bat"],
            unix_bins: &["webstorm"],
            win_local_paths: &[],
            mac_app: Some("/Applications/WebStorm.app"),
        },
        EditorSpec {
            id: "pycharm",
            name: "JetBrains PyCharm",
            win_bins: &["pycharm64.exe", "pycharm.cmd", "pycharm.bat"],
            unix_bins: &["pycharm"],
            win_local_paths: &[],
            mac_app: Some("/Applications/PyCharm.app"),
        },
        EditorSpec {
            id: "sublime",
            name: "Sublime Text",
            win_bins: &["subl.exe", "sublime_text.exe"],
            unix_bins: &["subl"],
            win_local_paths: &[],
            mac_app: Some("/Applications/Sublime Text.app"),
        },
        EditorSpec {
            id: "neovim",
            name: "Neovim",
            win_bins: &["nvim.exe", "nvim-qt.exe"],
            unix_bins: &["nvim"],
            win_local_paths: &[],
            mac_app: None,
        },
    ];

    let path_dirs: Vec<PathBuf> = std::env::split_paths(crate::git_env::enriched_path()).collect();
    let local_app_data = std::env::var_os("LOCALAPPDATA").map(PathBuf::from);
    let program_files = std::env::var_os("ProgramFiles").map(PathBuf::from);
    let mut results = Vec::with_capacity(SPECS.len());

    for spec in SPECS {
        let mut found_cmd: Option<String> = None;

        #[cfg(windows)]
        {
            // Prefer native `.exe` executables (PATH or standard install locations) ahead of
            // `.cmd`/`.bat` wrappers so Rust's CVE-2024-24576 (BatBadBut) guard does not reject
            // repository paths containing `&`, `%`, `^`, or spaces.
            if let Some(bin) = spec
                .win_bins
                .iter()
                .filter(|b| !is_windows_batch_wrapper(b))
                .find(|b| command_exists_in_dirs(&path_dirs, b))
            {
                found_cmd = Some((*bin).to_string());
            } else {
                'local_search: for base in [local_app_data.as_ref(), program_files.as_ref()]
                    .into_iter()
                    .flatten()
                {
                    for rel in spec.win_local_paths {
                        let candidate = base.join(rel);
                        if candidate.is_file() {
                            found_cmd = Some(candidate.to_string_lossy().into_owned());
                            break 'local_search;
                        }
                    }
                }
                if found_cmd.is_none()
                    && let Some(bin) = spec
                        .win_bins
                        .iter()
                        .filter(|b| is_windows_batch_wrapper(b))
                        .find(|b| command_exists_in_dirs(&path_dirs, b))
                {
                    found_cmd = Some((*bin).to_string());
                }
            }
        }

        #[cfg(not(windows))]
        {
            let _ = (&local_app_data, &program_files);
            let _ = spec.win_bins;
            let _ = spec.win_local_paths;
            if let Some(bin) = spec
                .unix_bins
                .iter()
                .find(|b| command_exists_in_dirs(&path_dirs, b))
            {
                found_cmd = Some((*bin).to_string());
            } else {
                #[cfg(target_os = "macos")]
                if let Some(app_path) = spec.mac_app
                    && Path::new(app_path).exists()
                {
                    found_cmd = Some(format!("open -a \"{app_path}\""));
                }
            }
        }

        let _ = spec.mac_app;
        let default_cmd = if cfg!(windows) {
            spec.win_bins.first().copied().unwrap_or("")
        } else {
            spec.unix_bins.first().copied().unwrap_or("")
        };
        results.push(DetectedEditor {
            id: spec.id,
            display_name: spec.name,
            installed: found_cmd.is_some(),
            command: found_cmd.unwrap_or_else(|| default_cmd.to_string()),
        });
    }

    results
}

/// Detects available external terminals for the current OS so Settings can offer 1-click presets.
pub fn detect_installed_terminals() -> Vec<DetectedTerminal> {
    let path_dirs: Vec<PathBuf> = std::env::split_paths(crate::git_env::enriched_path()).collect();
    #[cfg(windows)]
    {
        vec![
            DetectedTerminal {
                kind: TerminalKind::Auto,
                display_name: "Auto",
                installed: true,
            },
            DetectedTerminal {
                kind: TerminalKind::WindowsTerminal,
                display_name: "Windows Terminal",
                installed: command_exists_in_dirs(&path_dirs, "wt.exe"),
            },
            DetectedTerminal {
                kind: TerminalKind::PowerShell7,
                display_name: "PowerShell 7 (pwsh)",
                installed: command_exists_in_dirs(&path_dirs, "pwsh.exe"),
            },
            DetectedTerminal {
                kind: TerminalKind::GitBash,
                display_name: "Git Bash",
                installed: find_windows_git_bash().is_some(),
            },
            DetectedTerminal {
                kind: TerminalKind::PowerShell,
                display_name: "Windows PowerShell",
                installed: command_exists_in_dirs(&path_dirs, "powershell.exe"),
            },
            DetectedTerminal {
                kind: TerminalKind::Cmd,
                display_name: "Command Prompt (CMD)",
                installed: true,
            },
        ]
    }

    #[cfg(target_os = "macos")]
    {
        vec![
            DetectedTerminal {
                kind: TerminalKind::Auto,
                display_name: "Auto",
                installed: true,
            },
            DetectedTerminal {
                kind: TerminalKind::MacTerminal,
                display_name: "macOS Terminal",
                installed: true,
            },
            DetectedTerminal {
                kind: TerminalKind::ITerm2,
                display_name: "iTerm2",
                installed: Path::new("/Applications/iTerm.app").exists(),
            },
            DetectedTerminal {
                kind: TerminalKind::Ghostty,
                display_name: "Ghostty",
                installed: Path::new("/Applications/Ghostty.app").exists()
                    || command_exists_in_dirs(&path_dirs, "ghostty"),
            },
        ]
    }

    #[cfg(all(unix, not(target_os = "macos")))]
    {
        vec![
            DetectedTerminal {
                kind: TerminalKind::Auto,
                display_name: "Auto",
                installed: true,
            },
            DetectedTerminal {
                kind: TerminalKind::Ghostty,
                display_name: "Ghostty",
                installed: command_exists_in_dirs(&path_dirs, "ghostty"),
            },
            DetectedTerminal {
                kind: TerminalKind::Alacritty,
                display_name: "Alacritty",
                installed: command_exists_in_dirs(&path_dirs, "alacritty"),
            },
            DetectedTerminal {
                kind: TerminalKind::Kitty,
                display_name: "Kitty",
                installed: command_exists_in_dirs(&path_dirs, "kitty"),
            },
            DetectedTerminal {
                kind: TerminalKind::GnomeTerminal,
                display_name: "GNOME Terminal",
                installed: command_exists_in_dirs(&path_dirs, "gnome-terminal"),
            },
            DetectedTerminal {
                kind: TerminalKind::Konsole,
                display_name: "Konsole",
                installed: command_exists_in_dirs(&path_dirs, "konsole"),
            },
        ]
    }
}

#[cfg(windows)]
fn find_windows_git_bash() -> Option<String> {
    if command_exists_in_path("git-bash.exe") {
        return Some("git-bash.exe".to_string());
    }
    for env_key in ["ProgramFiles", "ProgramFiles(x86)", "LOCALAPPDATA"] {
        if let Some(root) = std::env::var_os(env_key) {
            let candidate = PathBuf::from(&root).join("Git").join("git-bash.exe");
            if candidate.is_file() {
                return Some(candidate.to_string_lossy().into_owned());
            }
            let local_cand = PathBuf::from(&root)
                .join("Programs")
                .join("Git")
                .join("git-bash.exe");
            if local_cand.is_file() {
                return Some(local_cand.to_string_lossy().into_owned());
            }
        }
    }
    None
}

/// Splits a user-provided executable + arguments string honoring double/single quotes without
/// ever invoking a system shell.
pub(crate) fn split_command_args(raw: &str) -> Vec<String> {
    let mut args = Vec::new();
    let mut cur = String::new();
    let mut quote: Option<char> = None;

    for ch in raw.chars() {
        match quote {
            Some(q) if ch == q => {
                quote = None;
            }
            None if ch == '"' || ch == '\'' => {
                quote = Some(ch);
            }
            None if ch.is_whitespace() => {
                if !cur.is_empty() {
                    args.push(std::mem::take(&mut cur));
                }
            }
            Some(_) | None => cur.push(ch),
        }
    }
    if !cur.is_empty() {
        args.push(cur);
    }
    args
}

fn detect_installed_editor() -> Option<String> {
    detect_installed_editors()
        .into_iter()
        .find(|e| e.installed)
        .map(|e| e.command)
}

/// Returns the default per-user application data directory for `GitRust` (registry DB & preferences).
pub fn default_app_data_dir() -> PathBuf {
    #[cfg(windows)]
    {
        if let Some(app_data) = std::env::var_os("APPDATA") {
            return PathBuf::from(app_data).join("GitRust");
        }
    }

    #[cfg(target_os = "macos")]
    {
        if let Some(home) = std::env::var_os("HOME") {
            return PathBuf::from(home)
                .join("Library")
                .join("Application Support")
                .join("GitRust");
        }
    }

    #[cfg(all(unix, not(target_os = "macos")))]
    {
        if let Some(xdg) = std::env::var_os("XDG_DATA_HOME") {
            return PathBuf::from(xdg).join("gitrust");
        }
        if let Some(home) = std::env::var_os("HOME") {
            return PathBuf::from(home)
                .join(".local")
                .join("share")
                .join("gitrust");
        }
    }

    std::env::temp_dir().join("gitrust")
}

fn program_file_name_lower(program: &OsStr) -> Option<String> {
    let leaf = Path::new(program).file_name().and_then(OsStr::to_str)?;
    let leaf = leaf.rsplit(['/', '\\']).next().unwrap_or(leaf);
    (!leaf.is_empty()).then(|| leaf.to_ascii_lowercase())
}

#[cfg(windows)]
fn is_windows_console_terminal(program: &OsStr) -> bool {
    matches!(
        program_file_name_lower(program).as_deref(),
        Some(
            "cmd"
                | "cmd.exe"
                | "pwsh"
                | "pwsh.exe"
                | "powershell"
                | "powershell.exe"
                | "bash"
                | "bash.exe"
                | "sh"
                | "sh.exe"
                | "wsl"
                | "wsl.exe"
                | "nu"
                | "nu.exe"
                | "fish"
                | "fish.exe"
        )
    )
}

fn is_console_editor_program(program: &OsStr) -> bool {
    matches!(
        program_file_name_lower(program).as_deref(),
        Some(
            "nvim"
                | "nvim.exe"
                | "vim"
                | "vim.exe"
                | "vi"
                | "vi.exe"
                | "nano"
                | "nano.exe"
                | "hx"
                | "hx.exe"
                | "helix"
                | "helix.exe"
                | "micro"
                | "micro.exe"
                | "kak"
                | "kak.exe"
                | "emacs"
                | "emacs.exe"
                | "joe"
                | "joe.exe"
                | "edit"
                | "edit.exe"
        )
    )
}

#[cfg(windows)]
fn is_windows_batch_wrapper(bin: &str) -> bool {
    Path::new(bin)
        .extension()
        .and_then(OsStr::to_str)
        .is_some_and(|ext| ext.eq_ignore_ascii_case("cmd") || ext.eq_ignore_ascii_case("bat"))
}

fn command_exists_in_dirs(dirs: &[PathBuf], binary: impl AsRef<OsStr>) -> bool {
    let bin = binary.as_ref();
    dirs.iter().any(|dir| dir.join(bin).is_file())
}

#[cfg(unix)]
fn is_executable_file(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    std::fs::metadata(path)
        .map(|meta| meta.is_file() && (meta.permissions().mode() & 0o111) != 0)
        .unwrap_or(false)
}

#[cfg(not(unix))]
fn is_executable_file(path: &Path) -> bool {
    path.is_file()
}

/// Checks whether an executable name exists on the current `PATH` without spawning a subprocess.
pub fn command_exists_in_path(binary: impl AsRef<OsStr>) -> bool {
    let bin = binary.as_ref();
    for dir in std::env::split_paths(crate::git_env::enriched_path()) {
        let candidate = dir.join(bin);
        if is_executable_file(&candidate) {
            return true;
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strips_windows_verbatim_prefixes() {
        assert_eq!(
            strip_verbatim_prefix_str(r"\\?\C:\Users\dev\repo"),
            Some(r"C:\Users\dev\repo".to_string())
        );
        assert_eq!(
            strip_verbatim_prefix_str(r"\\?\UNC\fileserver\share\repo"),
            Some(r"\\fileserver\share\repo".to_string())
        );
        assert_eq!(strip_verbatim_prefix_str(r"C:\Users\dev\repo"), None);
    }

    #[test]
    fn converts_path_to_posix() {
        let p = Path::new(r"\\?\C:\Users\dev\repo\src\main.rs");
        assert_eq!(path_to_git_posix(p), "C:/Users/dev/repo/src/main.rs");
    }

    #[test]
    fn detects_windows_max_path_errors() {
        assert!(is_windows_max_path_error(
            "error: unable to create file deep/path: Filename too long",
            None
        ));
        assert!(is_windows_max_path_error(
            "fatal: The filename or extension is too long. (os error 206)",
            None
        ));
        assert!(!is_windows_max_path_error(
            "fatal: not a git repository",
            None
        ));
    }

    #[test]
    fn terminal_command_uses_current_dir_and_survives_metacharacters() {
        let base = std::env::temp_dir().join(format!(
            "gitrust_term_test_{}_a&b%c!d^e",
            std::process::id()
        ));
        std::fs::create_dir_all(&base).expect("create test dir with shell metacharacters");

        let cmd =
            build_terminal_command(&base, &TerminalKind::Auto).expect("build terminal command");
        assert_eq!(cmd.get_current_dir(), Some(base.as_path()));
        // Verify none of the arguments contain the raw path interpolated into a shell command.
        for arg in cmd.get_args() {
            let s = arg.to_string_lossy();
            assert!(
                !s.contains("a&b%c!d^e"),
                "path must not be passed via shell arg: {s}"
            );
        }

        let _ = std::fs::remove_dir_all(&base);
    }

    #[cfg(windows)]
    #[test]
    fn detects_windows_directory_junction() {
        let root = std::env::temp_dir().join(format!("gitrust_junc_test_{}", std::process::id()));
        let target = root.join("target_dir");
        let junction = root.join("junction_dir");
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&target).expect("create target dir");

        // Create a real NTFS directory junction using `cmd /C mklink /J` (no admin privileges needed).
        let mut mklink = Command::new("cmd.exe");
        configure_background_command(&mut mklink);
        let status = mklink
            .args(["/C", "mklink", "/J"])
            .arg(&junction)
            .arg(&target)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .expect("run mklink /J");
        assert!(status.success(), "mklink /J should succeed on NTFS");

        assert!(!is_reparse_or_symlink_dir(&target));
        assert!(is_reparse_or_symlink_dir(&junction));

        // Remove junction first via remove_dir (safe: deletes the reparse point, not target contents).
        let _ = std::fs::remove_dir(&junction);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn splits_custom_editor_command_with_quotes_and_detects_presets() {
        let parts = split_command_args(r#""C:\Program Files\Zed\Zed.exe" --reuse-window"#);
        assert_eq!(
            parts,
            vec![r"C:\Program Files\Zed\Zed.exe", "--reuse-window"]
        );

        let editors = detect_installed_editors();
        assert!(editors.iter().any(|e| e.id == "vscode"));
        assert!(editors.iter().any(|e| e.id == "cursor"));
        assert!(editors.iter().any(|e| e.id == "windsurf"));
        assert!(editors.iter().any(|e| e.id == "zed"));
        assert!(editors.iter().any(|e| e.id == "neovim"));

        let terminals = detect_installed_terminals();
        assert!(terminals.iter().any(|t| t.kind == TerminalKind::Auto));
        #[cfg(windows)]
        {
            assert!(
                terminals
                    .iter()
                    .any(|t| t.kind == TerminalKind::WindowsTerminal)
            );
            assert!(
                terminals
                    .iter()
                    .any(|t| t.kind == TerminalKind::PowerShell7)
            );
            assert!(terminals.iter().any(|t| t.kind == TerminalKind::GitBash));
            assert!(terminals.iter().any(|t| t.kind == TerminalKind::Cmd));
        }
    }

    #[test]
    fn validates_worktree_relative_paths_and_rejects_traversal() {
        assert_eq!(
            validate_worktree_relative_path("src/main.rs").expect("valid path"),
            PathBuf::from("src").join("main.rs")
        );
        assert!(validate_worktree_relative_path("").is_err());
        assert!(validate_worktree_relative_path("../outside.txt").is_err());
        assert!(validate_worktree_relative_path("src/../../etc/passwd").is_err());
        assert!(validate_worktree_relative_path(r"..\outside.txt").is_err());
        assert!(validate_worktree_relative_path(".git/config").is_err());
        assert!(validate_worktree_relative_path("sub/.GIT/HEAD").is_err());
        assert!(validate_worktree_relative_path("/etc/passwd").is_err());
        assert!(validate_worktree_relative_path("C:evil.txt").is_err());
        assert!(validate_worktree_relative_path("a\0b.txt").is_err());

        assert_eq!(
            validate_safe_single_segment("shelf-123-456", "shelf_id").expect("valid shelf id"),
            "shelf-123-456"
        );
        assert!(validate_safe_single_segment("../other", "shelf_id").is_err());
        assert!(validate_safe_single_segment("a/b", "shelf_id").is_err());
        assert!(validate_safe_single_segment("..", "shelf_id").is_err());
    }

    #[test]
    fn detects_nested_git_inside_untracked_directory() {
        let root =
            std::env::temp_dir().join(format!("gitrust_nested_git_check_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let clean_dir = root.join("clean_dir/sub");
        let nested_repo = root.join("nested_dir/child_repo/.git");
        std::fs::create_dir_all(&clean_dir).expect("mkdir clean");
        std::fs::create_dir_all(&nested_repo).expect("mkdir nested .git");

        assert!(!contains_nested_git(&root.join("clean_dir")));
        assert!(contains_nested_git(&root.join("nested_dir")));

        // Exceeding the traversal budget must fail closed (`true`) rather than silently
        // allowing destructive operations on an unverified directory tree.
        std::fs::create_dir_all(root.join("clean_dir/sub/a")).expect("mkdir a");
        std::fs::create_dir_all(root.join("clean_dir/sub/b")).expect("mkdir b");
        assert!(contains_nested_git_with_limit(&root.join("clean_dir"), 2));
        assert!(!contains_nested_git_with_limit(&root.join("clean_dir"), 10));

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn classifies_console_editors_and_windows_console_terminals_by_file_name() {
        assert!(is_console_editor_program(OsStr::new("nvim.exe")));
        assert!(is_console_editor_program(OsStr::new(
            r"C:\Program Files\Neovim\bin\nvim.exe"
        )));
        assert!(is_console_editor_program(OsStr::new("/usr/bin/vim")));
        assert!(is_console_editor_program(OsStr::new("hx.exe")));
        assert!(!is_console_editor_program(OsStr::new("nvim-qt.exe")));
        assert!(!is_console_editor_program(OsStr::new("Code.exe")));
        assert!(!is_console_editor_program(OsStr::new("zed.exe")));

        #[cfg(windows)]
        {
            assert!(is_windows_console_terminal(OsStr::new("cmd.exe")));
            assert!(is_windows_console_terminal(OsStr::new(
                r"C:\Windows\System32\cmd.exe"
            )));
            assert!(is_windows_console_terminal(OsStr::new(
                r"C:\Program Files\PowerShell\7\pwsh.exe"
            )));
            assert!(is_windows_console_terminal(OsStr::new("wsl.exe")));
            assert!(!is_windows_console_terminal(OsStr::new("wt.exe")));
            assert!(!is_windows_console_terminal(OsStr::new("git-bash.exe")));
            assert!(is_windows_batch_wrapper("code.cmd"));
            assert!(is_windows_batch_wrapper("idea.BAT"));
            assert!(!is_windows_batch_wrapper("Code.exe"));
        }

        let base = std::env::temp_dir().join(format!(
            "gitrust_console_editor_test_{}",
            std::process::id()
        ));
        std::fs::create_dir_all(&base).expect("mkdir");
        let cmd = build_editor_command(&base, Some("nvim.exe"))
            .expect("build editor cmd")
            .expect("some cmd");
        assert_eq!(cmd.get_program(), OsStr::new("nvim.exe"));
        let _ = std::fs::remove_dir_all(&base);
    }
}
