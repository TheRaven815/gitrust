//! Comprehensive offline deterministic integration test suite & Windows/cross-platform
//! edge-case verification backed by the embedded Git bundle fixture.

mod common;

use common::{
    TempTestDir, clone_from_embedded_bundle, configure_deterministic_identity, git_ok,
    setup_offline_remote_and_peers,
};
use gitrust_core::platform::{
    TerminalKind, build_terminal_command, diagnose_windows_max_path, is_reparse_or_symlink_dir,
    strip_verbatim_prefix,
};
use gitrust_core::{
    CherryPickOptions, CommitRequest, ConflictResolution, DiffOptions, ErrorKind, FileStatusKind,
    GitCommand, Locale, NestedScanLimits, PullOutcome, PullStrategy, RebaseAction,
    WorktreeSyncStrategy, continue_in_progress_op, create_commit, create_worktree,
    detect_in_progress_op, discover_nested_repos_pruned, execute_cherry_pick,
    execute_interactive_rebase, execute_push, execute_sync_with_main_worktree, fetch_remote,
    init_repository, inspect_stash_layers, list_branches_and_tags, load_interactive_rebase_entries,
    load_raw_file_patch, load_three_way_conflict, load_working_diff, plan_sync_with_main_worktree,
    pop_stash, prepare_push_plan, pull_with_strategy, read_working_tree_status, remove_worktree,
    resolve_conflict, restore_shelf, save_stash, shelve_selected_files, stage_hunk, stage_paths,
    undo_last_commit,
};

#[test]
fn offline_bundle_status_hunk_staging_partial_commit_and_undo() {
    let tmp = TempTestDir::new("gitrust_offline_hunk");
    let repo = clone_from_embedded_bundle(tmp.path(), "work");

    // Verify embedded bundle branches and tags are intact offline.
    let refs = list_branches_and_tags(&repo).expect("list refs");
    assert!(refs.local_branches.iter().any(|b| b.name == "main"));
    assert!(refs.tags.iter().any(|t| t.name == "v0.1.0"));

    // Modify two distant hunks in `app.rs` and add an untracked file.
    let app_path = repo.join("app.rs");
    let updated = "fn alpha() -> i32 {\n    101\n}\n\nfn mid1() {}\nfn mid2() {}\nfn mid3() {}\nfn mid4() {}\nfn mid5() {}\nfn mid6() {}\n\nfn beta() -> i32 {\n    202\n}\n";
    std::fs::write(&app_path, updated).expect("write app.rs");
    std::fs::write(repo.join("notes.txt"), "untracked note\n").expect("write untracked");

    let status = read_working_tree_status(&repo).expect("status");
    assert!(status.entries.iter().any(|e| e.path == "app.rs"));
    assert!(status.entries.iter().any(|e| e.path == "notes.txt"));

    let raw_patch = load_raw_file_patch(&repo, "app.rs", false)
        .expect("load patch")
        .expect("patch present");
    assert_eq!(raw_patch.hunks.len(), 2, "expected 2 independent hunks");

    // Stage ONLY hunk 0 (alpha), keeping hunk 1 (beta) unstaged.
    stage_hunk(&repo, "app.rs", 0, None, None).expect("stage hunk 0");

    let staged_diff = load_working_diff(
        &repo,
        "app.rs",
        FileStatusKind::Modified,
        true,
        DiffOptions::default(),
    )
    .expect("staged diff");
    assert_eq!(staged_diff.hunks.len(), 1);
    let unstaged_diff = load_working_diff(
        &repo,
        "app.rs",
        FileStatusKind::Modified,
        false,
        DiffOptions::default(),
    )
    .expect("unstaged diff");
    assert_eq!(unstaged_diff.hunks.len(), 1);

    // Partial commit commits only hunk 0.
    let req = CommitRequest {
        summary: "feat: update alpha only".to_string(),
        description: "Partial hunk commit from offline bundle test".to_string(),
        ..CommitRequest::default()
    };
    let committed = create_commit(&repo, &req).expect("partial commit");
    assert!(!committed.sha.is_empty());

    // After commit, hunk 1 (`202`) must remain unstaged while `alpha` (`101`) is in HEAD.
    let after_head = git_ok(&repo, &["show", "HEAD:app.rs"]);
    assert!(after_head.contains("101"));
    assert!(!after_head.contains("202"));

    // Undo last commit restores staged alpha change and original message cleanly.
    let undone = undo_last_commit(&repo).expect("undo commit");
    assert_eq!(undone.summary, "feat: update alpha only");
    let status_after_undo = read_working_tree_status(&repo).expect("status after undo");
    assert!(
        status_after_undo
            .entries
            .iter()
            .any(|e| e.path == "app.rs" && e.has_staged())
    );
}

