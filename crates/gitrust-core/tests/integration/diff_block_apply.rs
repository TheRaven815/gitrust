//! Integration tests covering block-level diff application (`diff_apply.rs`), undo stack
//! enforcement, multi-hunk staging, stale HEAD/fingerprint guards, and diff edge cases.

use gitrust_core::{
    BlockApplyMode, BlockUndoStack, apply_block_to_bytes, apply_working_tree_block, discard_block,
    discard_hunk, load_raw_file_patch, parse_raw_file_patch, read_working_tree_status,
    restore_working_tree_bytes, stage_block, stage_hunk, unstage_block, unstage_hunk,
    update_index_hunks,
};

use crate::common::{TempTestDir, commit_file, git_ok, init_fresh_repo};

#[test]
fn apply_block_to_bytes_supports_replace_and_append_modes_with_crlf() {
    let patch_text = b"diff --git a/f.txt b/f.txt\r\n--- a/f.txt\r\n+++ b/f.txt\r\n@@ -1,4 +1,3 @@\r\n line1\r\n-old_a\r\n-old_b\r\n+new_a\r\n line4\r\n";
    let parsed = parse_raw_file_patch(patch_text).expect("parse crlf raw patch");
    let postimage = b"line1\r\nnew_a\r\nline4\r\n";

    let replaced = apply_block_to_bytes(postimage, &parsed, 0, 0, BlockApplyMode::Replace)
        .expect("replace mode reverts block to preimage");
    assert_eq!(replaced, b"line1\r\nold_a\r\nold_b\r\nline4\r\n");

    let appended = apply_block_to_bytes(postimage, &parsed, 0, 0, BlockApplyMode::Append)
        .expect("append mode keeps postimage and appends preimage");
    assert!(appended.windows(b"new_a".len()).any(|w| w == b"new_a"));
    assert!(appended.windows(b"old_a".len()).any(|w| w == b"old_a"));
}

#[test]
fn block_undo_stack_pops_lifo_and_enforces_step_limit() {
    let mut stack = BlockUndoStack::new();
    for i in 0..25_usize {
        stack.push("src/lib.rs", format!("version-{i}").into_bytes());
    }
    // Max 20 steps retained; most recent popped first.
    let mut popped = Vec::new();
    while let Some(bytes) = stack.pop("src/lib.rs") {
        popped.push(String::from_utf8(bytes).expect("utf8"));
    }
    assert_eq!(popped.len(), 20);
    assert_eq!(popped[0], "version-24");
    assert_eq!(popped[19], "version-5");
}

#[test]
fn working_tree_block_apply_and_restore_roundtrip() {
    let tmp = TempTestDir::new("diff_block_wt");
    let repo = tmp.path().join("repo");
    init_fresh_repo(&repo);
    commit_file(
        &repo,
        "code.rs",
        "fn a() {}\nfn b() {}\nfn c() {}\n",
        "base",
    );
    std::fs::write(
        repo.join("code.rs"),
        "fn a() {}\nfn b_updated() {}\nfn c() {}\n",
    )
    .expect("edit code.rs");

    let before = apply_working_tree_block(&repo, "code.rs", 0, 0, BlockApplyMode::Replace, None)
        .expect("apply working tree block");
    assert_eq!(before, b"fn a() {}\nfn b_updated() {}\nfn c() {}\n");
    assert_eq!(
        std::fs::read_to_string(repo.join("code.rs")).expect("read"),
        "fn a() {}\nfn b() {}\nfn c() {}\n"
    );

    restore_working_tree_bytes(&repo, "code.rs", &before).expect("restore");
    assert_eq!(
        std::fs::read_to_string(repo.join("code.rs")).expect("read restored"),
        "fn a() {}\nfn b_updated() {}\nfn c() {}\n"
    );
}

