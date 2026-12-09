use std::{
    fmt::Write as _,
    io::{self, Read},
    time::{Duration, Instant},
};

use url::Url;

use super::{
    Reply, STREAM, Server, found, open_at, open_track, radio_failure, read_all, reply, serve,
};
use crate::{
    config::Bitrate,
    process::Stopper,
    sources::{
        Location, TrackRef,
        radio::{
            RadioError,
            hls::{Holds, MAX_SEGMENT, Media, Playlist, Variant, choose, is_hls, parse},
            station::Delivery,
        },
    },
};

const PLAYLIST: &str = "HTTP/1.1 200 OK\nContent-Type: application/vnd.apple.mpegurl";
const UNAVAILABLE: &str = "HTTP/1.1 503 Service Unavailable\nContent-Length: 0";
const SEGMENT: &str = "HTTP/1.1 200 OK\nContent-Type: audio/aac";

fn base() -> Url {
    Url::parse("https://radio.example/live/playlist.m3u8").unwrap()
}

fn url(link: &str) -> Url {
    Url::parse(link).unwrap()
}

fn media_of(text: &str) -> Media {
    match parse(text, &base()).unwrap() {
        Playlist::Media(media) => media,
        Playlist::Master(variants) => panic!("a master playlist: {variants:?}"),
    }
}

fn media(sequence: u64, count: u64) -> Media {
    Media {
        target: 6,
        sequence,
        segments: (sequence..sequence + count)
            .map(|number| url(&format!("https://radio.example/{number}.aac")))
            .collect(),
        ended: false,
    }
}

fn variant(link: &str, bandwidth: u64, holds: Holds) -> Variant {
    Variant {
        url: url(link),
        bandwidth,
        holds,
    }
}

fn live(sequence: u64, numbers: &[u64]) -> String {
    let mut text = format!("#EXTM3U\n#EXT-X-TARGETDURATION:1\n#EXT-X-MEDIA-SEQUENCE:{sequence}\n");
    for number in numbers {
        writeln!(text, "#EXTINF:1.0,\n{number}.aac").unwrap();
    }
    text
}

fn ended(sequence: u64, numbers: &[u64]) -> String {
    live(sequence, numbers) + "#EXT-X-ENDLIST\n"
}

fn audio(number: u64) -> Vec<u8> {
    format!("<segment {number}>").into_bytes()
}

fn joined(numbers: &[u64]) -> Vec<u8> {
    numbers.iter().flat_map(|&number| audio(number)).collect()
}

fn segments_in(dir: &str, numbers: &[u64]) -> Vec<(String, Reply)> {
    numbers
        .iter()
        .map(|&number| {
            (
                format!("{dir}/{number}.aac"),
                reply(SEGMENT, &audio(number)),
            )
        })
        .collect()
}

fn segments(numbers: &[u64]) -> Vec<(String, Reply)> {
    segments_in("", numbers)
}

async fn serve_all(playlists: &[(&str, String)], files: Vec<(String, Reply)>) -> Server {
    let routes = playlists
        .iter()
        .map(|(path, text)| (*path, reply(PLAYLIST, text.as_bytes())))
        .collect();
    serve_routes(routes, &files).await
}

async fn serve_routes(mut routes: Vec<(&str, Reply)>, files: &[(String, Reply)]) -> Server {
    routes.extend(
        files
            .iter()
            .map(|(path, reply)| (path.as_str(), reply.clone())),
    );
    serve(&routes).await
}

fn fetched(server: &Server) -> Vec<String> {
    server
        .requests()
        .iter()
        .filter_map(|request| request.split(' ').nth(1).map(str::to_owned))
        .collect()
}

async fn played(server: &Server, path: &str) -> (Vec<u8>, io::Result<usize>) {
    let track = found(&server.url(path)).await.unwrap();
    let (reader, _) = open_track(&track, &Stopper::new());
    read_all(reader).await
}

fn delivery(track: &TrackRef) -> (Delivery, String) {
    let Location::Radio(station) = &track.location else {
        panic!("not a radio: {track:?}");
    };
    (station.delivery, station.stream.0.to_string())
}

#[test]
fn hls_is_told_by_its_tags() {
    assert!(is_hls("#EXTM3U\n#EXT-X-TARGETDURATION:6\n1.aac\n"));
    assert!(is_hls("  #EXT-X-STREAM-INF:BANDWIDTH=1\nlow.m3u8\n"));
    assert!(!is_hls(
        "#EXTM3U\n#EXTINF:-1,Test FM\nhttps://radio.example/live\n"
    ));
    assert!(!is_hls("https://radio.example/live\n"));
}

#[test]
fn a_master_playlist_lists_its_variants() {
    let text = "#EXTM3U\n\
        #EXT-X-MEDIA:TYPE=AUDIO,GROUP-ID=\"a\",NAME=\"main, stereo\",URI=\"sound/a.m3u8\"\n\
        #EXT-X-MEDIA:TYPE=AUDIO,GROUP-ID=\"b\",NAME=\"in the variant\"\n\
        #EXT-X-MEDIA:TYPE=SUBTITLES,GROUP-ID=\"s\",URI=\"subtitles.m3u8\"\n\
        #EXT-X-STREAM-INF:BANDWIDTH=64000,CODECS=\"mp4a.40.5\"\n\
        low/playlist.m3u8\n\
        #EXT-X-STREAM-INF:CODECS=\"avc1.4d401f,mp4a.40.2\",BANDWIDTH=900000\n\
        /video.m3u8\n\
        #EXT-X-STREAM-INF:BANDWIDTH=2000000,CODECS=\"hvc1.1.6.L93,mp4a.40.2\"\n\
        hevc.m3u8\n\
        #EXT-X-STREAM-INF:BANDWIDTH=128000,RESOLUTION=640x360\n\
        https://other.example/small.m3u8\n\
        #EXT-X-STREAM-INF:AVERAGE-BANDWIDTH=1\n\
        plain.m3u8\n";
    assert_eq!(
        parse(text, &base()).unwrap(),
        Playlist::Master(vec![
            variant(
                "https://radio.example/live/sound/a.m3u8",
                0,
                Holds::SeparateAudio
            ),
            variant(
                "https://radio.example/live/low/playlist.m3u8",
                64000,
                Holds::Audio
            ),
            variant("https://radio.example/video.m3u8", 900_000, Holds::Video),
            variant(
                "https://radio.example/live/hevc.m3u8",
                2_000_000,
                Holds::Video
            ),
            variant("https://other.example/small.m3u8", 128_000, Holds::Video),
            variant("https://radio.example/live/plain.m3u8", 0, Holds::Unknown),
        ])
    );
}

