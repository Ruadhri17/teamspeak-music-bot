use tsclientlib::{ChannelId, ClientId, ClientType};

use crate::teamspeak::{in_bot_channel, others};

const ROOM: ChannelId = ChannelId(5);
const BOT: ClientId = ClientId(1);

#[test]
fn the_bot_and_query_clients_are_not_people() {
    let clients = [
        (BOT, ROOM, ClientType::Normal),
        (ClientId(2), ROOM, ClientType::Query { admin: false }),
        (ClientId(3), ROOM, ClientType::Query { admin: true }),
        (ClientId(4), ChannelId(6), ClientType::Normal),
    ];
    assert_eq!(others(BOT, ROOM, clients), 0);
}

#[test]
fn people_in_the_channel_of_the_bot_are_counted() {
    let clients = [
        (BOT, ROOM, ClientType::Normal),
        (ClientId(2), ROOM, ClientType::Normal),
        (ClientId(3), ROOM, ClientType::Normal),
        (ClientId(4), ChannelId(6), ClientType::Normal),
    ];
    assert_eq!(others(BOT, ROOM, clients), 2);
}

#[test]
fn an_author_the_bot_cannot_see_is_outside_its_channel() {
    assert!(in_bot_channel(Some(ROOM), Some(ROOM)));
    assert!(!in_bot_channel(Some(ChannelId(6)), Some(ROOM)));
    assert!(!in_bot_channel(None, Some(ROOM)));
    assert!(!in_bot_channel(Some(ROOM), None));
    assert!(!in_bot_channel(None, None));
}
