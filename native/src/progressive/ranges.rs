#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Range {
    pub start: u64,
    pub end: Option<u64>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Extent {
    pub start: u64,
    pub end: u64,
    pub total: u64,
}

pub(super) fn parse_range(value: Option<&str>) -> Option<Range> {
    let raw = match value {
        None => {
            return Some(Range {
                start: 0,
                end: None,
            });
        }
        Some(raw) => raw,
    };
    let spec = strip_bytes_prefix(trim_ows(raw), b'=')?;
    let (start_str, end_str) = spec.split_once('-')?;
    let start = parse_digits(start_str, 18)?;
    let end = if end_str.is_empty() {
        None
    } else {
        let last = parse_digits(end_str, 18)?;
        if last < start {
            return None;
        }
        // Переводим включительный конец HTTP Range в полуоткрытый интервал [start, end).
        Some(last.checked_add(1)?)
    };
    Some(Range { start, end })
}

pub(super) fn extent(
    request: Range,
    status: u16,
    length: Option<&str>,
    content_range: Option<&str>,
) -> Option<Extent> {
    let len = parse_digits(trim_ows(length?), 12)?;
    if len == 0 {
        return None;
    }

    match status {
        200 => {
            if request.start != 0 || request.end.is_some() || content_range.is_some() {
                return None;
            }
            Some(Extent {
                start: 0,
                end: len,
                total: len,
            })
        }
        206 => {
            let (start, last, total) = parse_content_range(content_range?)?;
            if total == 0 || last < start {
                return None;
            }
            let end = last.checked_add(1)?;
            if end > total || start != request.start || end - start != len {
                return None;
            }
            if let Some(req_end) = request.end {
                if end > req_end {
                    return None;
                }
            }
            Some(Extent { start, end, total })
        }
        _ => None,
    }
}

fn trim_ows(value: &str) -> &str {
    value.trim_matches(|c| c == ' ' || c == '\t')
}

fn strip_bytes_prefix(value: &str, sep: u8) -> Option<&str> {
    let bytes = value.as_bytes();
    if bytes.len() >= 6 && bytes[..5].eq_ignore_ascii_case(b"bytes") && bytes[5] == sep {
        Some(&value[6..])
    } else {
        None
    }
}

fn parse_digits(value: &str, max_len: usize) -> Option<u64> {
    let bytes = value.as_bytes();
    if bytes.is_empty() || bytes.len() > max_len || !bytes.iter().all(u8::is_ascii_digit) {
        return None;
    }
    value.parse().ok()
}

