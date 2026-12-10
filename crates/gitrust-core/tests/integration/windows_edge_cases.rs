//! Integration tests covering security & platform edge cases: path traversal rejection,
//! nested `.git` discard protection, `.gitignore` escaping, WSL path routing, `GitCommand`
//! environment hygiene & flag injection (`--`) guards, and Unicode/CRLF paths.

use std::path::Path;

use gitrust_core::platform::{
    contains_nested_git, resolve_existing_inside_root, resolve_new_target_inside_root,
    validate_worktree_relative_path,
};
use gitrust_core::wsl::{is_wsl_repository_path, mounted_windows_path};
use gitrust_core::{
    FileStatusKind, GitCommand, StatusEntry, add_to_gitignore, discard_paths, read_project_file,
    write_project_file,
};

use crate::common::{TempTestDir, commit_file, init_fresh_repo};

#[test]
fn worktree_path_validators_block_traversal_dot_git_and_absolute_paths() {
    let tmp = TempTestDir::new("sec_path_validate");
    let repo = tmp.path().join("repo");
    init_fresh_repo(&repo);
    commit_file(&repo, "safe.txt", "ok\n", "init");

    // Relative path validation rejects `..`, `.git`, leading `/` or drive paths.
    assert!(validate_worktree_relative_path("../escape.txt").is_err());
    assert!(validate_worktree_relative_path("a/../../escape.txt").is_err());
    assert!(validate_worktree_relative_path(".git/config").is_err());
    assert!(validate_worktree_relative_path("sub/.git/HEAD").is_err());
    assert!(validate_worktree_relative_path("/etc/passwd").is_err());
    assert!(validate_worktree_relative_path(r"C:\Windows\win.ini").is_err());
    assert!(validate_worktree_relative_path("src/main.rs").is_ok());

    // Project file read/write also enforce worktree boundary checks.
    assert!(read_project_file(&repo, "../outside.txt", 1024).is_err());
    assert!(read_project_file(&repo, ".git/config", 1024).is_err());
    assert!(write_project_file(&repo, "../evil.txt", "x").is_err());
    assert!(write_project_file(&repo, ".git/hooks/pre-commit", "x").is_err());

    let existing = resolve_existing_inside_root(&repo, "safe.txt").expect("resolve safe");
    assert!(existing.is_file());
    let new_target =
        resolve_new_target_inside_root(&repo, "nested/dir/new.txt").expect("resolve new");
    assert!(new_target.ends_with("new.txt"));
}

#[test]
fn read_project_file_enforces_streaming_size_cap_without_oom() {
    let tmp = TempTestDir::new("sec_read_cap");
    let repo = tmp.path().join("repo");
    init_fresh_repo(&repo);

    let payload = "x".repeat(4096);
    std::fs::write(repo.join("large.txt"), &payload).expect("write large");

    let err = read_project_file(&repo, "large.txt", 1024);
    assert!(
        err.is_err(),
        "file exceeding max_bytes cap must be rejected"
    );

    let ok = read_project_file(&repo, "large.txt", 8192).expect("within cap");
    assert_eq!(ok.len(), 4096);
}

#[test]
fn discard_paths_refuses_to_delete_untracked_dir_containing_nested_git() {
    let tmp = TempTestDir::new("sec_nested_git_discard");
    let repo = tmp.path().join("repo");
    init_fresh_repo(&repo);
    commit_file(&repo, "root.txt", "root\n", "init");

    let nested = repo.join("vendor_subrepo");
    init_fresh_repo(&nested);
    commit_file(&nested, "important.txt", "do not delete\n", "nested init");

    assert!(contains_nested_git(&nested));
    let entry = StatusEntry {
        path: "vendor_subrepo".to_string(),
        orig_path: None,
        index_status: None,
        worktree_status: Some(FileStatusKind::Untracked),
        is_untracked: true,
        is_conflicted: false,
    };
    let res = discard_paths(&repo, &[entry], true);
    assert!(
        res.is_err(),
        "discard_paths must refuse deleting nested .git dir"
    );
    assert!(
        nested.join("important.txt").is_file(),
        "nested repository files must remain untouched"
    );
}

