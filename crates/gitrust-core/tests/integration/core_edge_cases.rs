//! Comprehensive domain-level edge-case tests covering status tree compaction,
//! inline word-diff & bridge bands, `SemVer` 2.0.0 & updater manifest parsing, ownership
//! generation guards, Git capabilities/versioning, GitHub URL/host normalization,
//! progress parsing, and localization.

use gitrust_core::{
    DiffOptions, FileStatusKind, GitCapabilities, GitVersion, GitVersionTuple, Locale,
    LocalePreference, OwnershipTracker, PathRevision, ProgressPhase, ReleasePlatform, SemVer,
    SshHostAliasMap, StatusEntry, StatusTreeNode, TriCheckState, UnifiedSelection,
    UpdateCheckResult, WorktreeId, build_filtered_compacted_status_tree, build_status_tree,
    compact_status_tree, compute_inline_word_diff, evaluate_update, format_update_bytes,
    github_api_base, github_branch_url, github_commit_url, github_file_line_url, github_repo_url,
    github_web_base, is_image_path, normalize_github_host, parse_git_progress_line,
    parse_github_release_manifest, parse_github_remote_url, parse_porcelain_v2_z,
    parse_sha256_manifest, parse_single_sha256_file, parse_unified_diff, select_platform_asset,
    sha256_hex, should_auto_check, verify_sha256_bytes,
};

#[test]
fn status_tree_compacts_single_child_directory_chains() {
    let entries = vec![
        StatusEntry {
            path: "a/b/c/file1.rs".to_string(),
            orig_path: None,
            index_status: Some(FileStatusKind::Modified),
            worktree_status: None,
            is_untracked: false,
            is_conflicted: false,
        },
        StatusEntry {
            path: "a/b/c/file2.rs".to_string(),
            orig_path: None,
            index_status: None,
            worktree_status: Some(FileStatusKind::Untracked),
            is_untracked: true,
            is_conflicted: false,
        },
    ];
    let tree = build_status_tree(&entries, |_| TriCheckState::Checked);
    let compacted = compact_status_tree(tree);
    assert_eq!(compacted.len(), 1);
    match &compacted[0] {
        StatusTreeNode::Directory { name, children, .. } => {
            assert_eq!(name, "a/b/c");
            assert_eq!(children.len(), 2);
        }
        StatusTreeNode::File { .. } => panic!("expected compacted directory"),
    }

    let indexed_staged: Vec<(usize, &StatusEntry)> = entries
        .iter()
        .enumerate()
        .filter(|(_, e)| e.has_staged())
        .collect();
    let staged_only =
        build_filtered_compacted_status_tree(&indexed_staged, |_| TriCheckState::Checked);
    assert_eq!(staged_only.len(), 1);
    match &staged_only[0] {
        StatusTreeNode::Directory { children, .. } => assert_eq!(children.len(), 1),
        StatusTreeNode::File { .. } => panic!("expected directory"),
    }
}

#[test]
fn unified_selection_toggle_file_and_directory_work_deterministically() {
    let entries = vec![
        StatusEntry {
            path: "src/a.rs".to_string(),
            orig_path: None,
            index_status: Some(FileStatusKind::Modified),
            worktree_status: None,
            is_untracked: false,
            is_conflicted: false,
        },
        StatusEntry {
            path: "src/b.rs".to_string(),
            orig_path: None,
            index_status: None,
            worktree_status: Some(FileStatusKind::Modified),
            is_untracked: false,
            is_conflicted: false,
        },
    ];
    let mut sel = UnifiedSelection::select_all_from(&entries);
    assert!(sel.is_selected("src/a.rs"));
    assert!(sel.is_selected("src/b.rs"));

    sel.toggle_file("src/a.rs");
    assert!(!sel.is_selected("src/a.rs"));
    assert!(sel.is_selected("src/b.rs"));

    sel.toggle_directory("src", &entries);
    assert!(sel.is_selected("src/a.rs"));
    assert!(sel.is_selected("src/b.rs"));
}

