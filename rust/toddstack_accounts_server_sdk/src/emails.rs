//! Project email: mail your server sends to its players through accounts.
//!
//! You own the whole email: a complete HTML document and a text part. Accounts adds only a footer (why they get it, and a
//! link to unsubscribe from that one kind), the unsubscribe headers, and sends from `"<Your project> <noreply@toddgriffin.me>"`.
//! There is no bulk unsubscribe: a player turns off each kind on its own, from the link in an email or in Account Center.
//!
//! [`Accounts::register_email_kind`] at startup (idempotent), then [`Accounts::send_emails`]. Everyone is subscribed to
//! every kind until they opt out. Needs the `emails` scope on your client and `Config::client_secret`.
//!
//! The rules your code can lean on:
//!
//! - **Always use a stable `idempotency_key`** (`wrapped-2026`). At most one email per (project, player, key), however you split
//!   your batches: a retry is [`EmailStatus::Replayed`], and the same key with different content is [`EmailStatus::Conflict`].
//! - **`NotSent` folds together** opted out, suspended, never signed in to your project, no verified address, deleted and
//!   unknown, so a send can't probe players. It is also what a send later finds out when it re-checks before delivering.
//! - Validation is all or nothing: a bad message makes the whole request [`Error::Unprocessable`] and queues nothing.
//! - Limits: 1 to 100 messages per request, subject 1 to 120 characters, html at most 92,000 bytes (the footer takes the rest of
//!   100 KB), text at most 50,000 bytes, body at most 8 MB; 600 requests an hour per project.

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::tokens::Accounts;
use crate::{Error, Result};

/// One kind of email your project registered.
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub struct EmailKind {
    /// 1 to 64 of `a-z`, `0-9`, `_`; not `all`.
    pub key: String,
    /// 1 to 80 characters: what people see on the unsubscribe page and in Account Center.
    pub label: String,
    /// At most 300 characters.
    #[serde(default)]
    pub description: Option<String>,
}

/// What [`Accounts::register_email_kind`] did.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Registered {
    pub kind: EmailKind,
    /// True when this call created it; false when it already existed (updated or unchanged).
    pub created: bool,
}

/// One email to one player.
#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct EmailMessage {
    /// The player's `sub`.
    pub to: String,
    /// 1 to 120 characters, one line.
    pub subject: String,
    /// A complete HTML document. The footer is inserted just before `</body>` (appended when there is none).
    pub html: String,
    /// The text part (required). The footer follows it.
    pub text: String,
}

/// What happened to one message.
#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq, Hash)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum EmailStatus {
    /// Waiting for the worker, which sends at a steady pace and retries until `expires_at`.
    Queued,
    /// Same key and same content as before: nothing new is sent.
    Replayed,
    /// Opted out, suspended, never signed in, unverified, deleted or unknown: deliberately not told apart.
    NotSent,
    /// Same key, different content: nothing was queued.
    Conflict,
    /// A status newer than this crate.
    #[serde(other)]
    Unknown,
}

/// One message's answer.
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub struct EmailResult {
    pub to: String,
    pub status: EmailStatus,
}

/// Statuses, counted.
#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
pub struct EmailCounts {
    #[serde(default)]
    pub queued: u64,
    #[serde(default)]
    pub replayed: u64,
    #[serde(default)]
    pub not_sent: u64,
    #[serde(default)]
    pub conflict: u64,
}

/// The service's answer to [`Accounts::send_emails`] (202): one result per message, in order.
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub struct EmailReceipt {
    pub results: Vec<EmailResult>,
    pub counts: EmailCounts,
}

/// One kind as a player sees it.
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub struct EmailPreference {
    pub kind: String,
    pub label: String,
    #[serde(default)]
    pub description: Option<String>,
    pub subscribed: bool,
}

fn bad(message: &str) -> Error {
    Error::Api {
        status: 200,
        message: message.to_owned(),
    }
}

fn read<T: for<'de> Deserialize<'de>>(value: Value) -> Result<T> {
    serde_json::from_value(value).map_err(|e| bad(&e.to_string()))
}

/// A kind key is a slug, so it can't change the path.
fn is_key(key: &str) -> bool {
    (1..=64).contains(&key.len())
        && key
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
}

impl Accounts {
    /// Registers a kind of email your project may send, or updates its label and description. An idempotent upsert: call it at
    /// startup, so a new kind needs only your own deploy. At most 20 kinds per project; there is no delete.
    ///
    /// # Errors
    /// [`Error::Config`] without a client secret; [`Error::Unprocessable`] for a bad key, label or description, or past 20
    /// kinds; [`Error::Api`] (403, scope) without the `emails` scope; [`Error::RateLimited`]; or the request failed.
    pub async fn register_email_kind(
        &self,
        key: &str,
        label: &str,
        description: Option<&str>,
    ) -> Result<Registered> {
        if !is_key(key) {
            return Err(Error::Unprocessable(String::from("invalid_body")));
        }
        let mut body: Value = json!({ "label": label });
        if let Some(description) = description {
            body["description"] = Value::from(description);
        }
        let (status, answer): (u16, Value) = self
            .project_call_status(
                reqwest::Method::PUT,
                &format!("/email-kinds/{key}"),
                Some(body),
                true,
            )
            .await?;
        Ok(Registered {
            kind: read(answer)?,
            created: status == 201,
        })
    }

    /// The kinds your project registered, by key.
    ///
    /// # Errors
    /// As for [`Accounts::register_email_kind`].
    pub async fn list_email_kinds(&self) -> Result<Vec<EmailKind>> {
        let mut answer: Value = self
            .project_call(reqwest::Method::GET, "/email-kinds", None, false)
            .await?;
        read(answer.get_mut("kinds").map_or(Value::Null, Value::take))
    }

    /// Queues emails of a registered `kind`. Always give a stable `idempotency_key`; with one, this call retries an intermittent
    /// failure itself, because a repeat is `replayed`. `expires_at` (default 7 days, at most 30) is when an email that couldn't
    /// be delivered stops being retried.
    ///
    /// # Errors
    /// [`Error::Config`] without a client secret; [`Error::Unprocessable`] (`unknown_kind`, or a message that breaks a limit:
    /// nothing is queued); [`Error::Api`] (403, scope) without the `emails` scope; [`Error::RateLimited`] (600 requests an
    /// hour); or the request failed.
    pub async fn send_emails(
        &self,
        kind: &str,
        idempotency_key: &str,
        expires_at: Option<jiff::Timestamp>,
        messages: &[EmailMessage],
    ) -> Result<EmailReceipt> {
        let mut body: Value = json!({
            "kind": kind,
            "idempotency_key": idempotency_key,
            "messages": messages,
        });
        if let Some(at) = expires_at {
            body["expires_at"] = Value::from(at.to_string());
        }
        read(
            self.project_call(
                reqwest::Method::POST,
                "/emails",
                Some(body),
                !idempotency_key.is_empty(),
            )
            .await?,
        )
    }
}
