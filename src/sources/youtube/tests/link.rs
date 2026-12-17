use url::Url;

use crate::sources::{
    Location,
    youtube::link::{InvalidId, LinkError, PlaylistId, VideoId, YoutubeLink, parse_link},
};

fn parse(text: &str) -> Result<VideoId, InvalidId> {
    text.parse()
}

#[test]
fn dash_and_underscore_are_valid_anywhere() {
    assert!(parse("-abc_def-gh").is_ok());
    assert!(parse("___________").is_ok());
}

#[test]
fn wrong_length_is_invalid() {
    assert_eq!(parse(""), Err(InvalidId));
    assert_eq!(parse("5NV6Rdv1a3"), Err(InvalidId));
    assert_eq!(parse("5NV6Rdv1a3Ix"), Err(InvalidId));
}

#[test]
fn characters_outside_the_alphabet_are_invalid() {
    for text in [
        "5NV6Rdv1a3 ",
        "5NV6Rdv1a3/",
        "5NV6Rdv1a3?",
        "5NV6Rdv1a3=",
        "5NV6Rdv1a3.",
    ] {
        assert_eq!(parse(text), Err(InvalidId), "{text:?}");
    }
}

#[test]
fn non_ascii_with_eleven_bytes_is_invalid() {
    let text = "ą5NV6Rdv1a";
    assert_eq!(text.len(), 11);
    assert_eq!(parse(text), Err(InvalidId));
}

#[test]
fn url_points_to_the_watch_page() {
    let id = parse("5NV6Rdv1a3I").unwrap();
    assert_eq!(id.url(), "https://www.youtube.com/watch?v=5NV6Rdv1a3I");
}

#[test]
fn the_page_of_a_video_is_its_watch_page() {
    let location = Location::Youtube {
        id: parse("5NV6Rdv1a3I").unwrap(),
        prefetched: None,
    };
    assert_eq!(
        location.page().as_deref(),
        Some("https://www.youtube.com/watch?v=5NV6Rdv1a3I")
    );
}

#[test]
fn files_have_no_page() {
    assert_eq!(Location::Local("a.mp3".into()).page(), None);
    assert_eq!(Location::File("/sounds/hi.wav".into()).page(), None);
}

fn link(text: &str) -> Result<YoutubeLink, LinkError> {
    parse_link(&Url::parse(text).unwrap())
}

fn video(id: &str) -> Result<YoutubeLink, LinkError> {
    Ok(YoutubeLink::Video(parse(id).unwrap()))
}

#[test]
fn every_video_link_form_gives_the_id() {
    for text in [
        "https://www.youtube.com/watch?v=5NV6Rdv1a3I",
        "https://youtube.com/watch?v=5NV6Rdv1a3I",
        "https://m.youtube.com/watch?v=5NV6Rdv1a3I",
        "https://music.youtube.com/watch?v=5NV6Rdv1a3I",
        "http://www.youtube.com/watch?v=5NV6Rdv1a3I",
        "https://WWW.YouTube.com/watch?v=5NV6Rdv1a3I",
        "https://youtu.be/5NV6Rdv1a3I",
        "https://www.youtube.com/shorts/5NV6Rdv1a3I",
        "https://www.youtube.com/shorts/5NV6Rdv1a3I/",
        "https://www.youtube.com/embed/5NV6Rdv1a3I",
        "https://www.youtube.com/live/5NV6Rdv1a3I",
    ] {
        assert_eq!(link(text), video("5NV6Rdv1a3I"), "{text}");
    }
}

#[test]
fn extra_parameters_and_fragments_are_ignored() {
    for text in [
        "https://www.youtube.com/watch?list=PLxyz&v=5NV6Rdv1a3I&t=42s",
        "https://www.youtube.com/watch?v=5NV6Rdv1a3I&si=abc&index=3#t=42",
        "https://youtu.be/5NV6Rdv1a3I?si=abc&t=42",
    ] {
        assert_eq!(link(text), video("5NV6Rdv1a3I"), "{text}");
    }
}

#[test]
fn encoded_id_is_decoded() {
    assert_eq!(
        link("https://www.youtube.com/watch?v=%35NV6Rdv1a3I"),
        video("5NV6Rdv1a3I")
    );
}

#[test]
fn links_without_a_video_are_no_video() {
    for text in [
        "https://www.youtube.com/",
        "https://www.youtube.com/watch",
        "https://www.youtube.com/watch?list=PLxyz",
        "https://www.youtube.com/watchlater?v=5NV6Rdv1a3I",
        "https://www.youtube.com/@channel",
        "https://www.youtube.com/results?search_query=get+lucky",
        "https://www.youtube.com/shorts/",
        "https://youtu.be/",
    ] {
        assert_eq!(link(text), Err(LinkError::NoVideo), "{text}");
    }
}

fn playlist(id: &str) -> Result<YoutubeLink, LinkError> {
    Ok(YoutubeLink::Playlist(id.parse().unwrap()))
}