#[test]
fn porcelain_v2_z_parser_preserves_type_changed_copied_renamed_and_untracked() {
    let raw = concat!(
        "# branch.oid 0123456789abcdef0123456789abcdef01234567\0",
        "# branch.head main\0",
        "# branch.upstream origin/main\0",
        "# branch.ab +3 -1\0",
        "1 T. N... 100644 120000 120000 aaaa bbbb link.txt\0",
        "2 R. N... 100644 100644 100644 aaaa bbbb R100 new.rs\0old.rs\0",
        "2 C. N... 100644 100644 100644 aaaa bbbb C100 copy.rs\0src.rs\0",
        "? untracked.md\0"
    );
    let parsed = parse_porcelain_v2_z(raw.as_bytes());
    assert_eq!(parsed.branch.as_deref(), Some("main"));
    assert_eq!(parsed.counts.ahead, 3);
    assert_eq!(parsed.counts.behind, 1);
    assert_eq!(parsed.entries.len(), 4);
    let by_path = |p: &str| {
        parsed
            .entries
            .iter()
            .find(|e| e.path == p)
            .expect("entry by path")
    };
    assert_eq!(
        by_path("link.txt").index_status,
        Some(FileStatusKind::TypeChanged)
    );
    assert_eq!(
        by_path("new.rs").index_status,
        Some(FileStatusKind::Renamed)
    );
    assert_eq!(by_path("new.rs").orig_path.as_deref(), Some("old.rs"));
    assert_eq!(
        by_path("copy.rs").index_status,
        Some(FileStatusKind::Copied)
    );
    assert!(by_path("untracked.md").is_untracked);
}

#[test]
fn inline_word_diff_highlights_multiple_disjoint_token_edits_on_same_line() {
    let (old_spans, new_spans) = compute_inline_word_diff(
        "let alpha = foo(1, 2) + beta;",
        "let alpha = bar(1, 3) + beta;",
    );
    let old_emph: Vec<_> = old_spans.iter().filter(|s| s.emphasized).collect();
    let new_emph: Vec<_> = new_spans.iter().filter(|s| s.emphasized).collect();
    assert!(
        old_emph.len() >= 2,
        "expected disjoint token highlights on old side"
    );
    assert!(
        new_emph.len() >= 2,
        "expected disjoint token highlights on new side"
    );
}

#[test]
fn image_extension_classifier_and_diff_bridge_bands_work() {
    assert!(is_image_path("assets/icon.PNG"));
    assert!(is_image_path("photos/shot.webp"));
    assert!(is_image_path("diagram.svg"));
    assert!(!is_image_path("src/main.rs"));

    let raw = "\
diff --git a/src/lib.rs b/src/lib.rs
--- a/src/lib.rs
+++ b/src/lib.rs
@@ -1,4 +1,5 @@
 fn keep() {}
-let x = 1;
+let x = 2;
+let y = 3;
 fn end() {}
";
    let computed = parse_unified_diff("src/lib.rs", raw.as_bytes(), DiffOptions::default());
    assert!(!computed.bridge_bands.is_empty());
    assert!(!computed.overview_markers.is_empty());
    assert_eq!(computed.additions, 2);
    assert_eq!(computed.deletions, 1);
}

#[test]
fn ownership_tracker_invalidates_stale_generations_on_switch_and_branch_change() {
    let tracker = OwnershipTracker::new();
    let t1 = tracker.activate(WorktreeId(1), PathRevision(1), Some("main".to_string()));
    assert!(tracker.is_current(&t1));

    let t2 = tracker
        .notify_branch_changed(Some("develop".to_string()))
        .expect("branch bump");
    assert!(!tracker.is_current(&t1));
    assert!(tracker.is_current(&t2));

    let t3 = tracker.activate(WorktreeId(2), PathRevision(1), Some("main".to_string()));
    assert!(!tracker.is_current(&t2));
    assert!(tracker.is_current(&t3));
}