#[test]
fn a_media_playlist_lists_its_files() {
    let text = "\u{feff}#EXTM3U\n\
        #EXT-X-VERSION:3\n\
        #EXT-X-TARGETDURATION:11\n\
        #EXT-X-MEDIA-SEQUENCE:4021\n\
        #EXT-X-KEY:METHOD=NONE\n\
        \n\
        #EXTINF:10.0,\n\
        media_4021.aac\n\
        #EXTINF:10.0,\n\
        /other/media_4022.aac?session=1\n\
        #EXTINF:10.0,\n\
        https://cdn.example/media_4023.aac\n";
    assert_eq!(
        media_of(text),
        Media {
            target: 11,
            sequence: 4021,
            segments: vec![
                url("https://radio.example/live/media_4021.aac"),
                url("https://radio.example/other/media_4022.aac?session=1"),
                url("https://cdn.example/media_4023.aac"),
            ],
            ended: false,
        }
    );
}

#[test]
fn a_playlist_without_a_sequence_starts_at_zero() {
    let media = media_of("#EXT-X-TARGETDURATION:6\n1.aac\n");
    assert_eq!(media.sequence, 0);
    assert_eq!(media.segments.len(), 1);
}

#[test]
fn the_time_between_files_is_kept_in_bounds() {
    assert_eq!(media_of("#EXT-X-TARGETDURATION:0\n1.aac\n").target, 1);
    assert_eq!(media_of("#EXT-X-TARGETDURATION:3600\n1.aac\n").target, 60);
    assert_eq!(media_of("#EXT-X-TARGETDURATION:6.0\n1.aac\n").target, 6);
    assert_eq!(media_of("#EXT-X-TARGETDURATION:5.2\n1.aac\n").target, 6);
}

#[test]
fn a_playlist_without_a_usable_target_or_sequence_is_refused() {
    for text in [
        "#EXT-X-MEDIA-SEQUENCE:1\n1.aac\n",
        "#EXT-X-TARGETDURATION:six\n1.aac\n",
        "#EXT-X-TARGETDURATION:6\n#EXT-X-MEDIA-SEQUENCE:first\n1.aac\n",
        "#EXT-X-TARGETDURATION:6\n#EXT-X-MEDIA-SEQUENCE:18446744073709551615\n1.aac\n",
    ] {
        assert!(
            matches!(parse(text, &base()), Err(RadioError::BadAnswer)),
            "{text}"
        );
    }
}

#[test]
fn an_encrypted_playlist_is_refused() {
    for tag in [
        "#EXT-X-KEY:METHOD=AES-128,URI=\"key.bin\"",
        "#EXT-X-KEY:METHOD=SAMPLE-AES,URI=\"skd://key\"",
        "#EXT-X-KEY:URI=\"key.bin\"",
        "#EXT-X-SESSION-KEY:METHOD=SAMPLE-AES,URI=\"key.bin\"",
    ] {
        let text = format!("#EXT-X-TARGETDURATION:6\n{tag}\n1.aac\n");
        assert!(
            matches!(parse(&text, &base()), Err(RadioError::Encrypted)),
            "{tag}"
        );
    }
}

#[test]
fn fmp4_and_byte_ranges_are_refused() {
    for tag in ["#EXT-X-MAP:URI=\"init.mp4\"", "#EXT-X-BYTERANGE:1000@0"] {
        let text = format!("#EXT-X-TARGETDURATION:6\n{tag}\n1.aac\n");
        assert!(
            matches!(parse(&text, &base()), Err(RadioError::Hls)),
            "{tag}"
        );
    }
}

#[test]
fn a_recording_is_told_by_its_end_or_its_type() {
    assert!(media_of("#EXT-X-TARGETDURATION:6\n1.aac\n#EXT-X-ENDLIST\n").ended);
    assert!(media_of("#EXT-X-TARGETDURATION:6\n#EXT-X-PLAYLIST-TYPE:VOD\n1.aac\n").ended);
    assert!(!media_of("#EXT-X-TARGETDURATION:6\n#EXT-X-PLAYLIST-TYPE:EVENT\n1.aac\n").ended);
}

#[test]
fn a_file_that_is_not_on_the_web_is_refused() {
    for link in ["file:///etc/passwd", "ftp://radio.example/1.aac"] {
        let text = format!("#EXT-X-TARGETDURATION:6\n{link}\n");
        assert!(
            matches!(parse(&text, &base()), Err(RadioError::BadAnswer)),
            "{link}"
        );
    }
    let text = "#EXT-X-STREAM-INF:BANDWIDTH=1\nfile:///etc/passwd\n";
    assert!(matches!(parse(text, &base()), Err(RadioError::BadAnswer)));
    let text = "#EXT-X-MEDIA:TYPE=AUDIO,URI=\"file:///etc/passwd\"\n";
    assert!(matches!(parse(text, &base()), Err(RadioError::BadAnswer)));
}

fn variants(list: &[(u64, Holds)]) -> Vec<Variant> {
    list.iter()
        .map(|&(bandwidth, holds)| {
            variant(
                &format!("https://radio.example/{bandwidth}.m3u8"),
                bandwidth,
                holds,
            )
        })
        .collect()
}

fn chosen(list: &[(u64, Holds)], bitrate: u32) -> Option<(u64, Holds)> {
    let variants = variants(list);
    choose(&variants, Bitrate::new(bitrate).unwrap())
        .map(|variant| (variant.bandwidth, variant.holds))
}

