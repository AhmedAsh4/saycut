//! Times are whole microseconds, so edits compare exactly and never drift.

pub type Micros = i64;

pub(crate) const SECOND: Micros = 1_000_000;
/// Longer than any real video, and far from overflowing when multiplied by a speed.
const MAX_SECONDS: f64 = 1_000.0 * 3600.0;

/// Reads `10s`, `2m`, `1m30s`, `1.5m`, `1:30`, `1:02:03` or `90`.
pub fn parse_time(text: &str) -> Option<Micros> {
    let text = text.trim().to_ascii_lowercase();
    let seconds = if text.contains(':') {
        clock_seconds(&text)?
    } else if text.ends_with(|c: char| c.is_ascii_digit()) {
        number(&text)?
    } else {
        unit_seconds(&text)?
    };
    (seconds <= MAX_SECONDS).then(|| (seconds * SECOND as f64).round() as Micros)
}

/// Digits with at most one dot. `f64::from_str` alone would also take "inf", "1e9" and "-1".
pub(crate) fn number(text: &str) -> Option<f64> {
    if text.chars().any(|c| !c.is_ascii_digit() && c != '.') {
        return None;
    }
    text.parse().ok()
}

fn clock_seconds(text: &str) -> Option<f64> {
    let parts: Vec<&str> = text.split(':').collect();
    if parts.len() > 3 {
        return None;
    }
    let last = parts.len() - 1;
    parts.iter().enumerate().try_fold(0.0, |total, (i, part)| {
        let whole = part.split('.').next().unwrap_or_default();
        let value = number(part)?;
        let ok = !whole.is_empty()
            && (i == last || !part.contains('.'))
            && (i == 0 || (whole.len() <= 2 && value < 60.0));
        ok.then_some(total * 60.0 + value)
    })
}

fn unit_seconds(text: &str) -> Option<f64> {
    if text.is_empty() {
        return None;
    }
    let mut rest = text;
    let mut total = 0.0;
    for (unit, scale) in [('h', 3600.0), ('m', 60.0), ('s', 1.0)] {
        if let Some((value, tail)) = rest.split_once(unit) {
            total += number(value)? * scale;
            rest = tail;
        }
    }
    rest.is_empty().then_some(total)
}

/// `0:08`, `1:30.5` or `1:02:03`, to a tenth of a second.
pub fn clock(time: Micros) -> String {
    let tenths = tenths(time);
    let (hours, minutes) = (tenths / 36_000, tenths / 600 % 60);
    let seconds = decimal(tenths % 600);
    let pad = if tenths % 600 < 100 { "0" } else { "" };
    if hours > 0 {
        format!("{hours}:{minutes:02}:{pad}{seconds}")
    } else {
        format!("{minutes}:{pad}{seconds}")
    }
}

/// A length of time: `5s` under a minute, a clock above it.
pub(crate) fn length(time: Micros) -> String {
    let tenths = tenths(time);
    if tenths < 600 {
        format!("{}s", decimal(tenths))
    } else {
        clock(time)
    }
}

fn tenths(time: Micros) -> i64 {
    (time.max(0) + SECOND / 20) / (SECOND / 10)
}

fn decimal(tenths: i64) -> String {
    match tenths % 10 {
        0 => (tenths / 10).to_string(),
        rest => format!("{}.{rest}", tenths / 10),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_every_documented_form() {
        for (text, seconds) in [
            ("10s", 10.0),
            ("2m", 120.0),
            ("1m30s", 90.0),
            ("1.5m", 90.0),
            ("1:30", 90.0),
            ("1:02:03", 3723.0),
            ("90", 90.0),
            ("0:09", 9.0),
            (" 7S ", 7.0),
            ("1:02.5", 62.5),
            ("1h2m", 3720.0),
        ] {
            assert_eq!(parse_time(text), Some((seconds * 1e6) as Micros), "{text}");
        }
    }

    #[test]
    fn refuses_anything_else() {
        for text in [
            "",
            "s",
            "m",
            "abc",
            "-5",
            "1:75",
            "1:2:3:4",
            ":30",
            "1:",
            "1.2.3s",
            "inf",
            "nan",
            "1e9",
            "5s3m",
            "10sx",
            "1.5:30",
            "9999999999",
            "٣s",
        ] {
            assert_eq!(parse_time(text), None, "{text}");
        }
    }

    #[test]
    fn clock_rounds_without_showing_sixty() {
        for (time, text) in [
            (8_000_000, "0:08"),
            (59_970_000, "1:00"),
            (90_500_000, "1:30.5"),
            (3_723_000_000, "1:02:03"),
            (0, "0:00"),
        ] {
            assert_eq!(clock(time), text);
        }
        assert_eq!(length(5_000_000), "5s");
        assert_eq!(length(90_000_000), "1:30");
    }
}
