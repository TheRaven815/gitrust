//! Hardened native Git CLI runner that never hangs on terminal prompts or flashes Windows
//! console windows.

use std::collections::VecDeque;
use std::ffi::{OsStr, OsString};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

use crate::error::{CoreError, CoreResult};
use crate::git_env::{ResolvedGitTarget, enriched_path, resolve_git_target};
use crate::platform::{
    configure_background_command, diagnose_windows_max_path, normalize_path_for_git,
};
use crate::security::redact_sensitive_text;

/// Maximum stderr bytes retained in memory for capped & progress commands (64 KiB).
pub const DEFAULT_MAX_STDERR_BYTES: usize = 64 * 1024;

/// Maximum stdout bytes retained in memory for progress-streaming commands (4 MiB).
const PROGRESS_MAX_STDOUT_BYTES: usize = 4 * 1024 * 1024;

/// Minimum interval between progress UI notifications for the same phase.
const PROGRESS_THROTTLE_INTERVAL: Duration = Duration::from_millis(100);

/// Maximum time to wait for pipe-draining threads after killing a cancelled subprocess tree.
const CANCEL_IO_DRAIN_TIMEOUT: Duration = Duration::from_millis(500);

/// Bounded stderr collector for [`GitCommand::run_with_progress`] that filters pure progress
/// lines out of error retention and keeps the *tail* (final 64 KiB) so late `fatal:` diagnostics
/// are never dropped after long progress streams.
struct ProgressStderrCollector {
    non_progress_tail: VecDeque<u8>,
    raw_tail: VecDeque<u8>,
    line_buf: Vec<u8>,
    max_bytes: usize,
}

impl ProgressStderrCollector {
    fn new(max_bytes: usize) -> Self {
        Self {
            non_progress_tail: VecDeque::new(),
            raw_tail: VecDeque::new(),
            line_buf: Vec::new(),
            max_bytes,
        }
    }

    fn push_tail(deque: &mut VecDeque<u8>, data: &[u8], max_bytes: usize) {
        if max_bytes == 0 || data.is_empty() {
            return;
        }
        if data.len() >= max_bytes {
            deque.clear();
            deque.extend(&data[data.len() - max_bytes..]);
            return;
        }
        let overflow = (deque.len() + data.len()).saturating_sub(max_bytes);
        if overflow > 0 {
            deque.drain(..overflow);
        }
        deque.extend(data);
    }

    fn push_chunk<F>(&mut self, slice: &[u8], mut on_progress: F)
    where
        F: FnMut(GitProgress),
    {
        Self::push_tail(&mut self.raw_tail, slice, self.max_bytes);
        for &b in slice {
            if b == b'\r' || b == b'\n' {
                self.flush_line(&mut on_progress);
            } else if self.line_buf.len() < 4096 {
                self.line_buf.push(b);
            }
        }
    }

    fn flush_line<F>(&mut self, on_progress: &mut F)
    where
        F: FnMut(GitProgress),
    {
        if self.line_buf.is_empty() {
            return;
        }
        let text = String::from_utf8_lossy(&self.line_buf);
        if let Some(progress) = parse_git_progress_line(&text) {
            on_progress(progress);
        } else if !text.trim().is_empty() {
            Self::push_tail(&mut self.non_progress_tail, &self.line_buf, self.max_bytes);
            Self::push_tail(&mut self.non_progress_tail, b"\n", self.max_bytes);
        }
        self.line_buf.clear();
    }

    fn finish<F>(mut self, mut on_final_progress: F) -> Vec<u8>
    where
        F: FnMut(GitProgress),
    {
        self.flush_line(&mut on_final_progress);
        let chosen = if self.non_progress_tail.is_empty() {
            self.raw_tail
        } else {
            self.non_progress_tail
        };
        let mut bytes: Vec<u8> = chosen.into_iter().collect();
        trim_leading_broken_utf8(&mut bytes);
        truncate_utf8_cap(&mut bytes, self.max_bytes);
        bytes
    }
}

/// Drops any incomplete leading UTF-8 byte sequence left over after trimming from the front of a
/// bounded tail buffer.
fn trim_leading_broken_utf8(bytes: &mut Vec<u8>) {
    let mut start = 0;
    while start < bytes.len() && (bytes[start] & 0b1100_0000) == 0b1000_0000 {
        start += 1;
    }
    if start > 0 {
        bytes.drain(..start);
    }
}

/// Terminates a spawned subprocess and all of its descendant processes (e.g., `ssh`,
/// `git-remote-https`, credential helpers, or hooks) so inherited stdout/stderr pipes close.
fn kill_process_tree(child: &mut Child) {
    let pid = child.id();
    #[cfg(windows)]
    {
        let taskkill = std::env::var_os("SystemRoot")
            .map(|root| PathBuf::from(root).join("System32").join("taskkill.exe"))
            .filter(|p| p.is_file())
            .unwrap_or_else(|| PathBuf::from("taskkill.exe"));
        let mut tk = Command::new(taskkill);
        tk.args(["/PID", &pid.to_string(), "/T", "/F"])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        configure_background_command(&mut tk);
        let _ = tk.status();
    }
    #[cfg(unix)]
    {
        let mut killer = Command::new("kill");
        killer
            .args(["-KILL", "--", &format!("-{pid}")])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        let _ = killer.status();
    }
    let _ = child.kill();
    let _ = child.wait();
}

fn wait_io_thread_bounded<T>(
    rx: &mpsc::Receiver<T>,
    handle: thread::JoinHandle<()>,
    deadline: Instant,
) {
    let remaining = deadline.saturating_duration_since(Instant::now());
    if rx.recv_timeout(remaining).is_ok() {
        let _ = handle.join();
    }
}

