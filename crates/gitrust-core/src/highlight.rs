//! Zero-freeze background syntax highlighting powered by `syntect` (`fancy-regex`), with
//! independent left/right parse streams, per-hunk parse-state resets, and 5 circuit breakers
//! preventing UI or worker stalls on huge or minified files.

use std::collections::HashMap;
use std::path::Path;
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use syntect::highlighting::{HighlightState, Highlighter, Style, Theme, ThemeSet};
use syntect::parsing::{ParseState, ScopeStack, SyntaxReference, SyntaxSet};

use crate::diff::{ComputedDiff, DiffTone, SplitDiffRow};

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
    /// Total wall-clock time budget (ms) for highlighting one diff (default: 85 ms, leaving
    /// headroom under the 100 ms release background-highlight budget for unified-row mapping).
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
            total_budget_ms: 85,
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

/// Highlighting output for a full document or standalone code snippet (file viewer / Markdown).
#[derive(Debug, Clone)]
pub struct HighlightedDocument {
    pub syntax_name: String,
    pub lines: Vec<Vec<SyntaxTokenSpan>>,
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

/// Ensures the global `syntect` syntax and theme tables are initialized once so cold-start
/// loading does not consume per-document highlighting budgets.
pub(crate) fn warm_syntax_assets() {
    let _ = syntax_set();
    let _ = theme_set();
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

/// Maps extensions missing from syntect's default bundle to the closest bundled grammar.
fn fallback_extension(ext_lower: &str) -> Option<&'static [&'static str]> {
    match ext_lower {
        "ts" | "tsx" | "mts" | "cts" | "jsx" | "mjs" | "cjs" | "jsm" => Some(&["js"]),
        "toml" | "ini" | "conf" | "cfg" | "properties" | "env" | "editorconfig" | "hcl" | "tf"
        | "tfvars" => Some(&["toml", "ini", "yaml", "sh"]),
        "jsonc" | "jsonl" | "ndjson" | "geojson" | "arb" | "webmanifest" | "cjs.map"
        | "mjs.map" => Some(&["json"]),
        "kt" | "kts" | "gradle" | "groovy" | "dart" | "swift" | "scala" => Some(&["java"]),
        "vue" | "svelte" | "astro" | "hbs" | "handlebars" | "ejs" | "njk" | "twig" | "razor"
        | "cshtml" | "erb" => Some(&["html"]),
        "scss" | "sass" | "less" | "styl" | "pcss" => Some(&["css"]),
        "mdx" | "markdown" | "mkd" | "mdown" | "rst" => Some(&["md"]),
        "zsh" | "fish" | "ksh" | "ash" | "bash" | "ps1" | "psm1" | "psd1" | "dockerfile"
        | "containerfile" | "nix" => Some(&["sh"]),
        "yml" => Some(&["yaml"]),
        "proto" | "zig" | "wgsl" | "glsl" | "hlsl" | "metal" | "v" => Some(&["c"]),
        "ex" | "exs" | "gemspec" | "podspec" => Some(&["rb"]),
        "svg" | "xaml" | "plist" | "csproj" | "fsproj" | "vbproj" | "props" | "targets" => {
            Some(&["xml"])
        }
        _ => None,
    }
}

fn find_first_ext(ss: &'static SyntaxSet, exts: &[&str]) -> Option<&'static SyntaxReference> {
    exts.iter().find_map(|ext| ss.find_syntax_by_extension(ext))
}

fn find_syntax_by_filename(ss: &'static SyntaxSet, name: &str) -> Option<&'static SyntaxReference> {
    let lower = name.to_ascii_lowercase();
    if lower == "dockerfile"
        || lower.starts_with("dockerfile.")
        || lower == "containerfile"
        || lower.starts_with("containerfile.")
        || lower == ".env"
        || lower.starts_with(".env.")
        || matches!(
            lower.as_str(),
            ".bashrc"
                | ".bash_profile"
                | ".zshrc"
                | ".zprofile"
                | ".profile"
                | ".gitignore"
                | ".gitattributes"
                | ".gitmodules"
                | ".dockerignore"
                | ".npmrc"
                | ".yarnrc"
        )
    {
        return ss.find_syntax_by_extension("sh");
    }
    if matches!(
        lower.as_str(),
        "cargo.toml" | "cargo.lock" | ".editorconfig" | "pyproject.toml" | "rust-toolchain.toml"
    ) {
        return find_first_ext(ss, &["toml", "ini", "yaml", "sh"]);
    }
    if matches!(
        lower.as_str(),
        "makefile" | "gnumakefile" | "justfile" | "bsdmakefile"
    ) {
        return ss
            .find_syntax_by_name("Makefile")
            .or_else(|| ss.find_syntax_by_extension("make"))
            .or_else(|| ss.find_syntax_by_extension("sh"));
    }
    if matches!(
        lower.as_str(),
        "gemfile" | "rakefile" | "podfile" | "fastfile" | "vagrantfile" | "brewfile"
    ) {
        return ss.find_syntax_by_extension("rb");
    }
    if lower == "cmakelists.txt" {
        return ss
            .find_syntax_by_extension("cmake")
            .or_else(|| ss.find_syntax_by_extension("sh"));
    }
    if lower == "jenkinsfile" {
        return ss.find_syntax_by_extension("java");
    }
    ss.find_syntax_by_extension(name)
        .or_else(|| ss.find_syntax_by_extension(&lower))
}

fn find_syntax_for_path(path: &str) -> &'static SyntaxReference {
    let ss = syntax_set();
    let p = Path::new(path);
    if let Some(name) = p.file_name().and_then(|s| s.to_str())
        && let Some(syn) = find_syntax_by_filename(ss, name)
    {
        return syn;
    }
    if let Some(ext) = p.extension().and_then(|s| s.to_str()) {
        if let Some(syn) = ss.find_syntax_by_extension(ext) {
            return syn;
        }
        let lower = ext.to_ascii_lowercase();
        if let Some(syn) = ss.find_syntax_by_extension(&lower) {
            return syn;
        }
        if let Some(fb) = fallback_extension(&lower)
            && let Some(syn) = find_first_ext(ss, fb)
        {
            return syn;
        }
    }
    ss.find_syntax_plain_text()
}

fn find_syntax_for_lang_hint(lang_hint: &str) -> &'static SyntaxReference {
    let ss = syntax_set();
    let token = lang_hint
        .split(|c: char| c.is_whitespace() || c == ',' || c == '{')
        .next()
        .unwrap_or("")
        .trim()
        .trim_start_matches('.')
        .to_ascii_lowercase();
    if token.is_empty() {
        return ss.find_syntax_plain_text();
    }
    if let Some(syn) = ss.find_syntax_by_token(&token) {
        return syn;
    }
    if let Some(fb) = fallback_extension(&token)
        && let Some(syn) = find_first_ext(ss, fb)
    {
        return syn;
    }
    let mapped = match token.as_str() {
        "rust" => Some("rs"),
        "typescript" | "javascript" | "ecmascript" | "node" => Some("js"),
        "python" | "py3" => Some("py"),
        "shell" | "sh" | "bash" | "zsh" | "fish" | "console" | "terminal" | "powershell"
        | "pwsh" | "docker" | "dockerfile" => Some("sh"),
        "c++" | "cxx" | "cc" => Some("cpp"),
        "csharp" | "c#" => Some("cs"),
        "golang" => Some("go"),
        "kotlin" | "groovy" | "gradle" | "swift" | "dart" => Some("java"),
        "ruby" | "elixir" => Some("rb"),
        "plaintext" | "text" | "txt" => return ss.find_syntax_plain_text(),
        "makefile" | "make" => {
            if let Some(m) = ss.find_syntax_by_name("Makefile") {
                return m;
            }
            Some("sh")
        }
        _ => None,
    };
    if let Some(ext) = mapped
        && let Some(syn) = ss.find_syntax_by_extension(ext)
    {
        return syn;
    }
    ss.find_syntax_plain_text()
}

/// Returns the resolved syntax grammar name for a given repository path (useful for editor status bar).
pub fn find_syntax_name_for_path(path: &str) -> &'static str {
    &find_syntax_for_path(path).name
}

