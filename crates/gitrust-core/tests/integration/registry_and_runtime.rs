//! Integration tests covering SQLite Registry v2 schema/transactions/graph removals,
//! `PreferencesStore` roundtrip, `CoreRuntime` coalescing/cancellation, `RepoStateStamp`,
//! and `AutoFetchScheduler` / `FocusRefreshGuard`.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use gitrust_core::registry::{BatchGroup, RemovalTarget};
use gitrust_core::{
    AppPreferences, AutoFetchInterval, AutoFetchScheduler, AutoFetchScope, CURRENT_SCHEMA_VERSION,
    CoalesceMode, CoreRuntime, FocusRefreshDecision, FocusRefreshGuard, LineHeightDensity,
    NestedScanLimits, OwnershipTracker, PathRevision, PoolKind, PreferencesStore, RegistryHandle,
    RepoStateStamp, StampProbe, SubmitOutcome, TaskOptions, WorktreeId, add_local_repo,
    discover_nested_repos_pruned, resolve_git_dirs,
};

use crate::common::{TempTestDir, commit_file, init_fresh_repo};

#[test]
fn registry_v2_schema_version_and_idempotent_reopen() {
    let tmp = TempTestDir::new("reg_v2_reopen");
    let db = tmp.path().join("registry.db");

    {
        let reg = RegistryHandle::open(&db).expect("open v2");
        const { assert!(CURRENT_SCHEMA_VERSION >= 2) };
        let g = reg.create_group("Core").expect("create group");
        assert_eq!(g.name, "Core");
    }

    let reg2 = RegistryHandle::open(&db).expect("reopen v2");
    let groups = reg2.list_groups().expect("list groups");
    assert_eq!(groups.len(), 1);
    assert_eq!(groups[0].name, "Core");
}

#[test]
fn registry_register_batch_and_move_member_between_groups() {
    let tmp = TempTestDir::new("reg_batch_move");
    let workspace = tmp.path().join("ws");
    let r1 = workspace.join("svc-a");
    let r2 = workspace.join("svc-b");
    init_fresh_repo(&r1);
    init_fresh_repo(&r2);
    commit_file(&r1, "a.txt", "a\n", "init");
    commit_file(&r2, "b.txt", "b\n", "init");

    let scan = discover_nested_repos_pruned(&workspace, NestedScanLimits::default()).expect("scan");
    assert_eq!(scan.discovered.len(), 2);

    let reg = RegistryHandle::open_in_memory().expect("mem reg");
    let registered = reg
        .register_batch(
            scan.discovered,
            Some(BatchGroup::Named("Services".to_string())),
            None,
        )
        .expect("register batch");
    assert_eq!(registered.len(), 2);

    let groups = reg.list_groups().expect("groups");
    assert_eq!(groups.len(), 1);
    let src_group = groups[0].id;
    let dst_group = reg.create_group("Archive").expect("archive group").id;

    reg.move_member(registered[0].id, Some(dst_group), None)
        .expect("move member");
    assert_eq!(reg.list_group_worktrees(src_group).expect("src").len(), 1);
    assert_eq!(reg.list_group_worktrees(dst_group).expect("dst").len(), 1);
}

#[test]
fn registry_graph_aware_removal_impact_and_clear_group() {
    let tmp = TempTestDir::new("reg_removal_impact");
    let p_dir = tmp.path().join("parent");
    let c_dir = p_dir.join("child");
    init_fresh_repo(&p_dir);
    init_fresh_repo(&c_dir);

    let reg = RegistryHandle::open_in_memory().expect("reg");
    let parent = add_local_repo(&reg, &p_dir).expect("add parent");
    let child = add_local_repo(&reg, &c_dir).expect("add child");
    reg.record_nested_repo(parent.id, child.id, "child")
        .expect("record nested");

    let grp = reg.create_group("Mono").expect("group");
    reg.add_worktree_to_group(grp.id, parent.id)
        .expect("add to grp");

    let impact = reg
        .preview_removal(RemovalTarget::Unregister(parent.id))
        .expect("preview removal");
    let impacted_ids: Vec<WorktreeId> = impact.worktrees.iter().map(|(id, _, _)| *id).collect();
    assert!(impacted_ids.contains(&parent.id));
    assert!(impacted_ids.contains(&child.id));

    // Detaching nested child before unregistering parent keeps child registered.
    reg.detach_nested_repo(parent.id, child.id).expect("detach");
    assert!(reg.list_all_nested_repos().expect("no nested").is_empty());

    let unregister_impact = reg
        .preview_removal(RemovalTarget::Unregister(parent.id))
        .expect("preview unregister parent");
    reg.apply_removal(unregister_impact)
        .expect("unregister parent");
    assert_eq!(reg.list_worktrees().expect("only child left").len(), 1);

    // ClearGroup empties the group and unregisters its exclusive members.
    reg.add_worktree_to_group(grp.id, child.id)
        .expect("add child to grp");
    let clear_impact = reg
        .preview_removal(RemovalTarget::ClearGroup(grp.id))
        .expect("preview clear group");
    reg.apply_removal(clear_impact).expect("clear group");
    assert!(
        reg.list_group_worktrees(grp.id)
            .expect("empty group")
            .is_empty()
    );
    assert!(reg.list_worktrees().expect("all unregistered").is_empty());
}