/// Inherited `GIT_*` environment variables scrubbed from every child process so external hooks,
/// shells, or parent repos can never redirect Git operations to the wrong repository or index.
const INHERITED_GIT_ENV_VARS: &[&str] = &[
    "GIT_ALTERNATE_OBJECT_DIRECTORIES",
    "GIT_ATTR_SOURCE",
    "GIT_CEILING_DIRECTORIES",
    "GIT_COMMON_DIR",
    "GIT_CONFIG",
    "GIT_CONFIG_COUNT",
    "GIT_CONFIG_PARAMETERS",
    "GIT_DIR",
    "GIT_DISCOVERY_ACROSS_FILESYSTEM",
    "GIT_GLOB_PATHSPECS",
    "GIT_GRAFT_FILE",
    "GIT_ICASE_PATHSPECS",
    "GIT_IMPLICIT_WORK_TREE",
    "GIT_INDEX_FILE",
    "GIT_NAMESPACE",
    "GIT_NOGLOB_PATHSPECS",
    "GIT_NO_REPLACE_OBJECTS",
    "GIT_OBJECT_DIRECTORY",
    "GIT_PREFIX",
    "GIT_QUARANTINE_PATH",
    "GIT_REPLACE_REF_BASE",
    "GIT_SHALLOW_FILE",
    "GIT_WORK_TREE",
];

/// Default non-interactive SSH command used when the user has not set `GIT_SSH_COMMAND`.
const DEFAULT_GIT_SSH_COMMAND: &str = "ssh -o BatchMode=yes -o ConnectTimeout=15";

pub(crate) const FNV1A_OFFSET_BASIS: u64 = 0xcbf2_9ce4_8422_2325;
const FNV1A_PRIME: u64 = 0x0100_0000_01b3;

pub(crate) fn fnv1a_update(mut hash: u64, bytes: &[u8]) -> u64 {
    for &b in bytes {
        hash ^= u64::from(b);
        hash = hash.wrapping_mul(FNV1A_PRIME);
    }
    hash
}

pub(crate) fn fnv1a64(bytes: &[u8]) -> u64 {
    fnv1a_update(FNV1A_OFFSET_BASIS, bytes)
}

/// Truncates a UTF-8 byte buffer to at most `max_bytes` and strips any incomplete trailing
/// multi-byte UTF-8 sequence left over from capping a raw byte stream mid-codepoint.
fn truncate_utf8_cap(bytes: &mut Vec<u8>, max_bytes: usize) {
    if bytes.len() > max_bytes {
        bytes.truncate(max_bytes);
    }
    trim_trailing_incomplete_utf8(bytes);
}

/// Drops an incomplete trailing UTF-8 sequence (1–3 bytes) at the end of `bytes`.
fn trim_trailing_incomplete_utf8(bytes: &mut Vec<u8>) {
    if bytes.is_empty() {
        return;
    }
    let len = bytes.len();
    let mut i = len;
    while i > 0 && len - i < 4 && (bytes[i - 1] & 0b1100_0000) == 0b1000_0000 {
        i -= 1;
    }
    if i == 0 {
        return;
    }
    let lead_idx = i - 1;
    let lead = bytes[lead_idx];
    let expected_len = if lead < 0x80 {
        1
    } else if (lead & 0b1110_0000) == 0b1100_0000 {
        2
    } else if (lead & 0b1111_0000) == 0b1110_0000 {
        3
    } else if (lead & 0b1111_1000) == 0b1111_0000 {
        4
    } else {
        return;
    };
    if len - lead_idx < expected_len {
        bytes.truncate(lead_idx);
    }
}

/// Returns the repository's canonical empty-tree object ID (works for both SHA-1 and SHA-256 repos).
pub(crate) fn empty_tree_oid(worktree_root: &Path, git_dir: &Path) -> CoreResult<String> {
    let out = GitCommand::in_repo(worktree_root)
        .anchored_git_dir(git_dir)
        .read_only()
        .args(["hash-object", "-t", "tree", "--stdin"])
        .stdin_bytes(Vec::new())
        .run_stdout_string()?;
    let oid = out.trim();
    if oid.is_empty() {
        return Err(CoreError::GitCommandFailed {
            command: "git hash-object -t tree --stdin".to_string(),
            exit_code: Some(1),
            stderr: "git hash-object returned empty OID".to_string(),
        });
    }
    Ok(oid.to_string())
}

/// Drains a reader in 8 KiB chunks while keeping at most `limit_bytes` in memory, updating a
/// streaming FNV-1a 64-bit hash over *all* bytes produced by the child so pipes never stall.
fn read_capped_with_fingerprint<R: Read>(
    reader: &mut R,
    limit_bytes: usize,
) -> (Vec<u8>, bool, u64, u64) {
    let mut buf = Vec::new();
    let mut truncated = false;
    let mut total_bytes: u64 = 0;
    let mut fingerprint = FNV1A_OFFSET_BASIS;
    let mut chunk = [0u8; 8192];

    loop {
        match reader.read(&mut chunk) {
            Ok(0) | Err(_) => break,
            Ok(n) => {
                let slice = &chunk[..n];
                total_bytes = total_bytes.saturating_add(n as u64);
                fingerprint = fnv1a_update(fingerprint, slice);
                if buf.len() < limit_bytes {
                    let remaining = limit_bytes - buf.len();
                    let take = n.min(remaining);
                    buf.extend_from_slice(&slice[..take]);
                    if take < n {
                        truncated = true;
                    }
                } else {
                    truncated = true;
                }
            }
        }
    }

    (buf, truncated, total_bytes, fingerprint)
}

/// Strips noisy `\r` progress carriage-return lines from stderr when formatting error messages.
fn clean_progress_stderr(raw: &[u8]) -> String {
    let lossy = String::from_utf8_lossy(raw);
    let mut kept = Vec::new();
    for line in lossy.split('\n') {
        // Keep only the last segment after `\r` on each line so progress overwrites don't spam errors.
        let tail = line.rsplit('\r').next().unwrap_or(line).trim();
        if !tail.is_empty() && parse_git_progress_line(tail).is_none() {
            kept.push(tail);
        }
    }
    if kept.is_empty() {
        lossy.trim().to_string()
    } else {
        kept.join("\n")
    }
}

/// Cooperative cancellation token for long-running Git operations (`clone`, `fetch`, `pull`, `push`).
#[derive(Debug, Clone, Default)]
pub struct CancellationToken {
    cancelled: Arc<AtomicBool>,
}

impl CancellationToken {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn cancel(&self) {
        self.cancelled.store(true, Ordering::Release);
    }

