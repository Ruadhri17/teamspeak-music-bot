use crate::sources::picture_link;

fn link(text: &str) -> Option<String> {
    picture_link(text).map(|url| url.to_string())
}

#[test]
fn a_picture_is_a_web_link() {
    assert_eq!(
        link(" https://i.ytimg.com/vi/x/mqdefault.jpg "),
        Some("https://i.ytimg.com/vi/x/mqdefault.jpg".to_owned())
    );
    assert_eq!(
        link("http://radio.example/logo.png"),
        Some("http://radio.example/logo.png".to_owned())
    );
    for text in [
        "",
        "N/A",
        "logo.png",
        "ftp://radio.example/logo.png",
        "file:///etc/passwd",
        "data:image/png;base64,AAAA",
        "javascript:alert(1)",
    ] {
        assert_eq!(link(text), None, "{text}");
    }
}

#[test]
fn a_picture_link_longer_than_2_kb_is_left_out() {
    let start = "https://radio.example/";
    let fits = format!("{start}{}", "a".repeat(2048 - start.len()));
    assert_eq!(fits.len(), 2048);
    assert!(link(&fits).is_some());
    let long = format!("{fits}a");
    assert_eq!(link(&long), None);
}