#[test]
fn the_smallest_sound_not_below_the_bitrate_plays() {
    let list = [
        (64_000, Holds::Audio),
        (320_000, Holds::Audio),
        (900_000, Holds::Video),
        (128_000, Holds::Audio),
        (96_000, Holds::Video),
    ];
    assert_eq!(chosen(&list, 96), Some((128_000, Holds::Audio)));
    assert_eq!(chosen(&list, 128), Some((128_000, Holds::Audio)));
    assert_eq!(chosen(&list, 192), Some((320_000, Holds::Audio)));
    assert_eq!(chosen(&list, 32), Some((64_000, Holds::Audio)));
}

#[test]
fn the_biggest_sound_plays_when_none_reaches_the_bitrate() {
    let list = [(32_000, Holds::Audio), (64_000, Holds::Audio)];
    assert_eq!(chosen(&list, 96), Some((64_000, Holds::Audio)));
}

#[test]
fn a_variant_that_does_not_say_counts_as_sound_only_while_it_is_small() {
    let unknown = [
        (64_000, Holds::Unknown),
        (128_000, Holds::Unknown),
        (320_000, Holds::Unknown),
    ];
    assert_eq!(chosen(&unknown, 96), Some((128_000, Holds::Unknown)));
    let mixed = [
        (64_000, Holds::Unknown),
        (800_000, Holds::Unknown),
        (2_000_000, Holds::Unknown),
    ];
    assert_eq!(chosen(&mixed, 96), Some((64_000, Holds::Unknown)));
    let large = [(800_000, Holds::Unknown), (2_000_000, Holds::Unknown)];
    assert_eq!(chosen(&large, 96), Some((800_000, Holds::Unknown)));
    assert_eq!(
        chosen(&[(512_000, Holds::Unknown), (400_000, Holds::Video)], 192),
        Some((512_000, Holds::Unknown))
    );
}

#[test]
fn separate_audio_plays_when_every_variant_holds_video() {
    let list = [
        (900_000, Holds::Video),
        (0, Holds::SeparateAudio),
        (400_000, Holds::Video),
    ];
    assert_eq!(chosen(&list, 96), Some((0, Holds::SeparateAudio)));
    let with_sound = [(0, Holds::SeparateAudio), (64_000, Holds::Audio)];
    assert_eq!(chosen(&with_sound, 96), Some((64_000, Holds::Audio)));
}

#[test]
fn the_smallest_variant_plays_when_all_hold_video() {
    let list = [(4_000_000, Holds::Video), (800_000, Holds::Video)];
    assert_eq!(chosen(&list, 96), Some((800_000, Holds::Video)));
    assert_eq!(chosen(&[], 96), None);
}

#[test]
fn a_stream_starts_near_the_end_of_its_playlist() {
    assert_eq!(media(10, 5).start(None), 12);
    assert_eq!(media(10, 2).start(None), 10);
}

#[test]
fn a_stream_goes_on_where_it_stopped() {
    assert_eq!(media(10, 5).start(Some(13)), 13);
    assert_eq!(media(10, 5).start(Some(15)), 15);
    assert_eq!(media(10, 5).start(Some(10)), 10);
}

#[test]
fn a_stream_left_behind_or_ahead_goes_on_near_the_end() {
    assert_eq!(media(10, 5).start(Some(9)), 12);
    assert_eq!(media(10, 5).start(Some(25)), 25);
    assert_eq!(media(10, 5).start(Some(26)), 12);
    assert_eq!(media(0, 20).start(Some(10)), 10);
    assert_eq!(media(0, 20).start(Some(9)), 17);
}

#[tokio::test]
async fn an_hls_station_plays_its_files_one_after_another() {
    let server = serve_all(
        &[
            ("/live.m3u8", live(0, &[0, 1, 2, 3])),
            ("/live.m3u8", live(0, &[0, 1, 2, 3])),
            ("/live.m3u8", live(1, &[1, 2, 3, 4, 5])),
        ],
        segments(&[0, 1, 2, 3, 4, 5]),
    )
    .await;
    let track = found(&server.url("/live.m3u8")).await.unwrap();
    assert_eq!(delivery(&track), (Delivery::Hls, server.url("/live.m3u8")));
    let (reader, _) = open_track(&track, &Stopper::new());
    let started = Instant::now();
    let (data, end) = read_all(reader).await;
    assert_eq!(data, joined(&[1, 2, 3, 4, 5]));
    assert!(matches!(radio_failure(end), RadioError::Stalled));
    assert!(started.elapsed() < Duration::from_millis(1500));
    assert!(!fetched(&server).iter().any(|path| path == "/0.aac"));
}

#[tokio::test]
async fn a_playlist_that_turns_into_a_master_playlist_fails() {
    let master = "#EXT-X-STREAM-INF:BANDWIDTH=1\n/other.m3u8\n".to_owned();
    let server = serve_all(
        &[
            ("/live.m3u8", live(0, &[0])),
            ("/live.m3u8", live(0, &[0])),
            ("/live.m3u8", master),
        ],
        segments(&[0]),
    )
    .await;
    let (data, end) = played(&server, "/live.m3u8").await;
    assert_eq!(data, audio(0));
    assert!(matches!(radio_failure(end), RadioError::NestedPlaylist));
}

#[tokio::test]
async fn an_hls_station_that_ends_its_playlist_ends() {
    let server = serve_all(
        &[
            ("/live.m3u8", live(0, &[0, 1, 2])),
            ("/live.m3u8", live(0, &[0, 1, 2])),
            ("/live.m3u8", ended(0, &[0, 1, 2, 3])),
        ],
        segments(&[0, 1, 2, 3]),
    )
    .await;
    let (data, end) = played(&server, "/live.m3u8").await;
    assert_eq!(data, joined(&[0, 1, 2, 3]));
    assert!(matches!(radio_failure(end), RadioError::Ended));
}