    pub fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::Acquire)
    }
}

/// High-level phase parsed from `git --progress` stderr lines.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ProgressPhase {
    Enumerating,
    Counting,
    Compressing,
    Receiving,
    Resolving,
    Writing,
    Unpacking,
    UpdatingFiles,
    Generic,
}

/// Parsed real-time progress snapshot from `git --progress` stderr output.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GitProgress {
    pub phase: ProgressPhase,
    pub percent: Option<u8>,
    pub message: String,
}

/// Parses a single `\r`- or `\n`-delimited stderr line emitted by `git --progress`.
pub fn parse_git_progress_line(raw: &str) -> Option<GitProgress> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }

    // Strip optional `remote:` prefix used by server-side pack phases.
    let body = trimmed
        .strip_prefix("remote:")
        .map_or(trimmed, str::trim_start);
    let lower = body.to_ascii_lowercase();

    let phase = if lower.starts_with("enumerating objects") {
        ProgressPhase::Enumerating
    } else if lower.starts_with("counting objects") {
        ProgressPhase::Counting
    } else if lower.starts_with("compressing objects") {
        ProgressPhase::Compressing
    } else if lower.starts_with("receiving objects") {
        ProgressPhase::Receiving
    } else if lower.starts_with("resolving deltas") {
        ProgressPhase::Resolving
    } else if lower.starts_with("writing objects") {
        ProgressPhase::Writing
    } else if lower.starts_with("unpacking objects") {
        ProgressPhase::Unpacking
    } else if lower.starts_with("updating files") || lower.starts_with("checking out files") {
        ProgressPhase::UpdatingFiles
    } else {
        ProgressPhase::Generic
    };

    let percent = extract_percent(body);
    if phase == ProgressPhase::Generic && percent.is_none() {
        return None;
    }

    Some(GitProgress {
        phase,
        percent,
        message: body.to_string(),
    })
}

fn extract_percent(line: &str) -> Option<u8> {
    let pct_idx = line.find('%')?;
    let prefix = line[..pct_idx].trim_end();
    let digits_start = prefix
        .as_bytes()
        .iter()
        .rposition(|b| !b.is_ascii_digit())
        .map_or(0, |idx| idx + 1);
    let num_str = &prefix[digits_start..];
    if num_str.is_empty() {
        return None;
    }
    num_str.parse::<u8>().ok().map(|v| v.min(100))
}

/// Raw output captured from a native `git` subprocess invocation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GitOutput {
    pub exit_code: Option<i32>,
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
}

impl GitOutput {
    pub const fn success(&self) -> bool {
        matches!(self.exit_code, Some(0))
    }

    pub fn stdout_lossy(&self) -> String {
        String::from_utf8_lossy(&self.stdout).into_owned()
    }

    pub fn stderr_lossy(&self) -> String {
        String::from_utf8_lossy(&self.stderr).into_owned()
    }
}

/// Memory-bounded output captured from [`GitCommand::output_capped`] or
/// [`GitCommand::run_stdout_capped`], including a full-stream FNV-1a fingerprint.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CappedGitOutput {
    pub exit_code: Option<i32>,
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
    pub stdout_truncated: bool,
    pub stdout_total_bytes: u64,
    pub stdout_fingerprint: u64,
}

impl CappedGitOutput {
    pub const fn success(&self) -> bool {
        matches!(self.exit_code, Some(0))
    }

    pub fn stdout_lossy(&self) -> String {
        String::from_utf8_lossy(&self.stdout).into_owned()
    }

    pub fn stderr_lossy(&self) -> String {
        String::from_utf8_lossy(&self.stderr).into_owned()
    }
}

#[derive(Debug, Clone)]
enum GitArg {
    /// Plain text/flag/ref argument passed verbatim without WSL path translation.
    Literal(OsString),
    /// Filesystem path argument translated to Linux/WSL form when targeting a WSL repository.
    Path(OsString),
}

impl GitArg {
    fn as_os_str(&self) -> &OsStr {
        match self {
            Self::Literal(raw) | Self::Path(raw) => raw.as_os_str(),
        }
    }
}

/// Hardened fluent builder for invoking the native system `git` binary.
///
/// Automatically enforces:
/// - Removal of 23 inherited `GIT_*` environment variables (preventing hook/shell leakage)
/// - `--no-pager -c color.ui=false` and Windows `-c core.longpaths=true`
/// - `GIT_LITERAL_PATHSPECS=1`, `GIT_NO_LAZY_FETCH=1`
/// - `GIT_TERMINAL_PROMPT=0`, `GIT_ASKPASS=""`, `SSH_ASKPASS=""`, `SSH_ASKPASS_REQUIRE=never`,
///   `GCM_INTERACTIVE=never`, default `GIT_SSH_COMMAND` with `BatchMode=yes` + `ConnectTimeout=15`
/// - `LC_ALL=C` / `LANG=C`
/// - `stdin(Stdio::null())` (unless [`Self::stdin_bytes`] is explicitly supplied)
/// - Windows `CREATE_NO_WINDOW` flag
/// - Windows verbatim `\\?\` prefix stripping on working directories
#[derive(Debug, Clone)]
pub struct GitCommand {
    target: ResolvedGitTarget,
    repo_dir: Option<PathBuf>,
    anchored_git_dir: Option<PathBuf>,
    read_only_locks: bool,
    network_timeouts: bool,
    literal_pathspecs: bool,
    args: Vec<GitArg>,
    extra_envs: Vec<(OsString, OsString)>,
    stdin_payload: Option<Vec<u8>>,
}

impl GitCommand {
    /// Creates a new `git` command routed for `repo_dir` (if provided).
    pub fn new(repo_dir: Option<&Path>) -> Self {
        let clean_dir = repo_dir.map(normalize_path_for_git);
        let target = resolve_git_target(clean_dir.as_deref());
        Self {
            target,
            repo_dir: clean_dir,
            anchored_git_dir: None,
            read_only_locks: false,
            network_timeouts: false,
            literal_pathspecs: true,
            args: Vec::new(),
            extra_envs: Vec::new(),
            stdin_payload: None,
        }
    }

