use std::time::Duration;

use crate::config::{
    Config,
    duration::{DurationError, format, parse},
};

fn secs(secs: u64) -> Duration {
    Duration::from_secs(secs)
}

#[test]
fn durations_are_read_with_their_units() {
    for (text, expected) in [
        ("30s", secs(30)),
        ("0s", Duration::ZERO),
        ("10m", secs(600)),
        ("1h 30m", secs(5_400)),
        ("1h30m", secs(5_400)),
        ("  2 min  15 sec ", secs(135)),
        ("500ms", Duration::from_millis(500)),
        ("1s 250ms", Duration::from_millis(1_250)),
        ("1d", secs(86_400)),
        ("3 hours", secs(10_800)),
        ("90s", secs(90)),
        ("0", Duration::ZERO),
        ("31millis", Duration::from_millis(31)),
        ("1.5s", Duration::from_millis(1_500)),
        ("0.5s", Duration::from_millis(500)),
        ("1.500s", Duration::from_millis(1_500)),
        ("1.25m", secs(75)),
        ("2.0h", secs(7_200)),
        ("1.5 s", Duration::from_millis(1_500)),
    ] {
        assert_eq!(parse(text), Ok(expected), "{text}");
    }
}

#[test]
fn bad_durations_say_what_is_wrong() {
    for text in [
        "", "  ", "30", "s", "1h 30", "-5s", "5s!", "1h,30m", "1.s", ".5s", "1..5s", "1.5.5s",
    ] {
        assert_eq!(parse(text), Err(DurationError::Invalid), "{text}");
    }
    assert_eq!(
        parse("5 weeks"),
        Err(DurationError::UnknownUnit("weeks".to_owned()))
    );
    assert_eq!(parse("5S"), Err(DurationError::UnknownUnit("S".to_owned())));
    assert_eq!(
        parse("5 weeks").unwrap_err().to_string(),
        r#"unknown unit "weeks", use ms, s, m, h or d"#
    );
    for text in [
        "1.5ms",
        "0.0001s",
        "0.1234567890123456789012345678901234567890123s",
    ] {
        assert_eq!(parse(text), Err(DurationError::TooPrecise), "{text}");
    }
    assert_eq!(
        parse("99999999999999999999999999999999999999999d"),
        Err(DurationError::TooLong)
    );
    assert_eq!(parse("999999999999999999d"), Err(DurationError::TooLong));
    assert_eq!(
        parse("30").unwrap_err().to_string(),
        r#"a duration is a number with a unit, like "30s", "10m" or "1h 30m""#
    );
}

#[test]
fn durations_are_written_in_the_largest_units() {
    for (duration, text) in [
        (Duration::ZERO, "0s"),
        (secs(15), "15s"),
        (secs(60), "1m"),
        (secs(90), "1m 30s"),
        (secs(5_400), "1h 30m"),
        (secs(172_800), "48h"),
        (Duration::from_millis(1_250), "1s 250ms"),
        (Duration::from_micros(1_500), "1ms"),
    ] {
        assert_eq!(format(duration), text, "{duration:?}");
    }
}

#[test]
fn a_written_duration_reads_back_the_same() {
    for millis in [
        0, 1, 999, 1_000, 59_999, 60_000, 3_599_999, 86_400_000, 90_061_001,
    ] {
        let duration = Duration::from_millis(millis);
        assert_eq!(parse(&format(duration)), Ok(duration), "{millis}");
    }
}

#[test]
fn a_bad_duration_in_the_file_names_its_key() {
    let err = toml::from_str::<Config>("[audio]\nstart_buffer = \"3\"\n").unwrap_err();
    let text = err.to_string();
    assert!(text.contains("start_buffer"), "{text}");
    assert!(
        text.contains("a duration is a number with a unit"),
        "{text}"
    );
    let err = toml::from_str::<Config>("[audio]\nstart_buffer = 3\n").unwrap_err();
    let text = err.to_string();
    assert!(text.contains("start_buffer"), "{text}");
    assert!(
        text.contains(r#"expected a duration as text, like "30s""#),
        "{text}"
    );
}

#[test]
fn the_config_writes_its_durations_back_as_text() {
    let config: Config = toml::from_str("[audio]\nmax_buffer = \"1m 30s\"\n").unwrap();
    assert_eq!(config.audio.max_buffer, secs(90));
    let written = toml::to_string(&config).unwrap();
    assert!(written.contains("max_buffer = \"1m 30s\""), "{written}");
    assert_eq!(toml::from_str::<Config>(&written).unwrap(), config);
}

#[test]
fn the_default_durations_are_written_in_their_largest_units() {
    let written = toml::to_string(&Config::default()).unwrap();
    for line in [
        "start_buffer = \"3s\"",
        "max_buffer = \"15s\"",
        "pause_release_after = \"5m\"",
        "metrics_interval = \"1m\"",
    ] {
        assert!(written.contains(line), "{line}\n{written}");
    }
}
