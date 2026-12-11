use tsclientlib::{ClientId, Invoker, MessageTarget, UidBuf, events::Event};

use crate::{
    permissions::Role,
    teamspeak::{Author, ReplyTo, TeamspeakEvent, event::translate, sender_uid},
};

const BOT: ClientId = ClientId(7);

fn message(target: MessageTarget, from: u16, text: &str) -> Event {
    Event::Message {
        target,
        invoker: Invoker {
            name: format!("user{from}"),
            id: ClientId(from),
            uid: None,
        },
        message: text.to_owned(),
    }
}

fn author(invoker: &Invoker) -> Author {
    Author {
        id: invoker.id.0,
        uid: None,
        name: invoker.name.clone(),
        role: Role::User,
        fleet_admin: false,
        in_bot_channel: true,
        channel: None,
    }
}

fn reply_to(target: MessageTarget, from: u16) -> Option<ReplyTo> {
    match translate(&message(target, from, "!ping"), BOT, author)? {
        TeamspeakEvent::Message { reply_to, .. } => Some(reply_to),
        TeamspeakEvent::ServerMessage { .. } => None,
    }
}

#[test]
fn the_bot_ignores_its_own_messages() {
    for target in [MessageTarget::Channel, MessageTarget::Client(BOT)] {
        assert_eq!(reply_to(target, BOT.0), None);
    }
}

#[test]
fn server_chat_goes_to_the_bot_on_its_own() {
    let event = translate(&message(MessageTarget::Server, 3, "!bot list"), BOT, author);

    let Some(TeamspeakEvent::ServerMessage { author: from, text }) = event else {
        panic!("{event:?}");
    };
    assert_eq!((from.id, text.as_str()), (3, "!bot list"));
    assert_eq!(
        translate(
            &message(MessageTarget::Server, BOT.0, "!bot list"),
            BOT,
            author
        ),
        None
    );
}

#[test]
fn channel_chat_is_answered_on_the_channel() {
    assert_eq!(reply_to(MessageTarget::Channel, 3), Some(ReplyTo::Channel));
}

#[test]
fn private_messages_and_pokes_are_answered_in_private() {
    for target in [MessageTarget::Client(BOT), MessageTarget::Poke(BOT)] {
        assert_eq!(reply_to(target, 3), Some(ReplyTo::Client(3)));
    }
}

#[test]
fn a_message_keeps_its_text_and_author() {
    let event = translate(&message(MessageTarget::Channel, 3, "!play x"), BOT, author);
    let Some(TeamspeakEvent::Message { author, text, .. }) = event else {
        panic!("{event:?}");
    };
    assert_eq!(text, "!play x");
    assert_eq!((author.id, author.name.as_str()), (3, "user3"));
}

#[test]
fn the_identity_of_the_sender_is_kept_as_teamspeak_shows_it() {
    let invoker = Invoker {
        name: "user1".to_owned(),
        id: ClientId(1),
        uid: Some(UidBuf(b"abc".to_vec())),
    };
    assert_eq!(sender_uid(&invoker).as_deref(), Some("YWJj"));
    let unnamed = Invoker {
        uid: None,
        ..invoker
    };
    assert_eq!(sender_uid(&unnamed), None);
}
