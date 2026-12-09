//! Global and per-repository Git executable routing (`OnceLock<RwLock<...>>`, zero disk I/O
//! on the hot path) plus Git version parsing and capability verification.

use std::fmt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{OnceLock, RwLock};

use serde::{Deserialize, Serialize};

use crate::error::{CoreError, CoreResult};
use crate::i18n::LocalizedText;
use crate::platform::{configure_background_command, normalize_prefix_key, strip_verbatim_prefix};

/// Hard minimum Git version supported by `GitRust`.
pub const MIN_REQUIRED_GIT_VERSION: GitVersionTuple = GitVersionTuple::new(2, 35, 0);

/// Recommended Git version unlocking all modern features (`show-ref --exists`,
/// `merge-file --object-id`, `fetch --porcelain`).
pub const RECOMMENDED_GIT_VERSION: GitVersionTuple = GitVersionTuple::new(2, 43, 0);

/// Comparable semantic `(major, minor, patch)` triple for Git releases.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct GitVersionTuple {
    pub major: u32,
    pub minor: u32,
    pub patch: u32,
}

impl GitVersionTuple {
    pub const fn new(major: u32, minor: u32, patch: u32) -> Self {
        Self {
            major,
            minor,
            patch,
        }
    }

    pub const fn ge_tuple(self, major: u32, minor: u32, patch: u32) -> bool {
        if self.major != major {
            self.major > major
        } else if self.minor != minor {
            self.minor > minor
        } else {
            self.patch >= patch
        }
    }
}

impl fmt::Display for GitVersionTuple {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}.{}.{}", self.major, self.minor, self.patch)
    }
}

/// Parsed output of `git --version`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GitVersion {
    pub tuple: GitVersionTuple,
    pub raw: String,
}

impl GitVersion {
    /// Parses standard `git --version` strings such as:
    /// - `git version 2.55.0.windows.5`
    /// - `git version 2.39.5 (Apple Git-154)`
    /// - `git version 2.44.0.rc1`
    pub fn parse(raw: &str) -> Option<Self> {
        let trimmed = raw.trim();
        let version_token = trimmed
            .split_whitespace()
            .find(|tok| tok.chars().next().is_some_and(|c| c.is_ascii_digit()))?;

        let mut parts = version_token.split('.');
        let major = parse_leading_u32(parts.next()?)?;
        let minor = parse_leading_u32(parts.next()?)?;
        let patch = parts.next().and_then(parse_leading_u32).unwrap_or(0);

        Some(Self {
            tuple: GitVersionTuple::new(major, minor, patch),
            raw: trimmed.to_string(),
        })
    }

    pub const fn meets(&self, target: GitVersionTuple) -> bool {
        self.tuple
            .ge_tuple(target.major, target.minor, target.patch)
    }
}

fn parse_leading_u32(segment: &str) -> Option<u32> {
    let digits: String = segment.chars().take_while(char::is_ascii_digit).collect();
    if digits.is_empty() {
        None
    } else {
        digits.parse().ok()
    }
}

/// Feature capabilities inferred from the probed Git version.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[allow(clippy::struct_excessive_bools)]
pub struct GitCapabilities {
    /// `git status --porcelain=v2` (Git >= 2.11).
    pub porcelain_v2_status: bool,
    /// `git worktree list --porcelain` (Git >= 2.7).
    pub worktree_porcelain: bool,
    /// `git fetch --porcelain` (Git >= 2.41).
    pub fetch_porcelain: bool,
    /// `git show-ref --exists` (Git >= 2.43).
    pub show_ref_exists: bool,
    /// `git merge-file --object-id` (Git >= 2.43).
    pub merge_file_object_id: bool,
    /// Experimental/native `reftable` ref storage backend (Git >= 2.45).
    pub reftable_support: bool,
}

impl GitCapabilities {
    pub const fn from_version(v: GitVersionTuple) -> Self {
        Self {
            porcelain_v2_status: v.ge_tuple(2, 11, 0),
            worktree_porcelain: v.ge_tuple(2, 7, 0),
            fetch_porcelain: v.ge_tuple(2, 41, 0),
            show_ref_exists: v.ge_tuple(2, 43, 0),
            merge_file_object_id: v.ge_tuple(2, 43, 0),
            reftable_support: v.ge_tuple(2, 45, 0),
        }
    }
}

