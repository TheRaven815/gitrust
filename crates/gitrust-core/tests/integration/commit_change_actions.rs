//! Integration tests covering surgical file-level commit operations (`history_ops.rs`),
//! scoped/atomic commits (`commit.rs`), pre-commit preview, amend, and undo.

use gitrust_core::{
    CommitRequest, CommitScope, DiffOptions, DropCommitFilesOutcome, apply_commit_file_changes,
    checkout_file_from_revision, compare_revision_file_with_local, create_commit,
    create_patch_from_commit_files, drop_commit_files_from_commit, ensure_ordinary_commit,
    extract_commit_files_to_new_commit, prepare_commit_preview, read_file_at_revision,
    read_working_tree_status, stage_paths, undo_last_commit,
};

use crate::common::{TempTestDir, commit_file, git_ok, init_fresh_repo};

#[test]
fn extract_commit_files_creates_separate_commit_without_touching_worktree() {
    let tmp = TempTestDir::new("commit_extract_file");
    let repo = tmp.path().join("repo");
    init_fresh_repo(&repo);
    commit_file(&repo, "base.txt", "base\n", "chore: base");

    // Single commit modifying two independent files (`a.txt` and `b.txt`).
    std::fs::write(repo.join("a.txt"), "feature a\n").expect("write a");
    std::fs::write(repo.join("b.txt"), "feature b\n").expect("write b");
    stage_paths(&repo, &["a.txt".to_string(), "b.txt".to_string()]).expect("stage ab");
    let combined_sha = create_commit(
        &repo,
        &CommitRequest {
            summary: "feat: combined a and b".to_string(),
            ..CommitRequest::default()
        },
    )
    .expect("commit ab")
    .sha;

    // Leave a dirty untracked note in working tree to verify extraction does not clobber it.
    std::fs::write(repo.join("scratch.tmp"), "keep untouched\n").expect("scratch");

    let out = extract_commit_files_to_new_commit(
        &repo,
        &combined_sha,
        &["a.txt".to_string()],
        "feat: extracted a.txt",
    )
    .expect("extract a.txt");
    assert!(!out.extracted_commit_oid.is_empty());
    assert!(repo.join("scratch.tmp").is_file());

    let extracted_files = git_ok(
        &repo,
        &[
            "diff-tree",
            "--no-commit-id",
            "--name-only",
            "-r",
            &out.extracted_commit_oid,
        ],
    );
    assert!(extracted_files.contains("a.txt"));
    assert!(!extracted_files.contains("b.txt"));
}

#[test]
fn drop_commit_files_from_head_commit_removes_only_selected_file() {
    let tmp = TempTestDir::new("commit_drop_file");
    let repo = tmp.path().join("repo");
    init_fresh_repo(&repo);
    commit_file(&repo, "base.txt", "base\n", "chore: base");

    std::fs::write(repo.join("keep.txt"), "keep\n").expect("write keep");
    std::fs::write(repo.join("drop_me.txt"), "drop\n").expect("write drop");
    stage_paths(&repo, &["keep.txt".to_string(), "drop_me.txt".to_string()]).expect("stage");
    let head_sha = create_commit(
        &repo,
        &CommitRequest {
            summary: "feat: two files".to_string(),
            ..CommitRequest::default()
        },
    )
    .expect("commit")
    .sha;

    let outcome = drop_commit_files_from_commit(&repo, &head_sha, &["drop_me.txt".to_string()])
        .expect("drop file from commit");
    assert!(matches!(outcome, DropCommitFilesOutcome::Dropped { .. }));
    assert!(repo.join("keep.txt").is_file());
    assert!(!repo.join("drop_me.txt").exists());
}

#[test]
fn apply_commit_file_changes_cherry_picks_and_reverts_single_file() {
    let tmp = TempTestDir::new("commit_apply_file");
    let repo = tmp.path().join("repo");
    init_fresh_repo(&repo);
    commit_file(&repo, "x.txt", "v0\n", "base");

    git_ok(&repo, &["checkout", "-b", "feature"]);
    std::fs::write(repo.join("x.txt"), "v1-from-feature\n").expect("write x");
    std::fs::write(repo.join("y.txt"), "only-on-feature\n").expect("write y");
    stage_paths(&repo, &["x.txt".to_string(), "y.txt".to_string()]).expect("stage xy");
    let feat_sha = create_commit(
        &repo,
        &CommitRequest {
            summary: "feat: x and y".to_string(),
            ..CommitRequest::default()
        },
    )
    .expect("commit xy")
    .sha;

    git_ok(&repo, &["checkout", "main"]);
    // Cherry-pick ONLY `x.txt` from `feat_sha` into working tree on `main`.
    let cp = apply_commit_file_changes(&repo, &feat_sha, &["x.txt".to_string()], false, None)
        .expect("cherry-pick x.txt");
    assert!(!cp.summary.is_empty());
    assert_eq!(
        std::fs::read_to_string(repo.join("x.txt")).expect("read x"),
        "v1-from-feature\n"
    );
    assert!(!repo.join("y.txt").exists());

    // Now revert `x.txt` change back to `v0\n`.
    let rv = apply_commit_file_changes(&repo, &feat_sha, &["x.txt".to_string()], true, None)
        .expect("revert x.txt");
    assert!(!rv.summary.is_empty());
    assert_eq!(
        std::fs::read_to_string(repo.join("x.txt")).expect("read x"),
        "v0\n"
    );
}

