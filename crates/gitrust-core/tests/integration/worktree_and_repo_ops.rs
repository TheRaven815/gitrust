//! Integration tests covering Git worktree lifecycle, repository initialization,
//! local clone destination inference, missing path repair, remote management,
//! file blame, revision comparison, and project file read/write roundtrips.

use gitrust_core::{
    CloneOptions, CompareTarget, DiffOptions, HistoryQuery, HistoryScope, RegistryHandle,
    RepoHealth, add_local_repo, add_remote, check_repo_health, clone_repository, compare_revisions,
    create_worktree, infer_repo_dir_name, init_repository, list_remotes,
    list_worktrees_detailed, load_commit_detail, load_commit_history, load_file_blame,
    load_file_gutter_diff, load_file_history, lock_worktree, parse_submodule_status,
    parse_worktree_porcelain, read_project_file, remove_remote, remove_worktree, rename_remote,
    repair_missing_repo, resolve_picked_clone_destination, set_remote_urls, unlock_worktree,
    write_project_file,
};

use crate::common::{TempTestDir, commit_file, git_ok, init_fresh_repo};

#[test]
fn worktree_create_lock_unlock_list_and_remove_lifecycle() {
    let tmp = TempTestDir::new("wt_lifecycle");
    let main_repo = tmp.path().join("main-repo");
    init_fresh_repo(&main_repo);
    commit_file(&main_repo, "README.md", "hello\n", "init");

    let linked_path = tmp.path().join("wt-feature");
    let created = create_worktree(&main_repo, &linked_path, "feat/wt", true, None)
        .expect("create linked worktree");
    assert!(created.exists());

    lock_worktree(&main_repo, &linked_path, Some("active PR")).expect("lock worktree");
    let listed = list_worktrees_detailed(&main_repo).expect("list worktrees");
    assert_eq!(listed.len(), 2);
    let linked = listed.iter().find(|w| !w.is_main).expect("linked entry");
    assert_eq!(linked.branch, "feat/wt");
    assert!(linked.is_locked);
    assert_eq!(linked.lock_reason.as_deref(), Some("active PR"));

    unlock_worktree(&main_repo, &linked_path).expect("unlock worktree");
    remove_worktree(&main_repo, &linked_path, false, None).expect("remove worktree");
    let after = list_worktrees_detailed(&main_repo).expect("list after remove");
    assert_eq!(after.len(), 1);
}

#[test]
fn parse_worktree_porcelain_handles_main_detached_bare_locked_and_prunable() {
    let sample = "\
worktree /repos/app
HEAD 1111111111111111111111111111111111111111
branch refs/heads/main

worktree /repos/app-detached
HEAD 2222222222222222222222222222222222222222
detached
locked maintenance window

worktree /repos/app-gone
HEAD 3333333333333333333333333333333333333333
branch refs/heads/old
prunable gitdir file points to non-existent location
";
    let parsed = parse_worktree_porcelain(sample);
    assert_eq!(parsed.len(), 3);
    assert!(parsed[0].is_main);
    assert_eq!(parsed[0].branch, "main");
    assert!(parsed[1].is_detached);
    assert!(parsed[1].is_locked);
    assert_eq!(parsed[1].lock_reason.as_deref(), Some("maintenance window"));
    assert!(parsed[2].is_prunable);
    assert!(parsed[2].prunable_reason.is_some());
}

#[test]
fn init_repository_and_repair_missing_path_bump_revision() {
    let tmp = TempTestDir::new("init_and_repair");
    let repo_v1 = tmp.path().join("project-v1");
    let resolved = init_repository(&repo_v1, Some("main"), false).expect("init repo");
    assert!(resolved.worktree_root.exists());
    git_ok(&repo_v1, &["config", "user.name", "GitRust Test"]);
    git_ok(&repo_v1, &["config", "user.email", "test@gitrust.local"]);
    commit_file(&repo_v1, "init.txt", "v1\n", "first");

    let reg = RegistryHandle::open_in_memory().expect("reg");
    let rec = add_local_repo(&reg, &repo_v1).expect("register");
    assert!(matches!(check_repo_health(&rec), RepoHealth::Healthy(_)));

    let repo_v2 = tmp.path().join("project-v2");
    std::fs::rename(&repo_v1, &repo_v2).expect("move repo");
    assert_eq!(check_repo_health(&rec), RepoHealth::MissingOnDisk);

    let repaired = repair_missing_repo(&reg, rec.id, &repo_v2).expect("repair missing");
    assert!(repaired.path_revision.0 > rec.path_revision.0);
    assert!(!repaired.is_missing);
    assert!(matches!(
        check_repo_health(&repaired),
        RepoHealth::Healthy(_)
    ));
}

