//! Unified error & result model separating user-facing localized messages from technical details.

use std::path::PathBuf;

use thiserror::Error;

use crate::i18n::{Locale, active_locale};
use crate::security::redact_sensitive_text;

/// Standard result alias across `gitrust-core`.
pub type CoreResult<T> = Result<T, CoreError>;

/// High-level error classification for UI badges, retries, and diagnostics.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ErrorKind {
    GitNotFound,
    GitVersionUnsupported,
    GitCommandFailed,
    WindowsPathTooLong,
    NotAGitRepository,
    PathNotFound,
    InvalidInput,
    Io,
    Persistence,
    Serialization,
    Runtime,
    StaleOwnership,
    Cancelled,
    Auth,
    Network,
}

/// Unified domain error type for `gitrust-core`.
#[derive(Debug, Error)]
pub enum CoreError {
    /// Git executable could not be found or spawned.
    #[error("git executable not found or failed to launch ({executable}): {detail}")]
    GitNotFound { executable: String, detail: String },

    /// Installed Git version is older than the required baseline.
    #[error("unsupported git version {found}; minimum required is {minimum}")]
    GitVersionUnsupported { found: String, minimum: String },

    /// Git exited with a non-zero status code.
    #[error("git command `{command}` failed (exit code {exit_code:?}): {stderr}")]
    GitCommandFailed {
        command: String,
        exit_code: Option<i32>,
        stderr: String,
    },

    /// Windows `MAX_PATH` (260-char) limitation encountered during a Git or filesystem operation.
    #[error("Windows MAX_PATH limit encountered for path `{path:?}`: {detail}")]
    WindowsPathTooLong {
        path: Option<PathBuf>,
        detail: String,
    },

    /// Target directory is not inside a Git repository or worktree.
    #[error("path is not a git repository: {path}")]
    NotAGitRepository { path: PathBuf },

    /// Target file or directory does not exist on disk.
    #[error("path does not exist: {path}")]
    PathNotFound { path: PathBuf },

    /// Caller provided invalid arguments or configuration.
    #[error("invalid input: {detail}")]
    InvalidInput { detail: String },

    /// Filesystem or OS process I/O error.
    #[error("I/O error during {context}: {source}")]
    Io {
        context: String,
        #[source]
        source: std::io::Error,
    },

    /// Embedded SQLite registry error.
    #[error("registry persistence error ({context}): {detail}")]
    Persistence { context: String, detail: String },

    /// TOML/JSON/config serialization or deserialization failure.
    #[error("serialization error ({context}): {detail}")]
    Serialization { context: String, detail: String },

    /// Background worker pool or channel failure.
    #[error("runtime error ({context}): {detail}")]
    Runtime { context: String, detail: String },

    /// Async task completed for a superseded repository/worktree generation.
    #[error("stale ownership token (expected generation {expected}, got {actual})")]
    StaleOwnership { expected: u64, actual: u64 },

    /// Operation was explicitly cancelled or deduplicated.
    #[error("operation cancelled: {reason}")]
    Cancelled { reason: String },

    /// GitHub / remote authentication or credential vault error.
    #[error("authentication error: {detail}")]
    Auth { detail: String },

    /// HTTP / GitHub REST API network or server error.
    #[error("network/API error (status {status:?}): {detail}")]
    Network { status: Option<u16>, detail: String },
}

impl CoreError {
    /// Convenience constructor for I/O errors with an operation context.
    pub fn io(context: impl Into<String>, source: std::io::Error) -> Self {
        Self::Io {
            context: context.into(),
            source,
        }
    }

    /// Convenience constructor for SQLite/persistence errors.
    pub fn persistence(context: impl Into<String>, detail: impl Into<String>) -> Self {
        Self::Persistence {
            context: context.into(),
            detail: detail.into(),
        }
    }

    /// Convenience constructor for invalid input errors.
    pub fn invalid_input(detail: impl Into<String>) -> Self {
        Self::InvalidInput {
            detail: detail.into(),
        }
    }

    /// Convenience constructor for authentication / credential vault errors.
    pub fn auth(detail: impl Into<String>) -> Self {
        Self::Auth {
            detail: detail.into(),
        }
    }

    /// Convenience constructor for HTTP / GitHub API errors.
    pub fn network(status: Option<u16>, detail: impl Into<String>) -> Self {
        Self::Network {
            status,
            detail: detail.into(),
        }
    }

    /// Returns the coarse [`ErrorKind`] of this error.
    pub const fn kind(&self) -> ErrorKind {
        match self {
            Self::GitNotFound { .. } => ErrorKind::GitNotFound,
            Self::GitVersionUnsupported { .. } => ErrorKind::GitVersionUnsupported,
            Self::GitCommandFailed { .. } => ErrorKind::GitCommandFailed,
            Self::WindowsPathTooLong { .. } => ErrorKind::WindowsPathTooLong,
            Self::NotAGitRepository { .. } => ErrorKind::NotAGitRepository,
            Self::PathNotFound { .. } => ErrorKind::PathNotFound,
            Self::InvalidInput { .. } => ErrorKind::InvalidInput,
            Self::Io { .. } => ErrorKind::Io,
            Self::Persistence { .. } => ErrorKind::Persistence,
            Self::Serialization { .. } => ErrorKind::Serialization,
            Self::Runtime { .. } => ErrorKind::Runtime,
            Self::StaleOwnership { .. } => ErrorKind::StaleOwnership,
            Self::Cancelled { .. } => ErrorKind::Cancelled,
            Self::Auth { .. } => ErrorKind::Auth,
            Self::Network { .. } => ErrorKind::Network,
        }
    }