/// Diagnostic result returned by probing a Git executable with `--version`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GitProbeReport {
    pub executable: PathBuf,
    pub version: GitVersion,
    pub capabilities: GitCapabilities,
    pub meets_minimum: bool,
    pub meets_recommended: bool,
    pub warnings: Vec<LocalizedText>,
}

/// Probes a Git executable synchronously using `--version` (hardened non-interactive call).
pub fn probe_git_executable(executable: &Path) -> CoreResult<GitProbeReport> {
    let mut cmd = Command::new(executable);
    cmd.arg("--version")
        .env("LC_ALL", "C")
        .env("GIT_TERMINAL_PROMPT", "0")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    configure_background_command(&mut cmd);

    let output = cmd.output().map_err(|e| CoreError::GitNotFound {
        executable: executable.display().to_string(),
        detail: e.to_string(),
    })?;

    if !output.status.success() {
        return Err(CoreError::GitCommandFailed {
            command: format!("{} --version", executable.display()),
            exit_code: output.status.code(),
            stderr: String::from_utf8_lossy(&output.stderr).trim().to_string(),
        });
    }

    let stdout = String::from_utf8_lossy(&output.stdout);
    let version = GitVersion::parse(&stdout).ok_or_else(|| CoreError::GitNotFound {
        executable: executable.display().to_string(),
        detail: format!("could not parse `git --version` output: {}", stdout.trim()),
    })?;

    let capabilities = GitCapabilities::from_version(version.tuple);
    let meets_minimum = version.meets(MIN_REQUIRED_GIT_VERSION);
    let meets_recommended = version.meets(RECOMMENDED_GIT_VERSION);

    let mut warnings = Vec::new();
    if !meets_minimum {
        return Err(CoreError::GitVersionUnsupported {
            found: version.tuple.to_string(),
            minimum: MIN_REQUIRED_GIT_VERSION.to_string(),
        });
    }
    if !meets_recommended {
        warnings.push(LocalizedText::new(
            "Your Git version is older than 2.43. Updating Git is recommended for full support of `show-ref --exists`, `merge-file --object-id`, and `fetch --porcelain`.",
            "Kurulu Git sürümünüz 2.43'ten eski. `show-ref --exists`, `merge-file --object-id` ve `fetch --porcelain` özellikleri için Git'i güncellemeniz önerilir.",
        ));
    }

    Ok(GitProbeReport {
        executable: executable.to_path_buf(),
        version,
        capabilities,
        meets_minimum,
        meets_recommended,
        warnings,
    })
}

/// Probes a Git executable asynchronously on a short-lived background thread so startup UI
/// never blocks on spawning `git --version`.
pub fn probe_git_executable_async<F>(
    executable: PathBuf,
    on_complete: F,
) -> std::thread::JoinHandle<()>
where
    F: FnOnce(CoreResult<GitProbeReport>) + Send + 'static,
{
    std::thread::Builder::new()
        .name("gitrust-git-probe".to_string())
        .spawn(move || {
            let result = probe_git_executable(&executable);
            on_complete(result);
        })
        .expect("failed to spawn git probe thread")
}

#[derive(Debug, Default)]
struct GitRoutingTable {
    global_override: Option<PathBuf>,
    /// Sorted by descending normalized prefix length for longest-prefix matching.
    repo_overrides: Vec<(String, PathBuf)>,
}

impl GitRoutingTable {
    fn resolve(&self, repo_dir: Option<&Path>) -> PathBuf {
        if let Some(dir) = repo_dir {
            let key = normalize_prefix_key(dir);
            for (prefix, git_bin) in &self.repo_overrides {
                if path_prefix_matches(&key, prefix) {
                    return git_bin.clone();
                }
            }
        }
        if let Some(global) = &self.global_override {
            return global.clone();
        }
        PathBuf::from("git")
    }
}

fn path_prefix_matches(candidate: &str, prefix: &str) -> bool {
    if candidate == prefix {
        return true;
    }
    if let Some(rest) = candidate.strip_prefix(prefix) {
        return rest.starts_with('/') || prefix.ends_with('/');
    }
    false
}

static GIT_ROUTING: OnceLock<RwLock<GitRoutingTable>> = OnceLock::new();

fn routing_lock() -> &'static RwLock<GitRoutingTable> {
    GIT_ROUTING.get_or_init(|| RwLock::new(GitRoutingTable::default()))
}