#[test]
fn offline_bundle_fetch_push_and_pull_strategies() {
    let tmp = TempTestDir::new("gitrust_offline_sync");
    let (_bare, peer_a, peer_b) = setup_offline_remote_and_peers(tmp.path());

    // 1. Peer A makes a commit, prepares push plan, and pushes to local bare remote.
    std::fs::write(peer_a.join("sync_a.txt"), "from peer a\n").expect("write a");
    stage_paths(&peer_a, &["sync_a.txt".to_string()]).expect("stage a");
    create_commit(
        &peer_a,
        &CommitRequest {
            summary: "feat: peer a push".to_string(),
            ..CommitRequest::default()
        },
    )
    .expect("commit a");

    let plan = prepare_push_plan(&peer_a, None).expect("push plan");
    assert_eq!(plan.outgoing_commits.len(), 1);
    execute_push(&peer_a, &plan, false, None, None, |_| {}).expect("push a");

    // 2. Peer B fetches and fast-forward pulls cleanly.
    let fetch_summary = fetch_remote(&peer_b, Some("origin"), None, |_| {}).expect("fetch b");
    assert!(fetch_summary.updated_branches >= 1 || !fetch_summary.changed_refs.is_empty());

    let ff_outcome =
        pull_with_strategy(&peer_b, PullStrategy::FastForwardOnly, None, |_| {}).expect("pull ff");
    assert!(matches!(
        ff_outcome,
        PullOutcome::Updated { .. } | PullOutcome::UpToDate
    ));
    assert!(peer_b.join("sync_a.txt").is_file());

    // 3. Create diverged commits on Peer A and Peer B, then pull with Rebase on Peer B.
    std::fs::write(peer_a.join("diverged_a.txt"), "peer a v2\n").expect("write a2");
    stage_paths(&peer_a, &["diverged_a.txt".to_string()]).expect("stage a2");
    create_commit(
        &peer_a,
        &CommitRequest {
            summary: "feat: peer a v2".to_string(),
            ..CommitRequest::default()
        },
    )
    .expect("commit a2");
    let plan2 = prepare_push_plan(&peer_a, None).expect("push plan 2");
    execute_push(&peer_a, &plan2, false, None, None, |_| {}).expect("push a2");

    std::fs::write(peer_b.join("diverged_b.txt"), "peer b local\n").expect("write b");
    stage_paths(&peer_b, &["diverged_b.txt".to_string()]).expect("stage b");
    create_commit(
        &peer_b,
        &CommitRequest {
            summary: "feat: peer b local".to_string(),
            ..CommitRequest::default()
        },
    )
    .expect("commit b");

    let rebase_outcome = pull_with_strategy(&peer_b, PullStrategy::RebaseAutostash, None, |_| {})
        .expect("pull rebase");
    assert!(matches!(rebase_outcome, PullOutcome::Updated { .. }));
    assert!(peer_b.join("diverged_a.txt").is_file());
    assert!(peer_b.join("diverged_b.txt").is_file());

    // 4. Diverge again and pull with Merge strategy.
    let plan_b = prepare_push_plan(&peer_b, None).expect("push plan b");
    execute_push(&peer_b, &plan_b, false, None, None, |_| {}).expect("push b");

    std::fs::write(peer_a.join("merge_a.txt"), "merge a\n").expect("write ma");
    stage_paths(&peer_a, &["merge_a.txt".to_string()]).expect("stage ma");
    create_commit(
        &peer_a,
        &CommitRequest {
            summary: "feat: merge side a".to_string(),
            ..CommitRequest::default()
        },
    )
    .expect("commit ma");

    let merge_outcome =
        pull_with_strategy(&peer_a, PullStrategy::Merge, None, |_| {}).expect("pull merge");
    assert!(matches!(merge_outcome, PullOutcome::Updated { .. }));
    assert!(peer_a.join("diverged_b.txt").is_file());
    assert!(peer_a.join("merge_a.txt").is_file());
}

