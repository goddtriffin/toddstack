//! **Deprecated, removed in 0.10.0: use [`crate::player`].**
//!
//! The friends, events and inbox API, called with a person's access token
//! (scopes `friends`, and `friends:events` to post events).
//!
//! Your app only ever sees friends who also use your app.

use std::collections::HashMap;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::notifications::Counts;
use crate::report::{self, Reason};
use crate::retry::{self, RetryPolicy};
use crate::tokens::Accounts;
use crate::{Error, Result};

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
    /// The person asked them: "Requested" (take it back with [`Friends::cancel`]).
    RequestSent,
    /// They asked the person: "Accept" ([`Friends::accept`]).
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
/// [`Friends::relationships`] splits longer lists.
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
/// else (`/`, `?`, `#`, `.`, `%`) could redirect the call to another accounts path with the person's token.
#[must_use]
pub fn is_valid_id(value: &str) -> bool {
    (1..=64).contains(&value.len())
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

fn checked(value: &str) -> Result<&str> {
    if is_valid_id(value) {
        Ok(value)
    } else {
        Err(Error::Api {
            status: 400,
            message: String::from("not a valid id"),
        })
    }
}

/// One authenticated JSON call; errors carry the API's message. A `GET` is
/// retried on an intermittent failure; any other method only after a connect error (see
/// [`crate::retry`]).
pub(crate) async fn call(
    accounts: &Accounts,
    token: &str,
    method: reqwest::Method,
    url: &str,
    body: Option<Value>,
) -> Result<Value> {
    let policy: RetryPolicy = if method == reqwest::Method::GET {
        RetryPolicy::READ
    } else {
        RetryPolicy::WRITE
    };
    let mut request = accounts.http().request(method, url).bearer_auth(token);
    if let Some(body) = body {
        request = request.json(&body);
    }
    let response = retry::execute(accounts.http(), request.build()?, &policy).await?;
    let status = response.status();
    let text: String = response.text()?;
    if !status.is_success() {
        let message: String = serde_json::from_str::<Value>(&text)
            .ok()
            .and_then(|v| v.get("error").and_then(Value::as_str).map(str::to_owned))
            .unwrap_or(text);
        return Err(Error::Api {
            status: status.as_u16(),
            message,
        });
    }
    if text.is_empty() {
        return Ok(Value::Null);
    }
    serde_json::from_str(&text).map_err(|e| Error::Api {
        status: status.as_u16(),
        message: e.to_string(),
    })
}

fn checked_kind(kind: &str) -> Result<&str> {
    if kind == ALL_KINDS {
        Ok(kind)
    } else {
        checked(kind)
    }
}

fn field<T: for<'de> Deserialize<'de>>(mut value: Value, name: &str) -> Result<T> {
    serde_json::from_value(value.get_mut(name).map_or(Value::Null, Value::take)).map_err(|e| {
        Error::Api {
            status: 200,
            message: e.to_string(),
        }
    })
}

/// The API for one person with their access token.
///
/// Deprecated: a project server must not hold a player's token. Use
/// [`crate::player::Player`] (`accounts.player(sub)`). Removed in 0.10.0.
/// Mutes every event kind from your app.
pub const ALL_KINDS: &str = "*";

#[deprecated(
    since = "0.9.0",
    note = "use `accounts.player(sub)`; removed in 0.10.0"
)]
pub struct Friends<'a> {
    accounts: &'a Accounts,
    token: &'a str,
    base: String,
}

