//! The people, events and inbox types [`crate::player`] speaks in, and
//! [`is_valid_id`].
//!
//! Your app only ever sees friends who also use your app.

use serde::{Deserialize, Serialize};

use crate::notifications::Counts;

/// A friend, request or blocked person as your app sees them.
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
pub struct Person {
    pub sub: String,
    pub username: String,
    pub name: Option<String>,
    pub picture: Option<String>,
    /// When the friendship, request or block started (RFC 3339).
    pub since: String,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
pub struct Requests {
    pub incoming: Vec<Person>,
    pub outgoing: Vec<Person>,
}

/// The person's blocks, for keeping people apart in your app.
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
pub struct Blocks {
    /// People this person blocked, newest first: for an Unblock list.
    pub blocked: Vec<Person>,
    /// Everyone blocked either way (sorted `sub`s). Hide these from the
    /// person in friends lists, "Playing now" and chat, and them from the
    /// person, but never show it as a block (blocks are silent) and don't
    /// filter leaderboards.
    pub hidden: Vec<String>,
}

/// What sending a request did.
#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Sent {
    Requested,
    /// They had already asked: you're friends now.
    Accepted,
    AlreadyFriends,
}

/// Where the person stands with someone: what a friend button should say.
#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq, Hash)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum Relationship {
    /// "Friends".
    Friends,
    /// The person asked them: "Requested" (take it back with [`crate::player::Player::cancel`]).
    RequestSent,
    /// They asked the person: "Accept" ([`crate::player::Player::accept`]).
    RequestReceived,
    /// The person blocked them: "Unblock".
    Blocked,
    /// "Add friend". Also the answer for the person themselves, unknown or
    /// suspended accounts, people who don't use your app, and someone who
    /// blocked the person, so a block can't be probed.
    None,
    /// A state newer than this crate.
    #[serde(other)]
    Unknown,
}

/// The service answers at most this many people per call;
/// [`crate::player::Player::relationships`] splits longer lists.
pub const MAX_RELATIONSHIPS_PER_CALL: usize = 100;

/// An event for friends' inboxes ("Alex beat your high score").
#[derive(Clone, Debug, Default, Serialize)]
pub struct Event {
    /// 1-40 of `a-z`, `0-9`, `_`. People can mute a kind.
    pub kind: String,
    /// 1-80 characters.
    pub title: String,
    /// Up to 280 characters.
    pub body: String,
    /// An `https` link into your app.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    /// A newer event with the same key replaces an unread older one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub collapse_key: Option<String>,
    /// Only these friends (`sub`s); all friends who use your app if None.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub recipients: Option<Vec<String>>,
    /// After this the item counts as read everywhere (it stays listed). Must
    /// be in the future when you post, else the service answers 400.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub expires_at: Option<jiff::Timestamp>,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
pub struct InboxItem {
    pub id: String,
    /// The project the item belongs to; `None` for an account-level item from
    /// the service itself ("Alex accepted your friend request"): shown in every
    /// project, one item, read everywhere at once, never muted or dropped.
    #[serde(default)]
    pub client_id: Option<String>,
    pub from: Option<String>,
    pub from_username: Option<String>,
    pub kind: String,
    pub title: String,
    pub body: String,
    pub url: Option<String>,
    pub created_at: String,
    pub read_at: Option<String>,
    /// When the item stops counting as unread; `None` when it never expires
    /// (and from a service older than expiry).
    #[serde(default)]
    pub expires_at: Option<jiff::Timestamp>,
}

/// Unread inbox counts.
#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
pub struct Unread {
    /// Unread items from your project.
    pub project: u64,
    /// Unread account-level items, shared by every project.
    pub account: u64,
    /// Both together: the badge number.
    pub total: u64,
}

/// The person's inbox for your project: its items plus the account-level
/// ones, and the unread counts.
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
pub struct Inbox {
    pub items: Vec<InboxItem>,
    /// `None` from a service older than the counts.
    #[serde(default)]
    pub unread: Option<Unread>,
    /// Pass to [`crate::player::Player::inbox_page`] as `before` for the next
    /// (older) page. `None` on the last page, and from a service older than
    /// paging. Opaque: never build or parse one.
    #[serde(default)]
    pub next_cursor: Option<String>,
}

/// What [`crate::player::Player::read_all`] answers.
#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub struct ReadAll {
    /// How many items it marked read.
    pub marked: u64,
    /// The unread counts after, the same as the inbox's.
    pub unread: Unread,
}

/// What posting an event did.
#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub struct EventResult {
    /// The answer to a retry that reused an idempotency key: nothing was sent
    /// again, and the rest of this is the first answer. Only
    /// [`crate::player::Player::post_event`] sets it.
    #[serde(default)]
    pub replayed: bool,
    /// How many friends' inboxes it reached.
    pub delivered: u64,
    /// Dropped by the runaway guard (over 100 to one player in an hour).
    #[serde(default)]
    pub dropped: u64,
    /// Every outcome, counted: delivered, scheduled, not delivered (muted,
    /// left, suspended) and dropped.
    #[serde(default)]
    pub counts: Option<Counts>,
}