#[test]
#[allow(clippy::too_many_lines)]
fn offline_bundle_conflict_rebase_cherry_pick_stash_shelf_and_worktree_sync() {
    let tmp = TempTestDir::new("gitrust_offline_flow");
    let repo = clone_from_embedded_bundle(tmp.path(), "flow_repo");

    // 1. Cherry-pick `origin/feature/demo` commit onto `main`.
    let feature_sha = git_ok(&repo, &["rev-parse", "origin/feature/demo"])
        .trim()
        .to_string();
    execute_cherry_pick(&repo, &[feature_sha], CherryPickOptions::default())
        .expect("cherry-pick feature/demo");
    assert!(repo.join("feature.txt").is_file());

    // 2. Stash layered preview + pop, plus Independent Patch Shelf round-trip.
    std::fs::write(repo.join("README.md"), "# Offline Demo\n\nStashed line\n")
        .expect("edit readme");
    save_stash(&repo, Some("demo-stash"), true, false).expect("save stash");
    let preview = inspect_stash_layers(&repo, "stash@{0}").expect("inspect stash");
    assert!(!preview.unstaged_files.is_empty());
    pop_stash(&repo, "stash@{0}").expect("pop stash");

    let shelf = shelve_selected_files(&repo, "demo-shelf", &["README.md".to_string()], true)
        .expect("shelve readme");
    restore_shelf(&repo, &shelf.id, true).expect("restore shelf");
    assert!(
        std::fs::read_to_string(repo.join("README.md"))
            .expect("read readme")
            .contains("Stashed line")
    );
    git_ok(&repo, &["checkout", "--", "README.md"]);

    // 3. Conflict resolution flow (3-way load, resolve, continue).
    git_ok(&repo, &["checkout", "-b", "conflict-side"]);
    std::fs::write(repo.join("README.md"), "# Theirs Version\n").expect("write theirs");
    stage_paths(&repo, &["README.md".to_string()]).expect("stage theirs");
    create_commit(
        &repo,
        &CommitRequest {
            summary: "feat: theirs readme".to_string(),
            ..CommitRequest::default()
        },
    )
    .expect("commit theirs");

    git_ok(&repo, &["checkout", "main"]);
    std::fs::write(repo.join("README.md"), "# Yours Version\n").expect("write yours");
    stage_paths(&repo, &["README.md".to_string()]).expect("stage yours");
    create_commit(
        &repo,
        &CommitRequest {
            summary: "feat: yours readme".to_string(),
            ..CommitRequest::default()
        },
    )
    .expect("commit yours");

    let merge_out = GitCommand::in_repo(&repo)
        .args(["merge", "conflict-side"])
        .output()
        .expect("merge conflict");
    assert!(!merge_out.success());
    let op = detect_in_progress_op(&repo)
        .expect("detect op")
        .expect("merge in progress");
    assert!(op.conflicted_files.contains(&"README.md".to_string()));

    let three_way = load_three_way_conflict(&repo, "README.md", Some(op.kind)).expect("3-way load");
    assert!(
        three_way
            .ours_content
            .as_deref()
            .unwrap_or("")
            .contains("Yours")
    );
    assert!(
        three_way
            .theirs_content
            .as_deref()
            .unwrap_or("")
            .contains("Theirs")
    );

    resolve_conflict(
        &repo,
        "README.md",
        &ConflictResolution::CustomContent("# Merged Both\n".to_string()),
    )
    .expect("resolve conflict");
    continue_in_progress_op(&repo, op.kind).expect("continue merge");
    assert!(
        detect_in_progress_op(&repo)
            .expect("detect after")
            .is_none()
    );

    // 4. Interactive Rebase (add a linear commit after merge, then reword it cleanly).
    std::fs::write(repo.join("linear.txt"), "linear work\n").expect("write linear");
    stage_paths(&repo, &["linear.txt".to_string()]).expect("stage linear");
    create_commit(
        &repo,
        &CommitRequest {
            summary: "chore: original commit message".to_string(),
            ..CommitRequest::default()
        },
    )
    .expect("commit linear");

    let mut entries = load_interactive_rebase_entries(&repo, "HEAD~1").expect("rebase entries");
    assert_eq!(entries.len(), 1);
    entries[0].action = RebaseAction::Reword;
    entries[0].new_message = Some("chore: reworded in offline suite".to_string());
    execute_interactive_rebase(&repo, "HEAD~1", &entries).expect("exec rebase");
    assert_eq!(
        git_ok(&repo, &["log", "-1", "--format=%s"]).trim(),
        "chore: reworded in offline suite"
    );

    // 5. Worktree create + sync with main + cleanup.
    let wt_dir = tmp.path().join("linked_wt");
    create_worktree(&repo, &wt_dir, "wt-sync-branch", true, None).expect("create wt");
    std::fs::write(repo.join("main_ahead.txt"), "main ahead\n").expect("write ahead");
    stage_paths(&repo, &["main_ahead.txt".to_string()]).expect("stage ahead");
    create_commit(
        &repo,
        &CommitRequest {
            summary: "feat: main moves ahead".to_string(),
            ..CommitRequest::default()
        },
    )
    .expect("commit ahead");

    let sync_plan = plan_sync_with_main_worktree(&wt_dir, &repo).expect("plan sync");
    assert_eq!(sync_plan.behind_main, 1);
    execute_sync_with_main_worktree(&wt_dir, "main", WorktreeSyncStrategy::RebaseAutostash)
        .expect("sync wt");
    assert!(wt_dir.join("main_ahead.txt").is_file());
    remove_worktree(&repo, &wt_dir, true, Some("wt-sync-branch")).expect("remove wt");
}

