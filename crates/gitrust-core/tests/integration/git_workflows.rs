//! Offline deterministic integration tests covering multi-repo groups, worktrees,
//! conflict resolution, advanced Git operations, stash/shelf, analysis, and repo management.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};

use gitrust_core::{
    AdvancedOpOutcome, BatchFetchTarget, CherryPickOptions, CompareTarget, ConflictKind,
    ConflictResolution, DiffOptions, GitCommand, InProgressOpKind, MergeMode, NestedScanLimits,
    OpRecoveryOutcome, RebaseAction, RegistryHandle, ResetMode, StashLayerKind, SubmoduleState,
    WorktreeSyncOutcome, WorktreeSyncStrategy, abort_in_progress_op, add_local_repo, add_remote,
    apply_stash, batch_fetch_repos, branch_from_stash, compare_revisions, continue_in_progress_op,
    create_worktree, delete_shelf, detect_in_progress_op, discover_nested_repos_pruned,
    execute_cherry_pick, execute_interactive_rebase, execute_merge, execute_reset, execute_revert,
    execute_sync_with_main_worktree, init_repository, inspect_lfs_status, inspect_stash_layers,
    list_remotes, list_shelves, list_stashes_detailed, list_worktrees_detailed,
    load_compare_file_diff, load_file_blame, load_file_gutter_diff, load_file_history,
    load_interactive_rebase_entries, load_multi_commit_file_diff, load_multi_commit_summary,
    load_shelf_file_diff, load_stash_layer_file_diff, load_three_way_conflict, lock_worktree,
    parse_submodule_status, plan_sync_with_main_worktree, preview_merge, preview_reset,
    prune_worktrees, remove_remote, remove_worktree, rename_remote, resolve_conflict,
    restore_shelf, rollback_hunk_in_text, save_stash, set_remote_urls, shelve_selected_files,
    unlock_worktree,
};

static TEST_SEQ: AtomicUsize = AtomicUsize::new(1);