    /// Returns a human-friendly, localized message for the currently active locale.
    pub fn user_message_active(&self) -> String {
        self.user_message(active_locale())
    }

    /// Returns a human-friendly, localized message suitable for toasts, banners, and dialogs.
    #[allow(clippy::too_many_lines)]
    pub fn user_message(&self, locale: Locale) -> String {
        match (self, locale) {
            (Self::GitNotFound { executable, .. }, Locale::Tr) => format!(
                "Git çalıştırılabilir dosyası bulunamadı (`{executable}`). Lütfen Git'in kurulu olduğundan veya Ayarlar'dan doğru yolun seçildiğinden emin olun."
            ),
            (Self::GitNotFound { executable, .. }, Locale::En) => format!(
                "Could not find or launch Git (`{executable}`). Please verify Git is installed or set a valid path in Settings."
            ),

            (Self::GitVersionUnsupported { found, minimum }, Locale::Tr) => format!(
                "Kurulu Git sürümü ({found}) desteklenmiyor. GitRust en az Git {minimum} gerektirir; lütfen Git'i güncelleyin."
            ),
            (Self::GitVersionUnsupported { found, minimum }, Locale::En) => format!(
                "Installed Git version ({found}) is too old. GitRust requires at least Git {minimum}; please update Git."
            ),

            (Self::GitCommandFailed { command, stderr, .. }, Locale::Tr) => {
                let safe_cmd = redact_sensitive_text(command);
                let safe_err = redact_sensitive_text(stderr);
                let headline = extract_git_error_headline(&safe_err);
                if headline.is_empty() {
                    format!("Git komutu başarısız oldu (`{safe_cmd}`).")
                } else {
                    format!("Git komutu başarısız oldu (`{safe_cmd}`): {headline}")
                }
            }
            (Self::GitCommandFailed { command, stderr, .. }, Locale::En) => {
                let safe_cmd = redact_sensitive_text(command);
                let safe_err = redact_sensitive_text(stderr);
                let headline = extract_git_error_headline(&safe_err);
                if headline.is_empty() {
                    format!("Git command failed (`{safe_cmd}`).")
                } else {
                    format!("Git command failed (`{safe_cmd}`): {headline}")
                }
            }

            (Self::WindowsPathTooLong { .. }, Locale::Tr) => {
                "Windows 260 karakterlik yol sınırı (MAX_PATH) aşıldı. Çözüm için `git config --global core.longpaths true` komutunu çalıştırın veya depoyu daha kısa bir klasör yoluna taşıyın.".to_string()
            }
            (Self::WindowsPathTooLong { .. }, Locale::En) => {
                "Windows 260-character path limit (MAX_PATH) was exceeded. Run `git config --global core.longpaths true` or move the repository to a shorter folder path.".to_string()
            }

            (Self::NotAGitRepository { path }, Locale::Tr) => {
                format!("Seçilen klasör geçerli bir Git deposu değil: {}", path.display())
            }
            (Self::NotAGitRepository { path }, Locale::En) => {
                format!("The selected folder is not a valid Git repository: {}", path.display())
            }

            (Self::PathNotFound { path }, Locale::Tr) => {
                format!("Belirtilen yol diskte bulunamadı: {}", path.display())
            }
            (Self::PathNotFound { path }, Locale::En) => {
                format!("The specified path does not exist on disk: {}", path.display())
            }

            (Self::InvalidInput { detail }, Locale::Tr) => {
                format!(
                    "Geçersiz giriş veya yapılandırma: {}",
                    redact_sensitive_text(detail)
                )
            }
            (Self::InvalidInput { detail }, Locale::En) => {
                format!(
                    "Invalid input or configuration: {}",
                    redact_sensitive_text(detail)
                )
            }

            (Self::Io { context, .. }, Locale::Tr) => {
                format!("Dosya veya sistem işlemi sırasında hata oluştu ({context}).")
            }
            (Self::Io { context, .. }, Locale::En) => {
                format!("A filesystem or OS error occurred ({context}).")
            }

            (Self::Persistence { context, .. }, Locale::Tr) => {
                format!("Yerel veritabanı işlemi başarısız oldu ({context}).")
            }
            (Self::Persistence { context, .. }, Locale::En) => {
                format!("Local database operation failed ({context}).")
            }

            (Self::Serialization { context, .. }, Locale::Tr) => {
                format!("Ayar veya veri dosyası okunamadı/yazılamadı ({context}).")
            }
            (Self::Serialization { context, .. }, Locale::En) => {
                format!("Could not read or save configuration data ({context}).")
            }

            (Self::Runtime { context, .. }, Locale::Tr) => {
                format!("Arka plan görev yürütücüsü hatası ({context}).")
            }
            (Self::Runtime { context, .. }, Locale::En) => {
                format!("Background task runtime error ({context}).")
            }

            (Self::StaleOwnership { .. }, Locale::Tr) => {
                "Aktif depo veya dal değiştiği için önceki arka plan sonucu yok sayıldı.".to_string()
            }
            (Self::StaleOwnership { .. }, Locale::En) => {
                "Background result was discarded because the active repository or branch changed.".to_string()
            }

            (Self::Cancelled { .. }, Locale::Tr) => "İşlem iptal edildi.".to_string(),
            (Self::Cancelled { .. }, Locale::En) => "Operation was cancelled.".to_string(),

            (Self::Auth { detail }, Locale::Tr) => {
                format!(
                    "GitHub kimlik doğrulama veya kasa hatası: {}",
                    redact_sensitive_text(detail)
                )
            }
            (Self::Auth { detail }, Locale::En) => {
                format!(
                    "GitHub authentication or credential vault error: {}",
                    redact_sensitive_text(detail)
                )
            }

            (Self::Network { status: Some(code), detail }, Locale::Tr) => {
                format!(
                    "Ağ isteği başarısız oldu (HTTP {code}): {}",
                    redact_sensitive_text(detail)
                )
            }
            (Self::Network { status: Some(code), detail }, Locale::En) => {
                format!(
                    "Network request failed (HTTP {code}): {}",
                    redact_sensitive_text(detail)
                )
            }
            (Self::Network { status: None, detail }, Locale::Tr) => {
                format!(
                    "Ağ bağlantı hatası: {}",
                    redact_sensitive_text(detail)
                )
            }
            (Self::Network { status: None, detail }, Locale::En) => {
                format!(
                    "Network connection error: {}",
                    redact_sensitive_text(detail)
                )
            }
        }
    }