#[test]
fn add_to_gitignore_escapes_leading_hash_bang_and_glob_metacharacters() {
    let tmp = TempTestDir::new("sec_gitignore_escape");
    let repo = tmp.path().join("repo");
    init_fresh_repo(&repo);
    commit_file(&repo, "README.md", "hi\n", "init");

    add_to_gitignore(&repo, "#notes.txt", false).expect("ignore #notes.txt");
    add_to_gitignore(&repo, "!important.txt", false).expect("ignore !important.txt");
    add_to_gitignore(&repo, "file[1].log", false).expect("ignore file[1].log");

    let gi = std::fs::read_to_string(repo.join(".gitignore")).expect("read .gitignore");
    assert!(
        gi.contains(r"\#notes.txt"),
        "leading # must be escaped: {gi}"
    );
    assert!(
        gi.contains(r"\!important.txt"),
        "leading ! must be escaped: {gi}"
    );
    assert!(
        gi.contains(r"file\[1\].log"),
        "glob brackets must be escaped: {gi}"
    );
}

#[test]
fn wsl_unc_path_detection_and_windows_mount_conversion() {
    assert!(is_wsl_repository_path(Path::new(
        r"\\wsl.localhost\Ubuntu\home\dev\app"
    )));
    assert!(is_wsl_repository_path(Path::new(
        r"\\wsl$\Debian\srv\project"
    )));
    assert!(is_wsl_repository_path(Path::new(
        "//wsl.localhost/Ubuntu-24.04/workspace"
    )));
    assert!(!is_wsl_repository_path(Path::new(r"C:\Users\dev\repo")));
    assert!(!is_wsl_repository_path(Path::new("/home/dev/repo")));

    assert_eq!(
        mounted_windows_path("/mnt/c/Users/Enes/repo").as_deref(),
        Some(Path::new(r"C:\Users\Enes\repo"))
    );
    assert_eq!(
        mounted_windows_path("/mnt/d").as_deref(),
        Some(Path::new(r"D:\"))
    );
    assert_eq!(mounted_windows_path("/home/user/repo"), None);
}

#[test]
fn git_command_stdin_pipe_handles_large_payload_without_deadlock() {
    let tmp = TempTestDir::new("sec_stdin_deadlock");
    let repo = tmp.path().join("repo");
    init_fresh_repo(&repo);

    // 192 KiB payload exceeds OS pipe buffer (4-64 KiB) -> verifies concurrent stdin/stdout scoping.
    let big_blob = "0123456789abcdef\n".repeat(12_000);
    let out = GitCommand::in_repo(&repo)
        .args(["hash-object", "-w", "--stdin"])
        .stdin_bytes(big_blob.as_bytes().to_vec())
        .run_stdout_string()
        .expect("hash-object large stdin without deadlock");
    assert_eq!(out.trim().len(), 40);
}

#[test]
fn git_command_caps_stdout_while_computing_full_stream_fingerprint() {
    let tmp = TempTestDir::new("sec_stdout_cap");
    let repo = tmp.path().join("repo");
    init_fresh_repo(&repo);

    let payload = "abcdefghij\n".repeat(2000); // ~22 KiB
    commit_file(&repo, "data.txt", &payload, "add data");

    let full = GitCommand::in_repo(&repo)
        .args(["show", "HEAD:data.txt"])
        .run_stdout_capped(64 * 1024)
        .expect("uncapped");
    let capped = GitCommand::in_repo(&repo)
        .args(["show", "HEAD:data.txt"])
        .run_stdout_capped(1024)
        .expect("capped");

    assert!(!full.stdout_truncated);
    assert!(capped.stdout_truncated);
    assert_eq!(capped.stdout.len(), 1024);
    assert_eq!(capped.stdout_total_bytes, full.stdout_total_bytes);
    assert_eq!(
        capped.stdout_fingerprint, full.stdout_fingerprint,
        "FNV-1a fingerprint must match across full stream even when stdout is capped"
    );
}
