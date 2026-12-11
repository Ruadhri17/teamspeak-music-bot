use crate::{
    permissions::Role,
    teamspeak::{ReplyTo, TeamspeakRequest, relayed},
};

#[test]
fn a_summon_passed_on_follows_the_permissions_of_the_bot_that_comes() {
    let to = ReplyTo::Client(7);

    assert_eq!(
        relayed(Role::Blocked, 7, to),
        TeamspeakRequest::SendMessage {
            to,
            text: "you are not allowed to use this bot".to_owned(),
        }
    );
    for (role, admin) in [(Role::Admin, true), (Role::User, false)] {
        assert_eq!(
            relayed(role, 7, to),
            TeamspeakRequest::Summon {
                sender_id: 7,
                reply_to: to,
                admin,
                relayed: true,
            }
        );
    }
}