    /// Returns full diagnostic/technical details for logs and expandable error drawers, with all
    /// embedded credentials, tokens, and query parameters redacted.
    pub fn technical_detail(&self) -> String {
        redact_sensitive_text(&self.to_string())
    }
}

/// Selects the most informative diagnostic line from Git `stderr`.
///
/// Prefers the first `fatal:` or `error:` line (and then rejected ref-update lines like `! [...]`)
/// over informational headers such as `To https://...` or `From https://...`, falling back to
/// the first non-empty line.
fn extract_git_error_headline(stderr: &str) -> &str {
    let mut first_non_empty: Option<&str> = None;
    let mut first_rejected: Option<&str> = None;

    for raw in stderr.lines() {
        let line = raw.trim();
        if line.is_empty() {
            continue;
        }
        if first_non_empty.is_none() {
            first_non_empty = Some(line);
        }
        let lower = line.to_ascii_lowercase();
        if lower.starts_with("fatal:")
            || lower.starts_with("error:")
            || lower.contains("fatal: ")
            || lower.contains("error: ")
        {
            return line;
        }
        if first_rejected.is_none()
            && (line.starts_with("! [")
                || lower.contains("[rejected]")
                || lower.contains("[remote rejected]"))
        {
            first_rejected = Some(line);
        }
    }

    first_rejected.or(first_non_empty).unwrap_or("")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn separates_user_message_from_technical_detail() {
        let err = CoreError::WindowsPathTooLong {
            path: Some(PathBuf::from(r"C:\very\long\path")),
            detail: "error: unable to create file: Filename too long".to_string(),
        };

        assert_eq!(err.kind(), ErrorKind::WindowsPathTooLong);
        assert!(err.user_message(Locale::Tr).contains("core.longpaths true"));
        assert!(err.user_message(Locale::En).contains("core.longpaths true"));
        assert!(err.technical_detail().contains("Filename too long"));
    }

    #[test]
    fn git_command_failed_picks_fatal_line_and_invalid_input_redacts_secrets() {
        let push_err = CoreError::GitCommandFailed {
            command: "git push origin main".to_string(),
            exit_code: Some(1),
            stderr: "To https://github.com/org/repo.git\n ! [rejected] main -> main (non-fast-forward)\nfatal: failed to push some refs\n".to_string(),
        };
        let en = push_err.user_message(Locale::En);
        assert!(en.contains("fatal: failed to push some refs"), "got: {en}");
        assert!(!en.contains("To https://"), "got: {en}");

        let invalid = CoreError::invalid_input(
            "bad url https://alice:ghp_1234567890abcdef1234567890abcdef1234@example.com/repo.git",
        );
        let tr = invalid.user_message(Locale::Tr);
        assert!(
            !tr.contains("ghp_1234567890abcdef1234567890abcdef1234"),
            "got: {tr}"
        );

        let net = CoreError::network(Some(503), "service unavailable");
        assert!(!net.user_message(Locale::En).contains("GitHub"));
        assert!(!net.user_message(Locale::Tr).contains("GitHub"));
    }
}
