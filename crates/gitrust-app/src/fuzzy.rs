//! Fast fuzzy matching and ranking engine for Command Palette, Repo Picker, Branch Picker,
//! and instant sidebar filters.

/// Scored fuzzy match result with byte indices of matched characters in the candidate string.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FuzzyMatch {
    /// Higher is better.
    pub score: i32,
    /// Character indices (UTF-8 char positions) in the candidate string that matched the query.
    pub matched_indices: Vec<usize>,
}

/// Performs a case-insensitive fuzzy subsequence match of `query` against `candidate`.
///
/// An empty or whitespace-only query matches everything with score `0` and no highlighted indices.
/// Scoring rewards:
/// - Prefix matches at index 0
/// - Consecutive matched characters (streaks)
/// - Word-boundary hits (after `/`, `\`, `-`, `_`, `.`, `:`, space, or camelCase transitions)
/// - Shorter candidates when scores otherwise tie
pub(crate) struct PreparedQuery {
    chars: Vec<char>,
    lower: String,
}

impl PreparedQuery {
    pub(crate) fn new(query: &str) -> Self {
        let chars: Vec<char> = query
            .trim()
            .chars()
            .filter(|&ch| ch != '\u{0307}')
            .map(fold_char)
            .collect();
        let lower: String = chars.iter().collect();
        Self { chars, lower }
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.chars.is_empty()
    }

    pub(crate) fn match_candidate(&self, candidate: &str) -> Option<FuzzyMatch> {
        if self.is_empty() {
            return Some(FuzzyMatch {
                score: 0,
                matched_indices: Vec::new(),
            });
        }
        fuzzy_match_prepared(self, candidate)
    }
}

#[inline]
fn fold_char(ch: char) -> char {
    match ch {
        // Unicode `char::to_lowercase('İ')` expands to `'i' + '\u{0307}'`; fold directly to `'i'`
        // so both query and candidate keep 1-to-1 character alignment.
        'İ' => 'i',
        _ => ch.to_lowercase().next().unwrap_or(ch),
    }
}

pub fn fuzzy_match(query: &str, candidate: &str) -> Option<FuzzyMatch> {
    let prepared = PreparedQuery::new(query);
    if prepared.is_empty() {
        return Some(FuzzyMatch {
            score: 0,
            matched_indices: Vec::new(),
        });
    }
    fuzzy_match_prepared(&prepared, candidate)
}

fn fuzzy_match_prepared(query: &PreparedQuery, candidate: &str) -> Option<FuzzyMatch> {
    let q_chars = &query.chars;
    let c_raw: Vec<char> = candidate.chars().collect();
    let c_lower: Vec<char> = c_raw.iter().copied().map(fold_char).collect();

    // Fast subsequence verification & greedy boundary-aware alignment.
    let mut matched_indices = Vec::with_capacity(q_chars.len());
    let mut c_idx = 0_usize;

    for &qc in q_chars {
        let mut best_pos = None;
        let mut best_bonus = i32::MIN;

        let mut scan = c_idx;
        while scan < c_lower.len() {
            if c_lower[scan] == qc {
                let mut local_bonus = 0_i32;
                if scan == 0 {
                    local_bonus += 24;
                } else if is_word_boundary(&c_raw, scan) {
                    local_bonus += 18;
                }
                if let Some(&prev) = matched_indices.last()
                    && scan == prev + 1
                {
                    local_bonus += 22;
                }
                // Prefer earlier positions unless a boundary match is clearly stronger.
                local_bonus -= (scan.saturating_sub(c_idx)) as i32;

                if local_bonus > best_bonus {
                    best_bonus = local_bonus;
                    best_pos = Some(scan);
                }

                // If we hit a consecutive match or index-0 match, take it immediately.
                if scan == 0 || matched_indices.last().is_some_and(|&prev| scan == prev + 1) {
                    break;
                }
            }
            scan += 1;
        }

        let pos = best_pos?;
        matched_indices.push(pos);
        c_idx = pos + 1;
    }

    let mut score = 0_i32;
    let mut streak = 0_i32;
    for (idx, &pos) in matched_indices.iter().enumerate() {
        score += 10;
        if pos == 0 {
            score += 28;
        } else if is_word_boundary(&c_raw, pos) {
            score += 18;
        }

        if idx > 0 {
            let gap = pos.saturating_sub(matched_indices[idx - 1] + 1);
            if gap == 0 {
                streak += 1;
                score += 16 + streak * 4;
            } else {
                streak = 0;
                score -= (gap as i32).min(12) * 2;
            }
        }
    }

    // Exact substring bonus.
    let c_lower_str: String = c_lower
        .iter()
        .copied()
        .filter(|&ch| ch != '\u{0307}')
        .collect();
    let q_lower_str = query.lower.as_str();
    if c_lower_str == q_lower_str {
        score += 120;
    } else if c_lower_str.starts_with(q_lower_str) {
        score += 60;
    } else if c_lower_str.contains(q_lower_str) {
        score += 32;
    }

    // Slight preference for tighter / shorter names.
    let excess = c_raw.len().saturating_sub(q_chars.len()) as i32;
    score -= excess.min(40);

    Some(FuzzyMatch {
        score,
        matched_indices,
    })
}

