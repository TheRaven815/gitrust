//! Integration tests covering interactive rebase message persistence across conflicts,
//! standard rebase & checkout-and-rebase, squash merge conflict detection, 3-way `AcceptBoth`
//! non-duplication, and block-by-block conflict marker resolution.

use gitrust_core::{
    AdvancedOpOutcome, BlockSideChoice, ConflictResolution, InProgressOpKind, MergeMode,
    OpRecoveryOutcome, RebaseAction, abort_in_progress_op, checkout_and_rebase,
    continue_in_progress_op, detect_in_progress_op, execute_interactive_rebase, execute_merge,
    execute_rebase, has_conflict_markers, load_interactive_rebase_plan, preview_rebase,
    resolve_conflict, resolve_conflict_block, resolve_next_conflict_block,
    unresolved_conflict_blocks,
};

use crate::common::{TempTestDir, commit_file, git_ok, init_fresh_repo};

#[test]
fn accept_both_three_way_conflict_does_not_duplicate_unchanged_lines() {
    let tmp = TempTestDir::new("conflict_accept_both_3way");
    let repo = tmp.path().join("repo");
    init_fresh_repo(&repo);

    commit_file(
        &repo,
        "doc.txt",
        "header\ncommon-top\nmiddle\ncommon-bottom\nfooter\n",
        "base",
    );

    git_ok(&repo, &["checkout", "-b", "theirs"]);
    commit_file(
        &repo,
        "doc.txt",
        "header\ncommon-top\nTHEIRS-LINE\ncommon-bottom\nfooter\n",
        "theirs edit",
    );

    git_ok(&repo, &["checkout", "main"]);
    commit_file(
        &repo,
        "doc.txt",
        "header\ncommon-top\nOURS-LINE\ncommon-bottom\nfooter\n",
        "ours edit",
    );

    let merge = execute_merge(&repo, "theirs", MergeMode::Default, None).expect("merge");
    assert!(matches!(merge, AdvancedOpOutcome::Conflicts { .. }));

    resolve_conflict(&repo, "doc.txt", &ConflictResolution::AcceptBothOursFirst)
        .expect("accept both ours first");

    let resolved = std::fs::read_to_string(repo.join("doc.txt")).expect("read resolved");
    assert_eq!(
        resolved.matches("header").count(),
        1,
        "header must not be duplicated"
    );
    assert_eq!(
        resolved.matches("footer").count(),
        1,
        "footer must not be duplicated"
    );
    assert!(resolved.contains("OURS-LINE\nTHEIRS-LINE"));
    assert!(!has_conflict_markers(&resolved));

    let cont = continue_in_progress_op(&repo, InProgressOpKind::Merge).expect("continue merge");
    assert_eq!(cont, OpRecoveryOutcome::Completed);
}

#[test]
fn custom_conflict_resolution_rejects_residual_conflict_markers() {
    let tmp = TempTestDir::new("conflict_residual_reject");
    let repo = tmp.path().join("repo");
    init_fresh_repo(&repo);
    commit_file(&repo, "f.txt", "base\n", "base");

    git_ok(&repo, &["checkout", "-b", "side"]);
    commit_file(&repo, "f.txt", "side\n", "side");
    git_ok(&repo, &["checkout", "main"]);
    commit_file(&repo, "f.txt", "main\n", "main");

    let _ = execute_merge(&repo, "side", MergeMode::Default, None).expect("merge");
    let residual = "<<<<<<< HEAD\nmain\n=======\nside\n>>>>>>> side\n";
    assert!(has_conflict_markers(residual));
    assert!(
        resolve_conflict(
            &repo,
            "f.txt",
            &ConflictResolution::CustomContent(residual.to_string())
        )
        .is_err(),
        "must reject saving unresolved conflict markers"
    );
    abort_in_progress_op(&repo, InProgressOpKind::Merge).expect("abort");
}

#[test]
fn block_by_block_conflict_resolver_handles_merge_and_diff3_with_crlf() {
    let multi_block = "\
top\r\n\
<<<<<<< HEAD\r\n\
ours-1\r\n\
||||||| base\r\n\
base-1\r\n\
=======\r\n\
theirs-1\r\n\
>>>>>>> incoming\r\n\
middle\r\n\
<<<<<<< HEAD\r\n\
ours-2\r\n\
=======\r\n\
theirs-2\r\n\
>>>>>>> incoming\r\n\
bottom\r\n";

    let blocks = unresolved_conflict_blocks(multi_block);
    assert_eq!(blocks.len(), 2);

    let after_first =
        resolve_next_conflict_block(multi_block, BlockSideChoice::Ours).expect("resolve block 0");
    assert_eq!(unresolved_conflict_blocks(&after_first).len(), 1);
    assert!(after_first.contains("ours-1\r\n"));

    let after_second = resolve_conflict_block(&after_first, 0, BlockSideChoice::BothTheirsFirst)
        .expect("resolve block 1");
    assert!(unresolved_conflict_blocks(&after_second).is_empty());
    assert!(!has_conflict_markers(&after_second));
    assert!(after_second.contains("theirs-2\r\nours-2\r\n"));
}

