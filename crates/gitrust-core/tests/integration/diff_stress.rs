//! Diff engine, hunk/block patch parser, and `syntect` circuit-breaker resilience tests
//! covering corrupted inputs, binary payloads, minified 1+ MB lines, and deep syntax nesting.

use std::fmt::Write as _;

use gitrust_core::{
    CircuitBreakerReason, DiffOptions, SyntaxHighlightConfig, build_block_patch, build_hunk_patch,
    highlight_computed_diff, parse_raw_file_patch, parse_unified_diff,
};

#[test]
fn diff_parser_handles_malformed_truncated_non_utf8_and_binary_inputs_without_panicking() {
    let cases: &[(&str, &[u8])] = &[
        ("empty.rs", b""),
        ("garbage.rs", b"not a unified diff at all\nrandom lines\n@@ broken header\n"),
        (
            "truncated_hunk.rs",
            b"diff --git a/a.rs b/a.rs\n--- a/a.rs\n+++ b/a.rs\n@@ -10,5 +10,5 @@\n+only one line",
        ),
        (
            "no_newline_eof.rs",
            b"diff --git a/eof.rs b/eof.rs\n--- a/eof.rs\n+++ b/eof.rs\n@@ -1,2 +1,2 @@\n fn main() {}\n-let a = 1;\n\\ No newline at end of file\n+let a = 2;\n\\ No newline at end of file\n",
        ),
        (
            "invalid_utf8.txt",
            b"diff --git a/bad.txt b/bad.txt\n--- a/bad.txt\n+++ b/bad.txt\n@@ -1,1 +1,1 @@\n-\xff\xfe\xfd\n+\x80\x81ok\n",
        ),
        (
            "binary_nul.bin",
            b"diff --git a/bin.dat b/bin.dat\nBinary files a/bin.dat and b/bin.dat differ\n\0\0\x01\x02",
        ),
    ];

    for (path, bytes) in cases {
        let parsed = parse_unified_diff(path, bytes, DiffOptions::default());
        let hl = highlight_computed_diff(&parsed, true, SyntaxHighlightConfig::default());
        assert_eq!(hl.left_lines.len(), parsed.split_rows.len());
        assert_eq!(hl.right_lines.len(), parsed.split_rows.len());
    }

    let bin = parse_unified_diff(
        "asset.bin",
        b"diff --git a/asset.bin b/asset.bin\nBinary files a/asset.bin and b/asset.bin differ\n",
        DiffOptions::default(),
    );
    assert!(bin.is_binary);
}

#[test]
fn hunk_and_block_patch_builders_handle_edge_cases_and_crlf() {
    let patch_text = "\
diff --git a/src/lib.rs b/src/lib.rs
index 1111111..2222222 100644
--- a/src/lib.rs
+++ b/src/lib.rs
@@ -1,5 +1,6 @@
 line1
-old_a
+new_a
 line3
-old_b
+new_b
+extra_b
 line5
";
    let parsed = parse_raw_file_patch(patch_text.as_bytes()).expect("parse raw");
    assert_eq!(parsed.hunks.len(), 1);
    assert_eq!(parsed.hunks[0].blocks.len(), 2);

    let full_hunk = build_hunk_patch(&parsed, 0).expect("build hunk 0");
    let full_str = String::from_utf8_lossy(&full_hunk);
    assert!(full_str.contains("+new_a"));
    assert!(full_str.contains("+extra_b"));

    // Select only the second change block (`-old_b/+new_b/+extra_b`) inside the same hunk.
    let block = build_block_patch(&parsed, 0, 1, false).expect("build sub-hunk block patch");
    let block_str = String::from_utf8_lossy(&block);
    assert!(block_str.contains("-old_b"));
    assert!(block_str.contains("+new_b"));
    assert!(block_str.contains("+extra_b"));
    assert!(!block_str.contains("+new_a"));

    // Out-of-bounds hunk index must fail cleanly with error, never panic.
    assert!(build_hunk_patch(&parsed, 99).is_err());
}

#[test]
fn syntect_circuit_breakers_protect_against_minified_megabyte_lines_and_deep_nesting() {
    // 1. 1.2 MB single-line minified JS bundle -> LineByteLimitSkipped trips instantly.
    let mut minified = String::with_capacity(1_250_000);
    minified.push_str("diff --git a/app.min.js b/app.min.js\n--- a/app.min.js\n+++ b/app.min.js\n@@ -1,1 +1,1 @@\n-");
    for _ in 0..100_000 {
        minified.push_str("var a=1+2;");
    }
    minified.push_str("\n+");
    for _ in 0..100_000 {
        minified.push_str("var b=3+4;");
    }
    minified.push('\n');

    let parsed_min = parse_unified_diff("app.min.js", minified.as_bytes(), DiffOptions::default());
    let hl_min = highlight_computed_diff(&parsed_min, true, SyntaxHighlightConfig::default());
    assert!(
        hl_min
            .tripped_breakers
            .contains(&CircuitBreakerReason::LineByteLimitSkipped),
        "minified >4 KiB line must trip LineByteLimitSkipped"
    );

    // 2. Deeply nested JSON/JS scopes (> 24 levels) -> ScopeDepthReset trips cleanly.
    let open = "{\"a\":".repeat(40);
    let close = "}".repeat(40);
    let nested_diff = format!(
        "diff --git a/deep.json b/deep.json\n--- a/deep.json\n+++ b/deep.json\n@@ -1,1 +1,1 @@\n-{open}1{close}\n+{open}2{close}\n"
    );
    let parsed_nested =
        parse_unified_diff("deep.json", nested_diff.as_bytes(), DiffOptions::default());
    let hl_nested = highlight_computed_diff(
        &parsed_nested,
        true,
        SyntaxHighlightConfig {
            max_scope_depth: 12,
            ..SyntaxHighlightConfig::default()
        },
    );
    assert!(
        hl_nested
            .tripped_breakers
            .contains(&CircuitBreakerReason::ScopeDepthReset),
        "deeply nested JSON scopes must trip ScopeDepthReset"
    );

    // 3. 15,000+ line multi-hunk diff -> MaxLinesExceeded or TotalBudgetExceeded caps work cleanly.
    let mut big_diff = String::with_capacity(900_000);
    big_diff.push_str("diff --git a/huge.rs b/huge.rs\n--- a/huge.rs\n+++ b/huge.rs\n");
    for h in 0..300 {
        let start = h * 50 + 1;
        let _ = writeln!(big_diff, "@@ -{start},50 +{start},50 @@");
        for i in 0..50 {
            if i % 5 == 0 {
                let _ = writeln!(big_diff, "-    let old_val_{h}_{i} = {i};");
                let _ = writeln!(big_diff, "+    let new_val_{h}_{i} = {};", i + 1);
            } else {
                let _ = writeln!(big_diff, "     let ctx_{h}_{i} = {i};");
            }
        }
    }
    let opts = DiffOptions {
        max_file_bytes: 4 * 1024 * 1024,
        max_lines: 25_000,
        ..DiffOptions::default()
    };
    let parsed_big = parse_unified_diff("huge.rs", big_diff.as_bytes(), opts);
    assert!(parsed_big.split_rows.len() >= 15_000);
    let hl_big = highlight_computed_diff(&parsed_big, true, SyntaxHighlightConfig::default());
    assert!(
        hl_big
            .tripped_breakers
            .contains(&CircuitBreakerReason::MaxLinesExceeded)
            || hl_big
                .tripped_breakers
                .contains(&CircuitBreakerReason::TotalBudgetExceeded),
        "15k+ line diff must trip max-lines or total-budget circuit breaker"
    );
}