#[tokio::test]
async fn a_master_playlist_plays_the_variant_for_the_bitrate() {
    let master = "#EXTM3U\n\
        #EXT-X-STREAM-INF:BANDWIDTH=900000,CODECS=\"avc1.4d401f,mp4a.40.2\"\n\
        video/live.m3u8\n\
        #EXT-X-STREAM-INF:BANDWIDTH=64000,CODECS=\"mp4a.40.5\"\n\
        low/live.m3u8\n\
        #EXT-X-STREAM-INF:BANDWIDTH=128000,CODECS=\"mp4a.40.2\"\n\
        audio/live.m3u8\n"
        .to_owned();
    let files = segments_in("/audio", &[7, 8]);
    let server = serve_all(
        &[
            ("/master.m3u8", master),
            ("/audio/live.m3u8", live(7, &[7, 8])),
        ],
        files,
    )
    .await;
    let track = found(&server.url("/master.m3u8")).await.unwrap();
    assert_eq!(
        delivery(&track),
        (Delivery::Hls, server.url("/master.m3u8"))
    );
    let (reader, _) = open_track(&track, &Stopper::new());
    let (data, end) = read_all(reader).await;
    assert_eq!(data, joined(&[7, 8]));
    assert!(matches!(radio_failure(end), RadioError::Stalled));
    let fetched = fetched(&server);
    assert!(
        fetched
            .iter()
            .all(|path| !path.starts_with("/video") && !path.starts_with("/low")),
        "{fetched:?}"
    );
    assert_eq!(
        fetched
            .iter()
            .filter(|path| *path == "/master.m3u8")
            .count(),
        2,
        "{fetched:?}"
    );
}

#[tokio::test]
async fn a_lower_bitrate_plays_a_smaller_variant() {
    let master = "#EXTM3U\n\
        #EXT-X-STREAM-INF:BANDWIDTH=64000,CODECS=\"mp4a.40.5\"\n\
        low/live.m3u8\n\
        #EXT-X-STREAM-INF:BANDWIDTH=128000,CODECS=\"mp4a.40.2\"\n\
        audio/live.m3u8\n"
        .to_owned();
    let server = serve_all(
        &[
            ("/master.m3u8", master),
            ("/low/live.m3u8", live(7, &[7, 8])),
            ("/audio/live.m3u8", live(7, &[7, 8])),
        ],
        [segments_in("/low", &[7, 8]), segments_in("/audio", &[7, 8])].concat(),
    )
    .await;
    let track = found(&server.url("/master.m3u8")).await.unwrap();
    let (reader, _) = open_at(&track, Bitrate::new(32).unwrap(), &Stopper::new());
    let (data, end) = read_all(reader).await;
    assert_eq!(data, joined(&[7, 8]));
    assert!(matches!(radio_failure(end), RadioError::Stalled));
    let fetched = fetched(&server);
    assert!(fetched.contains(&"/low/8.aac".to_owned()), "{fetched:?}");
    assert!(!fetched.contains(&"/audio/8.aac".to_owned()), "{fetched:?}");
}

#[tokio::test]
async fn the_files_of_a_moved_variant_are_read_where_it_moved() {
    let master = "#EXT-X-STREAM-INF:BANDWIDTH=1,CODECS=\"mp4a.40.2\"\n/variant.m3u8\n".to_owned();
    let mut files = segments_in("/edge", &[0, 1]);
    files.push((
        "/variant.m3u8".to_owned(),
        reply(
            "HTTP/1.1 302 Found\nLocation: /edge/audio.m3u8\nContent-Length: 0",
            b"",
        ),
    ));
    let server = serve_all(
        &[
            ("/master.m3u8", master),
            ("/edge/audio.m3u8", live(0, &[0, 1])),
        ],
        files,
    )
    .await;
    let (data, end) = played(&server, "/master.m3u8").await;
    assert_eq!(data, joined(&[0, 1]));
    assert!(matches!(radio_failure(end), RadioError::Stalled));
}

#[tokio::test]
async fn a_long_hls_playlist_is_read() {
    let numbers: Vec<u64> = (0..5000).collect();
    let text = live(0, &numbers);
    assert!(text.len() > 100 * 1024);
    let server = serve_all(&[("/live.m3u8", text)], segments(&[4997])).await;
    let track = found(&server.url("/live.m3u8")).await.unwrap();
    assert_eq!(delivery(&track).0, Delivery::Hls);
}

#[tokio::test]
async fn a_master_playlist_inside_a_master_playlist_is_refused() {
    let master = "#EXT-X-STREAM-INF:BANDWIDTH=1\n/master.m3u8\n".to_owned();
    let server = serve_all(&[("/master.m3u8", master)], Vec::new()).await;
    assert!(matches!(
        found(&server.url("/master.m3u8")).await,
        Err(RadioError::NestedPlaylist)
    ));
}

#[tokio::test]
async fn a_playlist_that_cannot_play_is_refused_before_it_plays() {
    let cases = [
        (
            "#EXT-X-TARGETDURATION:6\n#EXT-X-KEY:METHOD=AES-128,URI=\"key\"\n1.aac\n".to_owned(),
            RadioError::Encrypted,
        ),
        (ended(0, &[0, 1]), RadioError::File),
        (
            "#EXT-X-TARGETDURATION:6\n".to_owned(),
            RadioError::EmptyPlaylist,
        ),
    ];
    for (text, refused) in cases {
        let server = serve_all(&[("/live.m3u8", text)], Vec::new()).await;
        let answer = found(&server.url("/live.m3u8")).await;
        assert_eq!(
            answer.as_ref().err().map(ToString::to_string),
            Some(refused.to_string()),
            "{answer:?}"
        );
        assert_eq!(fetched(&server), ["/live.m3u8"]);
    }
}

#[tokio::test]
async fn a_variant_that_ended_is_refused() {
    let master = "#EXT-X-STREAM-INF:BANDWIDTH=1\n/audio.m3u8\n".to_owned();
    let server = serve_all(
        &[("/master.m3u8", master), ("/audio.m3u8", ended(0, &[0]))],
        Vec::new(),
    )
    .await;
    assert!(matches!(
        found(&server.url("/master.m3u8")).await,
        Err(RadioError::File)
    ));
}

#[tokio::test]
async fn an_m3u_entry_that_is_hls_plays_as_hls() {
    let server = serve_all(&[("/live.m3u8", live(0, &[0]))], segments(&[0])).await;
    let listing = format!(
        "#EXTM3U\n#EXTINF:-1,Test FM\n{}\n",
        server.url("/live.m3u8")
    );
    let listed = serve(&[(
        "/listen.m3u",
        reply(
            "HTTP/1.1 200 OK\nContent-Type: audio/x-mpegurl",
            listing.as_bytes(),
        ),
    )])
    .await;
    let track = found(&listed.url("/listen.m3u")).await.unwrap();
    assert_eq!(delivery(&track), (Delivery::Hls, server.url("/live.m3u8")));
}