#[test]
fn git_version_parsing_and_capability_matrix_thresholds() {
    let v_old = GitVersion::parse("git version 2.30.0").expect("parse 2.30");
    let v_mid = GitVersion::parse("git version 2.41.0.windows.1").expect("parse 2.41");
    let v_new = GitVersion::parse("git version 2.47.1").expect("parse 2.47");

    assert!(v_old.tuple < v_mid.tuple);
    assert!(v_mid.tuple < v_new.tuple);
    assert_eq!(v_mid.tuple, GitVersionTuple::new(2, 41, 0));

    let cap_old = GitCapabilities::from_version(v_old.tuple);
    let cap_new = GitCapabilities::from_version(v_new.tuple);
    assert!(cap_new.porcelain_v2_status);
    assert!(cap_new.merge_file_object_id);
    assert!(!cap_old.fetch_porcelain || cap_new.fetch_porcelain);
}

#[test]
fn github_remote_url_parser_and_web_urls_handle_ssh_https_and_ghes() {
    let aliases = SshHostAliasMap::default();
    let ssh = parse_github_remote_url("git@github.com:acme/gitrust.git", "origin", &aliases)
        .expect("ssh");
    assert_eq!(ssh.host, "github.com");
    assert_eq!(ssh.owner, "acme");
    assert_eq!(ssh.repo, "gitrust");

    let https = parse_github_remote_url(
        "https://git.corp.internal/platform/core.git",
        "upstream",
        &aliases,
    )
    .expect("ghes");
    assert_eq!(https.host, "git.corp.internal");
    assert_eq!(
        github_api_base(&https.host),
        "https://git.corp.internal/api/v3"
    );
    assert_eq!(github_api_base("github.com"), "https://api.github.com");
    assert_eq!(github_web_base("github.com"), "https://github.com");
    assert_eq!(
        normalize_github_host("https://GitHub.com/").expect("host"),
        "github.com"
    );

    assert!(github_repo_url(&ssh).contains("acme/gitrust"));
    assert!(github_branch_url(&ssh, "feat/ui").contains("feat/ui"));
    assert!(github_commit_url(&ssh, "abcdef1").contains("abcdef1"));
    assert!(github_file_line_url(&ssh, "main", "src/lib.rs", Some(42)).ends_with("#L42"));
}

#[test]
fn updater_semver_checksums_manifest_and_formatting_edge_cases() {
    assert!(SemVer::parse("1.2.3").is_ok());
    assert!(SemVer::parse("v1.2.3-beta.10").unwrap() > SemVer::parse("v1.2.3-beta.2").unwrap());
    assert!(SemVer::parse("1.2.3").unwrap() > SemVer::parse("1.2.3-rc.1").unwrap());
    assert!(SemVer::parse("vv1.0.0").is_err());
    assert!(SemVer::parse("1.2.3.4").is_err());

    let digest = sha256_hex(b"gitrust-p3");
    assert!(verify_sha256_bytes(b"gitrust-p3", &digest).is_ok());
    assert!(verify_sha256_bytes(b"tampered", &digest).is_err());

    let single = parse_single_sha256_file(&format!("{digest}  gitrust-0.2.0-windows-x64.zip"));
    assert_eq!(single.as_deref(), Some(digest.as_str()));

    let sums = parse_sha256_manifest(&format!("{digest}  app.zip\n"));
    assert_eq!(
        sums.get("app.zip").map(String::as_str),
        Some(digest.as_str())
    );

    let json = r#"{
        "tag_name": "v0.2.0",
        "name": "v0.2.0",
        "draft": false,
        "prerelease": false,
        "body": "Release notes",
        "html_url": "https://github.com/acme/gitrust/releases/tag/v0.2.0",
        "assets": [
            {
                "name": "gitrust-0.2.0-windows-x64.zip",
                "browser_download_url": "https://example.com/app.zip",
                "size": 1024
            }
        ]
    }"#;
    let manifest = parse_github_release_manifest(json, None).expect("manifest");
    let asset = select_platform_asset(&manifest, ReleasePlatform::WindowsX64).expect("win asset");
    assert_eq!(asset.name, "gitrust-0.2.0-windows-x64.zip");

    let eval = evaluate_update("0.1.0", &manifest, ReleasePlatform::WindowsX64).expect("eval");
    assert!(matches!(eval, UpdateCheckResult::UpdateAvailable { .. }));
    assert!(should_auto_check(None, 10_000));
    assert!(!should_auto_check(Some(9_900), 10_000));
    assert_eq!(format_update_bytes(1536), "2 KB");
    assert_eq!(format_update_bytes(1536 * 1024), "1.5 MB");
}