/// Whether `value` is safe to put in a URL path: 1 to 64 of `A-Za-z0-9_-`. A real `sub` is a UUID; anything
/// else (`/`, `?`, `#`, `.`, `%`) could redirect the call to another accounts path with the player's id in it.
#[must_use]
pub fn is_valid_id(value: &str) -> bool {
    (1..=64).contains(&value.len())
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

/// Mutes every event kind from your app.
pub const ALL_KINDS: &str = "*";

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use serde_json::{Value, json};

    use super::*;

    #[test]
    fn events_serialize_without_empty_fields() {
        let event: Event = Event {
            kind: String::from("daily_completed"),
            title: String::from("Alex finished the daily"),
            ..Event::default()
        };
        let json: Value = serde_json::to_value(&event).unwrap();
        assert_eq!(
            json,
            json!({ "kind": "daily_completed", "title": "Alex finished the daily", "body": "" })
        );
    }

    #[test]
    fn relationships_read_the_service_values_and_tolerate_new_ones() {
        let expected: HashMap<String, Relationship> = HashMap::from([
            (String::from("a"), Relationship::Friends),
            (String::from("b"), Relationship::RequestSent),
            (String::from("c"), Relationship::RequestReceived),
            (String::from("d"), Relationship::Blocked),
            (String::from("e"), Relationship::None),
            (String::from("f"), Relationship::Unknown),
        ]);
        let actual: HashMap<String, Relationship> = serde_json::from_value(json!({
            "a": "friends", "b": "request_sent", "c": "request_received",
            "d": "blocked", "e": "none", "f": "something_new",
        }))
        .unwrap();
        assert_eq!(expected, actual);
    }

    #[test]
    fn blocks_read_both_lists() {
        let expected: Blocks = Blocks {
            blocked: vec![Person {
                sub: String::from("u2"),
                username: String::from("rude_bob"),
                name: None,
                picture: Some(String::from("https://assets.toddgriffin.me/a.jpg")),
                since: String::from("2026-11-15T10:00:00Z"),
            }],
            hidden: vec![String::from("u2"), String::from("u3")],
        };
        let actual: Blocks = serde_json::from_value(json!({
            "blocked": [{ "sub": "u2", "username": "rude_bob", "name": null,
                "picture": "https://assets.toddgriffin.me/a.jpg", "since": "2026-11-15T10:00:00Z" }],
            "hidden": ["u2", "u3"],
        }))
        .unwrap();
        assert_eq!(expected, actual);
    }

    #[test]
    fn an_account_level_inbox_item_has_no_client_and_an_old_service_sends_none() {
        let expected: Inbox = Inbox {
            items: vec![
                InboxItem {
                    id: String::from("i1"),
                    client_id: None,
                    from: Some(String::from("u2")),
                    from_username: Some(String::from("alex")),
                    kind: String::from("friend_accepted"),
                    title: String::from("alex accepted your friend request"),
                    body: String::new(),
                    url: None,
                    created_at: String::from("2026-11-15T10:00:00Z"),
                    read_at: None,
                    expires_at: None,
                },
                InboxItem {
                    id: String::from("i2"),
                    client_id: Some(String::from("boggledygook")),
                    from: None,
                    from_username: None,
                    kind: String::from("daily_ready"),
                    title: String::from("Today's daily is ready"),
                    body: String::new(),
                    url: None,
                    created_at: String::from("2026-11-15T11:00:00Z"),
                    read_at: None,
                    expires_at: None,
                },
            ],
            unread: Some(Unread {
                project: 1,
                account: 1,
                total: 2,
            }),
            next_cursor: None,
        };
        let actual: Inbox = serde_json::from_value(json!({
            "items": [
                { "id": "i1", "client_id": null, "from": "u2", "from_username": "alex",
                  "kind": "friend_accepted", "title": "alex accepted your friend request", "body": "",
                  "url": null, "created_at": "2026-11-15T10:00:00Z", "read_at": null },
                { "id": "i2", "client_id": "boggledygook", "from": null, "from_username": null,
                  "kind": "daily_ready", "title": "Today's daily is ready", "body": "",
                  "url": null, "created_at": "2026-11-15T11:00:00Z", "read_at": null },
            ],
            "unread": { "project": 1, "account": 1, "total": 2 },
        }))
        .unwrap();
        assert_eq!(expected, actual);

        let old: Inbox = serde_json::from_value(json!({ "items": [
            { "id": "i3", "from": null, "from_username": null, "kind": "k", "title": "t",
              "body": "", "url": null, "created_at": "c", "read_at": null },
        ] }))
        .unwrap();
        assert_eq!(None, old.unread);
        assert_eq!(None, old.items[0].client_id);
    }

    #[test]
    fn an_event_answer_carries_dropped_and_counts_when_the_service_sends_them() {
        let expected: EventResult = EventResult {
            replayed: false,
            delivered: 3,
            dropped: 1,
            counts: Some(Counts {
                delivered: 3,
                scheduled: 0,
                not_delivered: 2,
                dropped_runaway: 1,
            }),
        };
        let actual: EventResult = serde_json::from_value(json!({
            "delivered": 3, "dropped": 1,
            "counts": { "delivered": 3, "scheduled": 0, "not_delivered": 2, "dropped_runaway": 1 },
        }))
        .unwrap();
        assert_eq!(expected, actual);

        let old: EventResult = serde_json::from_value(json!({ "delivered": 2 })).unwrap();
        assert_eq!(
            EventResult {
                replayed: false,
                delivered: 2,
                dropped: 0,
                counts: None
            },
            old
        );
    }

    #[test]
    fn only_plain_ids_are_allowed_into_a_url_path() {
        assert!(is_valid_id("4b0b2c6e-0000-4000-8000-000000000001"));
        assert!(is_valid_id("u_2"));
        for bad in [
            "",
            "..",
            "../x",
            "a/b",
            "a?b",
            "a#b",
            "a%2Fb",
            "a b",
            &"a".repeat(65),
        ] {
            assert!(!is_valid_id(bad), "{bad}");
        }
    }

    #[test]
    fn sent_reads_the_service_values() {
        assert_eq!(
            serde_json::from_value::<Sent>(json!("already_friends")).unwrap(),
            Sent::AlreadyFriends
        );
    }
}