#[expect(
    deprecated,
    reason = "the deprecated type's own impl; removed in 0.10.0"
)]
impl<'a> Friends<'a> {
    #[must_use]
    #[deprecated(
        since = "0.9.0",
        note = "use `accounts.player(sub)`; removed in 0.10.0"
    )]
    pub fn new(accounts: &'a Accounts, access_token: &'a str) -> Self {
        let base: String = format!(
            "{}/api/v1",
            accounts.config().issuer.trim_end_matches("/oidc")
        );
        Self {
            accounts,
            token: access_token,
            base,
        }
    }

    async fn call(
        &self,
        method: reqwest::Method,
        path: &str,
        body: Option<Value>,
    ) -> Result<Value> {
        call(
            self.accounts,
            self.token,
            method,
            &format!("{}{path}", self.base),
            body,
        )
        .await
    }

    /// Friends who also use your app.
    ///
    /// # Errors
    /// The API refused or the request failed.
    #[deprecated(
        since = "0.9.0",
        note = "use `accounts.player(sub)`; removed in 0.10.0"
    )]
    pub async fn list(&self) -> Result<Vec<Person>> {
        field(
            self.call(reqwest::Method::GET, "/friends", None).await?,
            "friends",
        )
    }

    /// Where the person stands with each of `subs`, keyed by sub. Any number:
    /// longer lists go out as several calls.
    ///
    /// # Errors
    /// A malformed sub, or the request failed.
    #[deprecated(
        since = "0.9.0",
        note = "use `accounts.player(sub)`; removed in 0.10.0"
    )]
    pub async fn relationships(&self, subs: &[&str]) -> Result<HashMap<String, Relationship>> {
        for sub in subs {
            checked(sub)?;
        }
        let mut found: HashMap<String, Relationship> = HashMap::new();
        for chunk in subs.chunks(MAX_RELATIONSHIPS_PER_CALL) {
            let mut url: reqwest::Url =
                reqwest::Url::parse(&format!("{}/friends/relationships", self.base)).map_err(
                    |e| Error::Api {
                        status: 0,
                        message: e.to_string(),
                    },
                )?;
            url.query_pairs_mut().append_pair("subs", &chunk.join(","));
            let value: Value = call(
                self.accounts,
                self.token,
                reqwest::Method::GET,
                url.as_str(),
                None,
            )
            .await?;
            found.extend(field::<HashMap<String, Relationship>>(
                value,
                "relationships",
            )?);
        }
        Ok(found)
    }

    /// Where the person stands with `sub`.
    ///
    /// # Errors
    /// A malformed sub, or the request failed.
    #[deprecated(
        since = "0.9.0",
        note = "use `accounts.player(sub)`; removed in 0.10.0"
    )]
    pub async fn relationship(&self, sub: &str) -> Result<Relationship> {
        Ok(self
            .relationships(&[sub])
            .await?
            .remove(sub)
            .unwrap_or(Relationship::None))
    }

    /// # Errors
    /// The API refused or the request failed.
    #[deprecated(
        since = "0.9.0",
        note = "use `accounts.player(sub)`; removed in 0.10.0"
    )]
    pub async fn requests(&self) -> Result<Requests> {
        let value: Value = self
            .call(reqwest::Method::GET, "/friends/requests", None)
            .await?;
        serde_json::from_value(value).map_err(|e| Error::Api {
            status: 200,
            message: e.to_string(),
        })
    }

    /// Sends a request by exact username.
    ///
    /// # Errors
    /// Not found (also for blocks and privacy settings), limits, or failure.
    #[deprecated(
        since = "0.9.0",
        note = "use `accounts.player(sub)`; removed in 0.10.0"
    )]
    pub async fn request_by_username(&self, username: &str) -> Result<Sent> {
        field(
            self.call(
                reqwest::Method::POST,
                "/friends/requests",
                Some(json!({ "username": username })),
            )
            .await?,
            "result",
        )
    }

    /// Sends a request by friend code (works even when the person only takes
    /// requests from people with their code).
    ///
    /// # Errors
    /// Not found, limits, or failure.
    #[deprecated(
        since = "0.9.0",
        note = "use `accounts.player(sub)`; removed in 0.10.0"
    )]
    pub async fn request_by_code(&self, friend_code: &str) -> Result<Sent> {
        field(
            self.call(
                reqwest::Method::POST,
                "/friends/requests",
                Some(json!({ "friend_code": friend_code })),
            )
            .await?,
            "result",
        )
    }

    /// # Errors
    /// No such request, or failure.
    #[deprecated(
        since = "0.9.0",
        note = "use `accounts.player(sub)`; removed in 0.10.0"
    )]
    pub async fn accept(&self, sub: &str) -> Result<()> {
        self.call(
            reqwest::Method::POST,
            &format!("/friends/requests/{}/accept", checked(sub)?),
            None,
        )
        .await
        .map(|_| ())
    }

    /// # Errors
    /// The request failed.
    #[deprecated(
        since = "0.9.0",
        note = "use `accounts.player(sub)`; removed in 0.10.0"
    )]
    pub async fn decline(&self, sub: &str) -> Result<()> {
        self.call(
            reqwest::Method::POST,
            &format!("/friends/requests/{}/decline", checked(sub)?),
            None,
        )
        .await
        .map(|_| ())
    }

    /// Cancels a request you sent.
    ///
    /// # Errors
    /// The request failed.
    #[deprecated(
        since = "0.9.0",
        note = "use `accounts.player(sub)`; removed in 0.10.0"
    )]
    pub async fn cancel(&self, sub: &str) -> Result<()> {
        self.call(
            reqwest::Method::DELETE,
            &format!("/friends/requests/{}", checked(sub)?),
            None,
        )
        .await
        .map(|_| ())
    }

    /// # Errors
    /// The request failed.
    #[deprecated(
        since = "0.9.0",
        note = "use `accounts.player(sub)`; removed in 0.10.0"
    )]
    pub async fn remove(&self, sub: &str) -> Result<()> {
        self.call(
            reqwest::Method::DELETE,
            &format!("/friends/{}", checked(sub)?),
            None,
        )
        .await
        .map(|_| ())
    }

    /// Blocks: ends the friendship and requests, and stops events both ways.
    ///
    /// # Errors
    /// The request failed.
    #[deprecated(
        since = "0.9.0",
        note = "use `accounts.player(sub)`; removed in 0.10.0"
    )]
    pub async fn block(&self, sub: &str) -> Result<()> {
        self.call(
            reqwest::Method::POST,
            "/blocks",
            Some(json!({ "sub": checked(sub)? })),
        )
        .await
        .map(|_| ())
    }

    /// # Errors
    /// The request failed.
    #[deprecated(
        since = "0.9.0",
        note = "use `accounts.player(sub)`; removed in 0.10.0"
    )]
    pub async fn unblock(&self, sub: &str) -> Result<()> {
        self.call(
            reqwest::Method::DELETE,
            &format!("/blocks/{}", checked(sub)?),
            None,
        )
        .await
        .map(|_| ())
    }

    /// Who the person blocked, and everyone to keep apart from them.
    ///
    /// # Errors
    /// The request failed.
    #[deprecated(
        since = "0.9.0",
        note = "use `accounts.player(sub)`; removed in 0.10.0"
    )]
    pub async fn blocks(&self) -> Result<Blocks> {
        let value: Value = self.call(reqwest::Method::GET, "/blocks", None).await?;
        serde_json::from_value(value).map_err(|e| Error::Api {
            status: 200,
            message: e.to_string(),
        })
    }

    /// Reports `sub` to Todd's review queue, from this person, at your app.
    /// Needs no particular scope. `note` is at most
    /// [`report::MAX_NOTE_CHARS`] characters.
    ///
    /// # Errors
    /// 400 reporting themselves or a bad note, 404 an unknown account or a
    /// guest, 429 too many reports, or the request failed.
    #[deprecated(
        since = "0.9.0",
        note = "use `accounts.player(sub)`; removed in 0.10.0"
    )]
    pub async fn report(&self, sub: &str, reason: Reason, note: Option<&str>) -> Result<()> {
        self.call(
            reqwest::Method::POST,
            "/reports",
            Some(report::body(sub, reason, note)),
        )
        .await
        .map(|_| ())
    }

    /// Posts an event; returns how many friends' inboxes it reached.
    ///
    /// # Errors
    /// Invalid event, rate limit (60 per person per hour per app), or failure.
    #[deprecated(
        since = "0.9.0",
        note = "use `accounts.player(sub)`; removed in 0.10.0"
    )]
    pub async fn post_event(&self, event: &Event) -> Result<u64> {
        let value: Value = serde_json::to_value(event).map_err(|e| Error::Api {
            status: 0,
            message: e.to_string(),
        })?;
        field(
            self.call(reqwest::Method::POST, "/events", Some(value))
                .await?,
            "delivered",
        )
    }

    /// Posts an event, like [`Friends::post_event`], and returns the whole
    /// answer: how many were delivered and dropped, and the full counts.
    ///
    /// # Errors
    /// As for [`Friends::post_event`].
    #[deprecated(
        since = "0.9.0",
        note = "use `accounts.player(sub)`; removed in 0.10.0"
    )]
    pub async fn post_event_result(&self, event: &Event) -> Result<EventResult> {
        let value: Value = serde_json::to_value(event).map_err(|e| Error::Api {
            status: 0,
            message: e.to_string(),
        })?;
        let answer: Value = self
            .call(reqwest::Method::POST, "/events", Some(value))
            .await?;
        serde_json::from_value(answer).map_err(|e| Error::Api {
            status: 200,
            message: e.to_string(),
        })
    }

    /// The person's inbox items from your app, newest first, plus the
    /// account-level ones (`client_id` is `None`). See
    /// [`Friends::inbox_with_unread`] for the unread counts.
    ///
    /// # Errors
    /// The request failed.
    #[deprecated(
        since = "0.9.0",
        note = "use `accounts.player(sub)`; removed in 0.10.0"
    )]
    pub async fn inbox(&self, limit: u32) -> Result<Vec<InboxItem>> {
        field(
            self.call(reqwest::Method::GET, &format!("/inbox?limit={limit}"), None)
                .await?,
            "items",
        )
    }

    /// The inbox with the unread counts for your badge.
    ///
    /// # Errors
    /// The request failed.
    #[deprecated(
        since = "0.9.0",
        note = "use `accounts.player(sub)`; removed in 0.10.0"
    )]
    pub async fn inbox_with_unread(&self, limit: u32) -> Result<Inbox> {
        let value: Value = self
            .call(reqwest::Method::GET, &format!("/inbox?limit={limit}"), None)
            .await?;
        serde_json::from_value(value).map_err(|e| Error::Api {
            status: 200,
            message: e.to_string(),
        })
    }

    /// Tells the service the person's time zone (an IANA name such as
    /// `America/Chicago`, from their browser or device), so a notification's
    /// `send_at_local` lands on their clock. Needs no particular scope; the
    /// last write wins. Send it when they sign in and when it changes.
    ///
    /// # Errors
    /// 400 for a name the service doesn't know, or the request failed.
    #[deprecated(
        since = "0.9.0",
        note = "use `accounts.player(sub)`; removed in 0.10.0"
    )]
    pub async fn set_time_zone(&self, time_zone: &str) -> Result<()> {
        self.call(
            reqwest::Method::PUT,
            "/me/time-zone",
            Some(json!({ "time_zone": time_zone })),
        )
        .await
        .map(|_| ())
    }

    /// # Errors
    /// The request failed.
    #[deprecated(
        since = "0.9.0",
        note = "use `accounts.player(sub)`; removed in 0.10.0"
    )]
    pub async fn mark_read(&self, id: &str) -> Result<()> {
        self.call(
            reqwest::Method::POST,
            &format!("/inbox/{}/read", checked(id)?),
            None,
        )
        .await
        .map(|_| ())
    }

    /// The event kinds from your app the person has muted ([`ALL_KINDS`] means
    /// all of them).
    ///
    /// # Errors
    /// The request failed.
    #[deprecated(
        since = "0.9.0",
        note = "use `accounts.player(sub)`; removed in 0.10.0"
    )]
    pub async fn mutes(&self) -> Result<Vec<String>> {
        field(
            self.call(reqwest::Method::GET, "/mutes", None).await?,
            "mutes",
        )
    }

    /// Stops friends' events of `kind` from your app reaching the person
    /// ([`ALL_KINDS`] for every kind). The person can also do this in Account
    /// Center.
    ///
    /// # Errors
    /// Malformed kind, or the request failed.
    #[deprecated(
        since = "0.9.0",
        note = "use `accounts.player(sub)`; removed in 0.10.0"
    )]
    pub async fn mute(&self, kind: &str) -> Result<()> {
        self.call(
            reqwest::Method::PUT,
            &format!("/mutes/{}", checked_kind(kind)?),
            None,
        )
        .await
        .map(|_| ())
    }

    /// Undoes [`Friends::mute`].
    ///
    /// # Errors
    /// The request failed.
    #[deprecated(
        since = "0.9.0",
        note = "use `accounts.player(sub)`; removed in 0.10.0"
    )]
    pub async fn unmute(&self, kind: &str) -> Result<()> {
        self.call(
            reqwest::Method::DELETE,
            &format!("/mutes/{}", checked_kind(kind)?),
            None,
        )
        .await
        .map(|_| ())
    }
}

#[cfg(test)]
mod tests {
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
        let actual: HashMap<String, Relationship> = field(
            json!({ "relationships": {
                "a": "friends", "b": "request_sent", "c": "request_received",
                "d": "blocked", "e": "none", "f": "something_new",
            }}),
            "relationships",
        )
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
