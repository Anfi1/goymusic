pub(super) fn timestamp(raw: &str) -> u64 {
    parse_iso8601_ms(raw).unwrap_or(0)
}

pub(crate) fn parse_iso8601_ms(raw: &str) -> Option<u64> {
    let b = raw.as_bytes();
    if b.len() < 20
        || b[4] != b'-'
        || b[7] != b'-'
        || b[10] != b'T'
        || b[13] != b':'
        || b[16] != b':'
    {
        return None;
    }

    let year = parse_u32(&b[0..4])?;
    let month = parse_u32(&b[5..7])?;
    let day = parse_u32(&b[8..10])?;
    let hour = parse_u32(&b[11..13])?;
    let minute = parse_u32(&b[14..16])?;
    let second = parse_u32(&b[17..19])?;

    if year < 1970 || !(1..=12).contains(&month) || hour > 23 || minute > 59 || second > 59 {
        return None;
    }

    let max_day = days_in_month(year, month);
    if day < 1 || day > max_day {
        return None;
    }

    let mut pos = 19;
    let mut millis = 0u64;
    if b.get(pos) == Some(&b'.') {
        pos += 1;
        let frac_start = pos;
        let mut scale = 100u64;
        while pos < b.len() && b[pos].is_ascii_digit() {
            if scale > 0 {
                millis += u64::from(b[pos] - b'0') * scale;
                scale /= 10;
            }
            pos += 1;
        }
        if pos == frac_start {
            return None;
        }
    }

    let tz = &b[pos..];
    let offset_secs: i64 = match tz {
        [b'Z'] | [b'z'] => 0,
        [sign @ (b'+' | b'-'), h1, h2, b':', m1, m2]
        | [sign @ (b'+' | b'-'), h1, h2, m1, m2] => {
            let hh = parse_u32(&[*h1, *h2])?;
            let mm = parse_u32(&[*m1, *m2])?;
            if hh > 23 || mm > 59 {
                return None;
            }
            let total = i64::from(hh) * 3_600 + i64::from(mm) * 60;
            if *sign == b'+' { total } else { -total }
        }
        _ => return None,
    };

    let days = days_since_epoch(year, month, day);
    let secs = i128::from(days) * 86_400
        + i128::from(hour) * 3_600
        + i128::from(minute) * 60
        + i128::from(second)
        - i128::from(offset_secs);
    if secs < 0 {
        return None;
    }
    let secs = u64::try_from(secs).ok()?;
    secs.checked_mul(1_000)?.checked_add(millis)
}

fn parse_u32(bytes: &[u8]) -> Option<u32> {
    let mut value = 0u32;
    for &byte in bytes {
        if !byte.is_ascii_digit() {
            return None;
        }
        value = value * 10 + u32::from(byte - b'0');
    }
    Some(value)
}

fn is_leap_year(year: u32) -> bool {
    (year % 4 == 0 && year % 100 != 0) || year % 400 == 0
}

fn days_in_month(year: u32, month: u32) -> u32 {
    match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if is_leap_year(year) => 29,
        2 => 28,
        _ => 0,
    }
}

fn days_since_epoch(year: u32, month: u32, day: u32) -> u64 {
    const DAYS_BEFORE_MONTH: [u32; 12] = [0, 31, 59, 90, 120, 151, 181, 212, 243, 273, 304, 334];
    // Количество високосных лет в диапазоне 1..=1969 по григорианскому календарю.
    const LEAPS_BEFORE_1970: u32 = 1969 / 4 - 1969 / 100 + 1969 / 400;

    let prev = year - 1;
    let leap_years = prev / 4 - prev / 100 + prev / 400 - LEAPS_BEFORE_1970;
    let mut days = u64::from(year - 1970) * 365 + u64::from(leap_years);
    days += u64::from(DAYS_BEFORE_MONTH[(month - 1) as usize]);
    if month > 2 && is_leap_year(year) {
        days += 1;
    }
    days + u64::from(day - 1)
}

#[cfg(test)]
mod tests {
    use super::timestamp;

    #[test]
    fn parses_known_utc_timestamps() {
        assert_eq!(timestamp("1970-01-01T00:00:00Z"), 0);
        assert_eq!(timestamp("1970-01-01T00:00:01Z"), 1_000);
        assert_eq!(timestamp("2000-01-01T00:00:00Z"), 946_684_800_000);
        assert_eq!(timestamp("2026-06-27T14:09:54Z"), 1_782_569_394_000);
        assert_eq!(timestamp("9999-12-31T23:59:59Z"), 253_402_300_799_000);
    }

    #[test]
    fn handles_leap_year_boundaries() {
        assert_eq!(timestamp("2000-02-29T00:00:00Z"), 951_782_400_000);
        assert_eq!(timestamp("2000-02-29T23:59:59Z"), 951_868_799_000);
        assert_eq!(timestamp("2000-03-01T00:00:00Z"), 951_868_800_000);
        assert_eq!(timestamp("2000-02-30T00:00:00Z"), 0);

        assert_eq!(timestamp("2024-02-29T00:00:00Z"), 1_709_164_800_000);
        assert_eq!(timestamp("2026-02-29T00:00:00Z"), 0);

        assert_eq!(timestamp("2100-02-28T23:59:59Z"), 4_107_542_399_000);
        assert_eq!(timestamp("2100-02-29T00:00:00Z"), 0);
        assert_eq!(timestamp("2100-03-01T00:00:00Z"), 4_107_542_400_000);

        assert_eq!(timestamp("2400-02-29T00:00:00Z"), 13_574_563_200_000);
    }

    #[test]
    fn rejects_pre_1970_and_out_of_range() {
        for invalid in [
            "1969-12-31T23:59:59Z",
            "0000-01-01T00:00:00Z",
            "2026-00-15T12:00:00Z",
            "2026-13-15T12:00:00Z",
            "2026-06-00T12:00:00Z",
            "2026-04-31T12:00:00Z",
            "2026-01-32T12:00:00Z",
            "2026-06-27T24:00:00Z",
            "2026-06-27T14:60:00Z",
            "2026-06-27T14:09:60Z",
        ] {
            assert_eq!(timestamp(invalid), 0, "{invalid}");
        }
    }

    #[test]
    fn parses_iso8601_offsets_and_fractional_seconds() {
        assert_eq!(timestamp("2026-06-27T14:09:54.250Z"), 1_782_569_394_250);
        assert_eq!(timestamp("2026-06-27T14:09:54+00:00"), 1_782_569_394_000);
        assert_eq!(timestamp("2026-06-27T17:09:54+03:00"), 1_782_569_394_000);
        assert_eq!(timestamp("2026-06-27T14:09:54.123456+0000"), 1_782_569_394_123);
        assert_eq!(timestamp("1970-01-01T00:00:00+03:00"), 0);
    }

    #[test]
    fn rejects_malformed_and_multibyte_inputs() {
        for invalid in [
            "",
            "2026-06-27T14:09:5Z",
            "2026-06-27T14:09:54.Z",
            "2026-06-27T14:09:54+24:00",
            "2026-06-27 14:09:54Z",
            "2026-06-27t14:09:54z",
            " 2026-06-27T14:09:54Z",
            "+026-06-27T14:09:54Z",
            "2026-06-27\u{0422}14:09:5Z",
            "2026-06-27T14:09:\u{0665}Z",
            "2026-06-27T14:0\u{1F600}Z",
            "\u{FF12}026-06-27T14:09:54Z",
        ] {
            assert_eq!(timestamp(invalid), 0, "{invalid}");
        }
    }
}