    /// Creates a new `git` command anchored to a repository/worktree directory.
    pub fn in_repo(repo_dir: impl AsRef<Path>) -> Self {
        Self::new(Some(repo_dir.as_ref()))
    }

    /// Overrides the Git executable for this specific invocation.
    pub fn executable(mut self, executable: impl Into<PathBuf>) -> Self {
        let executable = executable.into();
        match &mut self.target {
            ResolvedGitTarget::Native(program) => *program = executable,
            ResolvedGitTarget::Wsl { program, .. } => {
                if executable
                    .to_str()
                    .is_some_and(|path| !path.contains(['\\', ':']))
                {
                    *program = executable;
                }
            }
        }
        self
    }

    /// Explicitly anchors Git to `git_dir` via `--git-dir` so Git never walks up into a parent
    /// repository if `.git` disappears.
    pub fn anchored_git_dir(mut self, git_dir: impl AsRef<Path>) -> Self {
        self.anchored_git_dir = Some(normalize_path_for_git(git_dir.as_ref()));
        self
    }

    /// Marks this invocation as read-only (`GIT_OPTIONAL_LOCKS=0`) so background refreshes never
    /// contend on `.git/index.lock`.
    pub const fn read_only(mut self) -> Self {
        self.read_only_locks = true;
        self
    }

    /// Applies HTTP low-speed transfer timeouts (`http.lowSpeedLimit=1000`,
    /// `http.lowSpeedTime=30`) for network commands (`fetch`, `pull`, `push`, `clone`, `ls-remote`).
    pub const fn network_timeouts(mut self) -> Self {
        self.network_timeouts = true;
        self
    }

    /// Disables `GIT_LITERAL_PATHSPECS=1` for commands such as `git stash push --include-untracked`
    /// whose internal `git clean` invocation relies on magic pathspecs (`:/`).
    pub const fn allow_magic_pathspecs(mut self) -> Self {
        self.literal_pathspecs = false;
        self
    }

    /// Appends a single literal CLI argument (never rewritten as a WSL path).
    pub fn arg(mut self, arg: impl AsRef<OsStr>) -> Self {
        self.args.push(GitArg::Literal(arg.as_ref().to_os_string()));
        self
    }