#[test]
fn registry_delete_group_with_repos_removes_group_and_exclusive_members() {
    let tmp = TempTestDir::new("reg_del_group_repos");
    let a = tmp.path().join("a");
    let b = tmp.path().join("b");
    init_fresh_repo(&a);
    init_fresh_repo(&b);

    let reg = RegistryHandle::open_in_memory().expect("reg");
    let wa = add_local_repo(&reg, &a).expect("a");
    let wb = add_local_repo(&reg, &b).expect("b");
    let g1 = reg.create_group("Temp").expect("g1");
    let g2 = reg.create_group("Keep").expect("g2");
    reg.add_worktree_to_group(g1.id, wa.id).expect("wa in g1");
    reg.add_worktree_to_group(g1.id, wb.id).expect("wb in g1");
    reg.add_worktree_to_group(g2.id, wb.id)
        .expect("wb shared in g2");

    let delete_impact = reg
        .preview_removal(RemovalTarget::DeleteGroupWithRepos(g1.id))
        .expect("preview delete g1");
    reg.apply_removal(delete_impact)
        .expect("delete g1 with repos");
    let remaining = reg.list_worktrees().expect("remaining");
    assert!(remaining.iter().any(|w| w.id == wb.id));
    assert!(!remaining.iter().any(|w| w.id == wa.id));
}

#[test]
fn preferences_store_persists_p3_typography_and_editor_defaults() {
    let tmp = TempTestDir::new("prefs_p3_typography");
    let path = tmp.path().join("preferences.toml");

    {
        let store = PreferencesStore::open_with_coalesce(&path, Duration::from_millis(20))
            .expect("open prefs");
        store.update(|p| {
            p.font_family = "Cascadia Code".to_string();
            p.font_size = 15.0;
            p.line_height = LineHeightDensity::Relaxed.as_multiplier();
            p.tab_width = 2;
            p.show_whitespace = true;
            p.editor_soft_wrap = true;
            p.editor_line_numbers = false;
            p.editor_git_markers = false;
            p.editor_inline_blame = true;
            p.auto_fetch = AutoFetchInterval::Every5Min;
            p.auto_fetch_scope = AutoFetchScope::AllInGroup;
        });
        store.flush().expect("flush");
    }

    let reloaded = PreferencesStore::open(&path)
        .expect("reopen prefs")
        .snapshot();
    assert_eq!(reloaded.font_family, "Cascadia Code");
    assert!((reloaded.font_size - 15.0).abs() < 0.01);
    assert_eq!(
        LineHeightDensity::from_line_height(reloaded.line_height),
        LineHeightDensity::Relaxed
    );
    assert_eq!(reloaded.tab_width, 2);
    assert!(reloaded.show_whitespace);
    assert!(reloaded.editor_soft_wrap);
    assert!(!reloaded.editor_line_numbers);
    assert!(!reloaded.editor_git_markers);
    assert!(reloaded.editor_inline_blame);
    assert_eq!(reloaded.auto_fetch, AutoFetchInterval::Every5Min);
    assert_eq!(reloaded.auto_fetch_scope, AutoFetchScope::AllInGroup);

    let mut clamp_test = AppPreferences {
        font_size: 2.0,
        line_height: 99.0,
        tab_width: 0,
        ..AppPreferences::default()
    };
    clamp_test.sanitize();
    assert!((clamp_test.font_size - 10.0).abs() < 0.01);
    assert!((clamp_test.line_height - 2.2).abs() < 0.01);
    assert_eq!(clamp_test.tab_width, 2);
}