#[tokio::test]
async fn a_file_moved_to_a_private_address_is_not_fetched() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let moved = reply(
        &format!("HTTP/1.1 302 Found\nLocation: http://127.0.0.1:{port}/1.aac\nContent-Length: 0"),
        b"",
    );
    let server = serve_all(
        &[("/live.m3u8", live(0, &[0, 1, 2]))],
        vec![
            ("/0.aac".to_owned(), reply(SEGMENT, &audio(0))),
            ("/1.aac".to_owned(), moved),
            ("/2.aac".to_owned(), reply(SEGMENT, &audio(2))),
        ],
    )
    .await;
    let (data, end) = played(&server, "/live.m3u8").await;
    assert_eq!(data, audio(0));
    assert!(matches!(radio_failure(end), RadioError::Private));
    let accepted = tokio::time::timeout(Duration::from_millis(100), listener.accept()).await;
    assert!(accepted.is_err());
}

#[tokio::test]
async fn a_file_too_big_fails_the_stream() {
    let big = vec![0u8; MAX_SEGMENT + 1];
    let server = serve_all(
        &[("/live.m3u8", live(0, &[0, 1]))],
        vec![
            ("/0.aac".to_owned(), reply(SEGMENT, &audio(0))),
            ("/1.aac".to_owned(), reply(SEGMENT, &big)),
        ],
    )
    .await;
    let (data, end) = played(&server, "/live.m3u8").await;
    assert_eq!(data, audio(0));
    assert!(matches!(radio_failure(end), RadioError::BadAnswer));
}

#[tokio::test]
async fn a_file_that_comes_too_slowly_times_out() {
    let server = serve_all(
        &[("/live.m3u8", live(0, &[0]))],
        vec![(
            "/0.aac".to_owned(),
            reply(&format!("{SEGMENT}\nContent-Length: 1000"), b"ab").trickling_every(100),
        )],
    )
    .await;
    let (reader, _) = open_track(
        &found(&server.url("/live.m3u8")).await.unwrap(),
        &Stopper::new(),
    );
    let started = Instant::now();
    let (data, end) = read_all(reader).await;
    assert!(data.is_empty());
    assert!(matches!(radio_failure(end), RadioError::Timeout));
    assert!(started.elapsed() < Duration::from_secs(3));
}

#[tokio::test]
async fn an_hls_stream_not_heard_is_let_go_and_goes_on_where_it_stopped() {
    let numbers = [0, 1, 2];
    let bodies: Vec<Vec<u8>> = numbers
        .iter()
        .map(|&number| {
            (0..=250u8)
                .cycle()
                .skip(usize::try_from(number).unwrap())
                .take(200 * 1024)
                .collect()
        })
        .collect();
    let files = numbers
        .iter()
        .zip(&bodies)
        .map(|(number, body)| (format!("/{number}.aac"), reply(SEGMENT, body)))
        .collect();
    let server = serve_all(&[("/live.m3u8", live(0, &numbers))], files).await;
    let (reader, _) = open_track(
        &found(&server.url("/live.m3u8")).await.unwrap(),
        &Stopper::new(),
    );
    tokio::time::sleep(Duration::from_millis(1000)).await;
    let paused = fetched(&server);
    assert_eq!(
        paused,
        ["/live.m3u8", "/0.aac", "/live.m3u8", "/0.aac", "/1.aac"]
    );
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(fetched(&server), paused);
    let (data, end) = read_all(reader).await;
    assert_eq!(data, bodies.concat());
    assert!(matches!(radio_failure(end), RadioError::Stalled));
    assert_eq!(
        fetched(&server)[paused.len()..paused.len() + 3],
        ["/live.m3u8", "/1.aac", "/2.aac"]
    );
}

#[tokio::test]
async fn a_short_pause_does_not_stop_an_hls_stream() {
    let big: Vec<u8> = (0..=250u8).cycle().take(200 * 1024).collect();
    let server = serve_all(
        &[
            ("/live.m3u8", live(0, &[0, 1])),
            ("/live.m3u8", live(0, &[0, 1])),
            ("/live.m3u8", live(0, &[0, 1, 2])),
        ],
        vec![
            ("/0.aac".to_owned(), reply(SEGMENT, &big)),
            ("/1.aac".to_owned(), reply(SEGMENT, &big)),
            ("/2.aac".to_owned(), reply(SEGMENT, &audio(2))),
        ],
    )
    .await;
    let (reader, _) = open_track(
        &found(&server.url("/live.m3u8")).await.unwrap(),
        &Stopper::new(),
    );
    tokio::time::sleep(Duration::from_millis(350)).await;
    let (data, end) = read_all(reader).await;
    assert!(data.ends_with(&audio(2)), "{}", data.len());
    assert!(matches!(radio_failure(end), RadioError::Stalled));
}

#[tokio::test]
async fn a_playlist_that_comes_too_slowly_times_out() {
    let routes = vec![
        ("/live.m3u8", reply(PLAYLIST, live(0, &[0]).as_bytes())),
        ("/live.m3u8", reply(PLAYLIST, live(0, &[0]).as_bytes())),
        (
            "/live.m3u8",
            reply(PLAYLIST, live(0, &[0]).as_bytes()).trickling_every(100),
        ),
    ];
    let server = serve_routes(routes, &segments(&[0])).await;
    let (reader, _) = open_track(
        &found(&server.url("/live.m3u8")).await.unwrap(),
        &Stopper::new(),
    );
    let (data, end) = tokio::time::timeout(Duration::from_secs(4), read_all(reader))
        .await
        .unwrap();
    assert_eq!(data, audio(0));
    assert!(matches!(radio_failure(end), RadioError::Timeout));
}

