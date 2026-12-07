//! Instant logout for servers that verify access tokens locally.
//!
//! [`Accounts::verify_access_token`] never calls the accounts service, so on
//! its own it cannot see a sign-out. The service tells you which token
//! families (`fam`) are dead, and both feeds fill one in-memory set that
//! `verify_access_token` consults:
//!
//! - the signed `tokens.revoked` webhook ([`Accounts::handle_webhook`], or
//!   [`Revocations::apply`] if you verify webhooks yourself): the live feed, and
//! - one reconcile at startup ([`Accounts::reconcile_revocations`]) that
//!   catches up on what was revoked while your server was down (the last 15
//!   minutes, the longest an access token lives).
//!
//! There is no periodic poll: after startup only webhooks feed the set, and a
//! revoked family's access tokens die on their own within 10 minutes.
//!
//! ```no_run
//! # async fn example() -> Result<(), toddstack_accounts_server_sdk::Error> {
//! use std::sync::Arc;
//! use toddstack_accounts_server_sdk::{Accounts, Config};
//!
//! let config = Config::toddgriffin("boggledygook", Some(String::from("secret")), "https://x/cb");
//! let accounts = Arc::new(Accounts::new(config)?);
//! accounts.reconcile_revocations().await?; // at boot, before serving
//! # let token = "";
//! let claims = accounts.verify_access_token(token).await?; // refuses a revoked `fam`
//! # let _ = claims;
//! # Ok(()) }
//! ```
//!
//! Entries are kept until their `expires_at` (when the family's last access
//! token has died), so the set stays small. The set is empty until the
//! reconcile lands, so [`Accounts::reconcile_revocations`] retries quickly
//! (about 3 tries over a few seconds) and returns an error if it still fails:
//! you decide whether to start without it or refuse to boot. After that, if
//! accounts is unreachable, verification keeps working (fail open) and only
//! webhooks protect you.

use std::collections::HashMap;
use std::sync::{Arc, RwLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::Deserialize;
use serde_json::Value;

use crate::tokens::Accounts;
use crate::webhook::{self, EventKind};
use crate::{Error, Result};

/// Tries at the startup reconcile before giving up.
const STARTUP_TRIES: u32 = 3;

/// How long a family from a webhook is kept: the access token lifetime (10
/// minutes) plus the service's own margin, rounded up. The webhook carries no
/// `expires_at`.
const WEBHOOK_TTL_SECONDS: i64 = 15 * 60;

fn now_unix() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_secs()).unwrap_or(i64::MAX))
}

/// Expired entries are dropped at most this often, so a burst of inserts never rescans the whole set each time.
const PRUNE_EVERY_SECONDS: i64 = 10;

#[derive(Debug, Default)]
struct Held {
    /// `fam` to the Unix second it stops mattering.
    families: HashMap<String, i64>,
    next_prune: i64,
}

/// The token families known to be revoked, shared between the webhook handler,
/// the startup reconcile and token verification. Cheap to share; deduplicated by `fam`.
#[derive(Debug, Default)]
pub struct Revocations {
    held: RwLock<Held>,
}

impl Revocations {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Records a dead family until `expires_at` (Unix seconds). Repeats are
    /// fine (the service's polls overlap): the later expiry wins. For many
    /// families use [`Revocations::revoke_many`]: one lock for the batch.
    pub fn revoke(&self, fam: &str, expires_at: i64) {
        self.revoke_many([(fam, expires_at)]);
    }

    /// [`Revocations::revoke`] for a batch, under one write lock, so a mass
    /// revocation neither stalls token verification nor costs more than one
    /// pass over the set.
    pub fn revoke_many<'a>(&self, families: impl IntoIterator<Item = (&'a str, i64)>) {
        let now: i64 = now_unix();
        if let Ok(mut held) = self.held.write() {
            for (fam, expires_at) in families {
                let entry: &mut i64 = held.families.entry(fam.to_owned()).or_insert(expires_at);
                *entry = (*entry).max(expires_at);
            }
            if now >= held.next_prune {
                held.families.retain(|_, until| *until > now);
                held.next_prune = now + PRUNE_EVERY_SECONDS;
            }
        }
    }

    /// Whether `fam` is revoked and its access tokens could still be alive.
    #[must_use]
    pub fn is_revoked(&self, fam: &str) -> bool {
        let now: i64 = now_unix();
        self.held
            .read()
            .is_ok_and(|held| held.families.get(fam).is_some_and(|until| *until > now))
    }

    /// How many families are being held.
    #[must_use]
    pub fn len(&self) -> usize {
        let now: i64 = now_unix();
        self.held.read().map_or(0, |held| {
            held.families.values().filter(|until| **until > now).count()
        })
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Records the families of a verified `tokens.revoked` webhook; any other
    /// event is ignored. Returns how many families the event named.
    pub fn apply(&self, event: &webhook::Event) -> usize {
        if event.kind != EventKind::TokensRevoked {
            return 0;
        }
        let families: Vec<&str> = event.families();
        let until: i64 = now_unix() + WEBHOOK_TTL_SECONDS;
        self.revoke_many(families.iter().map(|fam| (*fam, until)));
        families.len()
    }
}

