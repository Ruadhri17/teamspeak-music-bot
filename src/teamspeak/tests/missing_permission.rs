use crate::teamspeak::missing_permission::{Missing, Numbering};

#[test]
fn the_numbering_comes_from_the_major_version() {
    assert_eq!(
        Numbering::of("3.13.7 [Build: 1655727713]"),
        Some(Numbering::Ts3)
    );
    assert_eq!(Numbering::of("3.13.8"), Some(Numbering::Ts3));
    assert_eq!(Numbering::of("3.0.13.8 [Build: 1500452811]"), None);
    assert_eq!(Numbering::of("3.12.1"), None);
    assert_eq!(Numbering::of("3"), None);
    assert_eq!(Numbering::of("6.0.0-beta15"), Some(Numbering::Ts6));
    assert_eq!(
        Numbering::of("v6.0.0-beta15 [Build: 1]"),
        Some(Numbering::Ts6)
    );
    assert_eq!(Numbering::of("36.1"), None);
    assert_eq!(Numbering::of("5.0.0"), None);
    assert_eq!(Numbering::of(""), None);
}

#[test]
fn a_permission_is_named_by_the_numbers_of_its_server() {
    assert_eq!(
        Missing::new(229, Some(Numbering::Ts3)).to_string(),
        "229 (b_client_modify_own_description in TeamSpeak 3.13.8)"
    );
    assert_eq!(
        Missing::new(234, Some(Numbering::Ts6)).to_string(),
        "234 (b_client_modify_own_description in TeamSpeak 6.0.0-beta15)"
    );
    assert_eq!(
        Missing::new(138, Some(Numbering::Ts3)).to_string(),
        "138 (b_channel_join_ignore_maxclients in TeamSpeak 3.13.8)"
    );
    assert_eq!(
        Missing::new(138, Some(Numbering::Ts6)).to_string(),
        "138 (b_channel_join_permanent in TeamSpeak 6.0.0-beta15)"
    );
}

#[test]
fn an_unknown_permission_or_server_is_only_a_number() {
    assert_eq!(Missing::new(1, Some(Numbering::Ts3)).to_string(), "1");
    assert_eq!(Missing::new(229, None).to_string(), "229");
}
