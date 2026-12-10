//! Integration tests covering fast empty stash detection, stash obstruction pre-checks,
//! OID-pinned stash apply/pop/drop with explicit `--index`, and selective-file Patch Shelf restore.

use gitrust_core::{
    apply_stash_with_options, check_stash_obstructions, delete_shelf, drop_stash,
    has_any_stash_fast, list_shelves, list_stashes_detailed, pop_stash_with_options,
    read_working_tree_status, restore_shelf_files, save_stash, shelve_selected_files, stage_paths,
};

use crate::common::{TempTestDir, commit_file, init_fresh_repo};

#[test]
fn has_any_stash_fast_returns_false_without_refs_stash_and_true_after_save() {
    let tmp = TempTestDir::new("stash_fast_empty");
    let repo = tmp.path().join("repo");
    init_fresh_repo(&repo);
    commit_file(&repo, "a.txt", "v1\n", "init");

    assert!(!has_any_stash_fast(&repo).expect("fast check empty"));

    std::fs::write(repo.join("a.txt"), "v2\n").expect("edit a");
    save_stash(&repo, Some("first"), false, false).expect("save stash");
    assert!(has_any_stash_fast(&repo).expect("fast check populated"));

    let stashes = list_stashes_detailed(&repo).expect("list stashes");
    assert_eq!(stashes.len(), 1);
    drop_stash(&repo, &stashes[0].oid).expect("drop by oid");
    assert!(!has_any_stash_fast(&repo).expect("fast check empty again"));
}

#[test]
fn check_stash_obstructions_detects_colliding_untracked_or_ignored_file() {
    let tmp = TempTestDir::new("stash_obstructions");
    let repo = tmp.path().join("repo");
    init_fresh_repo(&repo);
    commit_file(&repo, ".gitignore", "*.log\n", "add gitignore");

    // Stash an untracked file `new_file.txt`.
    std::fs::write(repo.join("new_file.txt"), "stashed version\n").expect("write untracked");
    save_stash(&repo, Some("with-untracked"), true, false).expect("save stash -u");
    assert!(!repo.join("new_file.txt").exists());

    // Now place a conflicting untracked file at the exact same path -> obstruction detected!
    std::fs::write(repo.join("new_file.txt"), "local blocker\n").expect("write blocker");
    let stashes = list_stashes_detailed(&repo).expect("list stashes");
    let obstructions =
        check_stash_obstructions(&repo, &stashes[0].oid).expect("check obstructions");
    assert!(
        obstructions.iter().any(|o| o.path == "new_file.txt"),
        "expected obstruction on new_file.txt, got {obstructions:?}"
    );
}

#[test]
fn oid_pinned_stash_apply_and_drop_targets_exact_entry_even_after_new_stash() {
    let tmp = TempTestDir::new("stash_oid_pinned");
    let repo = tmp.path().join("repo");
    init_fresh_repo(&repo);
    commit_file(&repo, "f.txt", "base\n", "base");

    std::fs::write(repo.join("f.txt"), "first-wip\n").expect("edit 1");
    save_stash(&repo, Some("first-wip"), false, false).expect("save 1");
    let first_oid = list_stashes_detailed(&repo).expect("list 1")[0].oid.clone();

    // Push a second stash on top so `stash@{0}` shifts!
    std::fs::write(repo.join("f.txt"), "second-wip\n").expect("edit 2");
    save_stash(&repo, Some("second-wip"), false, false).expect("save 2");
    assert_eq!(list_stashes_detailed(&repo).expect("list 2").len(), 2);

    // Applying by `first_oid` MUST restore `first-wip` (not `second-wip`).
    apply_stash_with_options(&repo, &first_oid, false).expect("apply by oid");
    assert_eq!(
        std::fs::read_to_string(repo.join("f.txt")).expect("read f"),
        "first-wip\n"
    );

    // Dropping `first_oid` removes ONLY `first-wip`, leaving `second-wip` intact.
    drop_stash(&repo, &first_oid).expect("drop first by oid");
    let remaining = list_stashes_detailed(&repo).expect("list remaining");
    assert_eq!(remaining.len(), 1);
    assert!(remaining[0].message.contains("second-wip"));
}

#[test]
fn pop_stash_with_restore_index_preserves_staged_vs_unstaged_split() {
    let tmp = TempTestDir::new("stash_restore_index");
    let repo = tmp.path().join("repo");
    init_fresh_repo(&repo);
    commit_file(&repo, "staged.txt", "s0\n", "init s");
    commit_file(&repo, "unstaged.txt", "u0\n", "init u");

    std::fs::write(repo.join("staged.txt"), "s1\n").expect("write s1");
    stage_paths(&repo, &["staged.txt".to_string()]).expect("stage s1");
    std::fs::write(repo.join("unstaged.txt"), "u1\n").expect("write u1");

    save_stash(&repo, Some("split-index"), false, false).expect("save");
    let oid = list_stashes_detailed(&repo).expect("list")[0].oid.clone();

    pop_stash_with_options(&repo, &oid, true).expect("pop with --index");
    let status = read_working_tree_status(&repo).expect("status");
    assert!(
        status
            .entries
            .iter()
            .any(|e| e.path == "staged.txt" && e.has_staged())
    );
    assert!(
        status
            .entries
            .iter()
            .any(|e| e.path == "unstaged.txt" && e.has_unstaged())
    );
}

#[test]
fn selective_patch_shelf_restore_only_restores_chosen_files_and_keeps_entry() {
    let tmp = TempTestDir::new("shelf_selective");
    let repo = tmp.path().join("repo");
    init_fresh_repo(&repo);
    commit_file(&repo, "a.txt", "a0\n", "base a");
    commit_file(&repo, "b.txt", "b0\n", "base b");

    std::fs::write(repo.join("a.txt"), "a-shelved\n").expect("edit a");
    std::fs::write(repo.join("b.txt"), "b-shelved\n").expect("edit b");

    let shelf = shelve_selected_files(
        &repo,
        "Multi-file experiment",
        &["a.txt".to_string(), "b.txt".to_string()],
        true,
    )
    .expect("shelve a & b");
    assert_eq!(
        std::fs::read_to_string(repo.join("a.txt")).expect("read a"),
        "a0\n"
    );
    assert_eq!(
        std::fs::read_to_string(repo.join("b.txt")).expect("read b"),
        "b0\n"
    );

    // Restore ONLY `a.txt` with `keep_shelf = false` — partial restore auto-keeps the shelf!
    restore_shelf_files(&repo, &shelf.id, &["a.txt".to_string()], false)
        .expect("partial unshelve a.txt");
    assert_eq!(
        std::fs::read_to_string(repo.join("a.txt")).expect("read a after"),
        "a-shelved\n"
    );
    assert_eq!(
        std::fs::read_to_string(repo.join("b.txt")).expect("read b untouched"),
        "b0\n"
    );
    assert_eq!(
        list_shelves(&repo)
            .expect("shelf auto-kept after partial restore")
            .len(),
        1
    );

    delete_shelf(&repo, &shelf.id).expect("cleanup shelf");
    assert!(list_shelves(&repo).expect("shelves empty").is_empty());
}
