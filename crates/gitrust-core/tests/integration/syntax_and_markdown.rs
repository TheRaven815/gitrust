//! Integration tests covering syntax highlighting language fallbacks & document/snippet APIs,
//! rich GFM Markdown parsing & security boundaries, secret redaction, commit message helpers,
//! and commit graph layout computation.

use gitrust_core::markdown::{self, Block as MdBlock};
use gitrust_core::{
    CommitRecord, CommitRefKind, Locale, SummaryLengthStatus, SyntaxHighlightConfig,
    apply_conventional_prefix, compute_commit_graph, evaluate_summary_guide,
    find_syntax_name_for_path, format_commit_message, format_relative_timestamp,
    highlight_code_snippet, highlight_document, redact_sensitive_text, redact_url_secrets,
    split_conventional_prefix,
};

use crate::common::TempTestDir;

#[test]
fn syntax_fallback_map_resolves_modern_languages_and_special_filenames() {
    let cases = [
        "src/app.ts",
        "src/Button.tsx",
        "src/Card.jsx",
        "Cargo.toml",
        "config/settings.toml",
        "tsconfig.jsonc",
        "App.kt",
        "Component.vue",
        "Widget.svelte",
        "styles/main.scss",
        "docs/guide.mdx",
        "Dockerfile",
        "Makefile",
        ".gitignore",
    ];
    for path in cases {
        let name = find_syntax_name_for_path(path);
        assert_ne!(
            name, "Plain Text",
            "expected `{path}` to map to a non-plain-text syntax"
        );
    }
}

#[test]
fn highlight_document_and_snippet_produce_tokens_for_dark_and_light_themes() {
    let doc = highlight_document(
        "src/lib.rs",
        "pub fn greet(name: &str) -> String {\n    format!(\"hi {name}\")\n}\n",
        true,
        SyntaxHighlightConfig::default(),
    );
    assert_eq!(doc.lines.len(), 3);
    assert!(!doc.lines[0].is_empty());

    let light_doc = highlight_document(
        "index.html",
        "<style>body { color: red; }</style>\n<script>const x = 42;</script>\n",
        false,
        SyntaxHighlightConfig::default(),
    );
    assert_eq!(light_doc.lines.len(), 2);

    let snippet = highlight_code_snippet(
        "ts",
        "const count: number = 7;\n",
        true,
        SyntaxHighlightConfig::default(),
    );
    assert_eq!(snippet.lines.len(), 1);
    assert!(!snippet.lines[0].is_empty());
}

#[test]
fn rich_markdown_parses_tables_callouts_tasks_headings_and_blocks_path_traversal() {
    let tmp = TempTestDir::new("md_rich_parse");
    let repo = tmp.path().join("repo");
    std::fs::create_dir_all(repo.join("docs")).expect("mkdir docs");
    std::fs::write(repo.join("docs/diagram.png"), b"\x89PNG\r\n\x1a\n").expect("png");
    std::fs::write(tmp.path().join("secret.png"), b"\x89PNG\r\n\x1a\n").expect("outside png");

    assert!(markdown::is_markdown_path("README.md"));
    assert!(markdown::is_markdown_path("guide.mdx"));
    assert!(markdown::is_markdown_path("notes.markdown"));
    assert!(!markdown::is_markdown_path("main.rs"));

    let md = "\
# Overview

> [!WARNING]
> Check the lockfile before merging.

- [x] Ship P3
- [ ] Celebrate

| Column | Value |
| :--- | ---: |
| Rust | 100% |
| 日本語 | OK |

```rust
fn main() { println!(\"hello\"); }
```
";
    let doc = markdown::load_document(&repo, "docs/README.md", md, true);
    assert!(!doc.truncated);
    assert!(
        doc.blocks
            .iter()
            .any(|b| matches!(b, MdBlock::Heading { level: 1, .. }))
    );
    assert!(doc.blocks.iter().any(|b| matches!(b, MdBlock::Table(_))));
    assert!(
        doc.blocks
            .iter()
            .any(|b| matches!(b, MdBlock::Code { language, .. } if language == "rust"))
    );

    // Safe repo-relative link resolves; traversal outside repo is blocked!
    assert!(markdown::resolve_repo_link(&repo, "docs/README.md", "diagram.png").is_some());
    assert!(markdown::resolve_repo_link(&repo, "docs/README.md", "../../secret.png").is_none());
}