#[test]
fn interactive_rebase_preserves_reword_messages_across_conflict_and_cleans_up() {
    let tmp = TempTestDir::new("rebase_msg_persist");
    let repo = tmp.path().join("repo");
    init_fresh_repo(&repo);
    let base = commit_file(&repo, "shared.txt", "base\n", "base");
    let _c1 = commit_file(&repo, "shared.txt", "step1\n", "commit 1");
    let _c2 = commit_file(&repo, "shared.txt", "step2\n", "commit 2");

    // Reorder c2 before c1 AND reword c1 -> triggers conflict on c2, then applies reword on c1!
    let plan = load_interactive_rebase_plan(&repo, &base, false).expect("load plan");
    assert_eq!(plan.entries.len(), 2);
    let mut reordered = vec![plan.entries[1].clone(), plan.entries[0].clone()];
    reordered[1].action = RebaseAction::Reword;
    reordered[1].new_message = Some("persisted reworded message after conflict".to_string());

    let out = execute_interactive_rebase(&repo, &plan.base_ref, &reordered).expect("exec rebase");
    assert!(matches!(out, AdvancedOpOutcome::Conflicts { .. }));

    // Resolve the first conflict and continue -> reword message MUST survive and be applied!
    resolve_conflict(
        &repo,
        "shared.txt",
        &ConflictResolution::CustomContent("resolved-step2\n".to_string()),
    )
    .expect("resolve 1");
    let mut recovery =
        continue_in_progress_op(&repo, InProgressOpKind::RebaseMerge).expect("cont 1");
    if matches!(recovery, OpRecoveryOutcome::StillConflicted(_)) {
        resolve_conflict(
            &repo,
            "shared.txt",
            &ConflictResolution::CustomContent("resolved-step1\n".to_string()),
        )
        .expect("resolve 2");
        recovery = continue_in_progress_op(&repo, InProgressOpKind::RebaseMerge).expect("cont 2");
    }
    assert_eq!(recovery, OpRecoveryOutcome::Completed);

    let log = git_ok(&repo, &["log", "-2", "--format=%s"]);
    assert!(
        log.contains("persisted reworded message after conflict"),
        "expected persisted reword message in log, got:\n{log}"
    );
    assert!(
        !repo.join(".git").join("gitrust-rebase-msgs").exists(),
        "rebase message directory must be cleaned up after completion"
    );
}

#[test]
fn interactive_rebase_rejects_leading_squash_or_fixup_before_starting() {
    let tmp = TempTestDir::new("rebase_reject_leading_squash");
    let repo = tmp.path().join("repo");
    init_fresh_repo(&repo);
    let base = commit_file(&repo, "a.txt", "0\n", "base");
    commit_file(&repo, "a.txt", "1\n", "c1");

    let mut plan = load_interactive_rebase_plan(&repo, &base, false).expect("plan");
    plan.entries[0].action = RebaseAction::Squash;
    assert!(execute_interactive_rebase(&repo, &plan.base_ref, &plan.entries).is_err());

    plan.entries[0].action = RebaseAction::Fixup;
    assert!(execute_interactive_rebase(&repo, &plan.base_ref, &plan.entries).is_err());
}

#[test]
fn standard_rebase_and_checkout_and_rebase_replay_commits_cleanly() {
    let tmp = TempTestDir::new("rebase_standard");
    let repo = tmp.path().join("repo");
    init_fresh_repo(&repo);
    commit_file(&repo, "base.txt", "base\n", "base");

    git_ok(&repo, &["checkout", "-b", "topic"]);
    commit_file(&repo, "topic.txt", "topic\n", "feat: topic");

    git_ok(&repo, &["checkout", "main"]);
    commit_file(&repo, "main.txt", "main\n", "feat: main advance");

    // Checkout and rebase `topic` onto `main`.
    let out = checkout_and_rebase(&repo, "topic", "main", false).expect("checkout and rebase");
    assert!(matches!(out, AdvancedOpOutcome::Completed { .. }));
    assert_eq!(git_ok(&repo, &["branch", "--show-current"]).trim(), "topic");
    assert!(repo.join("main.txt").is_file());
    assert!(repo.join("topic.txt").is_file());

    // Advance main again, preview rebase on `topic`, and run standard execute_rebase.
    git_ok(&repo, &["checkout", "main"]);
    commit_file(&repo, "main2.txt", "main2\n", "feat: main 2");
    git_ok(&repo, &["checkout", "topic"]);

    let preview = preview_rebase(&repo, "main").expect("preview rebase");
    assert_eq!(preview.commits_to_replay.len(), 1);
    let out2 = execute_rebase(&repo, "main", false).expect("execute rebase");
    assert!(matches!(out2, AdvancedOpOutcome::Completed { .. }));
    assert!(repo.join("main2.txt").is_file());
}

#[test]
fn squash_merge_conflict_is_detected_and_aborted_cleanly() {
    let tmp = TempTestDir::new("conflict_squash_merge");
    let repo = tmp.path().join("repo");
    init_fresh_repo(&repo);
    commit_file(&repo, "same.txt", "base\n", "base");

    git_ok(&repo, &["checkout", "-b", "sq"]);
    commit_file(&repo, "same.txt", "squash-side\n", "sq commit");

    git_ok(&repo, &["checkout", "main"]);
    commit_file(&repo, "same.txt", "main-side\n", "main commit");

    let out = execute_merge(&repo, "sq", MergeMode::Squash, None).expect("squash merge");
    assert!(matches!(out, AdvancedOpOutcome::Conflicts { .. }));

    let detected = detect_in_progress_op(&repo)
        .expect("detect")
        .expect("squash merge active");
    assert_eq!(detected.kind, InProgressOpKind::SquashMerge);

    abort_in_progress_op(&repo, InProgressOpKind::SquashMerge).expect("abort squash merge");
    assert!(detect_in_progress_op(&repo).expect("after abort").is_none());
}