    /// Appends multiple literal CLI arguments (never rewritten as WSL paths).
    pub fn args<I, S>(mut self, args: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: AsRef<OsStr>,
    {
        for a in args {
            self.args.push(GitArg::Literal(a.as_ref().to_os_string()));
        }
        self
    }

    /// Appends a filesystem path argument, translating Windows/UNC paths to Linux form when
    /// executing inside WSL.
    pub fn path_arg(mut self, path: impl AsRef<Path>) -> Self {
        self.args
            .push(GitArg::Path(path.as_ref().as_os_str().to_os_string()));
        self
    }

    /// Appends multiple filesystem path arguments with WSL path translation.
    pub fn path_args<I, P>(mut self, paths: I) -> Self
    where
        I: IntoIterator<Item = P>,
        P: AsRef<Path>,
    {
        for p in paths {
            self.args
                .push(GitArg::Path(p.as_ref().as_os_str().to_os_string()));
        }
        self
    }

    /// Sets an additional environment variable on the child process.
    pub fn env(mut self, key: impl AsRef<OsStr>, value: impl AsRef<OsStr>) -> Self {
        self.extra_envs
            .push((key.as_ref().to_os_string(), value.as_ref().to_os_string()));
        self
    }

    /// Points `GIT_INDEX_FILE` to a scratch index path (used by atomic staging/patching).
    pub fn index_file(self, scratch_index: impl AsRef<Path>) -> Self {
        let clean = normalize_path_for_git(scratch_index.as_ref());
        self.env("GIT_INDEX_FILE", clean.as_os_str())
    }

    /// Feeds exact bytes to the subprocess `stdin` (then immediately closes `stdin` so Git never
    /// blocks waiting for EOF).
    pub fn stdin_bytes(mut self, bytes: impl Into<Vec<u8>>) -> Self {
        self.stdin_payload = Some(bytes.into());
        self
    }

    /// Builds the underlying hardened [`std::process::Command`].
    pub fn build_std_command(&self) -> Command {
        let (mut cmd, wsl) = match &self.target {
            ResolvedGitTarget::Native(program) => {
                let mut cmd = Command::new(program);
                if let Some(dir) = &self.repo_dir {
                    cmd.current_dir(dir);
                }
                cmd.env("PATH", enriched_path());
                (cmd, None)
            }
            ResolvedGitTarget::Wsl { location, program } => {
                (location.exec(program.as_os_str()), Some(location))
            }
        };
        let to_arg =
            |arg: &OsStr| wsl.map_or_else(|| arg.to_owned(), |location| location.linux_arg(arg));

        // Scrub inherited GIT_* environment variables before setting our explicit overrides.
        for var in INHERITED_GIT_ENV_VARS {
            cmd.env_remove(var);
        }

        // Global Git options (skip for bare top-level `--version` / `--help` invocations).
        let is_meta_flag = self
            .args
            .first()
            .and_then(|a| a.as_os_str().to_str())
            .is_some_and(|s| matches!(s, "--version" | "-v" | "--help" | "-h"));

        if !is_meta_flag {
            cmd.args(["--no-pager", "-c", "color.ui=false"]);
            #[cfg(windows)]
            if wsl.is_none() {
                cmd.args(["-c", "core.longpaths=true"]);
            }
            if self.network_timeouts {
                cmd.args([
                    "-c",
                    "http.lowSpeedLimit=1000",
                    "-c",
                    "http.lowSpeedTime=30",
                ]);
            }
            if let Some(git_dir) = &self.anchored_git_dir {
                cmd.arg("--git-dir").arg(to_arg(git_dir.as_os_str()));
                if let Some(work_tree) = &self.repo_dir {
                    cmd.arg("--work-tree").arg(to_arg(work_tree.as_os_str()));
                }
            }
        }
        cmd.args(self.args.iter().map(|arg| match arg {
            GitArg::Literal(raw) => raw.clone(),
            GitArg::Path(raw) => to_arg(raw),
        }));

        // Non-interactive and deterministic safety environment.
        if self.literal_pathspecs {
            cmd.env("GIT_LITERAL_PATHSPECS", "1");
        } else {
            cmd.env_remove("GIT_LITERAL_PATHSPECS");
        }
        cmd.env("GIT_NO_LAZY_FETCH", "1")
            .env("GIT_TERMINAL_PROMPT", "0")
            .env("GIT_ASKPASS", "")
            .env("SSH_ASKPASS", "")
            .env("SSH_ASKPASS_REQUIRE", "never")
            .env("GCM_INTERACTIVE", "never")
            .env("LC_ALL", "C")
            .env("LANG", "C");

        if self.read_only_locks {
            cmd.env("GIT_OPTIONAL_LOCKS", "0");
        }

        let has_explicit_ssh = self
            .extra_envs
            .iter()
            .any(|(k, _)| k.eq_ignore_ascii_case("GIT_SSH_COMMAND"));
        if !has_explicit_ssh && (wsl.is_some() || std::env::var_os("GIT_SSH_COMMAND").is_none()) {
            cmd.env("GIT_SSH_COMMAND", DEFAULT_GIT_SSH_COMMAND);
        }

        for (k, v) in &self.extra_envs {
            if wsl.is_some() && k.eq_ignore_ascii_case("GIT_INDEX_FILE") {
                cmd.env(k, to_arg(v));
            } else {
                cmd.env(k, v);
            }
        }
        if wsl.is_some() {
            // Forward the command's own overrides; inherited Windows Git configuration stays out.
            let entries = cmd
                .get_envs()
                .filter_map(|(key, value)| {
                    let name = key.to_str()?;
                    (value.is_some() && !matches!(name, "WSLENV" | "PATH" | "HOME"))
                        .then(|| format!("{name}/u"))
                })
                .collect::<Vec<_>>()
                .join(":");
            cmd.env("WSLENV", entries);
        }

        if self.stdin_payload.is_some() {
            cmd.stdin(Stdio::piped());
        } else {
            cmd.stdin(Stdio::null());
        }
        cmd.stdout(Stdio::piped()).stderr(Stdio::piped());
        configure_background_command(&mut cmd);
        cmd
    }

    /// Executes the command and returns raw [`GitOutput`] regardless of exit code.
    ///
    /// Uses scoped threads when `stdin_bytes` is provided so writing `stdin` and draining
    /// `stdout`/`stderr` happen concurrently and can never deadlock on full OS pipe buffers.
    pub fn output(&self) -> CoreResult<GitOutput> {
        let mut cmd = self.build_std_command();
        if let Some(payload) = &self.stdin_payload {
            let mut child = cmd.spawn().map_err(|e| self.map_spawn_error(&e))?;
            let stdin_pipe = child.stdin.take();
            let mut stdout_pipe = child.stdout.take();
            let mut stderr_pipe = child.stderr.take();

            let (stdout, stderr, stdin_err) = thread::scope(|scope| {
                let stdin_handle = scope.spawn(move || -> std::io::Result<()> {
                    if let Some(mut pipe) = stdin_pipe
                        && let Err(err) = pipe.write_all(payload)
                        && err.kind() != std::io::ErrorKind::BrokenPipe
                    {
                        return Err(err);
                    }
                    Ok(())
                });

                let stderr_handle = scope.spawn(move || -> Vec<u8> {
                    let mut buf = Vec::new();
                    if let Some(ref mut pipe) = stderr_pipe {
                        let _ = pipe.read_to_end(&mut buf);
                    }
                    buf
                });

                let mut stdout_buf = Vec::new();
                if let Some(ref mut pipe) = stdout_pipe {
                    let _ = pipe.read_to_end(&mut stdout_buf);
                }

                let stderr_buf = stderr_handle.join().unwrap_or_default();
                let stdin_res = stdin_handle.join().unwrap_or(Ok(()));
                (stdout_buf, stderr_buf, stdin_res)
            });

            let status = child
                .wait()
                .map_err(|e| CoreError::io("waiting for git subprocess", e))?;

            if status.success()
                && let Err(err) = stdin_err
            {
                return Err(CoreError::io("writing stdin to git subprocess", err));
            }

            Ok(GitOutput {
                exit_code: status.code(),
                stdout,
                stderr: self.normalize_stderr(stderr),
            })
        } else {
            let output = cmd.output().map_err(|e| self.map_spawn_error(&e))?;
            Ok(GitOutput {
                exit_code: output.status.code(),
                stdout: output.stdout,
                stderr: self.normalize_stderr(output.stderr),
            })
        }
    }

    /// Executes the command while bounding in-memory `stdout` to `stdout_limit_bytes` and
    /// `stderr` to [`DEFAULT_MAX_STDERR_BYTES`], computing a full-stream FNV-1a fingerprint over
    /// all stdout bytes without ever blocking pipes or OOM-ing on giant outputs.
    pub fn output_capped(&self, stdout_limit_bytes: usize) -> CoreResult<CappedGitOutput> {
        let mut cmd = self.build_std_command();
        let mut child = cmd.spawn().map_err(|e| self.map_spawn_error(&e))?;
        let stdin_pipe = child.stdin.take();
        let mut stdout_pipe = child.stdout.take();
        let mut stderr_pipe = child.stderr.take();
        let payload = self.stdin_payload.as_deref();

        let (stdout, stdout_truncated, stdout_total_bytes, stdout_fingerprint, stderr, stdin_err) =
            thread::scope(|scope| {
                let stdin_handle = payload.and_then(|bytes| {
                    stdin_pipe.map(|mut pipe| {
                        scope.spawn(move || -> std::io::Result<()> {
                            if let Err(err) = pipe.write_all(bytes)
                                && err.kind() != std::io::ErrorKind::BrokenPipe
                            {
                                return Err(err);
                            }
                            Ok(())
                        })
                    })
                });

                let stderr_handle = scope.spawn(move || -> Vec<u8> {
                    if let Some(ref mut pipe) = stderr_pipe {
                        let (mut buf, _, _, _) =
                            read_capped_with_fingerprint(pipe, DEFAULT_MAX_STDERR_BYTES);
                        truncate_utf8_cap(&mut buf, DEFAULT_MAX_STDERR_BYTES);
                        buf
                    } else {
                        Vec::new()
                    }
                });

                let (stdout_buf, truncated, total_bytes, fingerprint) =
                    if let Some(ref mut pipe) = stdout_pipe {
                        read_capped_with_fingerprint(pipe, stdout_limit_bytes)
                    } else {
                        (Vec::new(), false, 0, FNV1A_OFFSET_BASIS)
                    };

                let stderr_buf = stderr_handle.join().unwrap_or_default();
                let stdin_res = stdin_handle
                    .map_or(Ok(()), |handle| handle.join().unwrap_or(Ok(())));
                (
                    stdout_buf,
                    truncated,
                    total_bytes,
                    fingerprint,
                    stderr_buf,
                    stdin_res,
                )
            });

        let status = child
            .wait()
            .map_err(|e| CoreError::io("waiting for git subprocess", e))?;

        if status.success()
            && let Err(err) = stdin_err
        {
            return Err(CoreError::io("writing stdin to git subprocess", err));
        }

        Ok(CappedGitOutput {
            exit_code: status.code(),
            stdout,
            stderr: self.normalize_stderr(stderr),
            stdout_truncated,
            stdout_total_bytes,
            stdout_fingerprint,
        })
    }

    /// Runs the command with capped stdout/stderr, verifying exit code 0 and diagnosing Windows
    /// `MAX_PATH` failures.
    pub fn run_stdout_capped(&self, stdout_limit_bytes: usize) -> CoreResult<CappedGitOutput> {
        let out = self.output_capped(stdout_limit_bytes)?;
        if out.success() {
            return Ok(out);
        }

        let stderr = out.stderr_lossy();
        Err(self.map_failed_exit(out.exit_code, &stderr))
    }

    /// Executes the command and converts non-zero exits into structured [`CoreError`] values
    /// (including Windows `MAX_PATH` diagnosis).
    pub fn run_checked(&self) -> CoreResult<GitOutput> {
        let out = self.output()?;
        if out.success() {
            return Ok(out);
        }

        let stderr = out.stderr_lossy();
        Err(self.map_failed_exit(out.exit_code, &stderr))
    }

    /// Runs the command, verifies exit code 0, and returns `stdout` as UTF-8 (lossy).
    pub fn run_stdout_string(&self) -> CoreResult<String> {
        let out = self.run_checked()?;
        Ok(out.stdout_lossy())
    }

    /// Executes a long-running Git command (e.g., `clone`, `fetch`, `pull`, `push`) with
    /// real-time stderr progress parsing, bounded stdout/stderr memory, concurrent stdin writing,
    /// and cooperative cancellation via [`CancellationToken`].
    #[allow(clippy::too_many_lines)]
    pub fn run_with_progress<F>(
        &self,
        cancel: Option<&CancellationToken>,
        on_progress: F,
    ) -> CoreResult<GitOutput>
    where
        F: Fn(GitProgress) + Send + 'static,
    {
        if cancel.is_some_and(CancellationToken::is_cancelled) {
            return Err(CoreError::Cancelled {
                reason: format!("cancelled before launching `{}`", self.summary_label()),
            });
        }

        let mut cmd = self.build_std_command();
        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt;
            cmd.process_group(0);
        }
        let mut child = cmd.spawn().map_err(|e| self.map_spawn_error(&e))?;

        let stdin_worker = if let Some(payload) = self.stdin_payload.clone() {
            let stdin_pipe = child.stdin.take();
            let (tx, rx) = mpsc::sync_channel(1);
            let handle = thread::spawn(move || {
                if let Some(mut pipe) = stdin_pipe {
                    let _ = pipe.write_all(&payload);
                }
                let _ = tx.send(());
            });
            Some((handle, rx))
        } else {
            None
        };

        let mut stdout_pipe = child.stdout.take();
        let (stdout_tx, stdout_rx) = mpsc::sync_channel(1);
        let stdout_handle = thread::spawn(move || {
            let buf = if let Some(ref mut pipe) = stdout_pipe {
                let (buf, _, _, _) = read_capped_with_fingerprint(pipe, PROGRESS_MAX_STDOUT_BYTES);
                buf
            } else {
                Vec::new()
            };
            let _ = stdout_tx.send(buf);
        });

        let mut stderr_pipe = child.stderr.take();
        let (stderr_tx, stderr_rx) = mpsc::sync_channel(1);
        let stderr_handle = thread::spawn(move || {
            let mut collector = ProgressStderrCollector::new(DEFAULT_MAX_STDERR_BYTES);
            let mut last_emit: Option<Instant> = None;
            let mut last_phase: Option<ProgressPhase> = None;

            let mut emit = |progress: GitProgress| {
                let now = Instant::now();
                let phase_changed = last_phase != Some(progress.phase);
                let is_complete = progress.percent == Some(100);
                let elapsed_ok = last_emit.is_none_or(|prev| {
                    now.saturating_duration_since(prev) >= PROGRESS_THROTTLE_INTERVAL
                });
                if phase_changed || is_complete || elapsed_ok {
                    last_phase = Some(progress.phase);
                    last_emit = Some(now);
                    on_progress(progress);
                }
            };

            if let Some(ref mut pipe) = stderr_pipe {
                let mut chunk = [0u8; 4096];
                loop {
                    match pipe.read(&mut chunk) {
                        Ok(0) | Err(_) => break,
                        Ok(n) => {
                            collector.push_chunk(&chunk[..n], &mut emit);
                        }
                    }
                }
            }
            let captured = collector.finish(&on_progress);
            let _ = stderr_tx.send(captured);
        });

        let exit_status = loop {
            if cancel.is_some_and(CancellationToken::is_cancelled) {
                kill_process_tree(&mut child);
                let deadline = Instant::now() + CANCEL_IO_DRAIN_TIMEOUT;
                if let Some((handle, rx)) = stdin_worker {
                    wait_io_thread_bounded(&rx, handle, deadline);
                }
                wait_io_thread_bounded(&stdout_rx, stdout_handle, deadline);
                wait_io_thread_bounded(&stderr_rx, stderr_handle, deadline);
                return Err(CoreError::Cancelled {
                    reason: format!("user cancelled `{}`", self.summary_label()),
                });
            }

            match child
                .try_wait()
                .map_err(|e| CoreError::io("polling git subprocess", e))?
            {
                Some(status) => break status,
                None => thread::sleep(Duration::from_millis(20)),
            }
        };

        if let Some((handle, rx)) = stdin_worker {
            let _ = rx.recv();
            let _ = handle.join();
        }
        let stdout = stdout_rx.recv().unwrap_or_default();
        let _ = stdout_handle.join();
        let stderr = stderr_rx.recv().unwrap_or_default();
        let _ = stderr_handle.join();
        let out = GitOutput {
            exit_code: exit_status.code(),
            stdout,
            stderr: self.normalize_stderr(stderr),
        };

        if out.success() {
            return Ok(out);
        }

        let cleaned_stderr = clean_progress_stderr(&out.stderr);
        Err(self.map_failed_exit(out.exit_code, &cleaned_stderr))
    }