#[tokio::test]
async fn an_hls_stream_of_empty_files_stalls() {
    let playlists: Vec<(&str, String)> = (0..60)
        .map(|first| ("/live.m3u8", live(first, &[first, first + 1, first + 2])))
        .collect();
    let files = (0..65)
        .map(|number| (format!("/{number}.aac"), reply(SEGMENT, b"")))
        .collect();
    let server = serve_all(&playlists, files).await;
    let (reader, _) = open_track(
        &found(&server.url("/live.m3u8")).await.unwrap(),
        &Stopper::new(),
    );
    let (data, end) = tokio::time::timeout(Duration::from_secs(3), read_all(reader))
        .await
        .unwrap();
    assert!(data.is_empty());
    assert!(matches!(radio_failure(end), RadioError::Stalled));
}

#[tokio::test]
async fn a_playlist_that_fails_once_is_read_again() {
    let routes = vec![
        ("/live.m3u8", reply(PLAYLIST, live(0, &[0]).as_bytes())),
        ("/live.m3u8", reply(PLAYLIST, live(0, &[0]).as_bytes())),
        ("/live.m3u8", reply(UNAVAILABLE, b"")),
        ("/live.m3u8", reply(PLAYLIST, live(0, &[0, 1]).as_bytes())),
    ];
    let server = serve_routes(routes, &segments(&[0, 1])).await;
    let (data, end) = played(&server, "/live.m3u8").await;
    assert_eq!(data, joined(&[0, 1]));
    assert!(matches!(radio_failure(end), RadioError::Stalled));
}

#[tokio::test]
async fn a_playlist_that_keeps_failing_ends_the_stream_with_its_failure() {
    let routes = vec![
        ("/live.m3u8", reply(PLAYLIST, live(0, &[0]).as_bytes())),
        ("/live.m3u8", reply(PLAYLIST, live(0, &[0]).as_bytes())),
        ("/live.m3u8", reply(UNAVAILABLE, b"")),
    ];
    let server = serve_routes(routes, &segments(&[0])).await;
    let (reader, _) = open_track(
        &found(&server.url("/live.m3u8")).await.unwrap(),
        &Stopper::new(),
    );
    let started = Instant::now();
    let (data, end) = read_all(reader).await;
    assert_eq!(data, audio(0));
    assert!(matches!(radio_failure(end), RadioError::Status(503)));
    assert!(started.elapsed() >= Duration::from_millis(400));
}

#[tokio::test]
async fn a_playlist_that_turns_unreadable_fails_as_unreadable() {
    let server = serve_all(
        &[
            ("/live.m3u8", live(0, &[0])),
            ("/live.m3u8", live(0, &[0])),
            (
                "/live.m3u8",
                "#EXT-X-TARGETDURATION:1\n0.aac\nskd://key\n".to_owned(),
            ),
        ],
        segments(&[0]),
    )
    .await;
    let (data, end) = played(&server, "/live.m3u8").await;
    assert_eq!(data, audio(0));
    assert!(matches!(radio_failure(end), RadioError::BadAnswer));
}

#[tokio::test]
async fn an_hls_station_whose_files_do_not_come_is_refused() {
    let server = serve_all(
        &[("/live.m3u8", live(0, &[0, 1, 2, 3]))],
        vec![
            (
                "/1.aac".to_owned(),
                reply("HTTP/1.1 403 Forbidden\nContent-Length: 0", b""),
            ),
            ("/3.aac".to_owned(), reply(SEGMENT, &audio(3))),
        ],
    )
    .await;
    assert!(matches!(
        found(&server.url("/live.m3u8")).await,
        Err(RadioError::Status(403))
    ));
}

#[tokio::test]
async fn a_master_playlist_plays_its_separate_audio() {
    let master = "#EXTM3U\n\
        #EXT-X-MEDIA:TYPE=AUDIO,GROUP-ID=\"sound\",NAME=\"main\",URI=\"audio/live.m3u8\"\n\
        #EXT-X-STREAM-INF:BANDWIDTH=900000,CODECS=\"avc1.4d401f,mp4a.40.2\",AUDIO=\"sound\"\n\
        video/live.m3u8\n"
        .to_owned();
    let files = vec![("/audio/3.aac".to_owned(), reply(SEGMENT, &audio(3)))];
    let server = serve_all(
        &[
            ("/master.m3u8", master),
            ("/audio/live.m3u8", live(3, &[3])),
        ],
        files,
    )
    .await;
    let (data, end) = played(&server, "/master.m3u8").await;
    assert_eq!(data, audio(3));
    assert!(matches!(radio_failure(end), RadioError::Stalled));
    let fetched = fetched(&server);
    assert!(
        fetched.iter().all(|path| !path.starts_with("/video")),
        "{fetched:?}"
    );
}

#[tokio::test]
async fn an_older_playlist_plays_nothing_again() {
    let server = serve_all(
        &[
            ("/live.m3u8", live(0, &[0, 1, 2, 3, 4, 5])),
            ("/live.m3u8", live(0, &[0, 1, 2, 3, 4, 5])),
            ("/live.m3u8", live(0, &[0, 1, 2, 3, 4])),
            ("/live.m3u8", live(1, &[1, 2, 3, 4, 5, 6, 7])),
        ],
        segments(&[0, 1, 2, 3, 4, 5, 6, 7]),
    )
    .await;
    let (data, end) = played(&server, "/live.m3u8").await;
    assert_eq!(data, joined(&[3, 4, 5, 6, 7]));
    assert!(matches!(radio_failure(end), RadioError::Stalled));
}

#[tokio::test]
async fn a_file_that_fails_is_left_out() {
    let server = serve_all(
        &[("/live.m3u8", live(0, &[0, 1, 2]))],
        vec![
            ("/0.aac".to_owned(), reply(SEGMENT, &audio(0))),
            ("/1.aac".to_owned(), reply(UNAVAILABLE, b"")),
            ("/2.aac".to_owned(), reply(SEGMENT, &audio(2))),
        ],
    )
    .await;
    let (data, end) = played(&server, "/live.m3u8").await;
    assert_eq!(data, joined(&[0, 2]));
    assert!(matches!(radio_failure(end), RadioError::Stalled));
}

