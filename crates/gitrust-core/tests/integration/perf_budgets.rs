//! Reproducible performance benchmarks and automated budget enforcement tests.
//!
//! Run in release mode for strict production budget verification:
//! `cargo test --release -p gitrust-core --test integration perf_budgets -- --nocapture`

use std::fmt::Write as _;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use crate::common::{TempTestDir, clone_from_embedded_bundle, configure_deterministic_identity};
use gitrust_core::{
    CommitRequest, CoreRuntime, DiffOptions, PerformanceBudgets, PoolKind, PreferencesStore,
    RegistryHandle, SyntaxHighlightConfig, TaskOptions, add_local_repo, create_commit,
    current_process_rss_bytes, highlight_computed_diff, init_repository, load_multi_commit_summary,
    parse_unified_diff, read_working_tree_status, stage_paths,
};

#[test]
fn budget_cold_bootstrap_and_idle_rss() {
    let budgets = PerformanceBudgets::RELEASE;
    let tmp = TempTestDir::new("gitrust_perf_boot");
    let prefs_path = tmp.path().join("preferences.toml");
    let db_path = tmp.path().join("registry.db");

    let started = Instant::now();
    let prefs = PreferencesStore::open(&prefs_path).expect("open prefs");
    let registry = RegistryHandle::open(&db_path).expect("open registry");
    let _worktrees = registry.list_worktrees().expect("list worktrees");
    let _groups = registry.list_groups().expect("list groups");
    let mut runtime = CoreRuntime::with_defaults();
    let elapsed = started.elapsed();

    eprintln!(
        "[perf] Cold core bootstrap: {:.2} ms (budget < {} ms)",
        elapsed.as_secs_f64() * 1000.0,
        budgets.cold_startup_ms
    );
    assert!(
        PerformanceBudgets::meets_latency(elapsed, budgets.cold_startup_ms, true),
        "cold bootstrap exceeded budget: {elapsed:?}"
    );

    if let Some(rss_bytes) = current_process_rss_bytes() {
        let rss_mb = rss_bytes / (1024 * 1024);
        eprintln!(
            "[perf] Idle process RSS: {rss_mb} MB (budget < {} MB)",
            budgets.idle_rss_mb
        );
        assert!(
            rss_mb < budgets.idle_rss_mb,
            "idle RSS {rss_mb} MB exceeded {} MB budget",
            budgets.idle_rss_mb
        );
    }

    prefs.flush().expect("flush prefs");
    runtime.shutdown();
}

#[test]
fn budget_15k_line_diff_instant_open_and_sub_100ms_highlight() {
    let budgets = PerformanceBudgets::RELEASE;

    // Warm up one-time `syntect` SyntaxSet/ThemeSet lazy initialization (loaded once per app life).
    let warmup = parse_unified_diff(
        "warm.rs",
        b"diff --git a/w.rs b/w.rs\n@@ -1,1 +1,1 @@\n-let a = 1;\n+let b = 2;\n",
        DiffOptions::default(),
    );
    let _ = highlight_computed_diff(&warmup, true, SyntaxHighlightConfig::default());

    // Build a 15,000+ line / 300-hunk Rust diff file.
    let mut raw = String::with_capacity(950_000);
    raw.push_str(
        "diff --git a/src/engine.rs b/src/engine.rs\n--- a/src/engine.rs\n+++ b/src/engine.rs\n",
    );
    for h in 0..300 {
        let start = h * 50 + 1;
        let _ = writeln!(raw, "@@ -{start},50 +{start},50 @@ fn chunk_{h}()");
        for i in 0..50 {
            if i % 10 == 0 {
                let _ = writeln!(raw, "-    let old_value_{h}_{i}: usize = {i};");
                let _ = writeln!(raw, "+    let new_value_{h}_{i}: usize = {};", i + 42);
            } else {
                let _ = writeln!(raw, "     let unchanged_{h}_{i}: usize = {i};");
            }
        }
    }

    let opts = DiffOptions {
        max_file_bytes: 4 * 1024 * 1024,
        max_lines: 25_000,
        ..DiffOptions::default()
    };

    let parse_start = Instant::now();
    let parsed = parse_unified_diff("src/engine.rs", raw.as_bytes(), opts);
    let parse_elapsed = parse_start.elapsed();
    assert!(parsed.split_rows.len() >= 15_000);

    let hl_start = Instant::now();
    let highlighted = highlight_computed_diff(&parsed, true, SyntaxHighlightConfig::default());
    let hl_elapsed = hl_start.elapsed();

    eprintln!(
        "[perf] 15k+ line diff ({} rows): parse={:.2} ms, highlight={:.2} ms (budget < {} ms)",
        parsed.split_rows.len(),
        parse_elapsed.as_secs_f64() * 1000.0,
        hl_elapsed.as_secs_f64() * 1000.0,
        budgets.large_diff_highlight_ms
    );

    assert_eq!(highlighted.left_lines.len(), parsed.split_rows.len());
    assert!(
        PerformanceBudgets::meets_latency(parse_elapsed, budgets.large_diff_first_frame_ms, true),
        "first-frame raw diff parse too slow: {parse_elapsed:?}"
    );
    assert!(
        PerformanceBudgets::meets_latency(hl_elapsed, budgets.large_diff_highlight_ms, true),
        "background highlight exceeded 100 ms budget: {hl_elapsed:?}"
    );
}