#[test]
fn playlist_links_give_the_playlist() {
    for (text, id) in [
        (
            "https://www.youtube.com/playlist?list=PLFgquLnL59alCl_2TQvOiD5Vgm1hCaGSI",
            "PLFgquLnL59alCl_2TQvOiD5Vgm1hCaGSI",
        ),
        (
            "https://youtube.com/playlist?list=PLFgquLnL59alCl_2TQvOiD5Vgm1hCaGSI",
            "PLFgquLnL59alCl_2TQvOiD5Vgm1hCaGSI",
        ),
        (
            "https://m.youtube.com/playlist?list=PLFgquLnL59alCl_2TQvOiD5Vgm1hCaGSI",
            "PLFgquLnL59alCl_2TQvOiD5Vgm1hCaGSI",
        ),
        (
            "https://music.youtube.com/playlist?list=OLAK5uy_nBqgVkx4qQ8n0aO3abcdefghijklmnopq",
            "OLAK5uy_nBqgVkx4qQ8n0aO3abcdefghijklmnopq",
        ),
        (
            "https://www.youtube.com/playlist?si=abc&list=UUuAXFkgsw1L7xaCfnd5JJOw#top",
            "UUuAXFkgsw1L7xaCfnd5JJOw",
        ),
    ] {
        assert_eq!(link(text), playlist(id), "{text}");
    }
}

#[test]
fn video_in_a_playlist_gives_only_the_video() {
    for text in [
        "https://www.youtube.com/watch?v=5NV6Rdv1a3I&list=PLFgquLnL59alCl_2TQvOiD5Vgm1hCaGSI&index=5",
        "https://youtu.be/5NV6Rdv1a3I?list=PLFgquLnL59alCl_2TQvOiD5Vgm1hCaGSI",
        "https://music.youtube.com/watch?v=5NV6Rdv1a3I&list=OLAK5uy_nBqgVkx4qQ8n0aO3abcdefghijklmnopq",
        "https://www.youtube.com/watch?v=5NV6Rdv1a3I&list=RD5NV6Rdv1a3I",
    ] {
        assert_eq!(link(text), video("5NV6Rdv1a3I"), "{text}");
    }
}

#[test]
fn mixes_are_not_supported() {
    for text in [
        "https://www.youtube.com/playlist?list=RD5NV6Rdv1a3I",
        "https://music.youtube.com/playlist?list=RDAMVM5NV6Rdv1a3I",
    ] {
        assert_eq!(link(text), Err(LinkError::MixNotSupported), "{text}");
    }
}

#[test]
fn playlist_page_without_a_list_is_no_playlist() {
    for text in [
        "https://www.youtube.com/playlist",
        "https://www.youtube.com/playlist?v=5NV6Rdv1a3I",
    ] {
        assert_eq!(link(text), Err(LinkError::NoPlaylist), "{text}");
    }
}

#[test]
fn invalid_playlist_id_is_rejected() {
    for text in [
        "https://www.youtube.com/playlist?list=",
        "https://www.youtube.com/playlist?list=PL%20xyz",
        "https://www.youtube.com/playlist?list=PL.xyz",
        "https://www.youtube.com/playlist?list=PL%2Fxyz",
    ] {
        assert_eq!(link(text), Err(LinkError::InvalidId(InvalidId)), "{text}");
    }
}

#[test]
fn playlist_url_points_to_the_playlist_page() {
    let id: PlaylistId = "PLFgquLnL59alCl_2TQvOiD5Vgm1hCaGSI".parse().unwrap();
    assert_eq!(
        id.url(),
        "https://www.youtube.com/playlist?list=PLFgquLnL59alCl_2TQvOiD5Vgm1hCaGSI"
    );
}

#[test]
fn playlist_id_length_is_limited() {
    assert_eq!("".parse::<PlaylistId>(), Err(InvalidId));
    assert_eq!("P".parse::<PlaylistId>(), Err(InvalidId));
    assert!("PL".parse::<PlaylistId>().is_ok());
    assert!("P".repeat(64).parse::<PlaylistId>().is_ok());
    assert_eq!("P".repeat(65).parse::<PlaylistId>(), Err(InvalidId));
}

#[test]
fn invalid_id_in_a_link_is_rejected() {
    for text in [
        "https://www.youtube.com/watch?v=short",
        "https://www.youtube.com/watch?v=5NV6Rdv1a3I-extra",
        "https://youtu.be/watch",
        "https://www.youtube.com/shorts/bad%20id%20xx",
    ] {
        assert_eq!(link(text), Err(LinkError::InvalidId(InvalidId)), "{text}");
    }
}

#[test]
fn other_hosts_are_not_youtube() {
    for text in [
        "https://evil.com/watch?v=5NV6Rdv1a3I",
        "https://youtube.com.evil.net/watch?v=5NV6Rdv1a3I",
        "https://notyoutube.com/watch?v=5NV6Rdv1a3I",
        "https://youtu.be.evil.net/5NV6Rdv1a3I",
        "https://127.0.0.1/watch?v=5NV6Rdv1a3I",
    ] {
        assert_eq!(link(text), Err(LinkError::NotYoutube), "{text}");
    }
}