#[tokio::test]
async fn an_hls_station_that_keeps_sending_is_never_stalled() {
    let numbers: Vec<u64> = (0..=10).collect();
    let mut playlists = vec![
        ("/live.m3u8", live(0, &[0, 1, 2])),
        ("/live.m3u8", live(0, &[0, 1, 2])),
    ];
    for sequence in 1..=8 {
        playlists.push((
            "/live.m3u8",
            live(sequence, &[sequence, sequence + 1, sequence + 2]),
        ));
    }
    let server = serve_all(&playlists, segments(&numbers)).await;
    let started = Instant::now();
    let (data, end) = played(&server, "/live.m3u8").await;
    assert_eq!(data, joined(&numbers));
    assert!(matches!(radio_failure(end), RadioError::Stalled));
    assert!(started.elapsed() >= Duration::from_millis(800));
}

#[tokio::test]
async fn an_unchanged_playlist_is_not_fetched_again_at_once() {
    let server = serve_all(&[("/live.m3u8", live(0, &[0, 1, 2]))], segments(&[0, 1, 2])).await;
    let (data, end) = played(&server, "/live.m3u8").await;
    assert_eq!(data, joined(&[0, 1, 2]));
    assert!(matches!(radio_failure(end), RadioError::Stalled));
    let looks = fetched(&server)
        .iter()
        .filter(|path| *path == "/live.m3u8")
        .count();
    assert!((8..=12).contains(&looks), "{looks}");
}

#[tokio::test]
async fn a_station_with_long_files_is_given_three_of_them_before_it_counts_as_stalled() {
    let text = live(0, &[0]).replace("#EXT-X-TARGETDURATION:1", "#EXT-X-TARGETDURATION:4");
    let server = serve_all(&[("/live.m3u8", text)], segments(&[0])).await;
    let started = Instant::now();
    let (data, end) = played(&server, "/live.m3u8").await;
    assert_eq!(data, audio(0));
    assert!(matches!(radio_failure(end), RadioError::Stalled));
    assert!(started.elapsed() >= Duration::from_millis(1200));
}

#[tokio::test]
async fn the_links_of_a_moved_playlist_are_read_where_it_moved() {
    let master = "#EXT-X-STREAM-INF:BANDWIDTH=1,CODECS=\"mp4a.40.2\"\naudio.m3u8\n".to_owned();
    let mut files = segments_in("/edge", &[0, 1]);
    files.push((
        "/moved.m3u8".to_owned(),
        reply(
            "HTTP/1.1 302 Found\nLocation: /edge/master.m3u8\nContent-Length: 0",
            b"",
        ),
    ));
    let server = serve_all(
        &[
            ("/edge/master.m3u8", master),
            ("/edge/audio.m3u8", live(0, &[0, 1])),
        ],
        files,
    )
    .await;
    let track = found(&server.url("/moved.m3u8")).await.unwrap();
    assert_eq!(delivery(&track), (Delivery::Hls, server.url("/moved.m3u8")));
    let (data, end) = played(&server, "/moved.m3u8").await;
    assert_eq!(data, joined(&[0, 1]));
    assert!(matches!(radio_failure(end), RadioError::Stalled));
}

#[tokio::test]
async fn a_variant_on_a_private_address_is_not_fetched() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let master = format!("#EXT-X-STREAM-INF:BANDWIDTH=1\nhttp://127.0.0.1:{port}/audio.m3u8\n");
    let server = serve_all(&[("/master.m3u8", master)], Vec::new()).await;
    assert!(matches!(
        found(&server.url("/master.m3u8")).await,
        Err(RadioError::Private)
    ));
    let accepted = tokio::time::timeout(Duration::from_millis(100), listener.accept()).await;
    assert!(accepted.is_err());
}

#[tokio::test]
async fn a_playlist_gone_while_it_plays_fails_with_its_status() {
    let mut files = segments(&[0]);
    files.push((
        "/live.m3u8".to_owned(),
        reply("HTTP/1.1 404 Not Found\nContent-Length: 0", b""),
    ));
    let server = serve_all(
        &[("/live.m3u8", live(0, &[0])), ("/live.m3u8", live(0, &[0]))],
        files,
    )
    .await;
    let (data, end) = played(&server, "/live.m3u8").await;
    assert_eq!(data, audio(0));
    assert!(matches!(radio_failure(end), RadioError::Status(404)));
}

#[tokio::test]
async fn an_m3u_entry_of_hls_that_cannot_play_gives_way_to_the_next() {
    let encrypted = "#EXT-X-TARGETDURATION:6\n#EXT-X-KEY:METHOD=AES-128,URI=\"key\"\n1.aac\n";
    let server = serve(&[
        ("/locked.m3u8", reply(PLAYLIST, encrypted.as_bytes())),
        ("/live", reply(STREAM, b"").stalling()),
    ])
    .await;
    let listing = format!(
        "#EXTM3U\n{}\n{}\n",
        server.url("/locked.m3u8"),
        server.url("/live")
    );
    let listed = serve(&[(
        "/listen.m3u",
        reply(
            "HTTP/1.1 200 OK\nContent-Type: audio/x-mpegurl",
            listing.as_bytes(),
        ),
    )])
    .await;
    let track = found(&listed.url("/listen.m3u")).await.unwrap();
    assert_eq!(delivery(&track), (Delivery::Stream, server.url("/live")));
}

#[tokio::test]
async fn the_newest_file_need_not_come_yet_when_the_station_is_added() {
    let server = serve_all(
        &[("/live.m3u8", live(0, &[0, 1, 2, 3]))],
        vec![
            ("/1.aac".to_owned(), reply(SEGMENT, &audio(1))),
            (
                "/3.aac".to_owned(),
                reply("HTTP/1.1 404 Not Found\nContent-Length: 0", b""),
            ),
        ],
    )
    .await;
    let track = found(&server.url("/live.m3u8")).await.unwrap();
    assert_eq!(delivery(&track).0, Delivery::Hls);
}

