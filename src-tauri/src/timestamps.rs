//! Timestamps shared by checkpoint manifests and cluster status.
use time::{format_description::well_known::Rfc3339, OffsetDateTime, UtcDateTime};

pub(crate) fn now_rfc3339() -> String {
    format_utc(UtcDateTime::now())
}

pub(crate) fn format_utc(value: UtcDateTime) -> String {
    // Keep the existing wire format: +00:00 and 0, 3, 6 or 9 fractional digits.
    let (hour, minute, second, nanos) = value.as_hms_nano();
    let fraction = if nanos == 0 {
        String::new()
    } else if nanos.is_multiple_of(1_000_000) {
        format!(".{:03}", nanos / 1_000_000)
    } else if nanos.is_multiple_of(1_000) {
        format!(".{:06}", nanos / 1_000)
    } else {
        format!(".{nanos:09}")
    };
    format!(
        "{}T{hour:02}:{minute:02}:{second:02}{fraction}+00:00",
        value.date()
    )
}

pub(crate) fn parse_rfc3339(value: &str) -> Result<OffsetDateTime, time::error::Parse> {
    // The time parser permits any separator. Keep checkpoint validation narrow.
    if !matches!(value.as_bytes().get(10), Some(b'T' | b't' | b' ')) {
        return Err(time::error::ParseFromDescription::InvalidComponent("separator").into());
    }
    // Older manifests can use U+2212 for a negative UTC offset.
    if let Some((date, offset)) = value.rsplit_once('\u{2212}').filter(|(_, s)| s.len() == 5) {
        return OffsetDateTime::parse(&format!("{date}-{offset}"), &Rfc3339);
    }
    OffsetDateTime::parse(value, &Rfc3339)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stored_utc_format_keeps_the_offset_and_fraction_groups() {
        for (nanos, fraction) in [
            (0, ""),
            (1_000_000, ".001"),
            (120_000_000, ".120"),
            (123_400_000, ".123400"),
            (123_456_700, ".123456700"),
        ] {
            let instant = UtcDateTime::from_unix_timestamp_nanos(nanos).unwrap();
            let text = format_utc(instant);
            assert_eq!(text, format!("1970-01-01T00:00:00{fraction}+00:00"));
            assert_eq!(parse_rfc3339(&text).unwrap().unix_timestamp_nanos(), nanos);
        }
    }

    #[test]
    fn checkpoint_order_uses_instants_and_preserves_submillisecond_precision() {
        let midnight = parse_rfc3339("2024-03-01T00:00:00Z").unwrap();
        assert_eq!(
            parse_rfc3339("2024-03-01T08:00:00+08:00").unwrap(),
            midnight
        );
        assert!(parse_rfc3339("2024-03-01T07:59:59.999999999+08:00").unwrap() < midnight);
        assert!(parse_rfc3339("2024-02-29T19:00:00.000000001-05:00").unwrap() > midnight);
        for legacy in [
            "2024-03-01t00:00:00z",
            "2024-03-01 00:00:00+00:00",
            "2024-02-29T19:00:00\u{2212}05:00",
        ] {
            assert_eq!(parse_rfc3339(legacy).unwrap(), midnight);
        }
        for invalid in [
            "2024-03-01X00:00:00Z",
            "2024-03-01\n00:00:00Z",
            "2024-03-01T00:00:00+24:00",
            "",
            "2024-02-30T00:00:00Z",
            "2024-03-01T00:00:00",
            "2024-03-01T00:00:00Zx",
        ] {
            assert!(parse_rfc3339(invalid).is_err(), "{invalid}");
        }
    }
}
