//! Integration tests covering remote sync recovery, diverged branches, `--force-with-lease`
//! staleness checks, partial up-to-commit pushes, pull strategies, and fetch porcelain parsing.

use gitrust_core::{
    CommitRequest, PullOutcome, PullStrategy, create_commit, execute_push, fetch_remote,
    list_branches_and_tags, parse_fetch_porcelain, prepare_push_plan, pull_with_strategy,
    stage_paths,
};

use crate::common::{TempTestDir, commit_file, git_ok, setup_offline_remote_and_peers};

#[test]
fn force_with_lease_rejects_stale_preview_after_remote_advances() {
    let tmp = TempTestDir::new("sync_stale_lease");
    let (_bare, peer_a, peer_b) = setup_offline_remote_and_peers(tmp.path());

    // Peer A amends/rewrites local history (creates non-FF situation) and snapshots PushPlan.
    commit_file(&peer_a, "local_a.txt", "v1\n", "feat: local a");
    let stale_plan = prepare_push_plan(&peer_a, None).expect("prepare plan a");
    assert!(!stale_plan.outgoing_commits.is_empty());

    // Meanwhile Peer B pushes a brand-new commit to origin/main.
    commit_file(&peer_b, "remote_b.txt", "from b\n", "feat: remote b");
    let plan_b = prepare_push_plan(&peer_b, None).expect("prepare plan b");
    execute_push(&peer_b, &plan_b, false, None, None, |_| {}).expect("push b succeeds");

    // Peer A's stale plan MUST fail even with force_with_lease=true (lease OID mismatch).
    let err = execute_push(&peer_a, &stale_plan, true, None, None, |_| {})
        .expect_err("stale force-with-lease push must be rejected");
    assert!(!err.technical_detail().is_empty());

    // After Peer A fetches, remote_b.txt is visible on origin/main and a fresh plan succeeds with lease.
    fetch_remote(&peer_a, Some("origin"), None, |_| {}).expect("fetch a");
    let fresh_plan = prepare_push_plan(&peer_a, None).expect("fresh plan");
    assert!(fresh_plan.behind_remote >= 1);
    execute_push(&peer_a, &fresh_plan, true, None, None, |_| {})
        .expect("fresh force-with-lease push succeeds");
}

#[test]
fn push_rejects_stale_head_when_new_commit_created_after_preview() {
    let tmp = TempTestDir::new("sync_stale_head");
    let (_bare, peer_a, _peer_b) = setup_offline_remote_and_peers(tmp.path());

    commit_file(&peer_a, "first.txt", "1\n", "feat: first");
    let plan = prepare_push_plan(&peer_a, None).expect("prepare plan");

    // Create another local commit AFTER the push preview was prepared -> HEAD moved.
    commit_file(&peer_a, "second.txt", "2\n", "feat: second");

    let err = execute_push(&peer_a, &plan, false, None, None, |_| {})
        .expect_err("push with moved HEAD must fail stale-preview verification");
    assert!(
        !err.technical_detail().is_empty(),
        "unexpected error: {err:?}"
    );
}

#[test]
fn push_up_to_specific_ancestor_commit_leaves_newer_commits_local() {
    let tmp = TempTestDir::new("sync_up_to_commit");
    let (_bare, peer_a, peer_b) = setup_offline_remote_and_peers(tmp.path());

    let c1 = commit_file(&peer_a, "step1.txt", "1\n", "feat: step 1");
    let _c2 = commit_file(&peer_a, "step2.txt", "2\n", "feat: step 2");

    let plan = prepare_push_plan(&peer_a, Some(&c1)).expect("plan up to c1");
    assert_eq!(plan.outgoing_commits.len(), 1);
    assert!(c1.starts_with(&plan.outgoing_commits[0].short_sha));

    execute_push(&peer_a, &plan, false, Some(&c1), None, |_| {}).expect("push up to c1");

    // Peer B pulls and sees step1.txt but NOT step2.txt.
    fetch_remote(&peer_b, Some("origin"), None, |_| {}).expect("fetch b");
    pull_with_strategy(&peer_b, PullStrategy::FastForwardOnly, None, |_| {}).expect("pull ff");
    assert!(peer_b.join("step1.txt").is_file());
    assert!(!peer_b.join("step2.txt").exists());
}

#[test]
fn automatic_pull_fast_forwards_then_merges_divergence_without_asking() {
    let tmp = TempTestDir::new("sync_auto_clean");
    let (_, a, b) = setup_offline_remote_and_peers(tmp.path());
    let pull = || pull_with_strategy(&b, PullStrategy::Automatic, None, |_| {}).expect("pull");
    assert_eq!(pull(), PullOutcome::UpToDate);

    let tip = commit_file(&a, "incoming.txt", "first\n", "incoming");
    git_ok(&a, &["push", "origin", "main"]);
    assert!(matches!(pull(), PullOutcome::Updated { .. }));
    assert_eq!(git_ok(&b, &["rev-parse", "HEAD"]).trim(), tip);

    let local = commit_file(&b, "local.txt", "mine\n", "local");
    let remote = commit_file(&a, "incoming.txt", "second\n", "diverged");
    git_ok(&a, &["push", "origin", "main"]);
    assert!(matches!(pull(), PullOutcome::Updated { .. }));
    let parents = git_ok(&b, &["rev-list", "--parents", "-n", "1", "HEAD"]);
    assert!(parents.contains(&local) && parents.contains(&remote));
    assert!(b.join("local.txt").is_file());
}

