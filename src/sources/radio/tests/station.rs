use reqwest::header::{HeaderMap, HeaderValue};
use url::Url;

use super::{fed, headers, metadata_stream, page};
use crate::sources::{
    TrackRef,
    radio::station::{Delivery, Listed, station},
};

fn station_of(stream: &str, pairs: &[(&str, &str)]) -> TrackRef {
    station(
        Url::parse(stream).unwrap(),
        Delivery::Stream,
        &headers(pairs),
        None,
    )
    .unwrap()
}

#[test]
fn a_station_is_named_and_links_its_page() {
    let track = station_of(
        "https://stream.example/live?token=secret",
        &[
            ("icy-name", " Test FM "),
            ("icy-url", "https://test.example/"),
        ],
    );
    assert_eq!(track.title, "Test FM");
    assert_eq!(track.artist, None);
    assert_eq!(track.duration, None);
    assert!(track.location.is_live());
    assert_eq!(track.location.source_name(), "radio");
    assert_eq!(page(&track).as_deref(), Some("https://test.example/"));
}

#[test]
fn a_station_without_a_name_is_named_by_its_host() {
    for pairs in [
        &[][..],
        &[("icy-name", "  ")][..],
        &[("icy-name", "\t")][..],
    ] {
        let track = station_of("https://stream.example:8000/live?token=secret", pairs);
        assert_eq!(track.title, "stream.example");
        assert_eq!(page(&track), None);
    }
}

#[test]
fn a_page_without_a_scheme_is_read_as_http() {
    let track = station_of(
        "https://stream.example/live",
        &[("icy-url", "www.test.example")],
    );
    assert_eq!(page(&track).as_deref(), Some("http://www.test.example/"));
}

#[test]
fn a_page_that_is_the_stream_or_not_a_web_page_is_left_out() {
    for icy_url in [
        "https://stream.example/live",
        "http://stream.example/live?other=1",
        "javascript:alert(1)",
        "ftp://test.example/",
        "",
    ] {
        let track = station_of(
            "https://stream.example/live?token=secret",
            &[("icy-url", icy_url)],
        );
        assert_eq!(page(&track), None, "{icy_url}");
    }
}

#[test]
fn a_station_never_shows_its_stream_link() {
    let track = station_of(
        "https://stream.example/private/path?rj-tok=secret",
        &[("icy-name", "Test FM")],
    );
    let shown = format!("{track:?}");
    assert!(shown.contains("stream.example"), "{shown}");
    assert!(!shown.contains("secret"), "{shown}");
    assert!(!shown.contains("private"), "{shown}");
}

#[test]
fn a_long_or_placeholder_page_is_left_out() {
    let long = format!("https://test.example/{}", "a".repeat(300));
    for icy_url in [
        long.as_str(),
        "N/A",
        "none",
        "-",
        "https://test.example/[b]",
    ] {
        let track = station_of("https://stream.example/live", &[("icy-url", icy_url)]);
        assert_eq!(page(&track), None, "{icy_url}");
    }
    let track = station_of(
        "https://stream.example/live",
        &[("icy-url", "test.example:8080/home")],
    );
    assert_eq!(
        page(&track).as_deref(),
        Some("http://test.example:8080/home")
    );
}

#[test]
fn a_page_on_the_host_of_the_stream_is_kept() {
    let track = station_of(
        "https://radio.example/live?token=secret",
        &[("icy-url", "https://radio.example/")],
    );
    assert_eq!(page(&track).as_deref(), Some("https://radio.example/"));
}

#[test]
fn a_station_name_loses_control_characters() {
    let mut headers = HeaderMap::new();
    headers.insert(
        "icy-name",
        HeaderValue::from_bytes(b"Test\x9b31m\tFM").unwrap(),
    );
    let track = station(
        Url::parse("https://stream.example/live").unwrap(),
        Delivery::Stream,
        &headers,
        None,
    )
    .unwrap();
    assert_eq!(track.title, "Test31mFM");
}

#[test]
fn a_placeholder_name_or_title_is_none() {
    for name in ["-", " - ", "...", "|"] {
        let track = station_of("https://stream.example/live", &[("icy-name", name)]);
        assert_eq!(track.title, "stream.example", "{name}");
    }
    assert_eq!(
        station_of("https://stream.example/live", &[("icy-name", "357")]).title,
        "357"
    );
    let (_, title) = fed(Some(4), &metadata_stream(b"StreamTitle=' - ';"), 3);
    assert_eq!(title, None);
}

#[test]
fn a_listed_name_and_page_come_before_the_stations_own() {
    let stream = Url::parse("https://stream.example/live").unwrap();
    let own = headers(&[("icy-name", "Own FM"), ("icy-url", "https://own.example/")]);
    let listed = Listed {
        name: "Listed FM",
        homepage: "https://listed.example/",
        logo: "https://listed.example/logo.png",
    };
    let track = station(stream.clone(), Delivery::Stream, &own, Some(listed)).unwrap();
    assert_eq!(track.title, "Listed FM");
    assert_eq!(page(&track).as_deref(), Some("https://listed.example/"));
    assert_eq!(
        track.picture.as_ref().map(Url::as_str),
        Some("https://listed.example/logo.png")
    );
    let placeholder = Listed {
        name: "-",
        homepage: "N/A",
        logo: "N/A",
    };
    let track = station(stream.clone(), Delivery::Stream, &own, Some(placeholder)).unwrap();
    assert_eq!(track.title, "Own FM");
    assert_eq!(page(&track).as_deref(), Some("https://own.example/"));
    assert_eq!(track.picture, None);
    let track = station(stream, Delivery::Stream, &own, None).unwrap();
    assert_eq!(track.picture, None);
}
