use std::time::Duration;

use tsclientlib::{Error, TsError, resolver};

use crate::teamspeak::{is_unreachable, retry_wait, unreachable_reason};

#[test]
fn the_wait_doubles_up_to_two_minutes() {
    let waits: Vec<u64> = (0..6).map(|n| retry_wait(n).as_secs()).collect();
    assert_eq!(waits, [10, 20, 40, 80, 120, 120]);
    assert_eq!(retry_wait(u32::MAX), Duration::from_secs(120));
}

#[test]
fn a_server_that_does_not_answer_is_tried_again() {
    let failed = Error::ConnectFailed {
        address: "ts.example.com:9987".to_owned(),
        errors: Vec::new(),
    };
    assert!(is_unreachable(&failed));
}

#[test]
fn an_address_that_cannot_be_read_is_not_tried_again() {
    let port = "x".parse::<u16>().unwrap_err();
    for err in [
        resolver::Error::InvalidPort(port),
        resolver::Error::InvalidIpAddress,
        resolver::Error::InvalidNickname,
    ] {
        assert!(!is_unreachable(&Error::ResolveAddress(Box::new(err))));
    }
}

#[test]
fn a_refusal_by_the_server_is_not_tried_again() {
    assert!(!is_unreachable(&Error::ConnectTs(
        TsError::ServerInvalidPassword
    )));
    assert!(!is_unreachable(&Error::ConnectionGone));
}

#[test]
fn a_name_that_gives_no_address_says_so() {
    let failed = Error::ConnectFailed {
        address: "ts.example.com".to_owned(),
        errors: Vec::new(),
    };
    assert_eq!(
        unreachable_reason(&failed),
        "\"ts.example.com\" gave no address to connect to, check teamspeak.address and the DNS"
    );
    let tried = Error::ConnectFailed {
        address: "ts.example.com".to_owned(),
        errors: vec![Error::ConnectionGone],
    };
    assert_eq!(unreachable_reason(&tried), tried.to_string());
}