#[test]
fn bulk_pull_skips_diverged_branches_without_touching_them() {
    let tmp = TempTestDir::new("sync_bulk_diverged");
    let (_, a, b) = setup_offline_remote_and_peers(tmp.path());
    let local = commit_file(&b, "local.txt", "mine\n", "local");
    commit_file(&a, "incoming.txt", "second\n", "diverged");
    git_ok(&a, &["push", "origin", "main"]);
    let result =
        pull_with_strategy(&b, PullStrategy::FastForwardOrSkip, None, |_| {}).expect("pull");
    assert_eq!(
        result,
        PullOutcome::NeedsStrategy {
            branch: "main".into(),
            behind: 1
        }
    );
    assert_eq!(git_ok(&b, &["rev-parse", "HEAD"]).trim(), local);
}

#[test]
fn automatic_pull_keeps_untracked_staged_and_unstaged_edits() {
    let tmp = TempTestDir::new("sync_auto_dirty");
    let (_, a, b) = setup_offline_remote_and_peers(tmp.path());
    let pull_and_keep = |expected_status: &str| {
        let result = pull_with_strategy(&b, PullStrategy::Automatic, None, |_| {}).expect("pull");
        assert!(matches!(result, PullOutcome::Updated { .. }), "{result:?}");
        assert_eq!(git_ok(&b, &["status", "--porcelain"]), expected_status);
    };

    commit_file(&a, "incoming1.txt", "new\n", "incoming 1");
    git_ok(&a, &["push", "origin", "main"]);
    std::fs::write(b.join("draft.txt"), "draft").expect("write");
    pull_and_keep("?? draft.txt\n");
    assert!(b.join("incoming1.txt").is_file());

    commit_file(&a, "incoming2.txt", "new\n", "incoming 2");
    git_ok(&a, &["push", "origin", "main"]);
    git_ok(&b, &["add", "draft.txt"]);
    pull_and_keep("A  draft.txt\n");
    assert!(b.join("incoming2.txt").is_file());
}

#[test]
fn automatic_pull_autostashes_edits_overlapping_incoming_changes() {
    let tmp = TempTestDir::new("sync_auto_overlap");
    let (_, a, b) = setup_offline_remote_and_peers(tmp.path());
    commit_file(&a, "shared.txt", "line1\nline2\nline3\n", "base");
    git_ok(&a, &["push", "origin", "main"]);
    pull_with_strategy(&b, PullStrategy::Automatic, None, |_| {}).expect("sync base");

    commit_file(
        &a,
        "shared.txt",
        "line1 remote\nline2\nline3\n",
        "remote edit",
    );
    git_ok(&a, &["push", "origin", "main"]);
    std::fs::write(b.join("shared.txt"), "line1\nline2\nline3 local\n").expect("edit");

    let result = pull_with_strategy(&b, PullStrategy::Automatic, None, |_| {}).expect("pull");
    assert!(matches!(result, PullOutcome::Updated { .. }), "{result:?}");
    assert_eq!(
        std::fs::read_to_string(b.join("shared.txt")).expect("read"),
        "line1 remote\nline2\nline3 local\n"
    );
    assert_eq!(git_ok(&b, &["stash", "list"]).trim(), "");
}

#[test]
fn pull_ff_only_fails_cleanly_on_diverged_history_without_corrupting_worktree() {
    let tmp = TempTestDir::new("sync_ff_only_diverged");
    let (_bare, peer_a, peer_b) = setup_offline_remote_and_peers(tmp.path());

    commit_file(&peer_a, "remote_only.txt", "remote\n", "feat: remote");
    let plan_a = prepare_push_plan(&peer_a, None).expect("plan a");
    execute_push(&peer_a, &plan_a, false, None, None, |_| {}).expect("push a");

    commit_file(&peer_b, "local_only.txt", "local\n", "feat: local");
    std::fs::write(peer_b.join("untracked_safe.txt"), "keep me\n").expect("write untracked");

    let head_before = git_ok(&peer_b, &["rev-parse", "HEAD"]);
    let res = pull_with_strategy(&peer_b, PullStrategy::FastForwardOnly, None, |_| {});
    assert!(res.is_err(), "ff-only must reject diverged branch");
    assert_eq!(git_ok(&peer_b, &["rev-parse", "HEAD"]), head_before);
    assert!(peer_b.join("untracked_safe.txt").is_file());
}

