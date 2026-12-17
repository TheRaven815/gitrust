//! Integration tests covering branch/tag lifecycle, upstream configuration, in-place
//! fast-forward/push without checkout, remote branch deletion, dirty checkout strategies,
//! clone URL inference, and `file://` protocol guard.

use std::path::PathBuf;

use gitrust_core::{
    CheckoutDirtyStrategy, CloneOptions, checkout_branch, clone_repository, configured_remotes,
    create_branch, create_tag, delete_branch, delete_remote_branch, delete_tag,
    fast_forward_branch_in_place, fetch_remote, infer_repo_dir_name,
    is_explicit_local_clone_source, list_branches_and_tags, list_remote_branches,
    push_branch_in_place, push_tag, rename_branch, resolve_picked_clone_destination,
    set_branch_upstream, split_remote_ref_with_remotes,
};

use crate::common::{
    TempTestDir, clone_from_embedded_bundle, commit_file, git_ok, setup_offline_remote_and_peers,
};

#[test]
fn github_publish_requires_free_origin_and_no_github_fetch_or_push_remote() {
    let tmp = TempTestDir::new("github_publish_remotes");
    let repo = tmp.path();
    crate::common::init_fresh_repo(repo);
    let can_publish = || {
        let remotes = gitrust_core::list_remotes(repo).expect("remotes");
        gitrust_core::github_api::check_github_publish_remotes(&remotes).is_ok()
    };
    assert!(can_publish());
    git_ok(
        repo,
        &[
            "remote",
            "add",
            "origin",
            "https://gitlab.com/org/project.git",
        ],
    );
    assert!(!can_publish());
    git_ok(repo, &["remote", "rename", "origin", "mirror"]);
    assert!(can_publish());
    git_ok(
        repo,
        &[
            "remote",
            "set-url",
            "--push",
            "mirror",
            "git@github.com:org/project.git",
        ],
    );
    assert!(!can_publish());
    git_ok(repo, &["remote", "remove", "mirror"]);
    git_ok(
        repo,
        &[
            "remote",
            "add",
            "upstream",
            "https://github.com/org/project.git",
        ],
    );
    assert!(!can_publish());
}

#[test]
fn set_and_unset_branch_upstream_updates_tracking_metadata() {
    let tmp = TempTestDir::new("remote_upstream_set");
    let (_bare, peer_a, _peer_b) = setup_offline_remote_and_peers(tmp.path());

    create_branch(&peer_a, "feat/tracking", None, false).expect("create branch");
    set_branch_upstream(&peer_a, "feat/tracking", Some("origin/main")).expect("set upstream");

    let refs = list_branches_and_tags(&peer_a).expect("list refs");
    let br = refs
        .local_branches
        .iter()
        .find(|b| b.name == "feat/tracking")
        .expect("feat/tracking present");
    assert_eq!(br.upstream.as_deref(), Some("origin/main"));

    set_branch_upstream(&peer_a, "feat/tracking", None).expect("unset upstream");
    let refs2 = list_branches_and_tags(&peer_a).expect("list refs 2");
    let br2 = refs2
        .local_branches
        .iter()
        .find(|b| b.name == "feat/tracking")
        .expect("feat/tracking still present");
    assert!(br2.upstream.is_none());
}

#[test]
fn fast_forward_and_push_inactive_branch_in_place_without_checkout() {
    let tmp = TempTestDir::new("remote_in_place_ops");
    let (_bare, peer_a, peer_b) = setup_offline_remote_and_peers(tmp.path());

    // Peer B switches to a side branch while `main` stays inactive.
    create_branch(&peer_b, "work-side", None, true).expect("checkout work-side");
    assert_eq!(
        git_ok(&peer_b, &["branch", "--show-current"]).trim(),
        "work-side"
    );

    // Peer A advances `main` and pushes.
    let new_main = commit_file(&peer_a, "adv.txt", "advanced\n", "feat: advance main");
    git_ok(&peer_a, &["push", "origin", "main"]);

    // Peer B fetches and fast-forwards inactive `main` in-place while staying on `work-side`.
    fetch_remote(&peer_b, Some("origin"), None, |_| {}).expect("fetch b");
    fast_forward_branch_in_place(&peer_b, "main").expect("ff main in place");
    assert_eq!(
        git_ok(&peer_b, &["branch", "--show-current"]).trim(),
        "work-side"
    );
    assert_eq!(
        git_ok(&peer_b, &["rev-parse", "refs/heads/main"]).trim(),
        new_main
    );

    // Push inactive `side-push` in place without checking it out.
    create_branch(&peer_b, "side-push", None, false).expect("create side-push");
    push_branch_in_place(&peer_b, "side-push", None, None, |_| {})
        .expect("push side-push in place");
    let remote_heads =
        list_remote_branches(git_ok(&peer_b, &["remote", "get-url", "origin"]).trim())
            .expect("ls-remote");
    assert!(remote_heads.contains(&"side-push".to_string()));
}

