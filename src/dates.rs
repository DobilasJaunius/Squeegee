//! The little calendar math the calendar panel needs.
use windows::Win32::Foundation::SYSTEMTIME;
use windows::Win32::Globalization::*;
use windows::Win32::System::SystemInformation::GetLocalTime;
use windows::core::HSTRING;

pub fn now() -> SYSTEMTIME {
    unsafe { GetLocalTime() }
}

pub fn days_in(year: i32, month: i32) -> i32 {
    match month {
        2 if year % 4 == 0 && (year % 100 != 0 || year % 400 == 0) => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    }
}

/// 0 is Sunday.
pub fn weekday(year: i32, month: i32, day: i32) -> i32 {
    // Sakamoto's method
    let y = if month < 3 { year - 1 } else { year };
    (y + y / 4 - y / 100 + y / 400 + [0, 3, 2, 5, 0, 3, 5, 1, 4, 6, 2, 4][month as usize - 1] + day) % 7
}

pub fn add_months(year: i32, month: i32, by: i32) -> (i32, i32) {
    let n = (year * 12 + month - 1 + by).clamp(1700 * 12, 9000 * 12);
    (n / 12, n % 12 + 1)
}

/// First day of the week the way the user has set it, 0 is Sunday.
pub fn week_start() -> i32 {
    let mut v = [0u16; 2];
    unsafe { GetLocaleInfoEx(None, LOCALE_IFIRSTDAYOFWEEK | LOCALE_RETURN_NUMBER, Some(&mut v)) };
    (v[0] as i32 + 1) % 7 // Windows counts from Monday
}

pub fn format(year: i32, month: i32, day: i32, how: &str) -> String {
    let t = SYSTEMTIME { wYear: year as u16, wMonth: month as u16, wDay: day as u16, ..Default::default() };
    let mut b = [0u16; 96];
    let n = unsafe { GetDateFormatEx(None, Default::default(), Some(&t), &HSTRING::from(how), Some(&mut b), None) };
    String::from_utf16_lossy(&b[..(n - 1).max(0) as usize])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dates_are_right() {
        assert_eq!(weekday(2026, 12, 27), 0); // a Sunday
        assert_eq!(weekday(2024, 2, 29), 4);
        assert_eq!(weekday(2000, 1, 1), 6);
        assert_eq!((days_in(2024, 2), days_in(2026, 2), days_in(1900, 2), days_in(2000, 2)), (29, 28, 28, 29));
        assert_eq!(add_months(2026, 12, 1), (2027, 1));
        assert_eq!(add_months(2026, 1, -1), (2025, 12));
        assert_eq!(add_months(2026, 6, -18), (2024, 12));
    }
}