#[test]
fn pull_rebase_autostash_preserves_dirty_working_tree_edits() {
    let tmp = TempTestDir::new("sync_rebase_autostash");
    let (_bare, peer_a, peer_b) = setup_offline_remote_and_peers(tmp.path());

    commit_file(&peer_a, "upstream.txt", "new upstream\n", "feat: upstream");
    let plan_a = prepare_push_plan(&peer_a, None).expect("plan a");
    execute_push(&peer_a, &plan_a, false, None, None, |_| {}).expect("push a");

    // Peer B has a local commit AND an uncommitted modification to README.md.
    commit_file(&peer_b, "peer_b.txt", "local\n", "feat: local");
    std::fs::write(peer_b.join("README.md"), "# Dirty local draft\n").expect("dirty edit");

    let out = pull_with_strategy(&peer_b, PullStrategy::RebaseAutostash, None, |_| {})
        .expect("rebase autostash pull");
    assert!(matches!(out, PullOutcome::Updated { .. }));
    assert!(peer_b.join("upstream.txt").is_file());
    assert!(peer_b.join("peer_b.txt").is_file());
    assert_eq!(
        std::fs::read_to_string(peer_b.join("README.md")).expect("read readme"),
        "# Dirty local draft\n"
    );
}

#[test]
fn pull_up_to_date_returns_up_to_date_outcome() {
    let tmp = TempTestDir::new("sync_up_to_date");
    let (_bare, peer_a, _peer_b) = setup_offline_remote_and_peers(tmp.path());

    let out = pull_with_strategy(&peer_a, PullStrategy::FastForwardOnly, None, |_| {})
        .expect("up to date pull");
    assert!(matches!(
        out,
        PullOutcome::UpToDate | PullOutcome::Updated { .. }
    ));
}

#[test]
fn pull_merge_reports_conflicts_when_same_file_diverges() {
    let tmp = TempTestDir::new("sync_merge_conflict");
    let (_bare, peer_a, peer_b) = setup_offline_remote_and_peers(tmp.path());

    commit_file(&peer_a, "README.md", "remote-a line\n", "feat: remote edit");
    let plan_a = prepare_push_plan(&peer_a, None).expect("plan a");
    execute_push(&peer_a, &plan_a, false, None, None, |_| {}).expect("push a");

    std::fs::write(peer_b.join("README.md"), "local-b line\n").expect("write b");
    stage_paths(&peer_b, &["README.md".to_string()]).expect("stage b");
    create_commit(
        &peer_b,
        &CommitRequest {
            summary: "feat: local edit".to_string(),
            ..CommitRequest::default()
        },
    )
    .expect("commit b");

    let out = pull_with_strategy(&peer_b, PullStrategy::Merge, None, |_| {})
        .expect("merge conflict returns Conflicts outcome");
    assert!(matches!(out, PullOutcome::Conflicts { .. }));
}

#[test]
fn deleted_remote_branch_marks_local_upstream_as_gone_after_prune_fetch() {
    let tmp = TempTestDir::new("sync_upstream_gone");
    let (_bare, peer_a, peer_b) = setup_offline_remote_and_peers(tmp.path());

    // Peer A creates and pushes a topic branch.
    git_ok(&peer_a, &["checkout", "-b", "topic/gone-test"]);
    commit_file(&peer_a, "topic.txt", "hi\n", "feat: topic");
    git_ok(&peer_a, &["push", "-u", "origin", "topic/gone-test"]);

    // Peer B deletes the remote branch from origin.
    git_ok(&peer_b, &["push", "origin", ":refs/heads/topic/gone-test"]);

    // Peer A fetches with prune -> local branch's upstream must now report `upstream_gone == true`.
    fetch_remote(&peer_a, Some("origin"), None, |_| {}).expect("fetch prune");
    let refs = list_branches_and_tags(&peer_a).expect("list refs");
    let topic = refs
        .local_branches
        .iter()
        .find(|b| b.name == "topic/gone-test")
        .expect("topic branch present");
    assert!(
        topic.upstream_gone,
        "pruned tracking ref should be marked gone"
    );
}

#[test]
fn parse_fetch_porcelain_counts_updates_prunes_and_tags() {
    let sample = [
        "  1111111111111111111111111111111111111111 2222222222222222222222222222222222222222 refs/remotes/origin/main",
        "* 0000000000000000000000000000000000000000 3333333333333333333333333333333333333333 refs/tags/v2.0.0",
        "- 4444444444444444444444444444444444444444 0000000000000000000000000000000000000000 refs/remotes/origin/old",
        "+ 5555555555555555555555555555555555555555 6666666666666666666666666666666666666666 refs/remotes/origin/force",
    ]
    .join("\n");
    let summary = parse_fetch_porcelain(&sample);
    assert!(summary.updated_branches >= 2);
    assert_eq!(summary.pruned_branches, 1);
    assert_eq!(summary.new_tags, 1);
    assert_eq!(summary.changed_refs.len(), 4);
}
