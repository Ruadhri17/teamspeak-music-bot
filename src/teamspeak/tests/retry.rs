use std::time::Duration;

use tsclientlib::{Error, TsError};

use crate::teamspeak::{is_unreachable, retry_wait};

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
fn a_refusal_by_the_server_is_not_tried_again() {
    assert!(!is_unreachable(&Error::ConnectTs(
        TsError::ServerInvalidPassword
    )));
    assert!(!is_unreachable(&Error::ConnectionGone));
}