#[test]
fn clone_local_repo_with_inferred_destination_succeeds() {
    let tmp = TempTestDir::new("clone_inferred");
    let src = tmp.path().join("awesome-service");
    init_fresh_repo(&src);
    commit_file(&src, "lib.rs", "pub fn ok() -> bool { true }\n", "initial");

    let url = src.to_string_lossy().into_owned();
    assert_eq!(
        infer_repo_dir_name(&url).as_deref(),
        Some("awesome-service")
    );

    let picked_parent = tmp.path().join("clones");
    std::fs::create_dir_all(&picked_parent).expect("mkdir clones");
    let dest = resolve_picked_clone_destination(&picked_parent, &url);
    assert_eq!(
        dest.file_name().and_then(|s| s.to_str()),
        Some("awesome-service")
    );

    let cloned = clone_repository(
        &CloneOptions {
            url,
            destination: dest.clone(),
            branch: None,
            shallow_depth: None,
        },
        None,
        |_| {},
    )
    .expect("clone local repo");
    assert!(cloned.worktree_root.join("lib.rs").exists());
}

#[test]
fn remote_management_crud_and_secret_redaction_work() {
    let tmp = TempTestDir::new("remote_mgmt_crud");
    let repo = tmp.path().join("repo");
    init_fresh_repo(&repo);
    commit_file(&repo, "a.txt", "1\n", "init");

    add_remote(
        &repo,
        "upstream",
        "https://alice:topsecret@example.com/org/repo.git",
        Some("git@example.com:org/repo-push.git"),
    )
    .expect("add remote");

    let remotes = list_remotes(&repo).expect("list remotes");
    assert_eq!(remotes.len(), 1);
    assert_eq!(remotes[0].name, "upstream");
    assert!(!remotes[0].fetch_url.contains("topsecret"));
    assert!(remotes[0].push_url.contains("repo-push.git"));

    set_remote_urls(&repo, "upstream", "https://example.com/org/new.git", None)
        .expect("set remote urls");
    // Unsetting push_url (`None`) must remove `remote.upstream.pushurl` rather than writing a hardcoded pushurl.
    let pushurl_cfg = gitrust_core::GitCommand::in_repo(&repo)
        .args(["config", "--get", "remote.upstream.pushurl"])
        .output()
        .expect("check pushurl config");
    assert!(
        !pushurl_cfg.success(),
        "remote.upstream.pushurl should be unset when push_url is None"
    );
    rename_remote(&repo, "upstream", "origin").expect("rename remote");
    let after_rename = list_remotes(&repo).expect("list after rename");
    assert_eq!(after_rename[0].name, "origin");
    assert!(after_rename[0].fetch_url.contains("new.git"));

    remove_remote(&repo, "origin").expect("remove remote");
    assert!(list_remotes(&repo).expect("empty remotes").is_empty());
}

#[test]
fn parse_submodule_status_classifies_all_four_states() {
    let sample = "\
 1111111111111111111111111111111111111111 libs/clean (v1.0.0)
-2222222222222222222222222222222222222222 libs/uninit
+3333333333333333333333333333333333333333 libs/dirty module (heads/main)
U4444444444444444444444444444444444444444 libs/conflict dir
";
    let parsed = parse_submodule_status(sample);
    assert_eq!(parsed.len(), 4);
    assert_eq!(parsed[0].state, gitrust_core::SubmoduleState::UpToDate);
    assert_eq!(parsed[0].describe.as_deref(), Some("(v1.0.0)"));
    assert_eq!(parsed[1].state, gitrust_core::SubmoduleState::Uninitialized);
    assert_eq!(
        parsed[2].state,
        gitrust_core::SubmoduleState::ModifiedCommit
    );
    assert_eq!(parsed[2].path, "libs/dirty module");
    assert_eq!(parsed[2].describe.as_deref(), Some("(heads/main)"));
    assert_eq!(parsed[3].state, gitrust_core::SubmoduleState::MergeConflict);
    assert_eq!(parsed[3].path, "libs/conflict dir");
    assert_eq!(parsed[3].describe, None);
}

