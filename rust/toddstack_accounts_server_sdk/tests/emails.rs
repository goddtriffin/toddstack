//! Project email (`emails`) and the player's email preferences against a fake accounts API.

mod common;

use base64::Engine;
use common::{Fake, Reply, Seen};
use serde_json::{Value, json};
use toddstack_accounts_server_sdk::emails::{
    EmailCounts, EmailKind, EmailMessage, EmailPreference, EmailReceipt, EmailResult, EmailStatus,
    Registered,
};
use toddstack_accounts_server_sdk::{Accounts, Config, Error};

const SUB: &str = "4b0b2c6e-0000-4000-8000-000000000001";

fn accounts(issuer: &str) -> Accounts {
    Accounts::new(Config {
        issuer: issuer.to_owned(),
        client_id: String::from("boggledygook"),
        client_secret: Some(String::from("s3cret")),
        redirect_uri: String::from("https://www.boggledygook.com/auth/callback"),
    })
    .unwrap()
}

fn basic() -> String {
    format!(
        "Basic {}",
        base64::engine::general_purpose::STANDARD.encode("boggledygook:s3cret")
    )
}

fn reply(status: u16, body: &Value) -> Reply {
    (status, body.to_string())
}

fn message(to: &str) -> EmailMessage {
    EmailMessage {
        to: to.to_owned(),
        subject: String::from("Your year"),
        html: String::from("<html><body><p>Hi</p></body></html>"),
        text: String::from("Hi"),
    }
}

#[tokio::test]
async fn registering_a_kind_puts_it_and_says_whether_it_was_created() {
    let fake: Fake = Fake::start(|n, _| match n {
        0 => reply(
            201,
            &json!({"key": "wrapped", "label": "Yearly Wrapped", "description": "Once a year"}),
        ),
        _ => reply(
            200,
            &json!({"key": "wrapped", "label": "Yearly Wrapped", "description": null}),
        ),
    })
    .await;
    let accounts: Accounts = accounts(&fake.issuer);
    let created: Registered = accounts
        .register_email_kind("wrapped", "Yearly Wrapped", Some("Once a year"))
        .await
        .unwrap();
    let expected: Registered = Registered {
        kind: EmailKind {
            key: String::from("wrapped"),
            label: String::from("Yearly Wrapped"),
            description: Some(String::from("Once a year")),
        },
        created: true,
    };
    assert_eq!(expected, created);
    let again: Registered = accounts
        .register_email_kind("wrapped", "Yearly Wrapped", None)
        .await
        .unwrap();
    assert!(!again.created);
    assert_eq!(None, again.kind.description);

    let seen: Vec<Seen> = fake.requests();
    assert_eq!("PUT", seen[0].method);
    assert_eq!("/api/v1/email-kinds/wrapped", seen[0].target);
    assert_eq!(Some(basic()), seen[0].authorization);
    let body: Value = serde_json::from_str(&seen[0].body).unwrap();
    assert_eq!(
        json!({"label": "Yearly Wrapped", "description": "Once a year"}),
        body
    );
    let body: Value = serde_json::from_str(&seen[1].body).unwrap();
    assert_eq!(json!({"label": "Yearly Wrapped"}), body);
}

#[tokio::test]
async fn a_key_that_could_change_the_path_is_refused_before_any_request() {
    let fake: Fake = Fake::start(|_, _| reply(200, &json!({}))).await;
    for key in ["", "Wrapped", "a/b", "wrapped?x=1", "../x", &"a".repeat(65)] {
        let error: Error = accounts(&fake.issuer)
            .register_email_kind(key, "Label", None)
            .await
            .unwrap_err();
        assert!(matches!(error, Error::Unprocessable(_)), "{key}: {error:?}");
    }
    assert!(fake.requests().is_empty());
}