#[test]
fn git_progress_line_parser_extracts_all_transfer_phases() {
    let cases = [
        ("Enumerating objects: 42, done.", ProgressPhase::Enumerating),
        ("Counting objects:  50% (10/20)", ProgressPhase::Counting),
        (
            "Compressing objects: 100% (10/10), done.",
            ProgressPhase::Compressing,
        ),
        (
            "Receiving objects:  75% (15/20), 1.2 MiB | 500 KiB/s",
            ProgressPhase::Receiving,
        ),
        ("Resolving deltas:  80% (8/10)", ProgressPhase::Resolving),
    ];
    for (line, expected_phase) in cases {
        let parsed = parse_git_progress_line(line).expect("parse progress");
        assert_eq!(parsed.phase, expected_phase, "line={line}");
    }
}

#[test]
fn conflict_marker_detector_and_three_way_block_parser_handle_diff3() {
    let conflicted = "\
header
<<<<<<< HEAD
ours line
||||||| base
base line
=======
theirs line
>>>>>>> feature
footer
";
    assert!(gitrust_core::has_conflict_markers(conflicted));
    assert!(!gitrust_core::has_conflict_markers(
        "clean content\nno markers\n"
    ));

    let blocks = gitrust_core::unresolved_conflict_blocks(conflicted);
    assert_eq!(blocks.len(), 1);
    assert_eq!(blocks[0].ours.trim(), "ours line");
    assert_eq!(blocks[0].base.as_deref().map(str::trim), Some("base line"));
    assert_eq!(blocks[0].theirs.trim(), "theirs line");

    let resolved = gitrust_core::resolve_conflict_block(
        conflicted,
        0,
        gitrust_core::BlockSideChoice::BothOursFirst,
    )
    .expect("resolve block");
    assert!(!gitrust_core::has_conflict_markers(&resolved));
    assert!(resolved.contains("ours line"));
    assert!(resolved.contains("theirs line"));
}

#[test]
fn commit_draft_store_isolates_drafts_per_worktree_and_clears_cleanly() {
    let store = gitrust_core::CommitDraftStore::new();
    let wt1 = WorktreeId(10);
    let wt2 = WorktreeId(20);

    store.set(
        wt1,
        gitrust_core::CommitDraft {
            summary: "feat: wt1".to_string(),
            description: "body 1".to_string(),
            amend: false,
            signoff: true,
            no_verify: false,
        },
    );
    store.set(
        wt2,
        gitrust_core::CommitDraft {
            summary: "fix: wt2".to_string(),
            description: String::new(),
            amend: true,
            signoff: false,
            no_verify: true,
        },
    );

    assert_eq!(store.get(wt1).summary, "feat: wt1");
    assert!(store.get(wt1).signoff);
    assert_eq!(store.get(wt2).summary, "fix: wt2");
    assert!(store.get(wt2).amend);
    assert!(store.get(wt2).no_verify);

    store.clear(wt1);
    assert!(store.get(wt1).summary.is_empty());
    assert_eq!(store.get(wt2).summary, "fix: wt2");
}