    fn map_failed_exit(&self, exit_code: Option<i32>, stderr: &str) -> CoreError {
        if let Some(max_path_err) = diagnose_windows_max_path(self.repo_dir.as_deref(), stderr) {
            return max_path_err;
        }
        CoreError::GitCommandFailed {
            command: self.summary_label(),
            exit_code,
            stderr: redact_sensitive_text(stderr.trim()),
        }
    }

    fn summary_label(&self) -> String {
        let args_joined: Vec<String> = self
            .args
            .iter()
            .take(4)
            .map(|a| redact_sensitive_text(&a.as_os_str().to_string_lossy()))
            .collect();
        if args_joined.is_empty() {
            "git".to_string()
        } else {
            format!("git {}", args_joined.join(" "))
        }
    }

    fn map_spawn_error(&self, err: &std::io::Error) -> CoreError {
        if err.kind() == std::io::ErrorKind::NotFound {
            CoreError::GitNotFound {
                executable: match &self.target {
                    ResolvedGitTarget::Native(program) => program.display().to_string(),
                    ResolvedGitTarget::Wsl { location, program } => {
                        format!("wsl.exe ({}, {})", location.distro, program.display())
                    }
                },
                detail: err.to_string(),
            }
        } else {
            CoreError::Io {
                context: format!("spawning `{}`", self.summary_label()),
                source: std::io::Error::new(err.kind(), err.to_string()),
            }
        }
    }