#[tokio::test]
async fn listing_kinds_reads_the_projects_own() {
    let fake: Fake = Fake::start(|_, _| {
        reply(
            200,
            &json!({"kinds": [
                {"key": "wrapped", "label": "Yearly Wrapped", "description": null},
                {"key": "weekly", "label": "Weekly recap", "description": "Mondays"},
            ]}),
        )
    })
    .await;
    let kinds: Vec<EmailKind> = accounts(&fake.issuer).list_email_kinds().await.unwrap();
    let expected: Vec<EmailKind> = vec![
        EmailKind {
            key: String::from("wrapped"),
            label: String::from("Yearly Wrapped"),
            description: None,
        },
        EmailKind {
            key: String::from("weekly"),
            label: String::from("Weekly recap"),
            description: Some(String::from("Mondays")),
        },
    ];
    assert_eq!(expected, kinds);
    let seen: Seen = fake.requests()[0].clone();
    assert_eq!(
        ("GET", "/api/v1/email-kinds"),
        (seen.method.as_str(), seen.target.as_str())
    );
}

#[tokio::test]
async fn a_send_posts_the_whole_request_and_reads_every_status() {
    let fake: Fake = Fake::start(|_, _| {
        reply(
            202,
            &json!({
                "results": [
                    {"to": SUB, "status": "queued"},
                    {"to": "b", "status": "replayed"},
                    {"to": "c", "status": "not_sent"},
                    {"to": "d", "status": "conflict"},
                    {"to": "e", "status": "from_the_future"},
                ],
                "counts": {"queued": 1, "replayed": 1, "not_sent": 1, "conflict": 1},
            }),
        )
    })
    .await;
    let expires: jiff::Timestamp = "2027-01-08T00:00:00Z".parse().unwrap();
    let receipt: EmailReceipt = accounts(&fake.issuer)
        .send_emails("wrapped", "wrapped-2026", Some(expires), &[message(SUB)])
        .await
        .unwrap();
    let expected: EmailReceipt = EmailReceipt {
        results: vec![
            EmailResult {
                to: String::from(SUB),
                status: EmailStatus::Queued,
            },
            EmailResult {
                to: String::from("b"),
                status: EmailStatus::Replayed,
            },
            EmailResult {
                to: String::from("c"),
                status: EmailStatus::NotSent,
            },
            EmailResult {
                to: String::from("d"),
                status: EmailStatus::Conflict,
            },
            EmailResult {
                to: String::from("e"),
                status: EmailStatus::Unknown,
            },
        ],
        counts: EmailCounts {
            queued: 1,
            replayed: 1,
            not_sent: 1,
            conflict: 1,
        },
    };
    assert_eq!(expected, receipt);
    let seen: Seen = fake.requests()[0].clone();
    assert_eq!(
        ("POST", "/api/v1/emails"),
        (seen.method.as_str(), seen.target.as_str())
    );
    assert_eq!(Some(basic()), seen.authorization);
    let body: Value = serde_json::from_str(&seen.body).unwrap();
    let expected_body: Value = json!({
        "kind": "wrapped",
        "idempotency_key": "wrapped-2026",
        "expires_at": "2027-01-08T00:00:00Z",
        "messages": [{"to": SUB, "subject": "Your year", "html": "<html><body><p>Hi</p></body></html>", "text": "Hi"}],
    });
    assert_eq!(expected_body, body);
}

#[tokio::test]
async fn without_expires_at_the_field_is_left_out() {
    let fake: Fake = Fake::start(|_, _| reply(202, &json!({"results": [], "counts": {}}))).await;
    accounts(&fake.issuer)
        .send_emails("wrapped", "k", None, &[message(SUB)])
        .await
        .unwrap();
    let body: Value = serde_json::from_str(&fake.requests()[0].body).unwrap();
    assert!(body.get("expires_at").is_none());
}