#[test]
fn core_runtime_coalesces_rerun_latest_and_skips_stale_ownership() {
    let mut rt = CoreRuntime::with_defaults();
    let tracker = Arc::new(OwnershipTracker::new());
    let stale_token = tracker.activate(WorktreeId(1), PathRevision(1), Some("main".to_string()));
    let _fresh = tracker.activate(WorktreeId(2), PathRevision(1), Some("dev".to_string()));

    let stale_runs = Arc::new(AtomicUsize::new(0));
    let sr_clone = Arc::clone(&stale_runs);
    let outcome = rt.submit(
        PoolKind::Detail,
        TaskOptions {
            dedup_key: Some("stale-task".to_string()),
            coalesce_mode: CoalesceMode::DropDuplicate,
            debounce: None,
            ownership: Some((Arc::clone(&tracker), stale_token)),
        },
        move || {
            sr_clone.fetch_add(1, Ordering::AcqRel);
        },
    );
    assert_eq!(outcome, SubmitOutcome::SkippedStale);
    assert_eq!(stale_runs.load(Ordering::Acquire), 0);

    let debounced_runs = Arc::new(AtomicUsize::new(0));
    for _ in 0..5 {
        let counter = Arc::clone(&debounced_runs);
        let _ = rt.submit(
            PoolKind::Status,
            TaskOptions {
                dedup_key: Some("burst-key".to_string()),
                coalesce_mode: CoalesceMode::RerunLatest,
                debounce: Some(("burst-debounce".to_string(), Duration::from_millis(40))),
                ownership: None,
            },
            move || {
                counter.fetch_add(1, Ordering::AcqRel);
            },
        );
    }
    let deadline = Instant::now() + Duration::from_secs(3);
    while debounced_runs.load(Ordering::Acquire) == 0 && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(15));
    }
    assert!(debounced_runs.load(Ordering::Acquire) >= 1);
    assert!(debounced_runs.load(Ordering::Acquire) <= 2);

    rt.shutdown();
}

#[test]
fn repo_state_stamp_detects_commit_and_focus_guard_skips_unchanged() {
    let tmp = TempTestDir::new("stamp_detect");
    let repo = tmp.path().join("repo");
    init_fresh_repo(&repo);
    commit_file(&repo, "a.txt", "v1\n", "init");

    let dirs = resolve_git_dirs(&repo).expect("resolve dirs");
    let s1 = match RepoStateStamp::probe(&dirs).expect("probe 1") {
        StampProbe::Ready(s) => s,
        other => panic!("expected Ready stamp, got {other:?}"),
    };
    let s1_repeat = match RepoStateStamp::probe(&dirs).expect("probe 2") {
        StampProbe::Ready(s) => s,
        other => panic!("expected Ready stamp, got {other:?}"),
    };
    assert!(s1.is_unchanged_since(&s1_repeat));

    let guard = FocusRefreshGuard::new();
    assert_eq!(
        guard.check_on_focus(&repo).expect("first focus"),
        FocusRefreshDecision::RefreshNeeded
    );
    assert_eq!(
        guard.check_on_focus(&repo).expect("unchanged focus"),
        FocusRefreshDecision::UnchangedSkip
    );

    commit_file(&repo, "b.txt", "v2\n", "second");
    assert_eq!(
        guard.check_on_focus(&repo).expect("changed focus"),
        FocusRefreshDecision::RefreshNeeded
    );
}

#[test]
fn auto_fetch_scheduler_starts_updates_and_drops_cleanly() {
    let rt = Arc::new(CoreRuntime::with_defaults());
    let scheduler = AutoFetchScheduler::start(
        Arc::clone(&rt),
        AutoFetchInterval::Off,
        AutoFetchScope::ActiveRepoOnly,
        |_path, _ok| {},
    )
    .expect("start auto-fetch scheduler");
    scheduler.reconfigure(
        AutoFetchInterval::Every5Min,
        AutoFetchScope::AllInGroup,
        Vec::new(),
    );
    scheduler.reconfigure(
        AutoFetchInterval::Off,
        AutoFetchScope::ActiveRepoOnly,
        Vec::new(),
    );
    drop(scheduler);
}