/// Highlights an entire text document with continuous multi-line parse state (preserving block
/// comments, raw strings, and HTML `<script>`/`<style>` scopes) under all 5 circuit breakers.
pub fn highlight_document(
    path: &str,
    content: &str,
    dark_mode: bool,
    config: SyntaxHighlightConfig,
) -> HighlightedDocument {
    let ss = syntax_set();
    let syntax = find_syntax_for_path(path);
    highlight_lines_with_syntax(syntax, ss, content, dark_mode, config)
}

/// Highlights a fenced code block or arbitrary snippet using a language hint (e.g. `"ts"`, `"toml"`,
/// `"rust"`, `"dockerfile"`).
pub fn highlight_code_snippet(
    lang_hint: &str,
    code: &str,
    dark_mode: bool,
    config: SyntaxHighlightConfig,
) -> HighlightedDocument {
    let ss = syntax_set();
    let syntax = find_syntax_for_lang_hint(lang_hint);
    highlight_lines_with_syntax(syntax, ss, code, dark_mode, config)
}

fn highlight_lines_with_syntax(
    syntax: &'static SyntaxReference,
    ss: &SyntaxSet,
    content: &str,
    dark_mode: bool,
    config: SyntaxHighlightConfig,
) -> HighlightedDocument {
    let total_budget = Duration::from_millis(config.total_budget_ms);
    let slow_line_limit = Duration::from_millis(config.slow_line_threshold_ms);
    let raw_lines: Vec<&str> = content.lines().collect();
    let mut lines = vec![Vec::new(); raw_lines.len()];
    let mut tripped_breakers = Vec::new();

    if raw_lines.is_empty() {
        return HighlightedDocument {
            syntax_name: syntax.name.clone(),
            lines,
            tripped_breakers,
            elapsed_ms: 0,
        };
    }

    let theme = select_theme(dark_mode);
    let highlighter = Highlighter::new(theme);
    let started = Instant::now();
    let mut stream = SideParseStream::new(syntax, &highlighter);

    for (idx, line) in raw_lines.iter().enumerate() {
        if idx >= config.max_lines {
            push_unique(
                &mut tripped_breakers,
                CircuitBreakerReason::MaxLinesExceeded,
            );
            break;
        }
        if idx >= 16 && idx % 16 == 0 && started.elapsed() >= total_budget {
            push_unique(
                &mut tripped_breakers,
                CircuitBreakerReason::TotalBudgetExceeded,
            );
            break;
        }
        if !line.is_empty() {
            lines[idx] = stream.highlight_line(
                line,
                syntax,
                ss,
                &highlighter,
                dark_mode,
                &config,
                slow_line_limit,
                &mut tripped_breakers,
            );
        }
    }

    HighlightedDocument {
        syntax_name: syntax.name.clone(),
        lines,
        tripped_breakers,
        elapsed_ms: started.elapsed().as_millis() as u64,
    }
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
    let mut streams_synced = true;
    let mut highlighted_rows = 0usize;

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

        highlighted_rows = row_idx + 1;

        // Reset both independent left/right parse streams at every hunk boundary!
        if row.is_hunk_header {
            left_stream.reset(syntax, &highlighter);
            right_stream.reset(syntax, &highlighter);
            streams_synced = true;
            continue;
        }

        highlight_row_sides(
            row,
            syntax,
            ss,
            &highlighter,
            dark_mode,
            &config,
            slow_line_limit,
            &mut left_stream,
            &mut right_stream,
            &mut streams_synced,
            &mut left_lines[row_idx],
            &mut right_lines[row_idx],
            &mut tripped_breakers,
        );
    }

    let unified_lines = map_unified_highlight_lines(
        diff,
        highlighted_rows,
        &left_lines,
        &right_lines,
    );

    HighlightedDiff {
        diff_fingerprint: diff.raw_diff_fingerprint,
        left_lines,
        right_lines,
        unified_lines,
        tripped_breakers,
        elapsed_ms: started.elapsed().as_millis() as u64,
    }
}