/// Resolves the Git executable for `repo_dir` with zero disk I/O via longest-prefix match.
pub fn resolve_git_executable(repo_dir: Option<&Path>) -> PathBuf {
    match routing_lock().read() {
        Ok(table) => table.resolve(repo_dir),
        Err(poisoned) => poisoned.into_inner().resolve(repo_dir),
    }
}

/// Sets or clears the global custom `git` executable path.
pub fn set_global_git_executable(executable: Option<PathBuf>) {
    let normalized = executable
        .map(|p| strip_verbatim_prefix(&p))
        .filter(|p| !p.as_os_str().is_empty());
    let mut table = match routing_lock().write() {
        Ok(guard) => guard,
        Err(poisoned) => poisoned.into_inner(),
    };
    table.global_override = normalized;
}

/// Replaces all per-repository custom `git` executable overrides.
///
/// Entries are normalized and sorted by descending prefix length so nested repositories match
/// the most specific override first.
pub fn set_repo_git_overrides<I, K, V>(overrides: I)
where
    I: IntoIterator<Item = (K, V)>,
    K: AsRef<Path>,
    V: AsRef<Path>,
{
    let mut entries: Vec<(String, PathBuf)> = overrides
        .into_iter()
        .filter_map(|(repo, git_bin)| {
            let key = normalize_prefix_key(repo.as_ref());
            let bin = strip_verbatim_prefix(git_bin.as_ref());
            if key.is_empty() || bin.as_os_str().is_empty() {
                None
            } else {
                Some((key, bin))
            }
        })
        .collect();

    entries.sort_by(|a, b| b.0.len().cmp(&a.0.len()).then_with(|| a.0.cmp(&b.0)));

    let mut table = match routing_lock().write() {
        Ok(guard) => guard,
        Err(poisoned) => poisoned.into_inner(),
    };
    table.repo_overrides = entries;
}

/// Clears all global and per-repo Git executable overrides (restores system `git`).
pub fn reset_git_routing() {
    let mut table = match routing_lock().write() {
        Ok(guard) => guard,
        Err(poisoned) => poisoned.into_inner(),
    };
    table.global_override = None;
    table.repo_overrides.clear();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_real_world_git_versions() {
        let win = GitVersion::parse("git version 2.55.0.windows.5").expect("windows version");
        assert_eq!(win.tuple, GitVersionTuple::new(2, 55, 0));
        assert!(win.meets(RECOMMENDED_GIT_VERSION));

        let mac = GitVersion::parse("git version 2.39.5 (Apple Git-154)").expect("apple version");
        assert_eq!(mac.tuple, GitVersionTuple::new(2, 39, 5));
        assert!(mac.meets(MIN_REQUIRED_GIT_VERSION));
        assert!(!mac.meets(RECOMMENDED_GIT_VERSION));

        let rc = GitVersion::parse("git version 2.44.0.rc1").expect("rc version");
        assert_eq!(rc.tuple, GitVersionTuple::new(2, 44, 0));
    }

    #[test]
    fn longest_prefix_matching_prefers_nested_repo() {
        let mut table = GitRoutingTable {
            global_override: Some(PathBuf::from("/global/git")),
            repo_overrides: vec![
                (
                    normalize_prefix_key(Path::new("/work/monorepo/sub")),
                    PathBuf::from("/sub/git"),
                ),
                (
                    normalize_prefix_key(Path::new("/work/monorepo")),
                    PathBuf::from("/mono/git"),
                ),
            ],
        };
        table
            .repo_overrides
            .sort_by_key(|a| std::cmp::Reverse(a.0.len()));

        assert_eq!(
            table.resolve(Some(Path::new("/work/monorepo/sub/pkg"))),
            PathBuf::from("/sub/git")
        );
        assert_eq!(
            table.resolve(Some(Path::new("/work/monorepo/other"))),
            PathBuf::from("/mono/git")
        );
        // Must not partially match sibling folder name `/work/monorepo2`
        assert_eq!(
            table.resolve(Some(Path::new("/work/monorepo2"))),
            PathBuf::from("/global/git")
        );
    }

    #[test]
    fn probes_installed_system_git() {
        let report = probe_git_executable(Path::new("git")).expect("system git should be present");
        assert!(report.meets_minimum);
        assert!(report.capabilities.porcelain_v2_status);
    }
}
