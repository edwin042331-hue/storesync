//! Money helpers. All amounts are integer cents (RD$1.00 = 100); never floats.

/// An amount of money in cents.
pub type Cents = i64;

/// Formats cents as `1,234.56`, with a leading `-` for negative amounts.
pub fn format_cents(c: Cents) -> String {
    let abs = c.unsigned_abs();
    let digits = (abs / 100).to_string();
    // First group has 1 to 3 digits; every group after it has exactly 3.
    let lead = match digits.len() % 3 {
        0 => 3,
        n => n,
    };
    let mut grouped = String::with_capacity(digits.len() + digits.len() / 3);
    grouped.push_str(&digits[..lead]);
    let mut i = lead;
    while i < digits.len() {
        grouped.push(',');
        grouped.push_str(&digits[i..i + 3]);
        i += 3;
    }
    format!(
        "{}{}.{:02}",
        if c < 0 { "-" } else { "" },
        grouped,
        abs % 100
    )
}

/// Parses `325`, `325.5`, `325.50` or `1,250.00` into cents.
/// Returns `None` for anything else, including more than two decimals.
pub fn parse_amount(input: &str) -> Option<Cents> {
    let cleaned = input.trim().replace(',', "");
    let neg = cleaned.starts_with('-');
    let body = if neg { &cleaned[1..] } else { &cleaned[..] };
    let (whole, frac) = match body.split_once('.') {
        Some((w, f)) => (w, f),
        None => (body, ""),
    };
    if whole.is_empty() && frac.is_empty() {
        return None;
    }
    let all_digits = |s: &str| s.chars().all(|c| c.is_ascii_digit());
    if !all_digits(whole) || !all_digits(frac) || frac.len() > 2 {
        return None;
    }
    let whole: i64 = if whole.is_empty() {
        0
    } else {
        whole.parse().ok()?
    };
    let frac: i64 = match frac.len() {
        0 => 0,
        1 => frac.parse::<i64>().ok()? * 10,
        _ => frac.parse().ok()?,
    };
    let value = whole.checked_mul(100)?.checked_add(frac)?;
    Some(if neg { -value } else { value })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_with_thousands_and_cents() {
        assert_eq!(format_cents(0), "0.00");
        assert_eq!(format_cents(5), "0.05");
        assert_eq!(format_cents(32_500), "325.00");
        assert_eq!(format_cents(123_456_789), "1,234,567.89");
        assert_eq!(format_cents(-6_550), "-65.50");
    }

    #[test]
    fn parses_common_inputs() {
        assert_eq!(parse_amount("325"), Some(32_500));
        assert_eq!(parse_amount("325.5"), Some(32_550));
        assert_eq!(parse_amount("325.05"), Some(32_505));
        assert_eq!(parse_amount("1,250.00"), Some(125_000));
        assert_eq!(parse_amount(".75"), Some(75));
        assert_eq!(parse_amount("-10"), Some(-1_000));
    }

    #[test]
    fn rejects_bad_inputs() {
        for bad in ["", "abc", "1.234", "1.2.3", "12a", "-", "."] {
            assert_eq!(parse_amount(bad), None, "input {bad:?}");
        }
    }

    #[test]
    fn format_and_parse_round_trip() {
        for c in [0, 1, 99, 100, 101, 999_999, 1_000_000, 123_456_789] {
            assert_eq!(parse_amount(&format_cents(c)), Some(c));
        }
    }
}