fn map_unified_highlight_lines(
    diff: &ComputedDiff,
    highlighted_rows: usize,
    left_lines: &[Vec<SyntaxTokenSpan>],
    right_lines: &[Vec<SyntaxTokenSpan>],
) -> Vec<Vec<SyntaxTokenSpan>> {
    let mut left_by_lineno: HashMap<usize, usize> = HashMap::with_capacity(highlighted_rows);
    let mut right_by_lineno: HashMap<usize, usize> = HashMap::with_capacity(highlighted_rows);
    for (row_idx, row) in diff.split_rows[..highlighted_rows].iter().enumerate() {
        if row.is_hunk_header {
            continue;
        }
        if !left_lines[row_idx].is_empty()
            && let Some(n) = row.left_line_no
        {
            left_by_lineno.entry(n).or_insert(row_idx);
        }
        if !right_lines[row_idx].is_empty()
            && let Some(n) = row.right_line_no
        {
            right_by_lineno.entry(n).or_insert(row_idx);
        }
    }

    diff.unified_rows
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
        .collect()
}

#[allow(clippy::too_many_arguments)]
fn highlight_row_sides(
    row: &SplitDiffRow,
    syntax: &SyntaxReference,
    ss: &SyntaxSet,
    highlighter: &Highlighter<'_>,
    dark_mode: bool,
    config: &SyntaxHighlightConfig,
    slow_line_limit: Duration,
    left_stream: &mut SideParseStream,
    right_stream: &mut SideParseStream,
    streams_synced: &mut bool,
    left_out: &mut Vec<SyntaxTokenSpan>,
    right_out: &mut Vec<SyntaxTokenSpan>,
    tripped_breakers: &mut Vec<CircuitBreakerReason>,
) {
    let is_identical_context = row.left_tone == DiffTone::Context
        && row.right_tone == DiffTone::Context
        && row.left_line_no.is_some()
        && row.right_line_no.is_some()
        && (std::sync::Arc::ptr_eq(&row.left_text, &row.right_text)
            || row.left_text == row.right_text);

    if is_identical_context {
        if !*streams_synced && left_stream.has_same_state(right_stream) {
            *streams_synced = true;
        }
        if *streams_synced {
            if !row.left_text.is_empty() {
                *left_out = left_stream.highlight_line(
                    &row.left_text,
                    syntax,
                    ss,
                    highlighter,
                    dark_mode,
                    config,
                    slow_line_limit,
                    tripped_breakers,
                );
                right_out.clone_from(left_out);
            }
            return;
        }
    } else if *streams_synced {
        right_stream.copy_state_from(left_stream);
        *streams_synced = false;
    }

    if row.left_line_no.is_some() && !row.left_text.is_empty() {
        *left_out = left_stream.highlight_line(
            &row.left_text,
            syntax,
            ss,
            highlighter,
            dark_mode,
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
            dark_mode,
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
    line_buf: String,
}

impl SideParseStream {
    fn new(syntax: &SyntaxReference, highlighter: &Highlighter<'_>) -> Self {
        Self {
            parse_state: ParseState::new(syntax),
            highlight_state: HighlightState::new(highlighter, ScopeStack::new()),
            consecutive_slow: 0,
            line_buf: String::with_capacity(256),
        }
    }

    fn reset(&mut self, syntax: &SyntaxReference, highlighter: &Highlighter<'_>) {
        self.parse_state = ParseState::new(syntax);
        self.highlight_state = HighlightState::new(highlighter, ScopeStack::new());
        self.consecutive_slow = 0;
    }

    fn has_same_state(&self, other: &Self) -> bool {
        self.parse_state == other.parse_state && self.highlight_state == other.highlight_state
    }

    fn copy_state_from(&mut self, other: &Self) {
        self.parse_state = other.parse_state.clone();
        self.highlight_state = other.highlight_state.clone();
        self.consecutive_slow = other.consecutive_slow;
    }

    #[allow(clippy::too_many_arguments)]
    fn highlight_line(
        &mut self,
        line: &str,
        syntax: &SyntaxReference,
        ss: &SyntaxSet,
        highlighter: &Highlighter<'_>,
        dark_mode: bool,
        config: &SyntaxHighlightConfig,
        slow_line_limit: Duration,
        tripped_breakers: &mut Vec<CircuitBreakerReason>,
    ) -> Vec<SyntaxTokenSpan> {
        // Circuit breaker 2: Line byte limit (4 KiB protects against minified JS/JSON freezes).
        // Truncate cleanly at a UTF-8 char boundary and still highlight the visible prefix.
        let (effective_line, was_truncated) = if line.len() > config.max_line_bytes {
            push_unique(tripped_breakers, CircuitBreakerReason::LineByteLimitSkipped);
            let cut = floor_char_boundary(line, config.max_line_bytes);
            (&line[..cut], true)
        } else {
            (line, false)
        };
        if effective_line.is_empty() {
            return Vec::new();
        }

        self.line_buf.clear();
        self.line_buf.reserve(effective_line.len() + 1);
        self.line_buf.push_str(effective_line);
        self.line_buf.push('\n');

        let line_started = Instant::now();
        let Ok(ops) = self.parse_state.parse_line(&self.line_buf, ss) else {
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
            &self.line_buf,
            highlighter,
        ) {
            let len = token_text.len();
            let start = byte_cursor.min(effective_line.len());
            let end = (byte_cursor + len).min(effective_line.len());
            byte_cursor += len;
            if end > start {
                spans.push(style_to_span(start, end, style, dark_mode));
            }
        }
        if self.highlight_state.path.len() > config.max_scope_depth {
            max_depth_hit = true;
        }

        // Circuit breaker 3: Scope nesting depth cap (<= 24), or reset after truncated line
        // so an unclosed string/comment in the truncated tail cannot poison subsequent lines.
        if max_depth_hit {
            push_unique(tripped_breakers, CircuitBreakerReason::ScopeDepthReset);
            self.reset(syntax, highlighter);
        } else if was_truncated {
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

pub(crate) fn floor_char_boundary(s: &str, max_bytes: usize) -> usize {
    let mut end = max_bytes.min(s.len());
    while end > 0 && !s.is_char_boundary(end) {
        end -= 1;
    }
    end
}

fn relative_luma(r: u8, g: u8, b: u8) -> f32 {
    0.2126 * f32::from(r) + 0.7152 * f32::from(g) + 0.0722 * f32::from(b)
}

/// Clamps foreground token brightness so dark comments stay legible on dark slate backgrounds
/// and pale yellows/cyans remain readable on bright light backgrounds.
fn adjust_fg_for_mode(red: u8, green: u8, blue: u8, dark_mode: bool) -> (u8, u8, u8) {
    let luma = relative_luma(red, green, blue);
    if dark_mode {
        const MIN_DARK_LUMA: f32 = 122.0;
        if luma >= MIN_DARK_LUMA {
            return (red, green, blue);
        }
        let denom = (255.0 - luma).max(1.0);
        let factor = ((MIN_DARK_LUMA - luma) / denom).clamp(0.0, 0.85);
        let lift = |chan: u8| -> u8 {
            let lifted = f32::from(chan) + (255.0 - f32::from(chan)) * factor;
            lifted.round().clamp(0.0, 255.0) as u8
        };
        (lift(red), lift(green), lift(blue))
    } else {
        const MAX_LIGHT_LUMA: f32 = 148.0;
        if luma <= MAX_LIGHT_LUMA {
            return (red, green, blue);
        }
        let scale = (MAX_LIGHT_LUMA / luma.max(1.0)).clamp(0.25, 1.0);
        let darken = |chan: u8| -> u8 { (f32::from(chan) * scale).round().clamp(0.0, 255.0) as u8 };
        (darken(red), darken(green), darken(blue))
    }
}

fn style_to_span(
    start_byte: usize,
    end_byte: usize,
    style: Style,
    dark_mode: bool,
) -> SyntaxTokenSpan {
    let c = style.foreground;
    let (r, g, b) = adjust_fg_for_mode(c.r, c.g, c.b, dark_mode);
    let rgb = (u32::from(r) << 16) | (u32::from(g) << 8) | u32::from(b);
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

    #[test]
    fn maps_modern_extensions_filenames_contrast_truncation_and_documents() {
        for path in [
            "src/app.ts",
            "src/App.tsx",
            "src/Card.jsx",
            "Cargo.toml",
            "src/Main.kt",
            "src/Page.vue",
            "src/Widget.svelte",
            "styles/app.scss",
            "tsconfig.jsonc",
            "Dockerfile",
            "Dockerfile.prod",
            ".env.local",
        ] {
            assert_ne!(
                find_syntax_name_for_path(path),
                "Plain Text",
                "expected non-plain syntax for {path}"
            );
        }

        // Dark mode lifts very dark foregrounds; light mode darkens overly bright ones.
        let (dr, dg, db) = adjust_fg_for_mode(30, 35, 45, true);
        assert!(relative_luma(dr, dg, db) >= 120.0);
        let (lr, lg, lb) = adjust_fg_for_mode(240, 240, 200, false);
        assert!(relative_luma(lr, lg, lb) <= 150.0);

        // Multi-byte UTF-8 line exceeding 4 KiB truncates at a valid char boundary and still highlights prefix.
        let utf8_long = format!("const msg = \"{}\";", "ş".repeat(2_500));
        let doc = highlight_document(
            "src/index.ts",
            &utf8_long,
            true,
            SyntaxHighlightConfig::default(),
        );
        assert!(
            doc.tripped_breakers
                .contains(&CircuitBreakerReason::LineByteLimitSkipped)
        );
        assert!(!doc.lines[0].is_empty());
        assert!(
            doc.lines[0]
                .iter()
                .all(|sp| utf8_long.is_char_boundary(sp.start_byte)
                    && utf8_long.is_char_boundary(sp.end_byte))
        );

        // Multi-line HTML <script> state and fenced snippet highlighting work.
        let html = "<html>\n<script>\nconst x = 42;\n</script>\n</html>";
        let html_doc =
            highlight_document("index.vue", html, true, SyntaxHighlightConfig::default());
        assert_eq!(html_doc.lines.len(), 5);
        assert!(html_doc.lines[2].len() >= 2);

        let snippet = highlight_code_snippet(
            "typescript",
            "export const add = (a: number, b: number) => a + b;",
            false,
            SyntaxHighlightConfig::default(),
        );
        assert_ne!(snippet.syntax_name, "Plain Text");
        assert!(snippet.lines[0].len() >= 3);
    }
}
