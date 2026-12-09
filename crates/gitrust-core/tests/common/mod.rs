//! Shared deterministic offline test harness backed by the embedded Git bundle fixture.

#![allow(dead_code)]

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use gitrust_core::GitCommand;

/// Embedded deterministic offline Git bundle (`main`, `feature/demo`, `v0.1.0`).
pub(crate) const OFFLINE_DEMO_BUNDLE: &[u8] = include_bytes!("../fixtures/offline_demo.bundle");

static SEQ: AtomicU64 = AtomicU64::new(1);

/// Self-cleaning temporary test directory rooted under `std::env::temp_dir()`.
pub(crate) struct TempTestDir {
    path: PathBuf,
}

impl TempTestDir {
    pub(crate) fn new(prefix: &str) -> Self {
        let id = SEQ.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!("{prefix}_{}_{id}", std::process::id()));
        let _ = std::fs::remove_dir_all(&path);
        std::fs::create_dir_all(&path).expect("create temp test dir");
        Self { path }
    }

    pub(crate) fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for TempTestDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.path);
    }
}

/// Writes the embedded offline bundle into `root` and clones a working repository from it
/// without touching the network.
pub(crate) fn clone_from_embedded_bundle(root: &Path, target_name: &str) -> PathBuf {
    let bundle_path = root.join("offline_demo.bundle");
    if !bundle_path.is_file() {
        std::fs::write(&bundle_path, OFFLINE_DEMO_BUNDLE).expect("write embedded bundle");
    }
    let repo_dir = root.join(target_name);
    GitCommand::new(Some(root))
        .args([
            "clone",
            "--no-hardlinks",
            bundle_path.to_string_lossy().as_ref(),
            repo_dir.to_string_lossy().as_ref(),
        ])
        .run_checked()
        .expect("clone from embedded offline bundle");
    configure_deterministic_identity(&repo_dir);
    repo_dir
}

/// Creates a local bare remote from the embedded bundle and returns `(bare_dir, clone_a, clone_b)`
/// so `fetch`, `pull`, and `push` strategies execute 100% offline.
pub(crate) fn setup_offline_remote_and_peers(root: &Path) -> (PathBuf, PathBuf, PathBuf) {
    let bundle_path = root.join("offline_demo.bundle");
    std::fs::write(&bundle_path, OFFLINE_DEMO_BUNDLE).expect("write embedded bundle");

    let bare_dir = root.join("origin.git");
    GitCommand::new(Some(root))
        .args([
            "clone",
            "--bare",
            bundle_path.to_string_lossy().as_ref(),
            bare_dir.to_string_lossy().as_ref(),
        ])
        .run_checked()
        .expect("create bare remote from bundle");

    let clone_a = root.join("peer_a");
    let clone_b = root.join("peer_b");
    for dst in [&clone_a, &clone_b] {
        GitCommand::new(Some(root))
            .args([
                "clone",
                bare_dir.to_string_lossy().as_ref(),
                dst.to_string_lossy().as_ref(),
            ])
            .run_checked()
            .expect("clone peer from local bare remote");
        configure_deterministic_identity(dst);
    }

    (bare_dir, clone_a, clone_b)
}

/// Configures deterministic author/committer identity and disables autocrlf on a test repository.
pub(crate) fn configure_deterministic_identity(repo: &Path) {
    GitCommand::in_repo(repo)
        .args(["config", "user.name", "Dev Contributor"])
        .run_checked()
        .expect("set user.name");
    GitCommand::in_repo(repo)
        .args(["config", "user.email", "dev@example.com"])
        .run_checked()
        .expect("set user.email");
    GitCommand::in_repo(repo)
        .args(["config", "core.autocrlf", "false"])
        .run_checked()
        .expect("set core.autocrlf");
    GitCommand::in_repo(repo)
        .args(["config", "commit.gpgsign", "false"])
        .run_checked()
        .expect("disable gpgsign");
}

/// Runs a git command inside `repo` and returns trimmed stdout.
pub(crate) fn git_ok(repo: &Path, args: &[&str]) -> String {
    GitCommand::in_repo(repo)
        .args(args)
        .run_stdout_string()
        .unwrap_or_else(|e| panic!("git {args:?} failed: {e}"))
}
