//! The `max_bitrate` setting: a human-friendly bitrate such as `"8M"` or `"1500k"`.

use super::Config;
use crate::api::playback::DEFAULT_MAX_STREAMING_BITRATE;
use serde::{Deserializer, Serializer, de};
use std::fmt;

/// Lowest accepted limit: below this not even audio streams well.
pub const MIN_BITRATE: u64 = 64_000;
/// Highest accepted limit: Jellyfin reads the bitrate as a 32-bit integer.
pub const MAX_BITRATE: u64 = i32::MAX as u64;

const KEY: &str = "max_bitrate";
const EXAMPLE: &str = "use a value like \"8M\" (8 Mbit/s)";

impl Config {
    /// The `MaxStreamingBitrate` to ask the server for, in bits/s.
    pub fn max_streaming_bitrate(&self) -> u64 {
        self.max_bitrate.unwrap_or(DEFAULT_MAX_STREAMING_BITRATE)
    }
}

/// Parse a bitrate in bits/s: `"8M"`, `"8 Mbps"`, `"1500k"`, `"20mbit"`, `"1.5M"`,
/// `"8000000"` (k = 1 000, M = 1 000 000, G = 1 000 000 000, case-insensitive).
/// `"auto"` and `"max"` mean no limit beyond the default: `None`.
/// Errors name the key and suggest a valid value.
pub fn parse_bitrate(text: &str) -> Result<Option<u64>, String> {
    let lower = text.trim().to_ascii_lowercase();
    if lower == "auto" || lower == "max" {
        return Ok(None);
    }
    let unreadable = || format!("{KEY}: could not read \"{text}\"; {EXAMPLE}");
    let mut rest = lower.as_str();
    for suffix in ["bit/s", "b/s", "bps", "bits", "bit"] {
        if let Some(stripped) = rest.strip_suffix(suffix) {
            rest = stripped;
            break;
        }
    }
    let rest = rest.trim_end();
    let multiplier: u64 = match rest.chars().last() {
        Some('k') => 1_000,
        Some('m') => 1_000_000,
        Some('g') => 1_000_000_000,
        _ => 1,
    };
    // the unit letter is ASCII: one byte
    let number = if multiplier > 1 {
        &rest[..rest.len() - 1]
    } else {
        rest
    };
    let number = number.trim();
    let valid = !number.is_empty()
        && number.chars().all(|c| c.is_ascii_digit() || c == '.')
        && number.chars().filter(|c| *c == '.').count() <= 1
        && number.chars().any(|c| c.is_ascii_digit());
    if !valid {
        return Err(unreadable());
    }
    let value: f64 = number.parse().map_err(|_| unreadable())?;
    let bits = (value * multiplier as f64).round();
    check_range(&format!("\"{text}\""), bits)
}

/// The value from a TOML integer (bits/s).
fn from_integer(bits: i64) -> Result<Option<u64>, String> {
    check_range(&bits.to_string(), bits as f64)
}

/// `shown` is the value as the user wrote it (quoted if it was a string).
fn check_range(shown: &str, bits: f64) -> Result<Option<u64>, String> {
    if bits < MIN_BITRATE as f64 {
        Err(format!(
            "{KEY}: {shown} is too low; use at least \"64k\" (64 kbit/s), or e.g. \"8M\""
        ))
    } else if bits > MAX_BITRATE as f64 {
        Err(format!(
            "{KEY}: {shown} is too high; the server accepts at most \"2G\", or remove the key for the default"
        ))
    } else {
        Ok(Some(bits as u64))
    }
}

/// The friendly form written back to the config: `"8M"`, `"1500k"`, or bits/s.
pub fn format_bitrate(bits: u64) -> String {
    if bits.is_multiple_of(1_000_000_000) {
        format!("{}G", bits / 1_000_000_000)
    } else if bits.is_multiple_of(1_000_000) {
        format!("{}M", bits / 1_000_000)
    } else if bits.is_multiple_of(1_000) {
        format!("{}k", bits / 1_000)
    } else {
        bits.to_string()
    }
}

/// `#[serde(with = "bitrate")]` for `Option<u64>`: a string or an integer in bits/s.
pub fn deserialize<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Option<u64>, D::Error> {
    struct Visitor;
    impl de::Visitor<'_> for Visitor {
        type Value = Option<u64>;

        fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
            write!(f, "a bitrate such as \"8M\"")
        }

        fn visit_str<E: de::Error>(self, v: &str) -> Result<Self::Value, E> {
            parse_bitrate(v).map_err(E::custom)
        }

        fn visit_i64<E: de::Error>(self, v: i64) -> Result<Self::Value, E> {
            from_integer(v).map_err(E::custom)
        }

        fn visit_u64<E: de::Error>(self, v: u64) -> Result<Self::Value, E> {
            from_integer(i64::try_from(v).unwrap_or(i64::MAX)).map_err(E::custom)
        }

        fn visit_f64<E: de::Error>(self, v: f64) -> Result<Self::Value, E> {
            Err(E::custom(format!("{KEY}: could not read {v}; {EXAMPLE}")))
        }
    }
    deserializer.deserialize_any(Visitor)
}

