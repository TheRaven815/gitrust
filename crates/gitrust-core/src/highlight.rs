//! Zero-freeze background syntax highlighting powered by `syntect` (`fancy-regex`), with
//! independent left/right parse streams, per-hunk parse-state resets, and 5 circuit breakers
//! preventing UI or worker stalls on huge or minified files.

use std::collections::HashMap;
use std::path::Path;
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use syntect::highlighting::{HighlightState, Highlighter, Style, Theme, ThemeSet};
use syntect::parsing::{ParseState, ScopeStack, SyntaxReference, SyntaxSet};

use crate::diff::{ComputedDiff, SplitDiffRow};

/// Configurable safety circuit breakers for background syntax highlighting.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SyntaxHighlightConfig {
    /// Maximum number of diff rows to highlight before halting cleanly (default: 6,000).
    pub max_lines: usize,
    /// Maximum single-line byte length before skipping regex lexing on that line (default: 4 KiB).
    pub max_line_bytes: usize,
    /// Maximum `TextMate` scope nesting depth before resetting parse state (default: 24).
    pub max_scope_depth: usize,
    /// Single-line lexing duration (ms) considered slow (default: 40 ms).
    pub slow_line_threshold_ms: u64,
    /// Consecutive slow lines before resetting parse state (default: 3).
    pub consecutive_slow_limit: usize,
    /// Total wall-clock time budget (ms) for highlighting one diff (default: 450 ms).
    pub total_budget_ms: u64,
}

impl Default for SyntaxHighlightConfig {
    fn default() -> Self {
        Self {
            max_lines: 6_000,
            max_line_bytes: 4 * 1024,
            max_scope_depth: 24,
            slow_line_threshold_ms: 40,
            consecutive_slow_limit: 3,
            total_budget_ms: 95,
        }
    }
}

/// Reason a circuit breaker halted or degraded syntax highlighting.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CircuitBreakerReason {
    MaxLinesExceeded,
    TotalBudgetExceeded,
    LineByteLimitSkipped,
    ScopeDepthReset,
    SlowLineReset,
}

/// Highlighted token span within a single line (`0xRRGGBB` RGB color).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SyntaxTokenSpan {
    pub start_byte: usize,
    pub end_byte: usize,
    pub rgb: u32,
    pub bold: bool,
    pub italic: bool,
}

/// Asynchronous highlighting output streamed back to the diff viewer after Frame 1 renders raw text.
#[derive(Debug, Clone)]
pub struct HighlightedDiff {
    pub diff_fingerprint: u64,
    pub left_lines: Vec<Vec<SyntaxTokenSpan>>,
    pub right_lines: Vec<Vec<SyntaxTokenSpan>>,
    pub unified_lines: Vec<Vec<SyntaxTokenSpan>>,
    pub tripped_breakers: Vec<CircuitBreakerReason>,
    pub elapsed_ms: u64,
}

static SYNTAX_SET: OnceLock<SyntaxSet> = OnceLock::new();
static THEME_SET: OnceLock<ThemeSet> = OnceLock::new();

fn syntax_set() -> &'static SyntaxSet {
    SYNTAX_SET.get_or_init(SyntaxSet::load_defaults_newlines)
}

fn theme_set() -> &'static ThemeSet {
    THEME_SET.get_or_init(ThemeSet::load_defaults)
}

fn select_theme(dark_mode: bool) -> &'static Theme {
    let ts = theme_set();
    if dark_mode {
        ts.themes
            .get("base16-ocean.dark")
            .or_else(|| ts.themes.values().next())
            .expect("default syntect themes loaded")
    } else {
        ts.themes
            .get("InspiredGitHub")
            .or_else(|| ts.themes.get("base16-ocean.light"))
            .or_else(|| ts.themes.values().next())
            .expect("default syntect themes loaded")
    }
}