/// Filters and ranks an indexed slice of candidates by a display string extractor.
///
/// Preserves original relative order on equal scores for deterministic UI lists.
pub fn rank_fuzzy<'a, T, F>(query: &str, items: &'a [T], text_of: F) -> Vec<(usize, FuzzyMatch)>
where
    F: Fn(&'a T) -> &'a str,
{
    let prepared = PreparedQuery::new(query);
    if prepared.is_empty() {
        return (0..items.len())
            .map(|idx| {
                (
                    idx,
                    FuzzyMatch {
                        score: 0,
                        matched_indices: Vec::new(),
                    },
                )
            })
            .collect();
    }

    let mut matches: Vec<(usize, FuzzyMatch)> = items
        .iter()
        .enumerate()
        .filter_map(|(idx, item)| {
            fuzzy_match_prepared(&prepared, text_of(item)).map(|m| (idx, m))
        })
        .collect();

    matches.sort_by(|a, b| b.1.score.cmp(&a.1.score).then_with(|| a.0.cmp(&b.0)));
    matches
}

fn is_word_boundary(chars: &[char], idx: usize) -> bool {
    if idx == 0 {
        return true;
    }
    let prev = chars[idx - 1];
    let curr = chars[idx];
    matches!(prev, '/' | '\\' | '-' | '_' | '.' | ':' | ' ')
        || (prev.is_lowercase() && curr.is_uppercase())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_query_matches_everything_in_order() {
        let items = ["alpha", "beta", "gamma"];
        let ranked = rank_fuzzy("", &items, |s| s);
        assert_eq!(ranked.len(), 3);
        assert_eq!(ranked[0].0, 0);
        assert_eq!(ranked[2].0, 2);
    }

    #[test]
    fn prefers_prefix_and_word_boundary_matches() {
        let items = [
            "feature/git-status-view",
            "gitrust-core",
            "docs/getting-started",
            "README.md",
        ];
        let ranked = rank_fuzzy("git", &items, |s| s);
        // "README.md" is excluded; "gitrust-core" (prefix) > "feature/git-status-view" (boundary) > "docs/getting-started" (subsequence).
        assert_eq!(ranked.len(), 3);
        assert_eq!(ranked[0].0, 1);
        assert_eq!(ranked[1].0, 0);
        assert_eq!(ranked[2].0, 2);
    }

    #[test]
    fn matches_camel_case_and_path_initials() {
        let m = fuzzy_match("cp", "CommandPalette").expect("camelCase match");
        assert!(m.score > 20);
        assert_eq!(m.matched_indices, vec![0, 7]);

        let m2 = fuzzy_match("f/ui", "feature/ui-shell").expect("path initials match");
        assert!(!m2.matched_indices.is_empty());
    }

    #[test]
    fn rejects_non_subsequence() {
        assert!(fuzzy_match("xyz", "gitrust").is_none());
    }

    #[test]
    fn exact_match_outscores_prefix_and_shorter_candidate_wins_ties() {
        let exact = fuzzy_match("main", "main").expect("exact");
        let prefix = fuzzy_match("main", "main-branch").expect("prefix");
        let mid = fuzzy_match("main", "feature/main-fix").expect("mid");
        assert!(exact.score > prefix.score);
        assert!(prefix.score > mid.score);

        let ranked = rank_fuzzy("app", &["app-service-long", "app"], |s| s);
        assert_eq!(ranked[0].0, 1);
    }

    #[test]
    fn handles_unicode_and_whitespace_only_queries() {
        let ws = fuzzy_match("   ", "anything").expect("whitespace query matches");
        assert_eq!(ws.score, 0);
        assert!(ws.matched_indices.is_empty());

        let tr = fuzzy_match("çğöü", "ÇĞÖÜ-proje").expect("turkish unicode match");
        assert_eq!(tr.matched_indices.len(), 4);
    }

    #[test]
    fn matches_turkish_dotted_capital_i_in_query_and_candidate() {
        let exact = fuzzy_match("İptal", "İptal").expect("İptal should match İptal");
        assert_eq!(exact.matched_indices, vec![0, 1, 2, 3, 4]);

        let lower_cand = fuzzy_match("İptal", "iptal").expect("İptal should match iptal");
        assert_eq!(lower_cand.matched_indices, vec![0, 1, 2, 3, 4]);
        assert_eq!(exact.score, lower_cand.score);

        let lower_query = fuzzy_match("işlem", "İşlemler").expect("işlem should match İşlemler");
        assert_eq!(lower_query.matched_indices, vec![0, 1, 2, 3, 4]);

        let nfd_query = fuzzy_match("i\u{0307}ptal", "İptal").expect("NFD i+dot should match İptal");
        assert_eq!(nfd_query.matched_indices, vec![0, 1, 2, 3, 4]);

        let ranked = rank_fuzzy("İşlem", &["Dosya", "İşlemler", "Git İşlemleri"], |s| s);
        assert_eq!(ranked.len(), 2);
        assert_eq!(ranked[0].0, 1);
        assert_eq!(ranked[1].0, 2);
    }
}
