//! Recurring US federal holidays (OPM), plus familiar calendar observances.
//! https://www.opm.gov/policy-data-oversight/pay-leave/federal-holidays/
use crate::tz::{days_from_civil, weekday};

pub fn names(year: i64, month: u32, day: u32) -> String {
    let date = days_from_civil(year, month, day);
    let mut names = Vec::new();
    for y in year - 1..=year + 1 {
        for (m, d, name) in [
            (1, 1, "New Year's Day"),
            (6, 19, "Juneteenth"),
            (7, 4, "Independence Day"),
            (11, 11, "Veterans Day"),
            (12, 25, "Christmas Day"),
        ] {
            let actual = days_from_civil(y, m, d);
            let observed = actual
                + match weekday(actual) {
                    6 => -1,
                    0 => 1,
                    _ => 0,
                };
            if date == actual {
                names.push(name.to_string());
            } else if date == observed {
                names.push(format!("{name} (observed)"));
            }
        }
    }
    let nth = |m: u32, wd: u32, n: u32| {
        1 + (wd + 7 - weekday(days_from_civil(year, m, 1))) % 7 + 7 * (n - 1)
    };
    for (m, d, name) in [
        (1, nth(1, 1, 3), "Martin Luther King Jr. Day"),
        (2, nth(2, 1, 3), "Washington's Birthday (Presidents' Day)"),
        (
            5,
            31 - (weekday(days_from_civil(year, 5, 31)) + 6) % 7,
            "Memorial Day",
        ),
        (9, nth(9, 1, 1), "Labor Day"),
        (10, nth(10, 1, 2), "Columbus Day / Indigenous Peoples' Day"),
        (11, nth(11, 4, 4), "Thanksgiving"),
        (2, 14, "Valentine's Day"),
        (10, 31, "Halloween"),
        (5, nth(5, 0, 2), "Mother's Day"),
        (6, nth(6, 0, 3), "Father's Day"),
        (12, 31, "New Year's Eve"),
    ] {
        if (month, day) == (m, d) {
            names.push(name.to_string());
        }
    }
    names.join("; ")
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn federal_dates_observed_weekends_and_year_boundary() {
        for (m, d, name) in [
            (1, 19, "Martin Luther"),
            (2, 16, "Washington"),
            (5, 25, "Memorial"),
            (6, 19, "Juneteenth"),
            (7, 3, "Independence Day (observed)"),
            (7, 4, "Independence Day"),
            (9, 7, "Labor"),
            (10, 12, "Columbus"),
            (11, 11, "Veterans"),
            (11, 26, "Thanksgiving"),
            (12, 25, "Christmas"),
        ] {
            assert!(names(2026, m, d).contains(name), "{m}-{d}");
        }
        assert!(names(2021, 12, 31).contains("New Year's Day (observed)"));
        assert!(names(2023, 1, 2).contains("New Year's Day (observed)"));
        assert_eq!(names(2026, 10, 31), "Halloween");
        assert!(names(2026, 9, 26).is_empty());
    }
}
