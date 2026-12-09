//! Hardened native Git CLI runner that never hangs on terminal prompts or flashes Windows
//! console windows.

use std::ffi::{OsStr, OsString};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::Duration;

use crate::error::{CoreError, CoreResult};
use crate::git_env::resolve_git_executable;
use crate::platform::{
    configure_background_command, diagnose_windows_max_path, normalize_path_for_git,
};
use crate::security::redact_sensitive_text;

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
        .rfind(|c: char| !c.is_ascii_digit())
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

/// Hardened fluent builder for invoking the native system `git` binary.
///
/// Automatically enforces:
/// - `GIT_TERMINAL_PROMPT=0`
/// - `GIT_ASKPASS=""`
/// - `SSH_ASKPASS=""`
/// - `SSH_ASKPASS_REQUIRE=never`
/// - `GCM_INTERACTIVE=never`
/// - `LC_ALL=C` / `LANG=C`
/// - `stdin(Stdio::null())` (unless [`Self::stdin_bytes`] is explicitly supplied)
/// - Windows `CREATE_NO_WINDOW` flag
/// - Windows verbatim `\\?\` prefix stripping on working directories
#[derive(Debug, Clone)]
pub struct GitCommand {
    executable: PathBuf,
    repo_dir: Option<PathBuf>,
    args: Vec<OsString>,
    extra_envs: Vec<(OsString, OsString)>,
    stdin_payload: Option<Vec<u8>>,
}