#[derive(Deserialize)]
struct Revoked {
    fam: String,
    expires_at: String,
}

#[derive(Deserialize)]
struct Polled {
    #[serde(default)]
    families: Vec<Revoked>,
    now: Option<String>,
}

/// Unix seconds of an RFC 3339 time, or `None` if it doesn't parse.
fn unix(rfc3339: &str) -> Option<i64> {
    rfc3339
        .parse::<jiff::Timestamp>()
        .ok()
        .map(jiff::Timestamp::as_second)
}

impl Accounts {
    /// The set of revoked families this client checks tokens against.
    #[must_use]
    pub const fn revocations(&self) -> &Arc<Revocations> {
        &self.revoked
    }

    /// One poll of `GET /api/v1/revoked-tokens`: records the families it lists
    /// and moves `cursor` to the service's clock for the next call (start with
    /// `None`: the service answers the last 15 minutes). Returns how many
    /// families the answer listed. [`Accounts::reconcile_revocations`] does
    /// this for you at startup.
    ///
    /// # Errors
    /// No client secret, or the API refused or failed.
    pub async fn poll_revocations(&self, cursor: &mut Option<String>) -> Result<usize> {
        let path: String = match cursor {
            Some(since) => format!(
                "/revoked-tokens?since={}",
                url::form_urlencoded::byte_serialize(since.as_bytes()).collect::<String>()
            ),
            None => String::from("/revoked-tokens"),
        };
        let answer: Value = self
            .project_call(reqwest::Method::GET, &path, None, false)
            .await?;
        let polled: Polled = serde_json::from_value(answer).map_err(|e| Error::Api {
            status: 200,
            message: e.to_string(),
        })?;
        // An unreadable expiry still revokes, for the longest a token lives.
        let fallback: i64 = now_unix() + WEBHOOK_TTL_SECONDS;
        self.revoked.revoke_many(
            polled
                .families
                .iter()
                .map(|f| (f.fam.as_str(), unix(&f.expires_at).unwrap_or(fallback))),
        );
        if polled.now.is_some() {
            *cursor = polled.now;
        }
        Ok(polled.families.len())
    }

    /// Catches up on revocations at startup: one request now (retried twice
    /// more, after `startup_backoff` and twice that), so tokens revoked before
    /// this process started are already refused when it returns. Call it once
    /// at boot, before serving; webhooks ([`Accounts::handle_webhook`]) keep
    /// the set current after that. Needs the client secret. Returns how many
    /// families the service listed.
    ///
    /// # Errors
    /// [`Error::Config`] without a client secret. If it still fails after 3
    /// tries (a few seconds), the last error: until one lands, revoked tokens
    /// verify, so you choose whether to run without it.
    pub async fn reconcile_revocations(&self) -> Result<usize> {
        self.reconcile_revocations_with(Duration::from_secs(1))
            .await
    }

    /// [`Accounts::reconcile_revocations`] with a different wait before the
    /// second try (the third waits twice as long).
    ///
    /// # Errors
    /// As for [`Accounts::reconcile_revocations`].
    pub async fn reconcile_revocations_with(&self, startup_backoff: Duration) -> Result<usize> {
        if self.config().client_secret.is_none() {
            return Err(Error::Config(String::from(
                "reconciling revocations needs the client secret: set Config::client_secret",
            )));
        }
        let mut cursor: Option<String> = None;
        let mut backoff: Duration = startup_backoff;
        let mut attempt: u32 = 1;
        loop {
            match self.poll_revocations(&mut cursor).await {
                Ok(listed) => return Ok(listed),
                Err(error) if attempt == STARTUP_TRIES => return Err(error),
                Err(_) => {
                    tokio::time::sleep(backoff).await;
                    backoff *= 2;
                    attempt += 1;
                }
            }
        }
    }

    /// Verifies a webhook (see [`webhook::verify`]) and, when it is
    /// `tokens.revoked`, records its families so tokens of those families stop
    /// verifying at once. Returns the event for the rest of your handling.
    ///
    /// # Errors
    /// [`Error::InvalidWebhook`].
    pub fn handle_webhook(
        &self,
        secret: &[u8],
        signature_header: &str,
        body: &[u8],
    ) -> Result<webhook::Event> {
        let event: webhook::Event = webhook::verify(secret, signature_header, body, now_unix())?;
        self.revoked.apply(&event);
        Ok(event)
    }
}