fn parse_content_range(value: &str) -> Option<(u64, u64, u64)> {
    let spec = strip_bytes_prefix(trim_ows(value), b' ')?;
    let (range_part, total_part) = spec.split_once('/')?;
    let (start_part, last_part) = range_part.split_once('-')?;
    let start = parse_digits(start_part, 20)?;
    let last = parse_digits(last_part, 20)?;
    let total = parse_digits(total_part, 20)?;
    Some((start, last, total))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_range_valid() {
        for (raw, start, end) in [
            (None, 0, None),
            (Some("bytes=0-"), 0, None),
            (Some("bytes=0-0"), 0, Some(1)),
            (Some("bytes=10-20"), 10, Some(21)),
            (Some("BYTES=5-15"), 5, Some(16)),
            (Some(" bytes=1-2 "), 1, Some(3)),
            (
                Some("bytes=999999999999999999-999999999999999999"),
                999_999_999_999_999_999,
                Some(1_000_000_000_000_000_000),
            ),
        ] {
            assert_eq!(parse_range(raw), Some(Range { start, end }), "{raw:?}");
        }
    }

    #[test]
    fn parse_range_invalid() {
        let bad_cases = [
            "",
            "   ",
            "items=0-10",
            "bytes=",
            "bytes=-",
            "bytes=-500",
            "bytes=10",
            "bytes=10-9",
            "bytes=0-10, 20-30",
            "bytes=0-10-20",
            "bytes=+0-10",
            "bytes=0-+10",
            "bytes= 0-10",
            "bytes=0 -10",
            "bytes=0- 10",
            "bytes=0-10\r\n",
            "bytes=1000000000000000000-",
            "bytes=0-1000000000000000000",
            "bytes=abc-def",
        ];
        for case in bad_cases {
            assert_eq!(parse_range(Some(case)), None, "case: {case:?}");
        }
    }

    #[test]
    fn extent_200_cases() {
        let full = Range {
            start: 0,
            end: None,
        };
        for total in [1024, 999_999_999_999] {
            let expected = Extent {
                start: 0,
                end: total,
                total,
            };
            assert_eq!(
                extent(full, 200, Some(&total.to_string()), None),
                Some(expected)
            );
        }
        for length in [
            None,
            Some("1000000000000"),
            Some("0"),
            Some("+10"),
            Some("10b"),
        ] {
            assert_eq!(extent(full, 200, length, None), None);
        }
        for partial in [
            Range {
                start: 1,
                end: None,
            },
            Range {
                start: 0,
                end: Some(100),
            },
        ] {
            assert_eq!(extent(partial, 200, Some("100"), None), None);
        }
        assert_eq!(extent(full, 200, Some("100"), Some("bytes 0-99/100")), None);
    }

    #[test]
    fn extent_206_valid_cases() {
        for (start, requested, end, total, header) in [
            (10, Some(20), 20, 100, "bytes 10-19/100"),
            (90, Some(200), 100, 100, "bytes 90-99/100"),
            (10, None, 100, 100, "bytes 10-99/100"),
            (0, Some(1), 1, 1, "bytes 0-0/1"),
            (0, Some(10), 10, 100, "Bytes 0-9/100"),
        ] {
            let req = Range {
                start,
                end: requested,
            };
            let length = (end - start).to_string();
            assert_eq!(
                extent(req, 206, Some(&length), Some(header)),
                Some(Extent { start, end, total })
            );
        }
    }

    #[test]
    fn extent_206_invalid_cases() {
        let req = Range {
            start: 10,
            end: Some(20),
        };
        assert_eq!(extent(req, 206, Some("10"), None), None);
        assert_eq!(extent(req, 206, Some("10"), Some("items 10-19/100")), None);
        assert_eq!(extent(req, 206, Some("10"), Some("bytes 10-19/*")), None);
        assert_eq!(extent(req, 206, Some("10"), Some("bytes */100")), None);
        assert_eq!(
            extent(
                Range {
                    start: 0,
                    end: Some(1),
                },
                206,
                Some("1"),
                Some("bytes 0-0/0"),
            ),
            None
        );
        assert_eq!(extent(req, 206, Some("10"), Some("bytes 10-9/100")), None);
        assert_eq!(extent(req, 206, Some("10"), Some("bytes 11-20/100")), None);
        assert_eq!(extent(req, 206, Some("9"), Some("bytes 10-19/100")), None);
        assert_eq!(extent(req, 206, Some("11"), Some("bytes 10-20/100")), None);
        assert_eq!(extent(req, 206, Some("10"), Some("bytes 10-19/15")), None);
        assert_eq!(extent(req, 206, Some("10"), Some("bytes  10-19/100")), None);
        assert_eq!(
            extent(req, 206, Some("10"), Some("bytes 10-19/100/200")),
            None
        );
        assert_eq!(
            extent(req, 206, Some("10"), Some("bytes 10-19-20/100")),
            None
        );
        assert_eq!(
            extent(
                Range {
                    start: u64::MAX,
                    end: None,
                },
                206,
                Some("1"),
                Some("bytes 18446744073709551615-18446744073709551615/18446744073709551615"),
            ),
            None
        );
    }

    #[test]
    fn extent_rejects_other_statuses() {
        let full = Range {
            start: 0,
            end: None,
        };
        for status in [204, 304, 404, 416, 500] {
            assert_eq!(extent(full, status, Some("100"), None), None);
        }
    }
}