fn find_syntax_for_path(path: &str) -> &'static SyntaxReference {
    let ss = syntax_set();
    let p = Path::new(path);
    if let Some(ext) = p.extension().and_then(|s| s.to_str())
        && let Some(syn) = ss.find_syntax_by_extension(ext)
    {
        return syn;
    }
    if let Some(name) = p.file_name().and_then(|s| s.to_str())
        && let Some(syn) = ss.find_syntax_by_extension(name)
    {
        return syn;
    }
    ss.find_syntax_plain_text()
}

/// Highlights a [`ComputedDiff`] using independent left/right parse streams, per-hunk state
/// resets, and all 5 circuit breakers. Designed to execute on a background worker thread.
pub fn highlight_computed_diff(
    diff: &ComputedDiff,
    dark_mode: bool,
    config: SyntaxHighlightConfig,
) -> HighlightedDiff {
    let total_budget = Duration::from_millis(config.total_budget_ms);
    let slow_line_limit = Duration::from_millis(config.slow_line_threshold_ms);

    let row_count = diff.split_rows.len();
    let mut left_lines = vec![Vec::new(); row_count];
    let mut right_lines = vec![Vec::new(); row_count];
    let mut tripped_breakers = Vec::new();

    if row_count == 0 || diff.is_binary {
        return HighlightedDiff {
            diff_fingerprint: diff.raw_diff_fingerprint,
            left_lines,
            right_lines,
            unified_lines: vec![Vec::new(); diff.unified_rows.len()],
            tripped_breakers,
            elapsed_ms: 0,
        };
    }

    // Initialize process-global `SyntaxSet` / `ThemeSet` before starting the per-diff budget timer.
    let ss = syntax_set();
    let syntax = find_syntax_for_path(&diff.path);
    let theme = select_theme(dark_mode);
    let highlighter = Highlighter::new(theme);
    let started = Instant::now();

    let mut left_stream = SideParseStream::new(syntax, &highlighter);
    let mut right_stream = SideParseStream::new(syntax, &highlighter);

    for (row_idx, row) in diff.split_rows.iter().enumerate() {
        // Circuit breaker 1: Maximum row count limit
        if row_idx >= config.max_lines {
            push_unique(
                &mut tripped_breakers,
                CircuitBreakerReason::MaxLinesExceeded,
            );
            break;
        }
        // Circuit breaker 5: Total wall-clock budget (sampled every 16 rows after the first chunk
        // so one-time lazy `syntect` grammar regex compilation on line 1 never stalls small diffs).
        if row_idx >= 16 && row_idx % 16 == 0 && started.elapsed() >= total_budget {
            push_unique(
                &mut tripped_breakers,
                CircuitBreakerReason::TotalBudgetExceeded,
            );
            break;
        }

        // Reset both independent left/right parse streams at every hunk boundary!
        if row.is_hunk_header {
            left_stream.reset(syntax, &highlighter);
            right_stream.reset(syntax, &highlighter);
            continue;
        }

        highlight_row_sides(
            row,
            syntax,
            ss,
            &highlighter,
            &config,
            slow_line_limit,
            &mut left_stream,
            &mut right_stream,
            &mut left_lines[row_idx],
            &mut right_lines[row_idx],
            &mut tripped_breakers,
        );
    }

    let mut left_by_lineno: HashMap<usize, usize> = HashMap::with_capacity(row_count);
    let mut right_by_lineno: HashMap<usize, usize> = HashMap::with_capacity(row_count);
    for (row_idx, row) in diff.split_rows.iter().enumerate() {
        if row.is_hunk_header {
            continue;
        }
        if let Some(n) = row.left_line_no {
            left_by_lineno.entry(n).or_insert(row_idx);
        }
        if let Some(n) = row.right_line_no {
            right_by_lineno.entry(n).or_insert(row_idx);
        }
    }

    let unified_lines = diff
        .unified_rows
        .iter()
        .map(|row| {
            if row.is_hunk_header {
                return Vec::new();
            }
            if let Some(n) = row.new_line_no
                && let Some(&split_idx) = right_by_lineno.get(&n)
            {
                return right_lines[split_idx].clone();
            }
            if let Some(n) = row.old_line_no
                && let Some(&split_idx) = left_by_lineno.get(&n)
            {
                return left_lines[split_idx].clone();
            }
            Vec::new()
        })
        .collect();

    HighlightedDiff {
        diff_fingerprint: diff.raw_diff_fingerprint,
        left_lines,
        right_lines,
        unified_lines,
        tripped_breakers,
        elapsed_ms: started.elapsed().as_millis() as u64,
    }
}