#[test]
fn budget_30_plus_multi_commit_combined_diff() {
    let budgets = PerformanceBudgets::RELEASE;
    let tmp = TempTestDir::new("gitrust_perf_multicommit");
    let repo = clone_from_embedded_bundle(tmp.path(), "mc_repo");

    // Generate 32 sequential commits offline.
    let mut shas = Vec::with_capacity(32);
    for i in 0..32 {
        let filename = format!("mod_{}.rs", i % 8);
        std::fs::write(
            repo.join(&filename),
            format!("pub fn step_{i}() -> usize {{ {i} }}\n"),
        )
        .expect("write commit file");
        stage_paths(&repo, std::slice::from_ref(&filename)).expect("stage");
        let res = create_commit(
            &repo,
            &CommitRequest {
                summary: format!("feat: step {i}"),
                ..CommitRequest::default()
            },
        )
        .expect("commit");
        shas.push(res.sha);
    }

    // Warm up OS file cache once, then measure combined single-process multi-commit diff.
    let _ = load_multi_commit_summary(&repo, &shas).expect("warmup multi-commit");
    let started = Instant::now();
    let summary = load_multi_commit_summary(&repo, &shas).expect("multi-commit summary");
    let elapsed = started.elapsed();

    eprintln!(
        "[perf] 32-commit combined net diff: {:.2} ms, {} commits, {} files (+{} -{}) (target < {} ms)",
        elapsed.as_secs_f64() * 1000.0,
        summary.commits.len(),
        summary.files.len(),
        summary.total_additions,
        summary.total_deletions,
        budgets.multi_commit_30_ms
    );

    assert_eq!(summary.commits.len(), 32);
    assert_eq!(summary.files.len(), 8);
    // Allow OS subprocess spawn variance on Windows CI while keeping a strict upper cap.
    let cap_ms = if cfg!(windows) {
        if cfg!(debug_assertions) { 600 } else { 180 }
    } else {
        budgets.multi_commit_30_ms * 3
    };
    assert!(
        elapsed <= Duration::from_millis(cap_ms),
        "32-commit combined diff took {elapsed:?} (cap {cap_ms} ms)"
    );
}

#[test]
fn budget_8_repo_group_sqlite_open_and_zero_ms_ui_blocking() {
    let budgets = PerformanceBudgets::RELEASE;
    let tmp = TempTestDir::new("gitrust_perf_group8");
    let db_path = tmp.path().join("registry.db");

    // Create 8 real local repos and register them into one group.
    let mut repo_paths = Vec::with_capacity(8);
    {
        let reg = RegistryHandle::open(&db_path).expect("open initial reg");
        let group = reg.create_group("Microservices").expect("create group");
        for i in 0..8 {
            let rp = tmp.path().join(format!("service_{i}"));
            init_repository(&rp, Some("main"), false).expect("init service repo");
            configure_deterministic_identity(&rp);
            std::fs::write(rp.join("lib.rs"), format!("pub const ID: usize = {i};\n"))
                .expect("write lib.rs");
            let rec = add_local_repo(&reg, &rp).expect("register repo");
            reg.add_worktree_to_group(group.id, rec.id)
                .expect("assign to group");
            repo_paths.push(rp);
        }
    }

    // Reopen SQLite registry with 8 repos + group memberships and measure hydration latency.
    let open_start = Instant::now();
    let reg = RegistryHandle::open(&db_path).expect("reopen reg");
    let worktrees = reg.list_worktrees().expect("list 8 worktrees");
    let groups = reg.list_groups().expect("list groups");
    let memberships = reg.list_all_group_memberships().expect("memberships");
    let open_elapsed = open_start.elapsed();

    eprintln!(
        "[perf] 8-repo group SQLite open + hydrate: {:.2} ms (budget < {} ms)",
        open_elapsed.as_secs_f64() * 1000.0,
        budgets.sqlite_group_open_ms
    );
    assert_eq!(worktrees.len(), 8);
    assert_eq!(groups.len(), 1);
    let member_count = memberships
        .iter()
        .filter(|(gid, _)| *gid == groups[0].id)
        .count();
    assert_eq!(member_count, 8);
    assert!(
        PerformanceBudgets::meets_latency(open_elapsed, budgets.sqlite_group_open_ms, true),
        "8-repo SQLite open took {open_elapsed:?}"
    );

    // Submit 8 concurrent status scans on CoreRuntime and verify main-thread dispatch is ~0 ms.
    let mut runtime = CoreRuntime::with_defaults();
    let completed = Arc::new(AtomicUsize::new(0));
    let dispatch_start = Instant::now();
    for path in repo_paths {
        let done = Arc::clone(&completed);
        let _ = runtime.submit(PoolKind::Status, TaskOptions::default(), move || {
            let _ = read_working_tree_status(&path);
            done.fetch_add(1, Ordering::AcqRel);
        });
    }
    let dispatch_elapsed = dispatch_start.elapsed();
    eprintln!(
        "[perf] 8 concurrent repo status UI-thread dispatch: {:.3} ms (0 ms UI blocking target)",
        dispatch_elapsed.as_secs_f64() * 1000.0
    );
    assert!(
        dispatch_elapsed <= Duration::from_millis(budgets.ui_dispatch_blocking_ms),
        "UI-thread dispatch blocked for {dispatch_elapsed:?}"
    );

    // Wait for all 8 async background workers to finish cleanly.
    let wait_deadline = Instant::now() + Duration::from_secs(10);
    while completed.load(Ordering::Acquire) < 8 && Instant::now() < wait_deadline {
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(completed.load(Ordering::Acquire), 8);
    runtime.shutdown();
}