    fn normalize_stderr(&self, stderr: Vec<u8>) -> Vec<u8> {
        match self.target {
            ResolvedGitTarget::Wsl { .. } => crate::wsl::normalize_diagnostic(stderr),
            ResolvedGitTarget::Native(_) => stderr,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn configures_hardened_non_interactive_env() {
        let cmd = GitCommand::new(None)
            .read_only()
            .network_timeouts()
            .arg("status")
            .build_std_command();
        let envs: Vec<(String, Option<String>)> = cmd
            .get_envs()
            .map(|(k, v)| {
                (
                    k.to_string_lossy().into_owned(),
                    v.map(|val| val.to_string_lossy().into_owned()),
                )
            })
            .collect();

        assert!(envs.contains(&("GIT_TERMINAL_PROMPT".to_string(), Some("0".to_string()))));
        assert!(envs.contains(&("GIT_ASKPASS".to_string(), Some(String::new()))));
        assert!(envs.contains(&("SSH_ASKPASS_REQUIRE".to_string(), Some("never".to_string()))));
        assert!(envs.contains(&("LC_ALL".to_string(), Some("C".to_string()))));
        assert!(envs.contains(&("GIT_LITERAL_PATHSPECS".to_string(), Some("1".to_string()))));
        assert!(envs.contains(&("GIT_NO_LAZY_FETCH".to_string(), Some("1".to_string()))));
        assert!(envs.contains(&("GIT_OPTIONAL_LOCKS".to_string(), Some("0".to_string()))));
        // Verify inherited GIT_DIR / GIT_INDEX_FILE are scrubbed (`None`)
        assert!(envs.contains(&("GIT_DIR".to_string(), None)));
        assert!(envs.contains(&("GIT_INDEX_FILE".to_string(), None)));

        let args: Vec<String> = cmd
            .get_args()
            .map(|a| a.to_string_lossy().into_owned())
            .collect();
        assert!(args.contains(&"--no-pager".to_string()));
        assert!(args.contains(&"color.ui=false".to_string()));
        assert!(args.contains(&"http.lowSpeedLimit=1000".to_string()));
        assert!(args.contains(&"http.lowSpeedTime=30".to_string()));
    }

    #[test]
    fn executes_git_version_cleanly() {
        let out = GitCommand::new(None)
            .arg("--version")
            .run_stdout_string()
            .expect("git --version");
        assert!(out.starts_with("git version "));
    }

    #[test]
    fn supports_large_stdin_bytes_without_pipe_deadlock() {
        let payload = "hello gitrust pipe safety line\n".repeat(10_000);
        let oid = GitCommand::new(None)
            .args(["hash-object", "--stdin"])
            .stdin_bytes(payload)
            .run_stdout_string()
            .expect("git hash-object --stdin large payload");
        assert_eq!(oid.trim().len(), 40);
    }

    #[test]
    fn caps_stdout_while_computing_full_stream_fingerprint() {
        let full = GitCommand::new(None)
            .arg("--version")
            .run_checked()
            .expect("git --version");
        let capped = GitCommand::new(None)
            .arg("--version")
            .run_stdout_capped(5)
            .expect("capped git --version");
        assert!(capped.stdout_truncated);
        assert_eq!(capped.stdout.len(), 5);
        assert_eq!(capped.stdout_total_bytes, full.stdout.len() as u64);
        assert_eq!(
            capped.stdout_fingerprint,
            crate::staging::fingerprint_bytes(&full.stdout)
        );
    }

    #[test]
    fn extract_percent_and_progress_parser_handle_non_ascii_without_utf8_panic() {
        assert_eq!(extract_percent("dosyaş%20"), None);
        assert_eq!(extract_percent("işlemü%"), None);
        assert_eq!(extract_percent("aü50%"), Some(50));
        assert_eq!(extract_percent("Türkçe çıktı: 87% (7/8)"), Some(87));
        assert_eq!(extract_percent("🚀100%"), Some(100));
        assert_eq!(extract_percent("Receiving objects: 120%"), Some(100));

        assert!(parse_git_progress_line("dosyaş%20").is_none());
        let parsed = parse_git_progress_line("remote: Türkçe hook: 42%").expect("progress");
        assert_eq!(parsed.percent, Some(42));

        let cleaned = clean_progress_stderr(
            "remote: Counting objects: 100%\nfatal: dosyaş%20 bulunamadı\n".as_bytes(),
        );
        assert_eq!(cleaned, "fatal: dosyaş%20 bulunamadı");
    }

    #[test]
    fn progress_stderr_collector_retains_tail_fatal_after_large_progress_stream() {
        // 1. Over 100 KiB of `\r` progress lines followed by a late `fatal:` error must keep the error.
        let mut collector = ProgressStderrCollector::new(DEFAULT_MAX_STDERR_BYTES);
        let mut progress_count = 0usize;
        let progress_chunk =
            "Receiving objects:  50% (1000/2000), 12.00 MiB | 4.00 MiB/s\r".repeat(2000);
        assert!(progress_chunk.len() > DEFAULT_MAX_STDERR_BYTES);
        collector.push_chunk(progress_chunk.as_bytes(), |_| progress_count += 1);
        collector.push_chunk(b"fatal: early EOF\nfatal: index-pack failed\n", |_| {
            progress_count += 1;
        });
        assert!(progress_count > 1000);
        let captured = collector.finish(|_| {});
        let cleaned = clean_progress_stderr(&captured);
        assert!(
            cleaned.contains("fatal: early EOF") && cleaned.contains("fatal: index-pack failed"),
            "late fatal lines were lost: {cleaned}"
        );

        // 2. Over 100 KiB of non-progress lines must keep the *tail* (final 64 KiB) with valid UTF-8.
        let mut noisy = ProgressStderrCollector::new(DEFAULT_MAX_STDERR_BYTES);
        let warning_line = "remote: uyarı satırı — detaylı günlük kaydı\n";
        let repeated = warning_line.repeat(2500);
        assert!(repeated.len() > DEFAULT_MAX_STDERR_BYTES);
        noisy.push_chunk(repeated.as_bytes(), |_| {});
        noisy.push_chunk(b"fatal: pre-receive hook declined\n", |_| {});
        let tail_bytes = noisy.finish(|_| {});
        assert!(tail_bytes.len() <= DEFAULT_MAX_STDERR_BYTES);
        let tail_text = std::str::from_utf8(&tail_bytes).expect("tail must be valid UTF-8");
        assert!(
            tail_text.ends_with("fatal: pre-receive hook declined\n"),
            "tail lost final fatal error: {}",
            &tail_text[tail_text.len().saturating_sub(120)..]
        );
    }

    #[test]
    fn run_with_progress_cancel_kills_process_tree_without_hanging() {
        let cancel = CancellationToken::new();
        let cancel_trigger = cancel.clone();
        let trigger_thread = thread::spawn(move || {
            thread::sleep(Duration::from_millis(150));
            cancel_trigger.cancel();
        });

        // Spawn a Git shell alias that launches a child `sleep 20` holding inherited stdio pipes.
        let started = Instant::now();
        let res = GitCommand::new(None)
            .args(["-c", "alias.hangtest=!sh -c 'sleep 20'", "hangtest"])
            .run_with_progress(Some(&cancel), |_| {});
        let elapsed = started.elapsed();
        let _ = trigger_thread.join();

        assert!(
            matches!(res, Err(CoreError::Cancelled { .. })),
            "expected Cancelled error, got {res:?}"
        );
        assert!(
            elapsed < Duration::from_secs(5),
            "cancellation hung waiting on descendant process ({elapsed:?})"
        );
    }

    #[cfg(windows)]
    #[test]
    fn wsl_git_command_only_translates_explicit_path_args_not_literal_messages() {
        let cmd = GitCommand::in_repo(r"\\wsl.localhost\Ubuntu\home\dev\repo")
            .args(["commit", "-m", r"C:\Users\dev\notes.txt fixed"])
            .path_arg(r"C:\Users\dev\patch.diff")
            .path_arg(r"\\wsl.localhost\Ubuntu\home\dev\wt2")
            .build_std_command();
        let args: Vec<String> = cmd
            .get_args()
            .map(|a| a.to_string_lossy().into_owned())
            .collect();
        assert!(
            args.iter().any(|a| a == r"C:\Users\dev\notes.txt fixed"),
            "literal commit message must not be rewritten to /mnt/c: {args:?}"
        );
        assert!(
            args.iter().any(|a| a == "/mnt/c/Users/dev/patch.diff"),
            "explicit Windows path_arg must be translated for WSL: {args:?}"
        );
        assert!(
            args.iter().any(|a| a == "/home/dev/wt2"),
            "explicit WSL UNC path_arg must be translated for WSL: {args:?}"
        );
    }

    #[test]
    fn truncate_utf8_cap_strips_incomplete_trailing_multibyte_sequences() {
        // 2-byte UTF-8 (`é` = C3 A9) cut at exact cap boundary (len == max_bytes).
        let mut two = vec![b'a', 0xC3];
        truncate_utf8_cap(&mut two, 2);
        assert_eq!(two, b"a");

        // 3-byte UTF-8 (`€` = E2 82 AC) cut after 2 bytes at exact cap.
        let mut three = vec![b'a', 0xE2, 0x82];
        truncate_utf8_cap(&mut three, 3);
        assert_eq!(three, b"a");

        // 4-byte UTF-8 (`😀` = F0 9F 98 80) cut over cap.
        let mut four = "a😀b".as_bytes().to_vec();
        truncate_utf8_cap(&mut four, 4);
        assert_eq!(four, b"a");

        // Complete UTF-8 at exact cap must remain untouched.
        let mut ok = "a€".as_bytes().to_vec();
        truncate_utf8_cap(&mut ok, 4);
        assert_eq!(ok, "a€".as_bytes());
    }
}
