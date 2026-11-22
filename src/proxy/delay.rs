//! Delay-unit math shared by the "Send later" form and the automation editor:
//! converting a (value, unit) pair into seconds and rendering the unit label.
//! egui-free so it is unit-testable without a UI.

/// The largest delay value accepted by the UI drag boxes (365 days in the
/// smallest unit, minutes).
pub const MAX_DELAY_VALUE: u64 = 365 * 24 * 60;

/// A time unit selectable by the user.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DelayUnit {
    Seconds,
    Minutes,
    Hours,
    Days,
}

/// Seconds represented by `value` in `unit` (saturating).
pub fn delay_secs(value: u64, unit: DelayUnit) -> u64 {
    match unit {
        DelayUnit::Seconds => value,
        DelayUnit::Minutes => value.saturating_mul(60),
        DelayUnit::Hours => value.saturating_mul(3600),
        DelayUnit::Days => value.saturating_mul(86_400),
    }
}

/// Lower-case label for `unit`.
pub fn delay_unit_label(unit: DelayUnit) -> &'static str {
    match unit {
        DelayUnit::Seconds => "seconds",
        DelayUnit::Minutes => "minutes",
        DelayUnit::Hours => "hours",
        DelayUnit::Days => "days",
    }
}

/// Human-readable duration for an interval in seconds: "N day(s)", "N
/// hour(s)", or "N s". Used for automation schedule labels.
pub fn format_interval_secs(secs: u64) -> String {
    if secs == 0 {
        return "0 s".to_string();
    }
    if secs.is_multiple_of(86_400) {
        format!("{} day(s)", secs / 86_400)
    } else if secs.is_multiple_of(3600) {
        format!("{} hour(s)", secs / 3600)
    } else {
        format!("{secs} s")
    }
}

#[cfg(test)]
mod tests {
    use super::{DelayUnit, MAX_DELAY_VALUE, delay_secs, delay_unit_label, format_interval_secs};

    #[test]
    fn delay_secs_maps_each_unit() {
        assert_eq!(delay_secs(1, DelayUnit::Seconds), 1);
        assert_eq!(delay_secs(1, DelayUnit::Minutes), 60);
        assert_eq!(delay_secs(2, DelayUnit::Hours), 7200);
        assert_eq!(delay_secs(3, DelayUnit::Days), 259_200);
    }

    #[test]
    fn delay_secs_saturates() {
        assert_eq!(delay_secs(u64::MAX, DelayUnit::Days), u64::MAX);
    }

    #[test]
    fn labels_are_lowercase_and_stable() {
        assert_eq!(delay_unit_label(DelayUnit::Seconds), "seconds");
        assert_eq!(delay_unit_label(DelayUnit::Minutes), "minutes");
        assert_eq!(delay_unit_label(DelayUnit::Hours), "hours");
        assert_eq!(delay_unit_label(DelayUnit::Days), "days");
    }

    #[test]
    fn max_delay_value_is_365_days_in_minutes() {
        assert_eq!(
            delay_secs(MAX_DELAY_VALUE, DelayUnit::Minutes),
            365 * 86_400
        );
    }

    #[test]
    fn interval_formatting_prefers_largest_whole_unit() {
        assert_eq!(format_interval_secs(86_400), "1 day(s)");
        assert_eq!(format_interval_secs(172_800), "2 day(s)");
        assert_eq!(format_interval_secs(3600), "1 hour(s)");
        assert_eq!(format_interval_secs(90), "90 s");
        assert_eq!(format_interval_secs(0), "0 s");
    }
}