#[test]
fn stage_hunk_rejects_stale_head_oid_and_stale_diff_fingerprint() {
    let tmp = TempTestDir::new("diff_stale_guards");
    let repo = tmp.path().join("repo");
    init_fresh_repo(&repo);
    let head = commit_file(&repo, "file.txt", "a\nb\nc\n", "base");

    std::fs::write(repo.join("file.txt"), "a_mod\nb\nc\n").expect("edit");
    let raw = load_raw_file_patch(&repo, "file.txt", false)
        .expect("raw patch")
        .expect("patch present");

    // Wrong HEAD OID must fail cleanly.
    let err_head = stage_hunk(
        &repo,
        "file.txt",
        0,
        Some("0000000000000000000000000000000000000000"),
        Some(raw.diff_fingerprint),
    )
    .expect_err("stale HEAD OID must reject stage_hunk");
    assert!(!err_head.technical_detail().is_empty());

    // Wrong fingerprint must fail cleanly.
    let err_fp = stage_hunk(
        &repo,
        "file.txt",
        0,
        Some(&head),
        Some(raw.diff_fingerprint ^ 0xDEAD_BEEF),
    )
    .expect_err("stale fingerprint must reject stage_hunk");
    assert!(!err_fp.technical_detail().is_empty());

    // Exact HEAD OID and fingerprint succeed.
    stage_hunk(
        &repo,
        "file.txt",
        0,
        Some(&head),
        Some(raw.diff_fingerprint),
    )
    .expect("fresh stage_hunk succeeds");
}

#[test]
fn multi_hunk_update_index_and_block_stage_unstage_discard() {
    let tmp = TempTestDir::new("diff_multi_hunk");
    let repo = tmp.path().join("repo");
    init_fresh_repo(&repo);

    let base = "\
l1
l2
l3
l4
l5
l6
l7
l8
l9
l10
l11
l12
l13
l14
l15
l16
l17
l18
l19
l20
";
    commit_file(&repo, "multi.txt", base, "base");

    let edited = base
        .replace("l1\n", "L1\n")
        .replace("l10\n", "L10\n")
        .replace("l20\n", "L20\n");
    std::fs::write(repo.join("multi.txt"), edited).expect("edit 3 hunks");

    let raw = load_raw_file_patch(&repo, "multi.txt", false)
        .expect("raw patch")
        .expect("patch present");
    assert_eq!(raw.hunks.len(), 3);

    // Stage hunks 0 and 2 together, leaving hunk 1 unstaged.
    update_index_hunks(&repo, "multi.txt", &[0, 2], true, None, None).expect("stage 0 & 2");
    let staged = git_ok(&repo, &["show", ":multi.txt"]);
    assert!(staged.contains("L1\n"));
    assert!(staged.contains("l10\n"));
    assert!(staged.contains("L20\n"));

    // Unstage hunk 0 via unstage_hunk.
    unstage_hunk(&repo, "multi.txt", 0, None, None).expect("unstage 0");
    let staged2 = git_ok(&repo, &["show", ":multi.txt"]);
    assert!(staged2.contains("l1\n"));
    assert!(staged2.contains("L20\n"));

    // Stage block 0 of hunk 0, then unstage it, then discard block 0.
    stage_block(&repo, "multi.txt", 0, 0, None, None).expect("stage block 0");
    unstage_block(&repo, "multi.txt", 0, 0, None, None).expect("unstage block 0");
    discard_block(&repo, "multi.txt", 0, 0, None).expect("discard block 0");
    assert!(
        std::fs::read_to_string(repo.join("multi.txt"))
            .expect("read")
            .starts_with("l1\n")
    );

    // Discard remaining unstaged hunk (`L10`).
    discard_hunk(&repo, "multi.txt", 0, None).expect("discard remaining hunk");
    let status = read_working_tree_status(&repo).expect("status");
    let entry = status
        .entries
        .iter()
        .find(|e| e.path == "multi.txt")
        .expect("multi.txt still has staged L20");
    assert!(entry.has_staged());
    assert!(!entry.has_unstaged());
}