#[allow(clippy::too_many_arguments)]
fn highlight_row_sides(
    row: &SplitDiffRow,
    syntax: &SyntaxReference,
    ss: &SyntaxSet,
    highlighter: &Highlighter<'_>,
    config: &SyntaxHighlightConfig,
    slow_line_limit: Duration,
    left_stream: &mut SideParseStream,
    right_stream: &mut SideParseStream,
    left_out: &mut Vec<SyntaxTokenSpan>,
    right_out: &mut Vec<SyntaxTokenSpan>,
    tripped_breakers: &mut Vec<CircuitBreakerReason>,
) {
    if row.left_line_no.is_some() && !row.left_text.is_empty() {
        *left_out = left_stream.highlight_line(
            &row.left_text,
            syntax,
            ss,
            highlighter,
            config,
            slow_line_limit,
            tripped_breakers,
        );
    }
    if row.right_line_no.is_some() && !row.right_text.is_empty() {
        *right_out = right_stream.highlight_line(
            &row.right_text,
            syntax,
            ss,
            highlighter,
            config,
            slow_line_limit,
            tripped_breakers,
        );
    }
}

struct SideParseStream {
    parse_state: ParseState,
    highlight_state: HighlightState,
    consecutive_slow: usize,
}

impl SideParseStream {
    fn new(syntax: &SyntaxReference, highlighter: &Highlighter<'_>) -> Self {
        Self {
            parse_state: ParseState::new(syntax),
            highlight_state: HighlightState::new(highlighter, ScopeStack::new()),
            consecutive_slow: 0,
        }
    }

    fn reset(&mut self, syntax: &SyntaxReference, highlighter: &Highlighter<'_>) {
        self.parse_state = ParseState::new(syntax);
        self.highlight_state = HighlightState::new(highlighter, ScopeStack::new());
        self.consecutive_slow = 0;
    }

    #[allow(clippy::too_many_arguments)]
    fn highlight_line(
        &mut self,
        line: &str,
        syntax: &SyntaxReference,
        ss: &SyntaxSet,
        highlighter: &Highlighter<'_>,
        config: &SyntaxHighlightConfig,
        slow_line_limit: Duration,
        tripped_breakers: &mut Vec<CircuitBreakerReason>,
    ) -> Vec<SyntaxTokenSpan> {
        // Circuit breaker 2: Line byte limit (4 KiB protects against minified JS/JSON freezes)
        if line.len() > config.max_line_bytes {
            push_unique(tripped_breakers, CircuitBreakerReason::LineByteLimitSkipped);
            return Vec::new();
        }

        let mut with_nl = String::with_capacity(line.len() + 1);
        with_nl.push_str(line);
        with_nl.push('\n');

        let line_started = Instant::now();
        let Ok(ops) = self.parse_state.parse_line(&with_nl, ss) else {
            self.reset(syntax, highlighter);
            return Vec::new();
        };

        let mut spans = Vec::new();
        let mut byte_cursor = 0usize;
        let mut simulated_depth = self.highlight_state.path.len();
        let mut max_depth_hit = simulated_depth > config.max_scope_depth;
        for (_, op) in &ops {
            match op {
                syntect::parsing::ScopeStackOp::Push(_) => {
                    simulated_depth += 1;
                    if simulated_depth > config.max_scope_depth {
                        max_depth_hit = true;
                    }
                }
                syntect::parsing::ScopeStackOp::Pop(n) => {
                    simulated_depth = simulated_depth.saturating_sub(*n);
                }
                _ => {}
            }
        }

        for (style, token_text) in syntect::highlighting::HighlightIterator::new(
            &mut self.highlight_state,
            &ops,
            &with_nl,
            highlighter,
        ) {
            let len = token_text.len();
            let start = byte_cursor.min(line.len());
            let end = (byte_cursor + len).min(line.len());
            byte_cursor += len;
            if end > start {
                spans.push(style_to_span(start, end, style));
            }
        }
        if self.highlight_state.path.len() > config.max_scope_depth {
            max_depth_hit = true;
        }

        // Circuit breaker 3: Scope nesting depth cap (<= 24)
        if max_depth_hit {
            push_unique(tripped_breakers, CircuitBreakerReason::ScopeDepthReset);
            self.reset(syntax, highlighter);
        }

        // Circuit breaker 4: Consecutive slow-line reset (40 ms threshold)
        if line_started.elapsed() >= slow_line_limit {
            self.consecutive_slow += 1;
            if self.consecutive_slow >= config.consecutive_slow_limit {
                push_unique(tripped_breakers, CircuitBreakerReason::SlowLineReset);
                self.reset(syntax, highlighter);
            }
        } else {
            self.consecutive_slow = 0;
        }

        spans
    }
}