#[test]
fn repo_ops_clone_source_classifier_and_dir_inference_cover_edge_cases() {
    assert!(gitrust_core::is_explicit_local_clone_source(
        "file:///tmp/repo.git"
    ));
    assert!(gitrust_core::is_explicit_local_clone_source(
        r"C:\Repos\app"
    ));
    assert!(gitrust_core::is_explicit_local_clone_source(
        "/srv/git/app.git"
    ));
    assert!(!gitrust_core::is_explicit_local_clone_source(
        "https://github.com/org/repo.git"
    ));
    assert!(!gitrust_core::is_explicit_local_clone_source(
        "git@github.com:org/repo.git"
    ));
    assert!(!gitrust_core::is_explicit_local_clone_source(
        "ssh://git@github.com/org/repo.git"
    ));

    assert_eq!(
        gitrust_core::infer_repo_dir_name("https://github.com/org/my-repo.git/").as_deref(),
        Some("my-repo")
    );
    assert_eq!(
        gitrust_core::infer_repo_dir_name("git@github.com:org/nested.repo.git").as_deref(),
        Some("nested.repo")
    );
    assert_eq!(gitrust_core::infer_repo_dir_name("   "), None);
}

#[test]
fn i18n_locale_parsing_and_localized_text_selection_work() {
    assert_eq!(
        gitrust_core::Locale::from_tag("tr-TR"),
        Some(gitrust_core::Locale::Tr)
    );
    assert_eq!(
        gitrust_core::Locale::from_tag("en_US.UTF-8"),
        Some(gitrust_core::Locale::En)
    );
    assert_eq!(gitrust_core::Locale::from_tag("fr-FR"), None);

    let label = gitrust_core::LocalizedText::new("Settings", "Ayarlar");
    assert_eq!(label.for_locale(gitrust_core::Locale::En), "Settings");
    assert_eq!(label.for_locale(gitrust_core::Locale::Tr), "Ayarlar");
}

#[test]
fn core_error_separates_user_message_from_technical_detail() {
    let err = gitrust_core::CoreError::invalid_input("branch name cannot start with '-'");
    assert!(!err.user_message(gitrust_core::Locale::En).is_empty());
    assert!(!err.user_message(gitrust_core::Locale::Tr).is_empty());
    assert!(err.technical_detail().contains("branch name"));
}

#[test]
fn watch_path_classifier_ignores_noise_and_classifies_git_internals() {
    assert!(gitrust_core::should_ignore_watch_path(
        std::path::Path::new("target/debug/gitrust")
    ));
    assert!(gitrust_core::should_ignore_watch_path(
        std::path::Path::new("node_modules/pkg/index.js")
    ));
    assert!(!gitrust_core::should_ignore_watch_path(
        std::path::Path::new("src/main.rs")
    ));

    assert_eq!(
        gitrust_core::classify_watch_path(std::path::Path::new(".git/HEAD")),
        gitrust_core::WatchEventKind::GitMetadataChanged
    );
    assert_eq!(
        gitrust_core::classify_watch_path(std::path::Path::new(".git/index")),
        gitrust_core::WatchEventKind::GitMetadataChanged
    );
    assert_eq!(
        gitrust_core::classify_watch_path(std::path::Path::new("src/lib.rs")),
        gitrust_core::WatchEventKind::WorktreeChanged
    );
}

#[test]
fn github_ssh_alias_map_and_credential_parser_handle_real_configs() {
    let ssh_cfg = "\
Host github-work
    HostName git.work.internal
    User git
Host *.corp
    HostName git.corp.example
";
    let map = gitrust_core::SshHostAliasMap::parse(ssh_cfg);
    assert_eq!(map.resolve("github-work"), "git.work.internal");
    assert_eq!(map.resolve("api.corp"), "git.corp.example");
    assert_eq!(map.resolve("github.com"), "github.com");

    let cred = "protocol=https\nhost=github.com\nusername=octocat\npassword=gho_test_token_123\n";
    assert_eq!(
        gitrust_core::parse_git_credential_password(cred).as_deref(),
        Some("gho_test_token_123")
    );
}

#[test]
fn history_query_structured_search_extracts_author_path_and_text() {
    let q = gitrust_core::HistoryQuery::parse_search_bar("author:Alice path:src/ui fix crash");
    assert_eq!(q.author.as_deref(), Some("Alice"));
    assert_eq!(q.path_filter.as_deref(), Some("src/ui"));
    assert_eq!(q.keyword.as_deref(), Some("fix crash"));
}

