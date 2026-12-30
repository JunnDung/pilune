//! Solar Hijri dates. The modern 33-year leap pattern is an approximation
//! outside Gregorian years 1799–2256.

use super::time::day_number;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Jalali {
    pub year: i32,
    pub month: u8,
    pub day: u8,
}

fn nowruz(year: i32) -> i64 {
    // Count leap days before the year. The eight leap years in a cycle
    // have residues 1, 5, 9, 13, 17, 22, 26 and 30.
    let elapsed = |y: i64| y * 365 + (8 * y + 21).div_euclid(33);
    day_number(2024, 3, 20) + elapsed(i64::from(year)) - elapsed(1403)
}

impl Jalali {
    pub fn from_solar(y: i32, m: u8, d: u8) -> Self {
        let n = day_number(y, m, d);
        let mut year = y - 621;
        if n < nowruz(year) {
            year -= 1;
        }
        let offset = n - nowruz(year);
        let (month, day) = if offset < 186 {
            (1 + offset / 31, 1 + offset % 31)
        } else {
            (7 + (offset - 186) / 30, 1 + (offset - 186) % 30)
        };
        Self { year, month: month as u8, day: day as u8 }
    }

    pub fn name(self) -> &'static str {
        match self.month {
            1 => crate::t!("Farvardin", "Farvardin"),
            2 => crate::t!("Ordibehesht", "Ordibehesht"),
            3 => crate::t!("Khordad", "Khordad"),
            4 => crate::t!("Tir", "Tir"),
            5 => crate::t!("Mordad", "Mordad"),
            6 => crate::t!("Shahrivar", "Shahrivar"),
            7 => crate::t!("Mehr", "Mehr"),
            8 => crate::t!("Aban", "Aban"),
            9 => crate::t!("Azar", "Azar"),
            10 => crate::t!("Dey", "Dey"),
            11 => crate::t!("Bahman", "Bahman"),
            12 => crate::t!("Esfand", "Esfand"),
            _ => unreachable!(),
        }
    }

    pub fn label(self) -> String {
        crate::tf!("{} {} {}", "{} {} {}", self.day, self.name(), self.year)
    }

    pub fn cell_label(self) -> String {
        if self.day == 1 { format!("1/{}", self.month) } else { self.day.to_string() }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::widget::time::date_of;

    #[test]
    fn jalali_nowruz_and_month_boundaries() {
        for (y, m, d, year, month, day) in [
            (2020, 3, 20, 1399, 1, 1),
            (2021, 3, 20, 1399, 12, 30),
            (2021, 3, 21, 1400, 1, 1),
            (2024, 3, 19, 1402, 12, 29),
            (2024, 3, 20, 1403, 1, 1),
            (2024, 9, 21, 1403, 6, 31),
            (2024, 9, 22, 1403, 7, 1),
            (2025, 3, 20, 1403, 12, 30),
            (2025, 3, 21, 1404, 1, 1),
            (2026, 3, 21, 1405, 1, 1),
        ] {
            let date = Jalali::from_solar(y, m, d);
            assert_eq!(date, Jalali { year, month, day });
            let months = i64::from(date.month - 1);
            let n = nowruz(date.year) + 30 * months + months.min(6) + i64::from(date.day - 1);
            assert_eq!(date_of(n), (y, m, d));
        }
    }
}