pub fn serialize<S: Serializer>(value: &Option<u64>, serializer: S) -> Result<S::Ok, S::Error> {
    match value {
        Some(bits) => serializer.serialize_str(&format_bitrate(*bits)),
        // skipped by `skip_serializing_if`; "auto" reads back as None
        None => serializer.serialize_str("auto"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ok(text: &str) -> Option<u64> {
        parse_bitrate(text).unwrap_or_else(|e| panic!("{text}: {e}"))
    }

    #[test]
    fn parses_friendly_forms() {
        assert_eq!(ok("8M"), Some(8_000_000));
        assert_eq!(ok("8m"), Some(8_000_000));
        assert_eq!(ok("8 Mbps"), Some(8_000_000));
        assert_eq!(ok("8Mb/s"), Some(8_000_000));
        assert_eq!(ok("8 Mbit/s"), Some(8_000_000));
        assert_eq!(ok("20mbit"), Some(20_000_000));
        assert_eq!(ok("1500k"), Some(1_500_000));
        assert_eq!(ok("1500 kbps"), Some(1_500_000));
        assert_eq!(ok("1.5M"), Some(1_500_000));
        assert_eq!(ok("1G"), Some(1_000_000_000));
        assert_eq!(ok("64k"), Some(64_000));
        assert_eq!(ok("8000000"), Some(8_000_000));
        assert_eq!(ok("8000000 bps"), Some(8_000_000));
        assert_eq!(ok("  12M  "), Some(12_000_000));
    }

    #[test]
    fn auto_and_max_mean_the_default() {
        assert_eq!(ok("auto"), None);
        assert_eq!(ok("MAX"), None);
        assert_eq!(ok(" Auto "), None);
    }

    #[test]
    fn rejects_nonsense_with_a_helpful_message() {
        let e = parse_bitrate("fast").unwrap_err();
        assert_eq!(
            e,
            "max_bitrate: could not read \"fast\"; use a value like \"8M\" (8 Mbit/s)"
        );
        for bad in [
            "", "M", "8 MB", "8MiB", "8T", "-8M", "1.2.3M", "8M8", "1e9", "inf", "nan", "bps",
        ] {
            let e = parse_bitrate(bad).unwrap_err();
            assert!(
                e.starts_with("max_bitrate:") && e.contains("8M"),
                "{bad}: {e}"
            );
        }
    }

    #[test]
    fn rejects_out_of_range() {
        let e = parse_bitrate("10k").unwrap_err();
        assert!(e.contains("too low") && e.contains("64k"), "{e}");
        assert!(parse_bitrate("63999").is_err());
        assert!(parse_bitrate("0").is_err());
        assert!(parse_bitrate("0.05M").is_err());
        let e = parse_bitrate("5G").unwrap_err();
        assert!(e.contains("too high"), "{e}");
        assert_eq!(ok("2G"), Some(2_000_000_000));
    }

    #[test]
    fn formats_back_to_the_friendly_form() {
        assert_eq!(format_bitrate(8_000_000), "8M");
        assert_eq!(format_bitrate(1_500_000), "1500k");
        assert_eq!(format_bitrate(2_000_000_000), "2G");
        assert_eq!(format_bitrate(64_500), "64500");
        for bits in [64_000, 64_500, 1_500_000, 8_000_000, 1_000_000_000] {
            assert_eq!(ok(&format_bitrate(bits)), Some(bits));
        }
    }

    fn config(extra: &str) -> Result<Config, toml::de::Error> {
        toml::from_str(&format!("device_id = \"d1\"\n{extra}"))
    }

    #[test]
    fn config_reads_strings_and_integers() {
        let c = config("").unwrap();
        assert_eq!(c.max_bitrate, None, "existing configs without the key load");
        assert_eq!(c.max_streaming_bitrate(), DEFAULT_MAX_STREAMING_BITRATE);
        let c = config("max_bitrate = \"8M\"").unwrap();
        assert_eq!(c.max_bitrate, Some(8_000_000));
        assert_eq!(c.max_streaming_bitrate(), 8_000_000);
        let c = config("max_bitrate = 3000000").unwrap();
        assert_eq!(c.max_streaming_bitrate(), 3_000_000);
        let c = config("max_bitrate = \"auto\"").unwrap();
        assert_eq!(c.max_streaming_bitrate(), DEFAULT_MAX_STREAMING_BITRATE);
    }

    #[test]
    fn config_errors_name_the_key() {
        for bad in [
            "max_bitrate = \"fast\"",
            "max_bitrate = 1.5",
            "max_bitrate = -1",
            "max_bitrate = 10",
            "max_bitrate = true",
        ] {
            let e = config(bad).unwrap_err().to_string();
            assert!(e.contains("max_bitrate"), "{bad}: {e}");
        }
        let e = config("max_bitrate = \"fast\"").unwrap_err().to_string();
        assert!(e.contains("could not read \"fast\""), "{e}");
    }

    #[test]
    fn saving_writes_the_friendly_form_or_nothing() {
        let mut c = config("").unwrap();
        let text = toml::to_string_pretty(&c).unwrap();
        assert!(!text.contains("max_bitrate"), "{text}");
        c.max_bitrate = Some(8_000_000);
        let text = toml::to_string_pretty(&c).unwrap();
        assert!(text.contains("max_bitrate = \"8M\""), "{text}");
        assert_eq!(toml::from_str::<Config>(&text).unwrap(), c);
    }
}
