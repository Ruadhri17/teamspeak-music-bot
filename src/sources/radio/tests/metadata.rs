use super::{block, fed, found, headers, metadata_stream, reply, serve};
use crate::sources::radio::{RadioError, metadata::metaint};

#[test]
fn metadata_is_cut_out_and_its_title_kept() {
    let data = metadata_stream(b"StreamTitle='Artist - Title';StreamUrl='';");
    for step in [1, 3, 5, 16, data.len()] {
        assert_eq!(
            fed(Some(4), &data, step),
            (b"abcdefghijkl".to_vec(), Some("Artist - Title".to_owned())),
            "{step}"
        );
    }
}

#[test]
fn a_title_keeps_its_apostrophes() {
    let data = metadata_stream(b"StreamTitle='Guns N' Roses - Don't Cry';");
    assert_eq!(
        fed(Some(4), &data, 7).1.as_deref(),
        Some("Guns N' Roses - Don't Cry")
    );
    let data = metadata_stream(b"StreamTitle='No end'");
    assert_eq!(fed(Some(4), &data, 7).1.as_deref(), Some("No end"));
}

#[test]
fn an_empty_title_clears_it_and_a_block_without_one_keeps_it() {
    let mut data = metadata_stream(b"StreamTitle='First';");
    data.extend_from_slice(&block(b"StreamUrl='x';"));
    data.extend_from_slice(b"mnop");
    assert_eq!(fed(Some(4), &data, 1).1.as_deref(), Some("First"));
    let mut data = metadata_stream(b"StreamTitle='First';");
    data.extend_from_slice(&block(b"StreamTitle='';"));
    assert_eq!(fed(Some(4), &data, 1).1, None);
}

#[test]
fn a_latin1_title_is_read() {
    let data = metadata_stream(b"StreamTitle='Caf\xe9 del Mar';");
    assert_eq!(
        fed(Some(4), &data, 4).1.as_deref(),
        Some("Caf\u{e9} del Mar")
    );
}

#[test]
fn a_title_loses_control_characters_and_its_excess() {
    let data = metadata_stream(b"StreamTitle='\x1b[31mRed\x07 ';");
    assert_eq!(fed(Some(4), &data, 4).1.as_deref(), Some("[31mRed"));
    let long = format!("StreamTitle='{}';", "x".repeat(300));
    let data = metadata_stream(long.as_bytes());
    assert_eq!(
        fed(Some(4), &data, 64).1.map(|title| title.len()),
        Some(200)
    );
}

#[test]
fn without_metadata_everything_is_audio() {
    let data = metadata_stream(b"StreamTitle='x';");
    assert_eq!(fed(None, &data, 3), (data.clone(), None));
    assert_eq!(fed(None, &data, data.len()), (data, None));
}

#[test]
fn an_unusable_metaint_is_refused() {
    assert!(matches!(metaint(&headers(&[])), Ok(None)));
    assert!(matches!(
        metaint(&headers(&[("icy-metaint", " 16000 ")])),
        Ok(Some(16000))
    ));
    for value in ["0", "-1", "abc", "2097152", ""] {
        assert!(
            matches!(
                metaint(&headers(&[("icy-metaint", value)])),
                Err(RadioError::BadMetadata)
            ),
            "{value}"
        );
    }
}

#[tokio::test]
async fn an_unusable_metaint_is_refused_at_lookup() {
    let server = serve(&[(
        "/live",
        reply(
            "HTTP/1.1 200 OK\nContent-Type: audio/mpeg\nicy-metaint: lots",
            b"",
        )
        .stalling(),
    )])
    .await;
    assert!(matches!(
        found(&server.url("/live")).await,
        Err(RadioError::BadMetadata)
    ));
}