#[tokio::test]
async fn files_that_never_come_stop_the_stream_in_its_stall_time() {
    let slow = reply(&format!("{SEGMENT}\nContent-Length: 1000"), b"ab").trickling_every(100);
    let server = serve_all(
        &[("/live.m3u8", live(0, &[0, 1, 2, 3]))],
        vec![
            ("/0.aac".to_owned(), reply(SEGMENT, &audio(0))),
            ("/1.aac".to_owned(), reply(SEGMENT, &audio(1))),
            ("/2.aac".to_owned(), slow.clone()),
            ("/3.aac".to_owned(), slow),
        ],
    )
    .await;
    let (reader, _) = open_track(
        &found(&server.url("/live.m3u8")).await.unwrap(),
        &Stopper::new(),
    );
    let started = Instant::now();
    let (data, end) = read_all(reader).await;
    assert_eq!(data, audio(1));
    assert!(matches!(radio_failure(end), RadioError::Timeout));
    assert!(
        started.elapsed() < Duration::from_millis(800),
        "{:?}",
        started.elapsed()
    );
}

#[tokio::test]
async fn an_expired_playlist_link_is_found_again_through_the_link_of_the_station() {
    let moved = |to: &str| {
        reply(
            &format!("HTTP/1.1 302 Found\nLocation: {to}\nContent-Length: 0"),
            b"",
        )
    };
    let routes = vec![
        ("/live.m3u8", moved("/a.m3u8")),
        ("/live.m3u8", moved("/a.m3u8")),
        ("/live.m3u8", moved("/b.m3u8")),
        ("/a.m3u8", reply(PLAYLIST, live(0, &[0]).as_bytes())),
        ("/a.m3u8", reply(PLAYLIST, live(0, &[0]).as_bytes())),
        (
            "/a.m3u8",
            reply("HTTP/1.1 403 Forbidden\nContent-Length: 0", b""),
        ),
        ("/b.m3u8", reply(PLAYLIST, live(0, &[0, 1]).as_bytes())),
    ];
    let server = serve_routes(routes, &segments(&[0, 1])).await;
    let (data, end) = played(&server, "/live.m3u8").await;
    assert_eq!(data, joined(&[0, 1]));
    assert!(matches!(radio_failure(end), RadioError::Stalled));
}

#[tokio::test]
async fn a_playlist_moved_later_is_read_where_it_moved() {
    let routes = vec![
        ("/a/live.m3u8", reply(PLAYLIST, live(0, &[0]).as_bytes())),
        ("/a/live.m3u8", reply(PLAYLIST, live(0, &[0]).as_bytes())),
        (
            "/a/live.m3u8",
            reply(
                "HTTP/1.1 302 Found\nLocation: /b/live.m3u8\nContent-Length: 0",
                b"",
            ),
        ),
        ("/b/live.m3u8", reply(PLAYLIST, live(0, &[0, 1]).as_bytes())),
    ];
    let mut files = segments_in("/a", &[0]);
    files.extend(segments_in("/b", &[0, 1]));
    let server = serve_routes(routes, &files).await;
    let (data, end) = played(&server, "/a/live.m3u8").await;
    assert_eq!(data, joined(&[0, 1]));
    assert!(matches!(radio_failure(end), RadioError::Stalled));
}

#[tokio::test]
async fn a_station_that_ended_before_it_plays_plays_what_it_lists() {
    let server = serve_all(
        &[
            ("/live.m3u8", live(0, &[0])),
            ("/live.m3u8", ended(0, &[0, 1])),
        ],
        segments(&[0, 1]),
    )
    .await;
    let (data, end) = played(&server, "/live.m3u8").await;
    assert_eq!(data, joined(&[0, 1]));
    assert!(matches!(radio_failure(end), RadioError::Ended));
}

#[tokio::test]
async fn a_playlist_failure_that_passed_is_not_blamed_for_a_stall() {
    let server = serve_routes(
        vec![
            ("/live.m3u8", reply(PLAYLIST, live(0, &[0]).as_bytes())),
            ("/live.m3u8", reply(PLAYLIST, live(0, &[0]).as_bytes())),
            ("/live.m3u8", reply(UNAVAILABLE, b"")),
            ("/live.m3u8", reply(UNAVAILABLE, b"")),
            ("/live.m3u8", reply(PLAYLIST, live(0, &[0]).as_bytes())),
        ],
        &segments(&[0]),
    )
    .await;
    let (data, end) = played(&server, "/live.m3u8").await;
    assert_eq!(data, audio(0));
    assert!(matches!(radio_failure(end), RadioError::Stalled));
}

#[tokio::test]
async fn after_a_long_pause_a_station_far_ahead_plays_its_files_whole() {
    let big: Vec<u8> = (0..=250u8).cycle().take(200 * 1024).collect();
    let mut files = vec![
        ("/0.aac".to_owned(), reply(SEGMENT, &big)),
        ("/1.aac".to_owned(), reply(SEGMENT, &big)),
    ];
    files.extend(segments(&[20, 21, 22]));
    let server = serve_all(
        &[
            ("/live.m3u8", live(0, &[0, 1])),
            ("/live.m3u8", live(0, &[0, 1])),
            ("/live.m3u8", live(20, &[20, 21, 22])),
        ],
        files,
    )
    .await;
    let (reader, _) = open_track(
        &found(&server.url("/live.m3u8")).await.unwrap(),
        &Stopper::new(),
    );
    tokio::time::sleep(Duration::from_millis(1000)).await;
    let (data, end) = read_all(reader).await;
    assert!(data.ends_with(&joined(&[20, 21, 22])), "{}", data.len());
    assert!(matches!(radio_failure(end), RadioError::Stalled));
}

#[tokio::test]
#[ignore = "reaches a real station over the network"]
async fn real_hls_station_plays() {
    crate::sources::radio::use_real_timeouts();
    let track = found("https://stream13.polskieradio.pl/pr3/pr3.sdp/playlist.m3u8")
        .await
        .unwrap();
    assert_eq!(delivery(&track).0, Delivery::Hls);
    let (mut reader, _) = open_track(&track, &Stopper::new());
    let audio = tokio::task::spawn_blocking(move || {
        let mut audio = vec![0u8; 256 * 1024];
        reader.read_exact(&mut audio).map(|()| audio)
    })
    .await
    .unwrap()
    .unwrap();
    if let Some(path) = std::env::var_os("RADIO_SAMPLE") {
        std::fs::write(path, &audio).unwrap();
    }
}
