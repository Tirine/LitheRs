//! Lazy paging math for conversation lists (egui-free).
//!
//! A conversation has `total` messages. The UI shows the newest `visible`
//! messages; clicking "Show more" increments the visible count by
//! `increment`, never exceeding `total`.

/// Compute how many messages should be visible given the current count, an
/// increment, and the total available. Returns the new visible count.
pub fn page_more(visible: usize, increment: usize, total: usize) -> usize {
    visible.saturating_add(increment).min(total)
}

/// Return the start index (inclusive) of the visible window in a `total`-length
/// vector, given `visible` (how many are shown). The window is the newest
/// `visible` messages, so the start is `total - visible`.
pub fn visible_start(visible: usize, total: usize) -> usize { total.saturating_sub(visible) }

/// True when there are more messages hidden above the visible window.
pub fn has_more(visible: usize, total: usize) -> bool { visible < total }

/// Collapse the visible window back to the configured headroom (`limit`),
/// never exceeding `total` or expanding beyond the current `visible`.
pub fn page_collapse(visible: usize, limit: usize, total: usize) -> usize {
    visible.min(limit).min(total)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn page_more_clamps_at_total() {
        assert_eq!(page_more(30, 30, 100), 60);
        assert_eq!(page_more(90, 30, 100), 100);
        assert_eq!(page_more(100, 30, 100), 100);
        assert_eq!(page_more(0, 30, 10), 10);
    }

    #[test]
    fn visible_start_is_tail_window() {
        assert_eq!(visible_start(30, 100), 70);
        assert_eq!(visible_start(100, 100), 0);
        assert_eq!(visible_start(0, 100), 100);
    }

    #[test]
    fn has_more_reports_hidden() {
        assert!(has_more(30, 100));
        assert!(!has_more(100, 100));
        assert!(!has_more(0, 0));
    }

    #[test]
    fn page_collapse_clamps_to_limit_and_total() {
        assert_eq!(page_collapse(100, 30, 100), 30);
        assert_eq!(page_collapse(40, 30, 100), 30);
        assert_eq!(page_collapse(60, 30, 40), 30);
        assert_eq!(page_collapse(20, 30, 100), 20); // never expands
        assert_eq!(page_collapse(0, 30, 100), 0);
    }
}