#[tokio::test]
async fn a_keyed_send_is_retried_after_a_503_because_a_repeat_is_replayed() {
    let fake: Fake = Fake::start(|n, _| match n {
        0 => (503, String::from("{}")),
        _ => reply(
            202,
            &json!({"results": [{"to": SUB, "status": "queued"}], "counts": {"queued": 1}}),
        ),
    })
    .await;
    let receipt: EmailReceipt = accounts(&fake.issuer)
        .send_emails("wrapped", "wrapped-2026", None, &[message(SUB)])
        .await
        .unwrap();
    assert_eq!(1, receipt.counts.queued);
    assert_eq!(2, fake.requests().len());
}

#[tokio::test]
async fn refusals_are_the_typed_errors() {
    for (status, check) in [(422, 0), (429, 1), (403, 2)] {
        let fake: Fake =
            Fake::start(move |_, _| reply(status, &json!({"error": "unknown_kind"}))).await;
        let error: Error = accounts(&fake.issuer)
            .send_emails("nope", "k", None, &[message(SUB)])
            .await
            .unwrap_err();
        match check {
            0 => assert!(
                matches!(&error, Error::Unprocessable(m) if m == "unknown_kind"),
                "{error:?}"
            ),
            1 => assert!(matches!(error, Error::RateLimited(_)), "{error:?}"),
            _ => assert!(matches!(error, Error::Api { status: 403, .. }), "{error:?}"),
        }
    }
}

#[tokio::test]
async fn a_send_needs_the_client_secret() {
    let accounts: Accounts = Accounts::new(Config {
        issuer: String::from("http://127.0.0.1:1/oidc"),
        client_id: String::from("boggledygook"),
        client_secret: None,
        redirect_uri: String::from("https://www.boggledygook.com/auth/callback"),
    })
    .unwrap();
    let error: Error = accounts
        .send_emails("wrapped", "k", None, &[message(SUB)])
        .await
        .unwrap_err();
    assert!(matches!(error, Error::Config(_)), "{error:?}");
}

#[tokio::test]
async fn a_players_email_preferences_are_read_and_set_per_kind() {
    let fake: Fake = Fake::start(|n, _| match n {
        0 => reply(200, &json!({"kinds": [
            {"kind": "wrapped", "label": "Yearly Wrapped", "description": null, "subscribed": true},
            {"kind": "weekly", "label": "Weekly recap", "description": "Mondays", "subscribed": false},
        ]})),
        _ => (204, String::new()),
    })
    .await;
    let accounts: Accounts = accounts(&fake.issuer);
    let player = accounts.player(SUB).unwrap();
    let prefs: Vec<EmailPreference> = player.email_preferences().await.unwrap();
    let expected: Vec<EmailPreference> = vec![
        EmailPreference {
            kind: String::from("wrapped"),
            label: String::from("Yearly Wrapped"),
            description: None,
            subscribed: true,
        },
        EmailPreference {
            kind: String::from("weekly"),
            label: String::from("Weekly recap"),
            description: Some(String::from("Mondays")),
            subscribed: false,
        },
    ];
    assert_eq!(expected, prefs);
    player.set_email_preference("weekly", true).await.unwrap();
    let seen: Vec<Seen> = fake.requests();
    assert_eq!(
        ("GET", format!("/api/v1/players/{SUB}/email-preferences")),
        (seen[0].method.as_str(), seen[0].target.clone())
    );
    assert_eq!(
        (
            "PUT",
            format!("/api/v1/players/{SUB}/email-preferences/weekly")
        ),
        (seen[1].method.as_str(), seen[1].target.clone())
    );
    let body: Value = serde_json::from_str(&seen[1].body).unwrap();
    assert_eq!(json!({"subscribed": true}), body);
}

#[tokio::test]
async fn a_bad_kind_in_a_preference_call_is_refused_before_any_request() {
    let fake: Fake = Fake::start(|_, _| (204, String::new())).await;
    let accounts: Accounts = accounts(&fake.issuer);
    let player = accounts.player(SUB).unwrap();
    for kind in ["", "a/b", "x?y", ".."] {
        assert!(
            player.set_email_preference(kind, false).await.is_err(),
            "{kind}"
        );
    }
    assert!(fake.requests().is_empty());
}