#[test]
fn blame_file_history_and_commit_detail_attribute_multi_commit_edits() {
    let tmp = TempTestDir::new("blame_history_detail");
    let repo = tmp.path().join("repo");
    init_fresh_repo(&repo);
    commit_file(&repo, "src/app.rs", "fn a() {}\n", "feat: add a");
    commit_file(&repo, "src/app.rs", "fn a() {}\nfn b() {}\n", "feat: add b");

    let blame = load_file_blame(&repo, "src/app.rs", None).expect("load blame");
    assert_eq!(blame.len(), 2);
    assert_eq!(blame[0].summary, "feat: add a");
    assert_eq!(blame[1].summary, "feat: add b");
    assert!(blame[0].is_group_start);
    assert!(blame[1].is_group_start);

    let file_hist = load_file_history(&repo, "src/app.rs", 10).expect("file history");
    assert_eq!(file_hist.len(), 2);

    let page = load_commit_history(
        &repo,
        &HistoryQuery {
            scope: HistoryScope::Head,
            limit: 10,
            ..HistoryQuery::default()
        },
    )
    .expect("commit history");
    assert_eq!(page.commits.len(), 2);

    let detail = load_commit_detail(&repo, &page.commits[0].sha).expect("commit detail");
    assert_eq!(detail.changed_files.len(), 1);
    assert_eq!(detail.changed_files[0].path, "src/app.rs");
}

#[test]
fn compare_revisions_between_ref_and_working_tree_reports_changes() {
    let tmp = TempTestDir::new("compare_revs");
    let repo = tmp.path().join("repo");
    init_fresh_repo(&repo);
    commit_file(&repo, "notes.txt", "line1\n", "c1");
    let c1 = git_ok(&repo, &["rev-parse", "HEAD"]).trim().to_string();
    commit_file(&repo, "notes.txt", "line1\nline2\n", "c2");
    std::fs::write(repo.join("notes.txt"), "line1\nline2\nline3\n").expect("modify");

    let ref_vs_ref = compare_revisions(
        &repo,
        &CompareTarget::Ref(c1.clone()),
        &CompareTarget::Ref("HEAD".to_string()),
    )
    .expect("ref vs ref");
    assert_eq!(ref_vs_ref.files.len(), 1);
    assert_eq!(ref_vs_ref.commits_between.len(), 1);

    let ref_vs_wt = compare_revisions(&repo, &CompareTarget::Ref(c1), &CompareTarget::WorkingTree)
        .expect("ref vs wt");
    assert_eq!(ref_vs_wt.files.len(), 1);
    assert!(ref_vs_wt.total_additions >= 2);
}

#[test]
fn project_files_tree_read_write_and_inline_gutter_diff_work() {
    let tmp = TempTestDir::new("project_files_gutter");
    let repo = tmp.path().join("repo");
    init_fresh_repo(&repo);
    commit_file(&repo, "src/lib.rs", "line 1\nline 2\nline 3\n", "init");

    let root_entries = gitrust_core::project_files::list_project_dir_children(&repo, "")
        .expect("list root project dir");
    assert!(root_entries.iter().any(|e| e.rel_path == "src" && e.is_dir));
    let src_entries = gitrust_core::project_files::list_project_dir_children(&repo, "src")
        .expect("list src project dir");
    assert!(
        src_entries
            .iter()
            .any(|e| e.rel_path == "src/lib.rs" && !e.is_dir)
    );

    write_project_file(
        &repo,
        "src/lib.rs",
        "line 1\nline 2 edited\nline 3\nline 4\n",
    )
    .expect("write project file");
    let content = read_project_file(&repo, "src/lib.rs", 64 * 1024).expect("read");
    assert!(content.contains("line 2 edited"));

    let gutter = load_file_gutter_diff(&repo, "src/lib.rs").expect("gutter diff");
    assert!(!gutter.hunks.is_empty());

    let diff = gitrust_core::load_working_diff(
        &repo,
        "src/lib.rs",
        gitrust_core::FileStatusKind::Modified,
        false,
        DiffOptions::default(),
    )
    .expect("working diff");
    assert!(diff.additions >= 2);
}