impl GitCommand {
    /// Creates a new `git` command routed for `repo_dir` (if provided).
    pub fn new(repo_dir: Option<&Path>) -> Self {
        let clean_dir = repo_dir.map(normalize_path_for_git);
        let executable = resolve_git_executable(clean_dir.as_deref());
        Self {
            executable,
            repo_dir: clean_dir,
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
        self.executable = executable.into();
        self
    }

    /// Appends a single CLI argument.
    pub fn arg(mut self, arg: impl AsRef<OsStr>) -> Self {
        self.args.push(arg.as_ref().to_os_string());
        self
    }

    /// Appends multiple CLI arguments.
    pub fn args<I, S>(mut self, args: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: AsRef<OsStr>,
    {
        for a in args {
            self.args.push(a.as_ref().to_os_string());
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
        let mut cmd = Command::new(&self.executable);
        if let Some(dir) = &self.repo_dir {
            cmd.current_dir(dir);
        }
        cmd.args(&self.args);

        // Non-interactive safety environment
        cmd.env("GIT_TERMINAL_PROMPT", "0")
            .env("GIT_ASKPASS", "")
            .env("SSH_ASKPASS", "")
            .env("SSH_ASKPASS_REQUIRE", "never")
            .env("GCM_INTERACTIVE", "never")
            .env("LC_ALL", "C")
            .env("LANG", "C");

        for (k, v) in &self.extra_envs {
            cmd.env(k, v);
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
    pub fn output(&self) -> CoreResult<GitOutput> {
        let mut cmd = self.build_std_command();
        let output = if let Some(payload) = &self.stdin_payload {
            let mut child = cmd.spawn().map_err(|e| self.map_spawn_error(&e))?;
            if let Some(mut stdin) = child.stdin.take() {
                stdin
                    .write_all(payload)
                    .map_err(|e| CoreError::io("writing stdin to git subprocess", e))?;
            }
            child
                .wait_with_output()
                .map_err(|e| CoreError::io("waiting for git subprocess", e))?
        } else {
            cmd.output().map_err(|e| self.map_spawn_error(&e))?
        };

        Ok(GitOutput {
            exit_code: output.status.code(),
            stdout: output.stdout,
            stderr: output.stderr,
        })
    }

    /// Executes the command and converts non-zero exits into structured [`CoreError`] values
    /// (including Windows `MAX_PATH` diagnosis).
    pub fn run_checked(&self) -> CoreResult<GitOutput> {
        let out = self.output()?;
        if out.success() {
            return Ok(out);
        }

        let stderr = out.stderr_lossy();
        if let Some(max_path_err) = diagnose_windows_max_path(self.repo_dir.as_deref(), &stderr) {
            return Err(max_path_err);
        }

        Err(CoreError::GitCommandFailed {
            command: self.summary_label(),
            exit_code: out.exit_code,
            stderr: redact_sensitive_text(stderr.trim()),
        })
    }

    /// Runs the command, verifies exit code 0, and returns `stdout` as UTF-8 (lossy).
    pub fn run_stdout_string(&self) -> CoreResult<String> {
        let out = self.run_checked()?;
        Ok(out.stdout_lossy())
    }

    /// Executes a long-running Git command (e.g., `clone`, `fetch`, `pull`, `push`) with
    /// real-time stderr progress parsing and cooperative cancellation via [`CancellationToken`].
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
        let mut child = cmd.spawn().map_err(|e| self.map_spawn_error(&e))?;

        if let Some(payload) = &self.stdin_payload
            && let Some(mut stdin) = child.stdin.take()
        {
            stdin
                .write_all(payload)
                .map_err(|e| CoreError::io("writing stdin to git subprocess", e))?;
        }

        let mut stdout_pipe = child.stdout.take();
        let stdout_handle = thread::spawn(move || {
            let mut buf = Vec::new();
            if let Some(ref mut pipe) = stdout_pipe {
                let _ = pipe.read_to_end(&mut buf);
            }
            buf
        });

        let mut stderr_pipe = child.stderr.take();
        let stderr_handle = thread::spawn(move || {
            let mut full = Vec::new();
            let mut line_buf = Vec::new();
            if let Some(ref mut pipe) = stderr_pipe {
                let mut chunk = [0u8; 512];
                loop {
                    match pipe.read(&mut chunk) {
                        Ok(0) | Err(_) => break,
                        Ok(n) => {
                            let slice = &chunk[..n];
                            full.extend_from_slice(slice);
                            for &b in slice {
                                if b == b'\r' || b == b'\n' {
                                    if !line_buf.is_empty() {
                                        let text = String::from_utf8_lossy(&line_buf);
                                        if let Some(progress) = parse_git_progress_line(&text) {
                                            on_progress(progress);
                                        }
                                        line_buf.clear();
                                    }
                                } else {
                                    line_buf.push(b);
                                }
                            }
                        }
                    }
                }
                if !line_buf.is_empty() {
                    let text = String::from_utf8_lossy(&line_buf);
                    if let Some(progress) = parse_git_progress_line(&text) {
                        on_progress(progress);
                    }
                }
            }
            full
        });

        let exit_status = loop {
            if cancel.is_some_and(CancellationToken::is_cancelled) {
                let _ = child.kill();
                let _ = child.wait();
                let _ = stdout_handle.join();
                let _ = stderr_handle.join();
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

        let stdout = stdout_handle.join().unwrap_or_default();
        let stderr = stderr_handle.join().unwrap_or_default();
        let out = GitOutput {
            exit_code: exit_status.code(),
            stdout,
            stderr,
        };

        if out.success() {
            return Ok(out);
        }

        let stderr_str = out.stderr_lossy();
        if let Some(max_path_err) = diagnose_windows_max_path(self.repo_dir.as_deref(), &stderr_str)
        {
            return Err(max_path_err);
        }

        Err(CoreError::GitCommandFailed {
            command: self.summary_label(),
            exit_code: out.exit_code,
            stderr: redact_sensitive_text(stderr_str.trim()),
        })
    }

    fn summary_label(&self) -> String {
        let args_joined: Vec<String> = self
            .args
            .iter()
            .take(4)
            .map(|a| redact_sensitive_text(&a.to_string_lossy()))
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
                executable: self.executable.display().to_string(),
                detail: err.to_string(),
            }
        } else {
            CoreError::Io {
                context: format!("spawning `{}`", self.summary_label()),
                source: std::io::Error::new(err.kind(), err.to_string()),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn configures_hardened_non_interactive_env() {
        let cmd = GitCommand::new(None).arg("--version").build_std_command();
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
    fn supports_stdin_bytes_for_hash_object() {
        let oid = GitCommand::new(None)
            .args(["hash-object", "--stdin"])
            .stdin_bytes("hello gitrust\n")
            .run_stdout_string()
            .expect("git hash-object --stdin");
        assert_eq!(oid.trim().len(), 40);
    }
}