#[test]
fn security_redaction_masks_tokens_headers_and_embedded_url_credentials() {
    let ghp = format!("token = ghp_{}", "A1b2C3d4E5f6G7h8I9j0K1l2M3n4O5p6Q7r8");
    let masked = redact_sensitive_text(&ghp);
    assert!(!masked.contains("A1b2C3d4"));
    assert!(masked.contains("REDACTED") || masked.contains("***"));

    let header = "Authorization: Bearer super_secret_token_value_12345";
    let masked_hdr = redact_sensitive_text(header);
    assert!(!masked_hdr.contains("super_secret_token_value_12345"));

    let url = "https://alice:hunter2secret@github.com/org/private.git";
    let safe_url = redact_url_secrets(url);
    assert!(!safe_url.contains("hunter2secret"));
    assert!(safe_url.contains("github.com/org/private.git"));
}

#[test]
fn commit_message_formatting_summary_guide_and_conventional_prefix() {
    assert_eq!(
        evaluate_summary_guide("feat: concise title").status,
        SummaryLengthStatus::Ideal
    );
    assert_eq!(
        evaluate_summary_guide(&"a".repeat(60)).status,
        SummaryLengthStatus::SoftWarning
    );
    assert_eq!(
        evaluate_summary_guide(&"a".repeat(80)).status,
        SummaryLengthStatus::TooLong
    );

    assert_eq!(
        apply_conventional_prefix("handle empty buffer", "fix"),
        "fix: handle empty buffer"
    );
    assert_eq!(
        apply_conventional_prefix("fix: handle empty buffer", "feat"),
        "feat: handle empty buffer"
    );
    let (prefix, rest) = split_conventional_prefix("refactor(ui): split modal state");
    assert_eq!(prefix, Some("refactor(ui):"));
    assert_eq!(rest.trim(), "split modal state");

    let full = format_commit_message(
        "feat: add menu",
        "Detailed explanation.",
        &["Jane Doe <jane@example.com>".to_string()],
    );
    assert!(full.contains("feat: add menu"));
    assert!(full.contains("Detailed explanation."));
    assert!(full.contains("Co-authored-by: Jane Doe <jane@example.com>"));
}

#[test]
fn commit_graph_computes_lanes_incoming_edges_and_localized_timestamps() {
    let records = vec![
        CommitRecord {
            sha: "c3".to_string(),
            short_sha: "c3".to_string(),
            parents: vec!["c2".to_string(), "c_branch".to_string()],
            author: "Alice".to_string(),
            author_date_iso: "2026-12-10T10:00:00Z".to_string(),
            author_timestamp: 1_700_000_000,
            summary: "merge: feature".to_string(),
            refs: vec![(CommitRefKind::Head, "main".to_string())],
            is_head: true,
        },
        CommitRecord {
            sha: "c_branch".to_string(),
            short_sha: "cb".to_string(),
            parents: vec!["c1".to_string()],
            author: "Bob".to_string(),
            author_date_iso: "2026-12-10T09:00:00Z".to_string(),
            author_timestamp: 1_699_996_400,
            summary: "feat: branch work".to_string(),
            refs: vec![(CommitRefKind::LocalBranch, "feat/x".to_string())],
            is_head: false,
        },
        CommitRecord {
            sha: "c2".to_string(),
            short_sha: "c2".to_string(),
            parents: vec!["c1".to_string()],
            author: "Alice".to_string(),
            author_date_iso: "2026-12-10T08:00:00Z".to_string(),
            author_timestamp: 1_699_992_800,
            summary: "chore: main work".to_string(),
            refs: Vec::new(),
            is_head: false,
        },
        CommitRecord {
            sha: "c1".to_string(),
            short_sha: "c1".to_string(),
            parents: Vec::new(),
            author: "Alice".to_string(),
            author_date_iso: "2026-12-09T08:00:00Z".to_string(),
            author_timestamp: 1_699_900_000,
            summary: "chore: root".to_string(),
            refs: Vec::new(),
            is_head: false,
        },
    ];
    let graph = compute_commit_graph(&records);
    assert_eq!(graph.len(), 4);
    assert!(
        !graph[0].has_incoming,
        "top commit has no incoming edge from above"
    );
    assert!(graph[0].is_head);
    assert!(
        graph[1].has_incoming,
        "branch parent reached from merge has incoming edge"
    );
    assert!(graph[3].has_incoming);

    let ts_en = format_relative_timestamp(1_700_000_000, 1_700_000_120, "2026-12-10", Locale::En);
    let ts_tr = format_relative_timestamp(1_700_000_000, 1_700_000_120, "2026-12-10", Locale::Tr);
    assert!(!ts_en.is_empty());
    assert!(!ts_tr.is_empty());
}