#[test]
fn fetch_porcelain_parser_counts_updated_new_and_pruned_refs() {
    let sample = concat!(
        "  1111111 2222222 refs/remotes/origin/main\n",
        "* 0000000 3333333 refs/remotes/origin/feat\n",
        "- 4444444 0000000 refs/remotes/origin/old\n"
    );
    let summary = gitrust_core::parse_fetch_porcelain(sample);
    assert!(summary.updated_branches >= 1);
    assert!(summary.new_branches >= 1);
    assert!(summary.pruned_branches >= 1);
}

#[test]
fn diff_parser_flags_binary_patches_and_ignores_text_mentioning_binary() {
    let bin = "\
diff --git a/img.png b/img.png
Binary files a/img.png and b/img.png differ
";
    let parsed_bin = parse_unified_diff("img.png", bin.as_bytes(), DiffOptions::default());
    assert!(parsed_bin.is_binary);

    let text = "\
diff --git a/doc.md b/doc.md
--- a/doc.md
+++ b/doc.md
@@ -1,1 +1,2 @@
 intro
+Binary files a/x and b/x differ
";
    let parsed_txt = parse_unified_diff("doc.md", text.as_bytes(), DiffOptions::default());
    assert!(!parsed_txt.is_binary);
    assert_eq!(parsed_txt.additions, 1);
}

#[test]
fn line_height_density_tiers_and_inspector_dock_pref_defaults_are_consistent() {
    assert_eq!(
        gitrust_core::LineHeightDensity::from_line_height(
            gitrust_core::LineHeightDensity::Compact.as_multiplier()
        ),
        gitrust_core::LineHeightDensity::Compact
    );
    assert_eq!(
        gitrust_core::LineHeightDensity::from_line_height(
            gitrust_core::LineHeightDensity::Default.as_multiplier()
        ),
        gitrust_core::LineHeightDensity::Default
    );
    assert_eq!(
        gitrust_core::LineHeightDensity::from_line_height(
            gitrust_core::LineHeightDensity::Relaxed.as_multiplier()
        ),
        gitrust_core::LineHeightDensity::Relaxed
    );
    let prefs = gitrust_core::AppPreferences::default();
    assert!(prefs.editor_line_numbers);
    assert!(prefs.editor_git_markers);
    assert!(!prefs.editor_inline_blame);
    assert!(!prefs.show_whitespace);
    assert!(!prefs.editor_soft_wrap);
}

#[test]
fn ci_status_aggregation_prioritizes_failure_then_running_then_success() {
    use gitrust_core::{CheckRunInfo, CiAggregateState, aggregate_ci_status};

    let make = |id: u64, name: &str, status: &str, conclusion: Option<&str>| CheckRunInfo {
        id,
        name: name.to_string(),
        status: status.to_string(),
        conclusion: conclusion.map(str::to_string),
        html_url: String::new(),
        app_name: Some("GitHub Actions".to_string()),
        summary_title: None,
    };

    let fail = aggregate_ci_status(
        "main",
        vec![
            make(1, "lint", "completed", Some("success")),
            make(2, "test", "completed", Some("failure")),
        ],
        "https://github.com/acme/repo/actions".to_string(),
    );
    assert_eq!(fail.state, CiAggregateState::Failure);

    let running = aggregate_ci_status(
        "main",
        vec![
            make(1, "lint", "completed", Some("success")),
            make(2, "build", "in_progress", None),
        ],
        "https://github.com/acme/repo/actions".to_string(),
    );
    assert_eq!(running.state, CiAggregateState::Running);

    let pass = aggregate_ci_status(
        "main",
        vec![make(1, "lint", "completed", Some("success"))],
        "https://github.com/acme/repo/actions".to_string(),
    );
    assert_eq!(pass.state, CiAggregateState::Success);
}

#[test]
fn locale_preference_and_codes_roundtrip() {
    assert_eq!(Locale::En.code(), "en");
    assert_eq!(Locale::Tr.code(), "tr");
    assert_eq!(Locale::En.native_name(), "English");
    assert_eq!(Locale::Tr.native_name(), "Türkçe");
    assert_ne!(LocalePreference::Auto, LocalePreference::Tr);
}