#[test]
fn delete_local_unmerged_requires_force_and_delete_remote_removes_ref() {
    let tmp = TempTestDir::new("remote_delete_branch");
    let (_bare, peer_a, _peer_b) = setup_offline_remote_and_peers(tmp.path());

    // Clean any autocrlf differences from bundle checkout before testing strict FailIfDirty switch.
    git_ok(&peer_a, &["checkout", "--", "."]);
    create_branch(&peer_a, "unmerged-local", None, true).expect("create unmerged local");
    commit_file(&peer_a, "unmerged.txt", "only here\n", "wip");
    checkout_branch(&peer_a, "main", CheckoutDirtyStrategy::FailIfDirty).expect("back to main");

    // Safe delete (-d) rejects unpushed unmerged branch; force delete (-D) succeeds.
    assert!(delete_branch(&peer_a, "unmerged-local", false, None).is_err());
    delete_branch(&peer_a, "unmerged-local", true, None).expect("force delete local");

    // Push a branch and delete its remote ref via `origin/remote-to-drop`.
    create_branch(&peer_a, "remote-to-drop", None, true).expect("create remote-to-drop");
    commit_file(&peer_a, "remote.txt", "drop me\n", "remote wip");
    git_ok(&peer_a, &["push", "-u", "origin", "remote-to-drop"]);
    checkout_branch(&peer_a, "main", CheckoutDirtyStrategy::FailIfDirty).expect("back to main 2");
    delete_remote_branch(&peer_a, "origin/remote-to-drop").expect("delete remote branch");
    let refs = list_branches_and_tags(&peer_a).expect("refs");
    assert!(
        !refs
            .remote_branches
            .iter()
            .any(|b| b.name == "origin/remote-to-drop")
    );
}

#[test]
fn rename_branch_and_create_push_delete_annotated_tag() {
    let tmp = TempTestDir::new("remote_tag_ops");
    let (_bare, peer_a, peer_b) = setup_offline_remote_and_peers(tmp.path());

    create_branch(&peer_a, "old-name", None, false).expect("create old");
    rename_branch(&peer_a, "old-name", "new-name").expect("rename");
    let refs = list_branches_and_tags(&peer_a).expect("refs");
    assert!(refs.local_branches.iter().any(|b| b.name == "new-name"));
    assert!(!refs.local_branches.iter().any(|b| b.name == "old-name"));

    create_tag(&peer_a, "v9.9.9", None, Some("Release v9.9.9")).expect("create annotated tag");
    push_tag(&peer_a, "origin", "v9.9.9").expect("push tag");

    fetch_remote(&peer_b, Some("origin"), None, |_| {}).expect("fetch b");
    let refs_b = list_branches_and_tags(&peer_b).expect("refs b");
    let tag = refs_b
        .tags
        .iter()
        .find(|t| t.name == "v9.9.9")
        .expect("pushed tag visible on peer b");
    // Annotated tag must resolve to target commit OID prefix (not tag object OID).
    let head_oid = git_ok(&peer_a, &["rev-parse", "HEAD"]);
    assert!(
        head_oid.trim().starts_with(&tag.target_oid),
        "expected HEAD {} to start with {}",
        head_oid.trim(),
        tag.target_oid
    );

    delete_tag(&peer_a, "v9.9.9", Some("origin")).expect("delete local+remote tag");
}