fn temp_workspace(tag: &str) -> PathBuf {
    let seq = TEST_SEQ.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!("gitrust_wf_{tag}_{}_{seq}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("create temp dir");
    std::fs::canonicalize(&dir)
        .map(|p| gitrust_core::platform::strip_verbatim_prefix(&p))
        .unwrap_or(dir)
}

fn init_repo(dir: &Path) {
    init_repository(dir, Some("main"), false).expect("init repo");
    GitCommand::in_repo(dir)
        .args(["config", "user.email", "test@gitrust.dev"])
        .run_checked()
        .expect("email");
    GitCommand::in_repo(dir)
        .args(["config", "user.name", "GitRust Test"])
        .run_checked()
        .expect("name");
}

fn commit_file(dir: &Path, rel: &str, content: &str, msg: &str) -> String {
    let full = dir.join(rel);
    if let Some(parent) = full.parent() {
        std::fs::create_dir_all(parent).expect("parent dir");
    }
    std::fs::write(&full, content).expect("write file");
    GitCommand::in_repo(dir)
        .args(["add", rel])
        .run_checked()
        .expect("git add");
    GitCommand::in_repo(dir)
        .args(["commit", "-m", msg])
        .run_checked()
        .expect("git commit");
    GitCommand::in_repo(dir)
        .args(["rev-parse", "HEAD"])
        .run_stdout_string()
        .expect("rev-parse")
        .trim()
        .to_string()
}

#[test]
fn contiguous_selection_cancels_changes_and_follows_rename_chains() {
    let root = temp_workspace("net_diff");
    init_repo(&root);
    commit_file(&root, "source.txt", "original\n", "base");
    let first = commit_file(&root, "temporary.txt", "temporary\n", "add temporary");
    let git = GitCommand::in_repo(&root);
    git.clone()
        .args(["mv", "source.txt", "intermediate.txt"])
        .run_checked()
        .unwrap();
    git.clone()
        .args(["commit", "-m", "first rename"])
        .run_checked()
        .unwrap();
    let second = git
        .clone()
        .args(["rev-parse", "HEAD"])
        .run_stdout_string()
        .unwrap()
        .trim()
        .to_owned();
    git.clone()
        .args(["mv", "intermediate.txt", "final.txt"])
        .run_checked()
        .unwrap();
    git.clone()
        .args(["rm", "temporary.txt"])
        .run_checked()
        .unwrap();
    git.clone()
        .args(["commit", "-m", "finish rename and drop temporary"])
        .run_checked()
        .unwrap();
    let third = git
        .args(["rev-parse", "HEAD"])
        .run_stdout_string()
        .unwrap()
        .trim()
        .to_owned();
    let selected = [first, third, second];
    let summary = load_multi_commit_summary(&root, &selected).unwrap();
    assert_eq!(summary.files.len(), 1);
    assert_eq!(summary.files[0].path, "final.txt");
    assert_eq!(summary.files[0].old_path.as_deref(), Some("source.txt"));
    assert_eq!((summary.total_additions, summary.total_deletions), (0, 0));
    let patch =
        load_multi_commit_file_diff(&root, &selected, "temporary.txt", &DiffOptions::default())
            .unwrap();
    assert!(patch.hunks.is_empty());
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn editor_hunk_rollback_does_not_change_disk_and_rejects_stale_text() {
    let root = temp_workspace("editor_rollback");
    init_repo(&root);
    commit_file(&root, "file.txt", "first\nold\nlast\n", "base");
    let changed = "first\nnew\nlast\n";
    std::fs::write(root.join("file.txt"), changed).unwrap();
    let gutter = load_file_gutter_diff(&root, "file.txt").unwrap();
    let hunk = &gutter.hunks[0];
    assert_eq!(
        gitrust_core::analysis::rollback_hunk_in_text(changed, hunk).unwrap(),
        "first\nold\nlast\n"
    );
    assert!(gitrust_core::analysis::rollback_hunk_in_text("first\nother\nlast\n", hunk).is_err());
    assert_eq!(
        std::fs::read_to_string(root.join("file.txt")).unwrap(),
        changed
    );
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn groups_nested_discovery_and_error_isolated_batch_fetch() {
    let root = temp_workspace("groups");
    let bare = root.join("origin.git");
    std::fs::create_dir_all(&bare).expect("bare");
    GitCommand::in_repo(&bare)
        .args(["init", "--bare"])
        .run_checked()
        .expect("bare init");

    let parent_repo = root.join("monorepo");
    init_repo(&parent_repo);
    commit_file(&parent_repo, "README.md", "root\n", "root commit");
    GitCommand::in_repo(&parent_repo)
        .args(["remote", "add", "origin", &bare.to_string_lossy()])
        .run_checked()
        .expect("add origin");
    GitCommand::in_repo(&parent_repo)
        .args(["push", "-u", "origin", "main"])
        .run_checked()
        .expect("push");

    let child_repo = parent_repo.join("packages").join("sub-service");
    init_repo(&child_repo);
    commit_file(&child_repo, "lib.rs", "pub fn x() {}\n", "sub commit");

    // Pruned nested repo discovery finds sub-service inside monorepo
    let scan = discover_nested_repos_pruned(&parent_repo, NestedScanLimits::default())
        .expect("pruned scan");
    assert_eq!(scan.discovered.len(), 1);
    assert_eq!(scan.discovered[0].display_name, "sub-service");

    // Registry groups CRUD, shared membership across groups, reordering & collapsing
    let reg = RegistryHandle::open_in_memory().expect("registry");
    let r1 = add_local_repo(&reg, &parent_repo).expect("add parent");
    let r2 = add_local_repo(&reg, &child_repo).expect("add child");
    reg.record_nested_repo(r1.id, r2.id, "packages/sub-service")
        .expect("record nested");
    assert_eq!(reg.list_all_nested_repos().expect("all nested").len(), 1);

    let g1 = reg.create_group("Backend").expect("g1");
    let g2 = reg.create_group("Frontend").expect("g2");
    reg.add_worktree_to_group(g1.id, r1.id).expect("add r1");
    reg.add_worktree_to_group(g1.id, r2.id).expect("add r2");
    reg.add_worktree_to_group(g2.id, r1.id)
        .expect("shared repo in second group");

    reg.reorder_group_worktrees(g1.id, vec![r2.id, r1.id])
        .expect("reorder members");
    assert_eq!(
        reg.list_group_worktrees(g1.id).expect("g1 members"),
        vec![r2.id, r1.id]
    );
    reg.rename_group(g2.id, "Web Apps").expect("rename");
    reg.set_group_collapsed(g1.id, true).expect("collapse");
    reg.reorder_groups(vec![g2.id, g1.id])
        .expect("reorder groups");
    let groups = reg.list_groups().expect("groups");
    assert_eq!(groups[0].name, "Web Apps");
    assert!(groups[1].collapsed);

    // Error-isolated batch fetch: healthy repo succeeds while broken path fails independently
    let results = batch_fetch_repos(
        &[
            BatchFetchTarget {
                worktree_id: Some(r1.id),
                display_name: "monorepo".to_string(),
                path: parent_repo.clone(),
            },
            BatchFetchTarget {
                worktree_id: None,
                display_name: "broken".to_string(),
                path: root.join("does-not-exist"),
            },
        ],
        2,
        None,
    );
    assert_eq!(results.len(), 2);
    assert!(results[0].outcome.is_ok());
    assert!(results[1].outcome.is_err());

    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn worktree_lifecycle_and_sync_with_main() {
    let root = temp_workspace("worktree");
    let main_repo = root.join("main-repo");
    init_repo(&main_repo);
    commit_file(&main_repo, "app.txt", "v1\n", "initial");

    let wt_dir = root.join("wt-feature");
    create_worktree(&main_repo, &wt_dir, "feature/wt", true, None).expect("create wt");
    lock_worktree(&main_repo, &wt_dir, Some("active task")).expect("lock wt");

    let list = list_worktrees_detailed(&main_repo).expect("list wt");
    assert_eq!(list.len(), 2);
    assert!(list[1].is_locked);
    assert_eq!(list[1].lock_reason.as_deref(), Some("active task"));

    // Advance main and also commit on feature worktree so sync recommends RebaseAutostash
    commit_file(&main_repo, "main_only.txt", "from main\n", "main update");
    commit_file(&wt_dir, "feature_only.txt", "from wt\n", "feature commit");

    let plan = plan_sync_with_main_worktree(&wt_dir, &main_repo).expect("plan sync");
    assert_eq!(plan.behind_main, 1);
    assert_eq!(plan.ahead_of_main, 1);
    assert_eq!(plan.recommended, WorktreeSyncStrategy::RebaseAutostash);

    let outcome = execute_sync_with_main_worktree(&wt_dir, &plan.main_branch, plan.recommended)
        .expect("execute sync");
    assert!(matches!(outcome, WorktreeSyncOutcome::Synced { .. }));
    assert!(wt_dir.join("main_only.txt").is_file());

    unlock_worktree(&main_repo, &wt_dir).expect("unlock wt");
    remove_worktree(&main_repo, &wt_dir, true, Some("feature/wt")).expect("remove wt");
    prune_worktrees(&main_repo).expect("prune");
    assert_eq!(
        list_worktrees_detailed(&main_repo)
            .expect("list after")
            .len(),
        1
    );

    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn three_way_conflict_detection_resolution_and_recovery() {
    let root = temp_workspace("conflict");
    let repo = root.join("conflict-repo");
    init_repo(&repo);
    commit_file(&repo, "shared.txt", "line1\nbase\n", "base commit");

    GitCommand::in_repo(&repo)
        .args(["checkout", "-b", "incoming"])
        .run_checked()
        .expect("branch incoming");
    commit_file(
        &repo,
        "shared.txt",
        "line1\ntheirs-change\n",
        "theirs commit",
    );

    GitCommand::in_repo(&repo)
        .args(["checkout", "main"])
        .run_checked()
        .expect("back to main");
    commit_file(&repo, "shared.txt", "line1\nours-change\n", "ours commit");

    let outcome = execute_merge(&repo, "incoming", MergeMode::Default, None).expect("merge");
    assert!(matches!(outcome, AdvancedOpOutcome::Conflicts { .. }));

    let op = detect_in_progress_op(&repo)
        .expect("detect op")
        .expect("merge should be active");
    assert_eq!(op.kind, InProgressOpKind::Merge);
    assert_eq!(op.conflicted_files, vec!["shared.txt".to_string()]);

    let conflict =
        load_three_way_conflict(&repo, "shared.txt", Some(op.kind)).expect("3-way conflict");
    assert_eq!(conflict.kind, ConflictKind::Content);
    assert!(
        conflict
            .base_content
            .as_deref()
            .unwrap_or("")
            .contains("base")
    );
    assert!(
        conflict
            .ours_content
            .as_deref()
            .unwrap_or("")
            .contains("ours-change")
    );
    assert!(
        conflict
            .theirs_content
            .as_deref()
            .unwrap_or("")
            .contains("theirs-change")
    );

    resolve_conflict(
        &repo,
        "shared.txt",
        &ConflictResolution::CustomContent("line1\nresolved-both\n".to_string()),
    )
    .expect("resolve");

    let recovery = continue_in_progress_op(&repo, op.kind).expect("continue merge");
    assert_eq!(recovery, OpRecoveryOutcome::Completed);
    assert!(detect_in_progress_op(&repo).expect("after").is_none());

    // Also test abort path on a second conflicting merge
    GitCommand::in_repo(&repo)
        .args(["checkout", "-b", "abort-branch", "HEAD~2"])
        .run_checked()
        .expect("abort branch");
    commit_file(&repo, "shared.txt", "conflict-for-abort\n", "abort commit");
    GitCommand::in_repo(&repo)
        .args(["checkout", "main"])
        .run_checked()
        .expect("main");
    let _ = execute_merge(&repo, "abort-branch", MergeMode::Default, None).expect("merge2");
    assert!(detect_in_progress_op(&repo).expect("op2").is_some());
    abort_in_progress_op(&repo, InProgressOpKind::Merge).expect("abort");
    assert!(detect_in_progress_op(&repo).expect("cleared").is_none());

    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn merge_interactive_rebase_cherry_pick_revert_and_reset() {
    let root = temp_workspace("adv_ops");
    let repo = root.join("adv-repo");
    init_repo(&repo);
    let base_sha = commit_file(&repo, "a.txt", "0\n", "base");
    let c1 = commit_file(&repo, "b.txt", "1\n", "first feature");
    let _c2 = commit_file(&repo, "c.txt", "2\n", "drop me");
    let _c3 = commit_file(&repo, "d.txt", "3\n", "squash me");

    // Interactive rebase: reword c1, drop c2, fixup c3 into c1
    let mut plan = load_interactive_rebase_entries(&repo, &base_sha).expect("load rebase");
    assert_eq!(plan.len(), 3);
    plan[0].action = RebaseAction::Reword;
    plan[0].new_message = Some("reworded feature".to_string());
    plan[1].action = RebaseAction::Drop;
    plan[2].action = RebaseAction::Fixup;

    let rb_out = execute_interactive_rebase(&repo, &base_sha, &plan).expect("interactive rebase");
    assert!(matches!(rb_out, AdvancedOpOutcome::Completed { .. }));
    let head_msg = GitCommand::in_repo(&repo)
        .args(["log", "-1", "--format=%s"])
        .run_stdout_string()
        .expect("head msg");
    assert_eq!(head_msg.trim(), "reworded feature");
    assert!(!repo.join("c.txt").exists());
    assert!(repo.join("d.txt").is_file());

    // Merge preview + Squash merge
    GitCommand::in_repo(&repo)
        .args(["checkout", "-b", "side"])
        .run_checked()
        .expect("side");
    let side_sha = commit_file(&repo, "side.txt", "side\n", "side commit");
    GitCommand::in_repo(&repo)
        .args(["checkout", "main"])
        .run_checked()
        .expect("main");

    let mp = preview_merge(&repo, "side").expect("merge preview");
    assert_eq!(mp.commits_to_merge.len(), 1);
    assert!(mp.can_fast_forward);

    // Cherry-pick with -x and then Revert
    let cp = execute_cherry_pick(
        &repo,
        std::slice::from_ref(&side_sha),
        CherryPickOptions {
            append_origin_x: true,
            mainline_parent: None,
        },
    )
    .expect("cherry-pick");
    assert!(matches!(cp, AdvancedOpOutcome::Completed { .. }));
    let picked_sha = GitCommand::in_repo(&repo)
        .args(["rev-parse", "HEAD"])
        .run_stdout_string()
        .expect("picked sha")
        .trim()
        .to_string();

    let rv = execute_revert(&repo, std::slice::from_ref(&picked_sha), None).expect("revert");
    assert!(matches!(rv, AdvancedOpOutcome::Completed { .. }));
    assert!(!repo.join("side.txt").exists());

    // Reset preview & Soft reset
    let rp = preview_reset(&repo, &base_sha).expect("reset preview");
    assert!(rp.commits_moved >= 1);
    execute_reset(&repo, &base_sha, ResetMode::Soft).expect("soft reset");
    let new_head = GitCommand::in_repo(&repo)
        .args(["rev-parse", "HEAD"])
        .run_stdout_string()
        .expect("head")
        .trim()
        .to_string();
    assert_eq!(new_head, base_sha);
    let _ = c1;

    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn stash_layers_and_independent_patch_shelf() {
    let root = temp_workspace("stash_shelf");
    let repo = root.join("stash-repo");
    init_repo(&repo);
    commit_file(&repo, "staged.txt", "old\n", "init");
    commit_file(&repo, "unstaged.txt", "old\n", "init2");

    // Create staged, unstaged, and untracked changes
    std::fs::write(repo.join("staged.txt"), "new-staged\n").expect("write staged");
    GitCommand::in_repo(&repo)
        .args(["add", "staged.txt"])
        .run_checked()
        .expect("stage");
    std::fs::write(repo.join("unstaged.txt"), "new-unstaged\n").expect("write unstaged");
    std::fs::write(repo.join("brand_new.txt"), "hello untracked\n").expect("write untracked");

    save_stash(&repo, Some("wip-layers"), true, false).expect("save stash");
    let stashes = list_stashes_detailed(&repo).expect("list stashes");
    assert_eq!(stashes.len(), 1);

    let layers = inspect_stash_layers(&repo, &stashes[0].reference).expect("inspect layers");
    assert_eq!(layers.staged_files.len(), 1);
    assert_eq!(layers.unstaged_files.len(), 1);
    assert_eq!(layers.untracked_files.len(), 1);

    let staged_diff = load_stash_layer_file_diff(
        &repo,
        &stashes[0].reference,
        StashLayerKind::Staged,
        "staged.txt",
        &DiffOptions::default(),
    )
    .expect("staged diff");
    assert!(staged_diff.additions >= 1);

    let untracked_diff = load_stash_layer_file_diff(
        &repo,
        &stashes[0].reference,
        StashLayerKind::Untracked,
        "brand_new.txt",
        &DiffOptions::default(),
    )
    .expect("untracked diff");
    assert!(untracked_diff.additions >= 1);

    apply_stash(&repo, &stashes[0].reference).expect("apply stash");
    // Reset working tree before testing `stash branch` recovery
    GitCommand::in_repo(&repo)
        .args(["reset", "--hard", "HEAD"])
        .run_checked()
        .expect("reset");
    let _ = std::fs::remove_file(repo.join("brand_new.txt"));
    branch_from_stash(&repo, &stashes[0].reference, "recovered/wip").expect("stash branch");

    // Independent Patch Shelf (does NOT touch refs/stash)
    assert!(
        list_stashes_detailed(&repo)
            .expect("empty stashes")
            .is_empty()
    );
    std::fs::write(repo.join("unstaged.txt"), "shelved-change\n").expect("edit");
    std::fs::write(repo.join("scratch.txt"), "scratch-untracked\n").expect("scratch");

    let shelf = shelve_selected_files(
        &repo,
        "WIP Experiment",
        &["unstaged.txt".to_string(), "scratch.txt".to_string()],
        true,
    )
    .expect("shelve");
    assert!(
        list_stashes_detailed(&repo)
            .expect("refs/stash untouched")
            .is_empty()
    );
    assert!(!repo.join("scratch.txt").exists());
    assert_eq!(list_shelves(&repo).expect("list shelves").len(), 1);

    let shelf_diff =
        load_shelf_file_diff(&repo, &shelf.id, "unstaged.txt", &DiffOptions::default())
            .expect("shelf diff");
    assert!(shelf_diff.additions >= 1);

    restore_shelf(&repo, &shelf.id, true).expect("restore keep");
    assert!(repo.join("scratch.txt").is_file());
    assert_eq!(list_shelves(&repo).expect("kept").len(), 1);
    delete_shelf(&repo, &shelf.id).expect("delete shelf");
    assert!(list_shelves(&repo).expect("deleted").is_empty());

    let _ = std::fs::remove_dir_all(&root);
}

#[test]
#[allow(clippy::too_many_lines)]
fn multi_commit_history_blame_compare_gutter_markdown_and_repo_mgmt() {
    let root = temp_workspace("analysis_mgmt");
    let repo = root.join("analysis-repo");
    init_repo(&repo);
    let c1 = commit_file(&repo, "main.rs", "fn a() {}\nfn b() {}\n", "add main.rs");
    let c2 = commit_file(
        &repo,
        "main.rs",
        "fn a() { println!(\"hi\"); }\nfn b() {}\n",
        "update a",
    );
    let c3 = commit_file(&repo, "extra.rs", "pub const X: i32 = 1;\n", "add extra.rs");

    // Multi-commit combined net summary & diff
    let multi = load_multi_commit_summary(&repo, &[c2.clone(), c3.clone()]).expect("multi summary");
    assert_eq!(multi.commits.len(), 2);
    assert_eq!(multi.files.len(), 2);
    let mdiff = load_multi_commit_file_diff(
        &repo,
        &[c2.clone(), c3.clone()],
        "main.rs",
        &DiffOptions::default(),
    )
    .expect("multi diff");
    assert!(mdiff.additions >= 1);

    // File history & Blame
    let fh = load_file_history(&repo, "main.rs", 20).expect("file history");
    assert_eq!(fh.len(), 2);
    let blame = load_file_blame(&repo, "main.rs", None).expect("blame");
    assert_eq!(blame.len(), 2);
    assert_eq!(blame[0].sha, c2);
    assert_eq!(blame[1].sha, c1);

    // Revision Compare (c1..c3 and c1..WorkingTree)
    let cmp = compare_revisions(
        &repo,
        &CompareTarget::Ref(c1.clone()),
        &CompareTarget::Ref(c3),
    )
    .expect("compare");
    assert_eq!(cmp.files.len(), 2);
    assert_eq!(cmp.commits_between.len(), 2);
    let cdiff = load_compare_file_diff(
        &repo,
        &CompareTarget::Ref(c1),
        &CompareTarget::WorkingTree,
        "main.rs",
        &DiffOptions::default(),
    )
    .expect("compare diff");
    assert!(cdiff.additions >= 1);

    // Inline editor gutter diff + single-hunk rollback
    let edited_src = "fn a() { println!(\"hi\"); }\nfn b() { /* edited */ }\n";
    std::fs::write(repo.join("main.rs"), edited_src).expect("modify main.rs");
    let gutter = load_file_gutter_diff(&repo, "main.rs").expect("gutter diff");
    assert!(!gutter.hunks.is_empty());
    let rolled = rollback_hunk_in_text(edited_src, &gutter.hunks[0]).expect("rollback editor hunk");
    gitrust_core::write_project_file(&repo, "main.rs", &rolled).expect("write reverted");
    let after_revert = std::fs::read_to_string(repo.join("main.rs")).expect("read back");
    assert!(!after_revert.contains("edited"));

    // Markdown parser via gitrust_core::markdown::parse_document
    let doc = gitrust_core::markdown::parse_document(
        "# Title\n\nHello **world**\n\n- item 1\n\n```rust\nfn main() {}\n```\n",
        true,
    );
    assert!(
        doc.blocks
            .iter()
            .any(|b| matches!(b, gitrust_core::markdown::Block::Heading { level: 1, .. }))
    );
    assert!(doc.blocks.iter().any(|b| matches!(
        b,
        gitrust_core::markdown::Block::Code { language, .. } if language == "rust"
    )));

    // Remotes (separate fetch & push URLs), LFS status & Submodule parser
    add_remote(
        &repo,
        "upstream",
        "https://example.com/fetch.git",
        Some("git@example.com:push.git"),
    )
    .expect("add remote");
    let remotes = list_remotes(&repo).expect("list remotes");
    assert_eq!(remotes.len(), 1);
    assert_eq!(remotes[0].fetch_url, "https://example.com/fetch.git");
    assert_eq!(remotes[0].push_url, "git@example.com:push.git");

    set_remote_urls(
        &repo,
        "upstream",
        "https://example.com/fetch2.git",
        Some("git@example.com:push2.git"),
    )
    .expect("set urls");
    rename_remote(&repo, "upstream", "origin").expect("rename");
    let remotes2 = list_remotes(&repo).expect("list remotes 2");
    assert_eq!(remotes2[0].name, "origin");
    assert_eq!(remotes2[0].push_url, "git@example.com:push2.git");
    remove_remote(&repo, "origin").expect("remove");
    assert!(list_remotes(&repo).expect("empty remotes").is_empty());

    let _lfs = inspect_lfs_status(&repo);
    let subs = parse_submodule_status(
        "-0123456789abcdef0123456789abcdef01234567 libs/foo\n+fedcba9876543210fedcba9876543210fedcba98 libs/bar (v1.2)\n",
    );
    assert_eq!(subs.len(), 2);
    assert_eq!(subs[0].state, SubmoduleState::Uninitialized);
    assert_eq!(subs[1].state, SubmoduleState::ModifiedCommit);
    assert_eq!(subs[1].describe.as_deref(), Some("(v1.2)"));

    let _ = std::fs::remove_dir_all(&root);
}
