//! Durations in `config.toml`, written as text: `"30s"`, `"10m"`, `"1h 30m"`, `"500ms"`.
//! Numbers, each with a unit, add up. `format` writes the largest units first, which
//! `parse` reads back. For fields with `#[serde(with = "crate::config::duration")]`.

use std::{fmt, time::Duration};

use serde::{Deserializer, Serializer, de};

const SECOND: u128 = 1_000;
const MINUTE: u128 = 60 * SECOND;
const HOUR: u128 = 60 * MINUTE;
const DAY: u128 = 24 * HOUR;

/// Every name `parse` takes for a unit, with its length in milliseconds.
const UNITS: [(&[&str], u128); 5] = [
    (&["ms", "msec", "millis", "millisecond", "milliseconds"], 1),
    (&["s", "sec", "secs", "second", "seconds"], SECOND),
    (&["m", "min", "mins", "minute", "minutes"], MINUTE),
    (&["h", "hr", "hrs", "hour", "hours"], HOUR),
    (&["d", "day", "days"], DAY),
];

/// The units `format` writes, from the largest. Two days are `48h`.
const FORMAT_UNITS: [(&str, u128); 4] = [("h", HOUR), ("m", MINUTE), ("s", SECOND), ("ms", 1)];

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum DurationError {
    #[error(r#"a duration is a number with a unit, like "30s", "10m" or "1h 30m""#)]
    Invalid,
    #[error("unknown unit {0:?}, use ms, s, m, h or d")]
    UnknownUnit(String),
    #[error("the duration is too long")]
    TooLong,
    #[error("the smallest part of a duration is a millisecond")]
    TooPrecise,
}

/// `text` as a duration: numbers with a unit each, with or without spaces between them
/// (`"1h 30m"`, `"1h30m"`, `"1.5s"`). A number without a unit is refused, except `"0"`.
pub fn parse(text: &str) -> Result<Duration, DurationError> {
    let mut rest = text.trim();
    if rest == "0" {
        return Ok(Duration::ZERO);
    }
    if rest.is_empty() {
        return Err(DurationError::Invalid);
    }
    let mut total: u128 = 0;
    while !rest.is_empty() {
        let (number, after) = split_while(rest, |c| c.is_ascii_digit() || c == '.');
        let (unit, after) = split_while(after.trim_start(), |c| c.is_ascii_alphabetic());
        if number.is_empty() || unit.is_empty() {
            return Err(DurationError::Invalid);
        }
        let size = UNITS
            .iter()
            .find(|(names, _)| names.contains(&unit))
            .map(|&(_, size)| size)
            .ok_or_else(|| DurationError::UnknownUnit(unit.to_owned()))?;
        total = total
            .checked_add(millis(number, size)?)
            .ok_or(DurationError::TooLong)?;
        rest = after.trim_start();
    }
    let total = u64::try_from(total).map_err(|_| DurationError::TooLong)?;
    Ok(Duration::from_millis(total))
}

/// `text` split after its leading characters that match `matches`.
fn split_while(text: &str, matches: fn(char) -> bool) -> (&str, &str) {
    let end = text.find(|c: char| !matches(c)).unwrap_or(text.len());
    text.split_at(end)
}

/// `number` units of `size` milliseconds each, in milliseconds. `number` may have a
/// decimal point, as long as the result is whole milliseconds.
fn millis(number: &str, size: u128) -> Result<u128, DurationError> {
    let (whole, fraction) = number.split_once('.').unwrap_or((number, "0"));
    if whole.is_empty() || fraction.is_empty() || fraction.contains('.') {
        return Err(DurationError::Invalid);
    }
    let whole: u128 = whole.parse().map_err(|_| DurationError::TooLong)?;
    let whole = whole.checked_mul(size).ok_or(DurationError::TooLong)?;
    let fraction = fraction.trim_end_matches('0');
    if fraction.is_empty() {
        return Ok(whole);
    }
    let numerator: u128 = fraction.parse().map_err(|_| DurationError::TooPrecise)?;
    let denominator = u32::try_from(fraction.len())
        .ok()
        .and_then(|digits| 10u128.checked_pow(digits))
        .ok_or(DurationError::TooPrecise)?;
    let scaled = numerator
        .checked_mul(size)
        .ok_or(DurationError::TooPrecise)?;
    if scaled % denominator != 0 {
        return Err(DurationError::TooPrecise);
    }
    whole
        .checked_add(scaled / denominator)
        .ok_or(DurationError::TooLong)
}

/// `duration` as `parse` reads it, in the largest units first: `"1h 30m"`, `"1m"` for 60
/// seconds, `"0s"` for zero. Parts below a millisecond are left out.
pub fn format(duration: Duration) -> String {
    let mut millis = duration.as_millis();
    if millis == 0 {
        return "0s".to_owned();
    }
    let mut parts = Vec::new();
    for (name, size) in FORMAT_UNITS {
        let count = millis / size;
        millis %= size;
        if count > 0 {
            parts.push(format!("{count}{name}"));
        }
    }
    parts.join(" ")
}

pub fn serialize<S: Serializer>(duration: &Duration, serializer: S) -> Result<S::Ok, S::Error> {
    serializer.serialize_str(&format(*duration))
}

pub fn deserialize<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Duration, D::Error> {
    deserializer.deserialize_str(DurationVisitor)
}

struct DurationVisitor;

impl de::Visitor<'_> for DurationVisitor {
    type Value = Duration;

    fn expecting(&self, formatter: &mut fmt::Formatter) -> fmt::Result {
        formatter.write_str(r#"a duration as text, like "30s""#)
    }

    fn visit_str<E: de::Error>(self, text: &str) -> Result<Duration, E> {
        parse(text).map_err(E::custom)
    }
}