#[test]
#[allow(clippy::too_many_lines)]
fn windows_and_cross_platform_edge_cases_paths_crlf_longpath_and_junctions() {
    let tmp = TempTestDir::new("gitrust_offline_win_edge");

    // 1. Folder path with spaces, shell metacharacters (& % ! ^), and Turkish Unicode characters.
    let tricky_name = "Proje & Test %1! ^çğıöşü ÇĞIÖŞÜ";
    let tricky_repo = tmp.path().join(tricky_name);
    init_repository(&tricky_repo, Some("main"), false).expect("init tricky repo");
    configure_deterministic_identity(&tricky_repo);

    // Write both a Turkish Unicode filename and a CRLF Windows file.
    let crlf_content = "alpha\r\nbeta\r\ngamma\r\ndelta\r\nepsilon\r\nzeta\r\neta\r\ntheta\r\n";
    let unicode_file = "Türkçe dosya & %1!.txt";
    std::fs::write(tricky_repo.join(unicode_file), "Merhaba Dünya\n").expect("write unicode");
    std::fs::write(tricky_repo.join("crlf_sample.txt"), crlf_content).expect("write crlf");

    stage_paths(
        &tricky_repo,
        &[unicode_file.to_string(), "crlf_sample.txt".to_string()],
    )
    .expect("stage tricky files");
    create_commit(
        &tricky_repo,
        &CommitRequest {
            summary: "feat: unicode & crlf baseline".to_string(),
            ..CommitRequest::default()
        },
    )
    .expect("commit tricky");

    // Verify CRLF line endings survive editing + hunk staging cleanly.
    let crlf_edited =
        "alpha_mod\r\nbeta\r\ngamma\r\ndelta\r\nepsilon\r\nzeta\r\neta\r\ntheta_mod\r\n";
    std::fs::write(tricky_repo.join("crlf_sample.txt"), crlf_edited).expect("edit crlf");
    let raw_crlf = load_raw_file_patch(&tricky_repo, "crlf_sample.txt", false)
        .expect("crlf patch")
        .expect("crlf patch present");
    assert!(!raw_crlf.hunks.is_empty());
    stage_hunk(&tricky_repo, "crlf_sample.txt", 0, None, None).expect("stage crlf hunk 0");
    let staged_bytes = GitCommand::in_repo(&tricky_repo)
        .args(["show", ":crlf_sample.txt"])
        .run_checked()
        .expect("read staged crlf")
        .stdout;
    assert!(
        staged_bytes.windows(2).any(|w| w == b"\r\n"),
        "staged CRLF file must retain CRLF endings"
    );

    // Verify terminal launcher NEVER interpolates tricky path into a shell string (uses current_dir).
    let term_cmd = build_terminal_command(&tricky_repo, &TerminalKind::Auto).expect("term cmd");
    assert_eq!(term_cmd.get_current_dir(), Some(tricky_repo.as_path()));
    for arg in term_cmd.get_args() {
        let s = arg.to_string_lossy();
        assert!(
            !s.contains("& Test %1!"),
            "tricky path must not be interpolated into shell arg: {s}"
        );
    }

    // 2. Windows verbatim prefix stripping & MAX_PATH (> 260 chars) diagnosis.
    let long_segment = "a".repeat(90);
    let long_verbatim =
        format!(r"\\?\C:\work\{long_segment}\{long_segment}\{long_segment}\file.rs");
    let stripped = strip_verbatim_prefix(std::path::Path::new(&long_verbatim));
    assert!(!stripped.to_string_lossy().starts_with(r"\\?\"));
    assert!(stripped.as_os_str().len() > 260);

    let max_path_err = diagnose_windows_max_path(
        Some(&stripped),
        "error: unable to create file very/long/path: Filename too long",
    )
    .expect("must detect MAX_PATH");
    assert_eq!(max_path_err.kind(), ErrorKind::WindowsPathTooLong);
    assert!(
        max_path_err
            .user_message(Locale::Tr)
            .contains("core.longpaths true")
    );
    assert!(
        max_path_err
            .user_message(Locale::En)
            .contains("core.longpaths true")
    );

    // 3. Directory junction (Windows) / symlink (Unix) infinite-loop guard.
    let scan_root = tmp.path().join("junction_guard");
    let nested_child = scan_root.join("child_repo");
    init_repository(&nested_child, Some("main"), false).expect("init child_repo");
    let loop_link = scan_root.join("loop_to_root");

    #[cfg(windows)]
    {
        let status = std::process::Command::new("cmd")
            .args([
                "/C",
                "mklink",
                "/J",
                &loop_link.to_string_lossy(),
                &scan_root.to_string_lossy(),
            ])
            .status()
            .expect("create NTFS junction");
        assert!(
            status.success(),
            "mklink /J should succeed without elevation"
        );
        assert!(
            is_reparse_or_symlink_dir(&loop_link),
            "NTFS junction must be identified as a reparse point"
        );
    }

    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(&scan_root, &loop_link).expect("create symlink loop");
        assert!(is_reparse_or_symlink_dir(&loop_link));
    }

    let scan_report = discover_nested_repos_pruned(&scan_root, NestedScanLimits::default())
        .expect("pruned nested scan must terminate without recursing into junction loop");
    assert_eq!(scan_report.discovered.len(), 1);
    assert_eq!(scan_report.discovered[0].display_name, "child_repo");

    // Clean up junction before TempTestDir drops so Windows remove_dir_all succeeds cleanly.
    #[cfg(windows)]
    {
        let _ = std::fs::remove_dir(&loop_link);
    }
}