#[test]
fn checkout_dirty_strategies_fail_carry_and_stash_pop() {
    let tmp = TempTestDir::new("remote_dirty_checkout");
    let repo = clone_from_embedded_bundle(tmp.path(), "work");

    create_branch(&repo, "other", None, false).expect("create other");
    std::fs::write(repo.join("README.md"), "# uncommitted change\n").expect("dirty readme");

    // CarryChanges succeeds and keeps the edit on the target branch.
    let carry = checkout_branch(&repo, "other", CheckoutDirtyStrategy::CarryChanges)
        .expect("carry checkout");
    assert_eq!(carry.branch, "other");
    assert!(!carry.stashed);
    assert!(
        std::fs::read_to_string(repo.join("README.md"))
            .expect("read")
            .contains("uncommitted change")
    );

    // StashAndSwitch stashes dirty edits and switches cleanly back to main.
    let stashed = checkout_branch(&repo, "main", CheckoutDirtyStrategy::StashAndSwitch)
        .expect("stash and switch checkout");
    assert_eq!(stashed.branch, "main");
    assert!(stashed.stashed);
}

#[test]
fn configured_remotes_and_slashed_remote_prefix_splitting() {
    let tmp = TempTestDir::new("remote_slashed_prefix");
    let repo = clone_from_embedded_bundle(tmp.path(), "work");
    git_ok(
        &repo,
        &[
            "remote",
            "add",
            "corp/upstream",
            "https://example.com/a.git",
        ],
    );

    let remotes = configured_remotes(&repo);
    assert!(remotes.contains(&"origin".to_string()));
    assert!(remotes.contains(&"corp/upstream".to_string()));

    let split = split_remote_ref_with_remotes("corp/upstream/feature/login", &remotes);
    assert_eq!(split, Some(("corp/upstream", "feature/login")));
    assert_eq!(
        split_remote_ref_with_remotes("origin/main", &remotes),
        Some(("origin", "main"))
    );
}

#[test]
fn local_file_url_clone_succeeds_with_inferred_destination_name() {
    let tmp = TempTestDir::new("remote_local_clone");
    let (bare, _peer_a, _peer_b) = setup_offline_remote_and_peers(tmp.path());

    let local_src = bare.to_string_lossy().into_owned();
    assert!(is_explicit_local_clone_source(&local_src));
    assert_eq!(infer_repo_dir_name(&local_src).as_deref(), Some("origin"));

    let parent = tmp.path().join("clones");
    std::fs::create_dir_all(&parent).expect("mkdir clones");
    let dest = resolve_picked_clone_destination(&parent, &local_src);
    assert_eq!(dest, parent.join("origin"));

    let cloned = clone_repository(
        &CloneOptions {
            url: local_src,
            destination: dest.clone(),
            branch: Some("main".to_string()),
            shallow_depth: None,
        },
        None,
        |_| {},
    )
    .expect("clone local repo");
    assert_eq!(cloned.worktree_root, dest);
    assert!(dest.join("README.md").is_file());
}

#[test]
fn clone_url_inference_covers_ssh_https_file_percent_and_invalid_inputs() {
    assert_eq!(
        infer_repo_dir_name("https://github.com/rust-lang/rust.git"),
        Some("rust".to_string())
    );
    assert_eq!(
        infer_repo_dir_name("ssh://git@github.com/org/my%20service.git?foo=1#bar"),
        Some("my service".to_string())
    );
    assert_eq!(
        infer_repo_dir_name("git@gitlab.com:group/sub/core-lib.git"),
        Some("core-lib".to_string())
    );
    assert_eq!(
        infer_repo_dir_name("file:///tmp/demo%20app.git"),
        Some("demo app".to_string())
    );
    assert_eq!(
        resolve_picked_clone_destination(
            &PathBuf::from("/dev/projects"),
            "https://github.com/acme/hello.git"
        ),
        PathBuf::from("/dev/projects").join("hello")
    );
    assert_eq!(infer_repo_dir_name("--evil-flag"), None);
    assert_eq!(infer_repo_dir_name("https://host/.."), None);
}