#[test]
fn read_checkout_compare_and_create_patch_for_historical_file() {
    let tmp = TempTestDir::new("commit_rev_inspect");
    let repo = tmp.path().join("repo");
    init_fresh_repo(&repo);
    let c1 = commit_file(&repo, "src/app.rs", "fn v1() {}\n", "feat: v1");
    let c2 = commit_file(&repo, "src/app.rs", "fn v2() {}\n", "feat: v2");

    let rev_text = read_file_at_revision(&repo, &c1, "src/app.rs", 64 * 1024).expect("read at c1");
    assert_eq!(rev_text, "fn v1() {}\n");

    let patch = create_patch_from_commit_files(&repo, &c2, &["src/app.rs".to_string()], None)
        .expect("create patch");
    assert!(patch.contains("-fn v1() {}"));
    assert!(patch.contains("+fn v2() {}"));

    std::fs::write(repo.join("src/app.rs"), "fn local_edit() {}\n").expect("local edit");
    let cmp_diff =
        compare_revision_file_with_local(&repo, &c2, "src/app.rs", false, DiffOptions::default())
            .expect("compare with local");
    assert!(cmp_diff.additions >= 1);

    // Restore historical version from c1 directly into working tree.
    checkout_file_from_revision(&repo, &c1, "src/app.rs").expect("checkout from c1");
    assert_eq!(
        std::fs::read_to_string(repo.join("src/app.rs")).expect("read restored"),
        "fn v1() {}\n"
    );
}

#[test]
fn atomic_unified_commit_preserves_unselected_staged_changes_in_index() {
    let tmp = TempTestDir::new("commit_atomic_unified");
    let repo = tmp.path().join("repo");
    init_fresh_repo(&repo);
    commit_file(&repo, "a.txt", "a0\n", "base a");
    commit_file(&repo, "b.txt", "b0\n", "base b");

    // Stage BOTH a.txt and b.txt.
    std::fs::write(repo.join("a.txt"), "a1\n").expect("write a1");
    std::fs::write(repo.join("b.txt"), "b1\n").expect("write b1");
    stage_paths(&repo, &["a.txt".to_string(), "b.txt".to_string()]).expect("stage both");

    // Commit ONLY `a.txt` via Unified scope; `b.txt` MUST remain staged after commit!
    let req = CommitRequest {
        summary: "feat: commit only a".to_string(),
        scope: Some(CommitScope::Unified {
            include_full: vec!["a.txt".to_string()],
            include_staged_only: Vec::new(),
        }),
        ..CommitRequest::default()
    };
    let preview = prepare_commit_preview(&repo, &req).expect("preview");
    assert_eq!(preview.files.len(), 1);
    assert_eq!(preview.files[0], "a.txt");

    create_commit(&repo, &req).expect("scoped commit");
    assert_eq!(git_ok(&repo, &["show", "HEAD:a.txt"]), "a1\n");
    assert_eq!(git_ok(&repo, &["show", "HEAD:b.txt"]), "b0\n");

    let status = read_working_tree_status(&repo).expect("status after");
    assert!(
        status
            .entries
            .iter()
            .any(|e| e.path == "b.txt" && e.has_staged()),
        "unselected b.txt must remain staged after atomic unified commit"
    );
}

#[test]
fn amend_and_undo_last_commit_roundtrip_preserves_staged_state() {
    let tmp = TempTestDir::new("commit_amend_undo");
    let repo = tmp.path().join("repo");
    init_fresh_repo(&repo);
    commit_file(&repo, "init.txt", "0\n", "chore: init");
    commit_file(&repo, "work.txt", "1\n", "feat: draft");

    ensure_ordinary_commit(&repo).expect("ordinary commit allowed");

    // Amend message without clobbering work.txt.
    let amended = create_commit(
        &repo,
        &CommitRequest {
            summary: "feat: polished message".to_string(),
            amend: true,
            ..CommitRequest::default()
        },
    )
    .expect("amend commit");
    assert!(!amended.sha.is_empty());
    assert_eq!(
        git_ok(&repo, &["log", "-1", "--format=%s"]).trim(),
        "feat: polished message"
    );

    let undone = undo_last_commit(&repo).expect("undo amended commit");
    assert_eq!(undone.summary, "feat: polished message");
    let status = read_working_tree_status(&repo).expect("status");
    assert!(
        status
            .entries
            .iter()
            .any(|e| e.path == "work.txt" && e.has_staged())
    );
}
