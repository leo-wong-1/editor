use time::OffsetDateTime;
use time::UtcOffset;
use time::format_description::BorrowedFormatItem;
use time::macros::format_description;

const DATE_TIME: &[BorrowedFormatItem<'_>] = format_description!("[year]-[month]-[day] [hour]:[minute]");
const TIME: &[BorrowedFormatItem<'_>] = format_description!("[hour]:[minute]");
const MEDIUM_DATE: &[BorrowedFormatItem<'_>] = format_description!("[month repr:short] [day padding:none], [year]");

/// The formatting style for a timestamp.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TimestampFormat {
    /// "Today at 15:00", "Yesterday at 11:00", otherwise "2021-12-31 03:00".
    EnhancedAbsolute,
    /// "Feb 24, 2024".
    MediumAbsolute,
    /// "Just now", "2 hours ago", "3 weeks ago", "1 year, 10 months ago".
    Relative,
}

/// Formats `timestamp` in `timezone` with fixed English formats; the system locale is not consulted.
pub fn format_localized_timestamp(
    timestamp: OffsetDateTime,
    reference: OffsetDateTime,
    timezone: UtcOffset,
    format: TimestampFormat,
) -> String {
    let timestamp = timestamp.to_offset(timezone);
    let reference = reference.to_offset(timezone);
    match format {
        TimestampFormat::EnhancedAbsolute => format_enhanced_absolute(timestamp, reference),
        TimestampFormat::MediumAbsolute => format_with(timestamp, MEDIUM_DATE),
        TimestampFormat::Relative => {
            format_relative_time(timestamp, reference).unwrap_or_else(|| format_relative_date(timestamp, reference))
        }
    }
}

fn format_enhanced_absolute(timestamp: OffsetDateTime, reference: OffsetDateTime) -> String {
    let date = timestamp.date();
    let reference_date = reference.date();
    if date == reference_date {
        format!("Today at {}", format_with(timestamp, TIME))
    } else if reference_date.previous_day() == Some(date) {
        format!("Yesterday at {}", format_with(timestamp, TIME))
    } else {
        format_with(timestamp, DATE_TIME)
    }
}

// Only fails when the value lacks a component the description asks for, which OffsetDateTime never does.
fn format_with(timestamp: OffsetDateTime, description: &[BorrowedFormatItem<'_>]) -> String {
    timestamp.format(description).unwrap_or_default()
}

fn format_relative_time(timestamp: OffsetDateTime, reference: OffsetDateTime) -> Option<String> {
    let difference = reference - timestamp;
    let minutes = difference.whole_minutes();
    match minutes {
        0 => Some("Just now".to_owned()),
        1 => Some("1 minute ago".to_owned()),
        2..=59 => Some(format!("{minutes} minutes ago")),
        _ => {
            let hours = difference.whole_hours();
            match hours {
                1 => Some("1 hour ago".to_owned()),
                2..=23 => Some(format!("{hours} hours ago")),
                _ => None,
            }
        }
    }
}

fn format_relative_date(timestamp: OffsetDateTime, reference: OffsetDateTime) -> String {
    let timestamp_date = timestamp.date();
    let reference_date = reference.date();
    let difference = reference_date - timestamp_date;
    let days = difference.whole_days();
    match days {
        0 => "Today".to_owned(),
        1 => "Yesterday".to_owned(),
        2..=6 => format!("{days} days ago"),
        _ => {
            let weeks = difference.whole_weeks();
            match weeks {
                1 => "1 week ago".to_owned(),
                2..=4 => format!("{weeks} weeks ago"),
                _ => {
                    let month_diff = calculate_month_difference(timestamp, reference);
                    match month_diff {
                        0..=1 => "1 month ago".to_owned(),
                        2..=11 => format!("{month_diff} months ago"),
                        // Match git's `show_date_relative` behavior: for dates under 5 years old,
                        // include both years and months so, for example, 22 months is shown as
                        // "1 year, 10 months ago" instead of being collapsed to "1 year ago".
                        12..60 => format_compound_year_month(month_diff),
                        // Beyond 5 years, round to the nearest year.
                        months => {
                            let years = (months + 6) / 12;
                            format!("{years} years ago")
                        }
                    }
                }
            }
        }
    }
}

fn format_compound_year_month(month_diff: usize) -> String {
    let years = month_diff / 12;
    let months = month_diff % 12;
    let year_unit = if years == 1 { "year" } else { "years" };
    if months == 0 {
        format!("{years} {year_unit} ago")
    } else {
        let month_unit = if months == 1 { "month" } else { "months" };
        format!("{years} {year_unit}, {months} {month_unit} ago")
    }
}

/// Calculates the difference in months between two timestamps.
/// The reference timestamp should always be greater than the timestamp.
fn calculate_month_difference(timestamp: OffsetDateTime, reference: OffsetDateTime) -> usize {
    let timestamp_year = timestamp.year();
    let reference_year = reference.year();
    let timestamp_month: u8 = timestamp.month().into();
    let reference_month: u8 = reference.month().into();

    let month_diff = if reference_month >= timestamp_month {
        reference_month as usize - timestamp_month as usize
    } else {
        12 - timestamp_month as usize + reference_month as usize
    };

    let year_diff = (reference_year - timestamp_year) as usize;
    if year_diff == 0 {
        reference_month as usize - timestamp_month as usize
    } else if month_diff == 0 {
        year_diff * 12
    } else if timestamp_month > reference_month {
        (year_diff - 1) * 12 + month_diff
    } else {
        year_diff * 12 + month_diff
    }
}

#[cfg(test)]
mod tests {
    use time::macros::datetime;
    use time::macros::offset;

    use super::*;

    fn format(timestamp: OffsetDateTime, reference: OffsetDateTime, format: TimestampFormat) -> String {
        format_localized_timestamp(timestamp, reference, UtcOffset::UTC, format)
    }

    #[test]
    fn enhanced_absolute() {
        let reference = datetime!(2024-02-24 18:00 UTC);
        let enhanced = TimestampFormat::EnhancedAbsolute;
        assert_eq!(format(datetime!(2024-02-24 09:05 UTC), reference, enhanced), "Today at 09:05");
        assert_eq!(format(datetime!(2024-02-23 23:59 UTC), reference, enhanced), "Yesterday at 23:59");
        assert_eq!(format(datetime!(2024-02-22 03:00 UTC), reference, enhanced), "2024-02-22 03:00");
        assert_eq!(format(datetime!(2023-12-31 15:30 UTC), reference, enhanced), "2023-12-31 15:30");
    }

    #[test]
    fn medium_absolute() {
        let reference = datetime!(2024-02-24 18:00 UTC);
        let medium = TimestampFormat::MediumAbsolute;
        assert_eq!(format(datetime!(2024-02-24 09:05 UTC), reference, medium), "Feb 24, 2024");
        assert_eq!(format(datetime!(2021-12-05 00:00 UTC), reference, medium), "Dec 5, 2021");
    }

    #[test]
    fn timezone_shifts_date_and_time() {
        let timestamp = datetime!(2024-02-24 23:30 UTC);
        let reference = datetime!(2024-02-25 12:00 UTC);
        let enhanced = TimestampFormat::EnhancedAbsolute;
        assert_eq!(format_localized_timestamp(timestamp, reference, UtcOffset::UTC, enhanced), "Yesterday at 23:30");
        assert_eq!(format_localized_timestamp(timestamp, reference, offset!(+2), enhanced), "Today at 01:30");
        assert_eq!(
            format_localized_timestamp(timestamp, reference, offset!(+2), TimestampFormat::MediumAbsolute),
            "Feb 25, 2024"
        );
    }

    #[test]
    fn relative() {
        let reference = datetime!(2024-02-24 18:00 UTC);
        let relative = TimestampFormat::Relative;
        assert_eq!(format(datetime!(2024-02-24 17:59:30 UTC), reference, relative), "Just now");
        assert_eq!(format(datetime!(2024-02-24 17:59 UTC), reference, relative), "1 minute ago");
        assert_eq!(format(datetime!(2024-02-24 15:00 UTC), reference, relative), "3 hours ago");
        assert_eq!(format(datetime!(2024-02-23 12:00 UTC), reference, relative), "Yesterday");
        assert_eq!(format(datetime!(2024-02-20 12:00 UTC), reference, relative), "4 days ago");
        assert_eq!(format(datetime!(2024-02-10 12:00 UTC), reference, relative), "2 weeks ago");
        assert_eq!(format(datetime!(2023-11-24 12:00 UTC), reference, relative), "3 months ago");
        assert_eq!(format(datetime!(2022-04-24 12:00 UTC), reference, relative), "1 year, 10 months ago");
        assert_eq!(format(datetime!(2016-02-24 12:00 UTC), reference, relative), "8 years ago");
    }
}
