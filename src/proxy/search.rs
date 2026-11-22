//! In-conversation search matching: literal (case-insensitive) or regex, with
//! byte-range highlighting. egui-free so matching is unit-testable.

/// Return byte ranges of every match of `query` in `haystack`, in order.
/// Literal mode is case-insensitive; regex mode uses `query` as-is and
/// returns empty ranges when it is invalid. An empty query never matches.
pub fn match_ranges(haystack: &str, query: &str, use_regex: bool) -> Vec<(usize, usize)> {
    let query = query.trim();
    if query.is_empty() {
        return Vec::new();
    }
    if use_regex {
        let Ok(re) = regex::Regex::new(query) else {
            return Vec::new();
        };
        return re
            .find_iter(haystack)
            .map(|m| (m.start(), m.end()))
            .collect();
    }
    let Ok(re) = regex::RegexBuilder::new(&regex::escape(query))
        .case_insensitive(true)
        .build()
    else {
        return Vec::new();
    };
    re.find_iter(haystack)
        .map(|m| (m.start(), m.end()))
        .collect()
}

/// Indices of messages whose content contains at least one match.
pub fn find_matching_indices(messages: &[String], query: &str, use_regex: bool) -> Vec<usize> {
    messages
        .iter()
        .enumerate()
        .filter(|(_, m)| !match_ranges(m, query, use_regex).is_empty())
        .map(|(i, _)| i)
        .collect()
}

/// A single hit from a global, cross-session search.
#[derive(Debug, Clone, PartialEq)]
pub struct GlobalHit {
    pub session_id:    String,
    pub session_title: String,
    pub message_index: usize,
    pub snippet:       String,
}

/// One session's id, title, and message texts, as consumed by global search.
/// Keeps the session triple in a named type instead of an ad-hoc tuple
/// (review L28).
pub struct SessionSearchInput {
    pub id:       String,
    pub title:    String,
    pub messages: Vec<String>,
}

/// Build a human-readable snippet around the first match in `content`.
fn snippet_around(content: &str, query: &str, use_regex: bool, radius: usize) -> String {
    let Some(&(start, end)) = match_ranges(content, query, use_regex).first() else {
        let cut: String = content.chars().take(radius * 2).collect();
        return trim_ellipsis(content, cut);
    };
    let byte_to_char = |byte: usize| {
        content
            .char_indices()
            .take_while(|(i, _)| *i < byte)
            .count()
    };
    let c_start = byte_to_char(start);
    let c_end = byte_to_char(end);
    let chars: Vec<char> = content.chars().collect();
    let lo = c_start.saturating_sub(radius);
    let hi = (c_end + radius).min(chars.len());
    let mut out: String = chars[lo..hi].iter().collect();
    if lo > 0 {
        out.insert(0, '…');
    }
    if hi < chars.len() {
        out.push('…');
    }
    out
}

fn trim_ellipsis(orig: &str, cut: String) -> String {
    if cut.len() < orig.len() {
        format!("…{cut}…")
    } else {
        cut
    }
}

/// Search every session (id, title, messages) on demand, collecting up to
/// `limit` hits in session order. Sessions are scanned lazily one at a time;
/// no global index is built or preloaded.
pub fn find_global_hits(
    sessions: &[SessionSearchInput],
    query: &str,
    use_regex: bool,
    limit: usize,
) -> Vec<GlobalHit> {
    if query.trim().is_empty() || limit == 0 {
        return Vec::new();
    }
    let mut hits = Vec::new();
    'outer: for session in sessions {
        for message_index in find_matching_indices(&session.messages, query, use_regex) {
            let content = &session.messages[message_index];
            hits.push(GlobalHit {
                session_id: session.id.clone(),
                session_title: session.title.clone(),
                message_index,
                snippet: snippet_around(content, query, use_regex, 60),
            });
            if hits.len() >= limit {
                break 'outer;
            }
        }
    }
    hits
}

#[cfg(test)]
mod tests {
    use super::{
        SessionSearchInput,
        find_global_hits,
        find_matching_indices,
        match_ranges,
        snippet_around,
    };

    #[test]
    fn literal_match_is_case_insensitive() {
        let ranges = match_ranges("Hello world, hello there", "HELLO", false);
        assert_eq!(ranges, vec![(0, 5), (13, 18)]);
    }

    #[test]
    fn literal_no_match_returns_empty() {
        assert!(match_ranges("abc", "xyz", false).is_empty());
    }

    #[test]
    fn empty_query_never_matches() {
        assert!(match_ranges("abc", "", false).is_empty());
        assert!(match_ranges("abc", "   ", true).is_empty());
    }

    #[test]
    fn regex_match_supports_patterns() {
        let ranges = match_ranges("call 123 and 456", r"\d+", true);
        assert_eq!(ranges, vec![(5, 8), (13, 16)]);
    }

    #[test]
    fn invalid_regex_returns_empty() {
        assert!(match_ranges("abc", "([", true).is_empty());
    }

    #[test]
    fn find_matching_indices_lists_only_hits() {
        let messages = vec![
            "no match here".to_string(),
            "has token inside".to_string(),
            "token again".to_string(),
        ];
        assert_eq!(find_matching_indices(&messages, "token", false), vec![1, 2]);
        assert!(find_matching_indices(&messages, "nope", false).is_empty());
    }

    #[test]
    fn global_search_scans_sessions_on_demand_and_orders_hits() {
        let sessions = vec![
            SessionSearchInput {
                id:       "s1".to_string(),
                title:    "First".to_string(),
                messages: vec!["no".to_string(), "has needle".to_string()],
            },
            SessionSearchInput {
                id:       "s2".to_string(),
                title:    "Second".to_string(),
                messages: vec!["needle here".to_string()],
            },
            SessionSearchInput {
                id:       "s3".to_string(),
                title:    "Third".to_string(),
                messages: vec!["irrelevant".to_string()],
            },
        ];
        let hits = find_global_hits(&sessions, "needle", false, 10);
        assert_eq!(hits.len(), 2);
        assert_eq!(hits[0].session_id, "s1");
        assert_eq!(hits[0].message_index, 1);
        assert_eq!(hits[1].session_id, "s2");
        assert_eq!(hits[1].message_index, 0);
        assert!(hits[0].snippet.contains("needle"));
    }

    #[test]
    fn global_search_respects_limit_and_empty_query() {
        let sessions = vec![
            SessionSearchInput {
                id:       "s1".to_string(),
                title:    "First".to_string(),
                messages: vec!["hit one".to_string(), "hit two".to_string()],
            },
            SessionSearchInput {
                id:       "s2".to_string(),
                title:    "Second".to_string(),
                messages: vec!["hit three".to_string()],
            },
        ];
        assert_eq!(find_global_hits(&sessions, "hit", false, 2).len(), 2);
        assert!(find_global_hits(&sessions, "hit", false, 0).is_empty());
        assert!(find_global_hits(&sessions, "   ", false, 10).is_empty());
    }

    #[test]
    fn snippet_truncates_with_ellipses_and_keeps_match() {
        let long = format!("prefix {}", "x".repeat(200));
        let snip = snippet_around(&long, "prefix", false, 60);
        assert!(snip.starts_with("prefix"));
        assert!(snip.contains('…'));

        let short = "tiny text".to_string();
        assert_eq!(snippet_around(&short, "text", false, 60), "tiny text");
    }
}
