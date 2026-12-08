use url::Url;

use super::id;
use crate::sources::soundcloud::{
    TrackId,
    link::{InvalidId, LinkError, SoundcloudLink, parse_link},
};

fn link(text: &str) -> Result<SoundcloudLink, LinkError> {
    parse_link(&Url::parse(text).unwrap())
}

#[test]
fn digits_are_a_track_id() {
    assert_eq!(
        id("88335161").url(),
        "https://api.soundcloud.com/tracks/88335161"
    );
    assert_eq!(id("0").url(), "https://api.soundcloud.com/tracks/0");
}

#[test]
fn anything_else_is_an_invalid_track_id() {
    for text in [
        "",
        "+5",
        "-5",
        "12a",
        " 12",
        "1.5",
        "99999999999999999999999",
    ] {
        assert_eq!(text.parse::<TrackId>(), Err(InvalidId), "{text:?}");
    }
}

#[test]
fn track_links_give_the_track_without_the_query() {
    for text in [
        "https://soundcloud.com/eldjkb/get-lucky-original-version",
        "https://www.soundcloud.com/eldjkb/get-lucky-original-version/",
        "https://m.soundcloud.com/eldjkb/get-lucky-original-version",
        "https://soundcloud.com/eldjkb/get-lucky-original-version?in=eldjkb/sets/mix&si=abc",
        "https://soundcloud.com/eldjkb/get-lucky-original-version#t=1:00",
    ] {
        assert_eq!(
            link(text),
            Ok(SoundcloudLink::Track(
                "https://soundcloud.com/eldjkb/get-lucky-original-version".to_owned()
            )),
            "{text}"
        );
    }
}

#[test]
fn set_links_give_the_set() {
    for text in [
        "https://soundcloud.com/lofi_girl/sets/chill-guitar",
        "https://m.soundcloud.com/lofi_girl/sets/chill-guitar?si=abc",
    ] {
        assert_eq!(
            link(text),
            Ok(SoundcloudLink::Set(
                "https://soundcloud.com/lofi_girl/sets/chill-guitar".to_owned()
            )),
            "{text}"
        );
    }
}

#[test]
fn short_links_are_left_to_yt_dlp() {
    assert_eq!(
        link("https://on.soundcloud.com/AbC123xyz?si=abc"),
        Ok(SoundcloudLink::Short(
            "https://on.soundcloud.com/AbC123xyz".to_owned()
        ))
    );
    assert_eq!(
        link("https://on.soundcloud.com/a/b"),
        Err(LinkError::NotTrackOrSet)
    );
    assert_eq!(
        link("https://on.soundcloud.com/"),
        Err(LinkError::NotTrackOrSet)
    );
}

#[test]
fn private_links_are_refused() {
    for text in [
        "https://soundcloud.com/user/track/s-AbCdEfGh",
        "https://soundcloud.com/user/sets/set/s-AbCdEfGh",
    ] {
        assert_eq!(link(text), Err(LinkError::Private), "{text}");
    }
}

#[test]
fn pages_of_users_and_of_the_site_are_not_tracks() {
    for text in [
        "https://soundcloud.com/",
        "https://soundcloud.com/lofi_girl",
        "https://soundcloud.com/lofi_girl/tracks",
        "https://soundcloud.com/lofi_girl/sets",
        "https://soundcloud.com/lofi_girl/albums",
        "https://soundcloud.com/lofi_girl/likes",
        "https://soundcloud.com/lofi_girl/popular-tracks",
        "https://soundcloud.com/discover",
        "https://soundcloud.com/search/sounds?q=x",
        "https://soundcloud.com/stations/track/user/track",
        "https://soundcloud.com/discover/sets/weekly",
        "https://soundcloud.com/a/b/c",
        "https://soundcloud.com/user/track/extra",
    ] {
        assert_eq!(link(text), Err(LinkError::NotTrackOrSet), "{text}");
    }
}

#[test]
fn parts_outside_the_alphabet_are_refused() {
    for text in [
        "https://soundcloud.com/user/tr%C3%A4ck",
        "https://soundcloud.com/user/track:1",
        "https://soundcloud.com/user/track.mp3",
        "https://soundcloud.com/user/%2E%2E",
    ] {
        assert_eq!(link(text), Err(LinkError::NotTrackOrSet), "{text}");
    }
}

#[test]
fn other_hosts_are_not_soundcloud() {
    for text in [
        "https://soundcloud.com.evil.example/user/track",
        "https://api.soundcloud.com/tracks/88335161",
        "https://w.soundcloud.com/player/?url=x",
        "https://youtu.be/5NV6Rdv1a3I",
    ] {
        assert_eq!(link(text), Err(LinkError::NotSoundcloud), "{text}");
    }
}
