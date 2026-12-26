//! Timezone-free civil dates for RuleFlow's deterministic evaluation engine.
//!
//! The representation is private so a date-library change cannot leak a
//! dependency-specific type into the engine's Rust API.

use std::fmt;

use time::{Date, Month};

/// A date in the proleptic Gregorian calendar.
///
/// The supported year range and ISO rendering match the former Chrono-backed
/// contract, including year zero, negative years, and expanded years.
/// This type contains no clock, time-of-day, or timezone functionality.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct RuleFlowDate(Date);

impl RuleFlowDate {
    /// Construct a date, or return `None` for invalid calendar components.
    ///
    /// The previous NaiveDate year range is retained deliberately.
    pub fn from_ymd_opt(year: i32, month: u32, day: u32) -> Option<Self> {
        if !(-262_143..=262_142).contains(&year) {
            return None;
        }
        let month = Month::try_from(u8::try_from(month).ok()?).ok()?;
        let date = Date::from_calendar_date(year, month, u8::try_from(day).ok()?).ok()?;
        Some(Self(date))
    }

    /// The signed ISO calendar year (year zero is 1 BCE).
    pub fn year(self) -> i32 {
        self.0.year()
    }

    /// The calendar month, from 1 to 12.
    pub fn month(self) -> u32 {
        u32::from(self.0.month() as u8)
    }

    /// The day of the month, from 1 to 31.
    pub fn day(self) -> u32 {
        u32::from(self.0.day())
    }

    /// Signed difference in whole calendar days (`self - other`).
    pub fn signed_days_since(self, other: Self) -> i64 {
        i64::from(self.0.to_julian_day()) - i64::from(other.0.to_julian_day())
    }
}

impl fmt::Display for RuleFlowDate {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let (year, month, day) = self.0.to_calendar_date();
        let month = month as u8;
        if year < 0 {
            write!(f, "-{:04}-{month:02}-{day:02}", year.unsigned_abs())
        } else if year > 9999 {
            write!(f, "+{year}-{month:02}-{day:02}")
        } else {
            write!(f, "{year:04}-{month:02}-{day:02}")
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn date(year: i32, month: u32, day: u32) -> RuleFlowDate {
        RuleFlowDate::from_ymd_opt(year, month, day).unwrap()
    }

    #[test]
    fn validates_gregorian_components_and_legacy_bounds() {
        assert!(RuleFlowDate::from_ymd_opt(1900, 2, 29).is_none());
        assert!(RuleFlowDate::from_ymd_opt(2000, 2, 29).is_some());
        assert!(RuleFlowDate::from_ymd_opt(2024, 0, 1).is_none());
        assert!(RuleFlowDate::from_ymd_opt(2024, 256, 1).is_none());
        assert!(RuleFlowDate::from_ymd_opt(2024, 1, 0).is_none());
        assert!(RuleFlowDate::from_ymd_opt(2024, 1, 32).is_none());
        assert!(RuleFlowDate::from_ymd_opt(-262_144, 12, 31).is_none());
        assert!(RuleFlowDate::from_ymd_opt(262_143, 1, 1).is_none());
        let min = date(-262_143, 1, 1);
        let max = date(262_142, 12, 31);
        assert_eq!(min.to_string(), "-262143-01-01");
        assert_eq!(max.to_string(), "+262142-12-31");
    }

    #[test]
    fn signed_day_differences_across_calendar_boundaries() {
        assert_eq!(date(2024, 3, 1).signed_days_since(date(2024, 2, 28)), 2);
        assert_eq!(date(2023, 3, 1).signed_days_since(date(2023, 2, 28)), 1);
        assert_eq!(date(0, 1, 1).signed_days_since(date(-1, 12, 31)), 1);
        assert_eq!(date(10000, 1, 1).signed_days_since(date(9999, 12, 31)), 1);
        let min = date(-262_143, 1, 1);
        let max = date(262_142, 12, 31);
        assert!(max.signed_days_since(min) > 0);
        assert_eq!(max.signed_days_since(min), -min.signed_days_since(max));
    }

    #[test]
    fn calendar_components_and_ordering() {
        let leap = date(2024, 2, 29);
        assert_eq!((leap.year(), leap.month(), leap.day()), (2024, 2, 29));
        assert!(leap < date(2024, 3, 1));
        assert_eq!(leap, date(2024, 2, 29));
    }
}