fn style_to_span(start_byte: usize, end_byte: usize, style: Style) -> SyntaxTokenSpan {
    let c = style.foreground;
    let rgb = (u32::from(c.r) << 16) | (u32::from(c.g) << 8) | u32::from(c.b);
    let bold = style
        .font_style
        .contains(syntect::highlighting::FontStyle::BOLD);
    let italic = style
        .font_style
        .contains(syntect::highlighting::FontStyle::ITALIC);
    SyntaxTokenSpan {
        start_byte,
        end_byte,
        rgb,
        bold,
        italic,
    }
}

fn push_unique(list: &mut Vec<CircuitBreakerReason>, reason: CircuitBreakerReason) {
    if !list.contains(&reason) {
        list.push(reason);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::diff::{DiffOptions, parse_unified_diff};

    #[test]
    fn highlights_rust_diff_with_independent_streams_and_enforces_circuit_breakers() {
        let sample = "\
diff --git a/src/demo.rs b/src/demo.rs
--- a/src/demo.rs
+++ b/src/demo.rs
@@ -1,3 +1,3 @@
 pub fn alpha() -> usize {
-    let x = 1;
+    let y = \"hello\";
 }
";
        let diff = parse_unified_diff("src/demo.rs", sample.as_bytes(), DiffOptions::default());
        let hl = highlight_computed_diff(&diff, true, SyntaxHighlightConfig::default());

        assert_eq!(hl.left_lines.len(), diff.split_rows.len());
        assert_eq!(hl.right_lines.len(), diff.split_rows.len());
        // Row 1 is `pub fn alpha() -> usize {` — should contain multiple syntax tokens.
        assert!(hl.left_lines[1].len() >= 3);
        assert!(hl.right_lines[1].len() >= 3);
        assert!(hl.tripped_breakers.is_empty());

        // Minified >4 KiB line must trigger LineByteLimitSkipped cleanly without crashing.
        let huge_line = "x".repeat(5_000);
        let minified_diff = format!(
            "diff --git a/bundle.js b/bundle.js\n@@ -1,1 +1,1 @@\n-{huge_line}\n+{huge_line}\n"
        );
        let parsed_min = parse_unified_diff(
            "bundle.js",
            minified_diff.as_bytes(),
            DiffOptions::default(),
        );
        let hl_min = highlight_computed_diff(&parsed_min, true, SyntaxHighlightConfig::default());
        assert!(
            hl_min
                .tripped_breakers
                .contains(&CircuitBreakerReason::LineByteLimitSkipped)
        );

        // Max-lines circuit breaker must stop at configured limit
        let limited = highlight_computed_diff(
            &diff,
            false,
            SyntaxHighlightConfig {
                max_lines: 2,
                ..SyntaxHighlightConfig::default()
            },
        );
        assert!(
            limited
                .tripped_breakers
                .contains(&CircuitBreakerReason::MaxLinesExceeded)
        );
    }
}
