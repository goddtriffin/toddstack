//! `Accounts::player` and `report_as_player` against a fake Server API.

mod common;

use base64::Engine;
use common::{Fake, Reply, Seen};
use serde_json::{Value, json};
use toddstack_accounts_server_sdk::friends::{Event, Relationship, Sent};
use toddstack_accounts_server_sdk::report::Reason;
use toddstack_accounts_server_sdk::{Accounts, Config, Error, Visibility};

const SUB: &str = "4b0b2c6e-0000-4000-8000-000000000001";
const OTHER: &str = "4b0b2c6e-0000-4000-8000-000000000002";

fn accounts(issuer: &str, secret: Option<&str>) -> Accounts {
    Accounts::new(Config {
        issuer: issuer.to_owned(),
        client_id: String::from("boggledygook"),
        client_secret: secret.map(str::to_owned),
        redirect_uri: String::from("https://www.boggledygook.com/auth/callback"),
    })
    .unwrap()
}

fn ok(body: &Value) -> Reply {
    (200, body.to_string())
}

fn no_content() -> Reply {
    (204, String::new())
}

fn basic() -> String {
    format!(
        "Basic {}",
        base64::engine::general_purpose::STANDARD.encode("boggledygook:s3cret")
    )
}

fn only(fake: &Fake) -> Seen {
    let all: Vec<Seen> = fake.requests();
    assert_eq!(1, all.len(), "{all:?}");
    all[0].clone()
}

#[tokio::test]
async fn the_profile_reads_every_claim_and_the_review_and_suspended_flags() {
    let fake: Fake = Fake::start(|_, _| {
        ok(&json!({
            "sub": SUB, "username": "alex", "preferred_username": "alex", "name": "Alex",
            "picture": "https://assets.toddgriffin.me/a.jpg", "updated_at": 1_700_000_000,
            "email": "a@b.c", "email_verified": true, "visibility": "review", "suspended": true, "admin": true,
        }))
    })
    .await;
    let profile = accounts(&fake.issuer, Some("s3cret"))
        .player(SUB)
        .unwrap()
        .profile()
        .await
        .unwrap();
    let expected = toddstack_accounts_server_sdk::player::Profile {
        sub: String::from(SUB),
        username: Some(String::from("alex")),
        preferred_username: Some(String::from("alex")),
        name: Some(String::from("Alex")),
        picture: Some(String::from("https://assets.toddgriffin.me/a.jpg")),
        updated_at: Some(1_700_000_000),
        email: Some(String::from("a@b.c")),
        email_verified: Some(true),
        visibility: Visibility::Review,
        suspended: true,
        admin: true,
    };
    assert_eq!(expected, profile);
    let seen: Seen = only(&fake);
    assert_eq!("GET", seen.method);
    assert_eq!(format!("/api/v1/players/{SUB}"), seen.target);
    assert_eq!(Some(basic()), seen.authorization);
}

#[tokio::test]
async fn a_profile_without_the_admin_field_reads_as_not_admin() {
    let fake: Fake =
        Fake::start(|_, _| ok(&json!({ "sub": SUB, "visibility": "normal", "suspended": false })))
            .await;
    let profile = accounts(&fake.issuer, Some("s3cret"))
        .player(SUB)
        .unwrap()
        .profile()
        .await
        .unwrap();
    let expected = toddstack_accounts_server_sdk::player::Profile {
        sub: String::from(SUB),
        username: None,
        preferred_username: None,
        name: None,
        picture: None,
        updated_at: None,
        email: None,
        email_verified: None,
        visibility: Visibility::Normal,
        suspended: false,
        admin: false,
    };
    assert_eq!(expected, profile);
}

#[tokio::test]
async fn every_route_uses_the_documented_method_path_and_body() {
    let fake: Fake = Fake::start(|_, seen| {
        if seen.target.ends_with("/friends/requests") && seen.method == "POST" {
            return ok(&json!({ "result": "accepted", "sub": OTHER }));
        }
        if seen.target.ends_with("/events") {
            return (202, json!({ "delivered": 2, "dropped": 0 }).to_string());
        }
        if seen.method == "GET" {
            return ok(&json!({
                "friends": [], "relationships": {}, "incoming": [], "outgoing": [],
                "blocked": [], "hidden": [], "items": [], "mutes": [],
            }));
        }
        no_content()
    })
    .await;
    let accounts: Accounts = accounts(&fake.issuer, Some("s3cret"));
    let p = accounts.player(SUB).unwrap();

    p.friends().await.unwrap();
    p.relationships(&[OTHER, "u3"]).await.unwrap();
    p.requests().await.unwrap();
    assert_eq!(Sent::Accepted, p.request(OTHER).await.unwrap());
    p.request_by_username("alex").await.unwrap();
    p.request_by_code("ABCD-1234").await.unwrap();
    p.accept(OTHER).await.unwrap();
    p.decline(OTHER).await.unwrap();
    p.cancel(OTHER).await.unwrap();
    p.remove(OTHER).await.unwrap();
    p.blocks().await.unwrap();
    p.block(OTHER).await.unwrap();
    p.unblock(OTHER).await.unwrap();
    p.post_event(
        &Event {
            kind: String::from("beat_score"),
            title: String::from("Alex won"),
            ..Event::default()
        },
        "game-1",
    )
    .await
    .unwrap();
    p.inbox(20).await.unwrap();
    p.mark_read("i1").await.unwrap();
    p.mutes().await.unwrap();
    p.mute("beat_score").await.unwrap();
    p.mute("*").await.unwrap();
    p.unmute("beat_score").await.unwrap();
    p.set_time_zone("America/Chicago").await.unwrap();
    p.report(OTHER, Reason::Cheating, Some("bot"))
        .await
        .unwrap();

    let base: String = format!("/api/v1/players/{SUB}");
    let expected: Vec<(String, String, Value)> = vec![
        ("GET", format!("{base}/friends"), Value::Null),
        (
            "GET",
            format!("{base}/friends/relationships?subs={OTHER}%2Cu3"),
            Value::Null,
        ),
        ("GET", format!("{base}/friends/requests"), Value::Null),
        ("POST", format!("{base}/friends/requests"), json!({ "sub": OTHER })),
        ("POST", format!("{base}/friends/requests"), json!({ "username": "alex" })),
        ("POST", format!("{base}/friends/requests"), json!({ "friend_code": "ABCD-1234" })),
        ("POST", format!("{base}/friends/requests/{OTHER}/accept"), Value::Null),
        ("POST", format!("{base}/friends/requests/{OTHER}/decline"), Value::Null),
        ("DELETE", format!("{base}/friends/requests/{OTHER}"), Value::Null),
        ("DELETE", format!("{base}/friends/{OTHER}"), Value::Null),
        ("GET", format!("{base}/blocks"), Value::Null),
        ("PUT", format!("{base}/blocks/{OTHER}"), Value::Null),
        ("DELETE", format!("{base}/blocks/{OTHER}"), Value::Null),
        (
            "POST",
            format!("{base}/events"),
            json!({ "kind": "beat_score", "title": "Alex won", "body": "", "idempotency_key": "game-1" }),
        ),
        ("GET", format!("{base}/inbox?limit=20"), Value::Null),
        ("POST", format!("{base}/inbox/i1/read"), Value::Null),
        ("GET", format!("{base}/mutes"), Value::Null),
        ("PUT", format!("{base}/mutes/beat_score"), Value::Null),
        ("PUT", format!("{base}/mutes/*"), Value::Null),
        ("DELETE", format!("{base}/mutes/beat_score"), Value::Null),
        (
            "PUT",
            format!("{base}/time-zone"),
            json!({ "time_zone": "America/Chicago" }),
        ),
        (
            "POST",
            String::from("/api/v1/reports"),
            json!({ "reporter_sub": SUB, "sub": OTHER, "reason": "cheating", "note": "bot" }),
        ),
    ]
    .into_iter()
    .map(|(m, t, b)| (String::from(m), t, b))
    .collect();
    let actual: Vec<(String, String, Value)> = fake
        .requests()
        .into_iter()
        .map(|s| {
            assert_eq!(Some(basic()), s.authorization, "{}", s.target);
            let body: Value = if s.body.is_empty() {
                Value::Null
            } else {
                serde_json::from_str(&s.body).unwrap()
            };
            (s.method, s.target, body)
        })
        .collect();
    assert_eq!(expected, actual);
}

#[tokio::test]
async fn an_error_carries_the_status_code_and_message_and_is_not_retried() {
    let fake: Fake = Fake::start(|_, _| {
        (
            404,
            json!({ "error": "not_found", "message": "Not found." }).to_string(),
        )
    })
    .await;
    let error: Error = accounts(&fake.issuer, Some("s3cret"))
        .player(SUB)
        .unwrap()
        .request(OTHER)
        .await
        .unwrap_err();
    assert_eq!(Some("not_found"), error.code());
    assert!(
        matches!(&error, Error::Server { status: 404, code, message } if code == "not_found" && message == "Not found."),
        "{error:?}"
    );
    assert_eq!(1, fake.requests().len());
}

#[tokio::test]
async fn a_suspended_players_write_is_final_with_its_code() {
    let fake: Fake = Fake::start(|_, _| {
        (
            403,
            json!({ "error": "suspended", "message": "Suspended." }).to_string(),
        )
    })
    .await;
    let error: Error = accounts(&fake.issuer, Some("s3cret"))
        .player(SUB)
        .unwrap()
        .block(OTHER)
        .await
        .unwrap_err();
    assert_eq!(Some("suspended"), error.code());
    assert_eq!(1, fake.requests().len());
}

#[tokio::test]
async fn a_keyless_write_is_not_retried_after_a_server_error_and_returns_the_error() {
    let fake: Fake = Fake::start(|n, _| {
        if n == 0 {
            (
                503,
                json!({ "error": "server_error", "message": "x" }).to_string(),
            )
        } else {
            no_content()
        }
    })
    .await;
    let error: Error = accounts(&fake.issuer, Some("s3cret"))
        .player(SUB)
        .unwrap()
        .block(OTHER)
        .await
        .unwrap_err();
    assert_eq!(Some("server_error"), error.code());
    let methods: Vec<String> = fake.requests().into_iter().map(|s| s.method).collect();
    assert_eq!(vec![String::from("PUT")], methods);
}

#[tokio::test]
async fn a_rate_limit_is_final_for_a_write_and_its_code_is_readable() {
    let fake: Fake = Fake::start(|_, _| {
        (
            429,
            json!({ "error": "rate_limited", "message": "Slow down." }).to_string(),
        )
    })
    .await;
    let error: Error = accounts(&fake.issuer, Some("s3cret"))
        .player(SUB)
        .unwrap()
        .request(OTHER)
        .await
        .unwrap_err();
    assert_eq!(Some("rate_limited"), error.code());
}

#[tokio::test]
async fn an_event_needs_a_key_of_one_to_a_hundred_characters_and_sends_nothing_without() {
    let fake: Fake = Fake::start(|_, _| (202, json!({ "delivered": 0 }).to_string())).await;
    let accounts: Accounts = accounts(&fake.issuer, Some("s3cret"));
    let player = accounts.player(SUB).unwrap();
    let event: Event = Event {
        kind: String::from("k"),
        title: String::from("t"),
        ..Event::default()
    };
    for key in [String::new(), "k".repeat(101)] {
        let error: Error = player.post_event(&event, &key).await.unwrap_err();
        assert_eq!(Some("bad_request"), error.code());
    }
    assert!(fake.requests().is_empty());
    player.post_event(&event, &"k".repeat(100)).await.unwrap();
    assert_eq!(1, fake.requests().len());
}

#[tokio::test]
async fn a_replayed_event_says_so_and_carries_the_counts() {
    let fake: Fake = Fake::start(|_, _| {
        (
            202,
            json!({
                "delivered": 3, "dropped": 1, "replayed": true,
                "counts": { "delivered": 3, "scheduled": 0, "not_delivered": 2, "dropped_runaway": 1 },
            })
            .to_string(),
        )
    })
    .await;
    let result = accounts(&fake.issuer, Some("s3cret"))
        .player(SUB)
        .unwrap()
        .post_event(&Event::default(), "k")
        .await
        .unwrap();
    let expected = toddstack_accounts_server_sdk::friends::EventResult {
        replayed: true,
        delivered: 3,
        dropped: 1,
        counts: Some(toddstack_accounts_server_sdk::notifications::Counts {
            delivered: 3,
            scheduled: 0,
            not_delivered: 2,
            dropped_runaway: 1,
        }),
    };
    assert_eq!(expected, result);
}

#[tokio::test]
async fn relationships_over_a_hundred_subs_go_out_as_several_calls() {
    let fake: Fake = Fake::start(|_, _| ok(&json!({ "relationships": { "a": "friends" } }))).await;
    let accounts: Accounts = accounts(&fake.issuer, Some("s3cret"));
    let subs: Vec<String> = (0..150).map(|n| format!("u{n}")).collect();
    let refs: Vec<&str> = subs.iter().map(String::as_str).collect();
    let found = accounts
        .player(SUB)
        .unwrap()
        .relationships(&refs)
        .await
        .unwrap();
    assert_eq!(2, fake.requests().len());
    assert_eq!(Some(&Relationship::Friends), found.get("a"));
}

#[tokio::test]
async fn a_client_without_a_secret_or_a_path_unsafe_id_is_refused_before_any_request() {
    let fake: Fake = Fake::start(|_, _| no_content()).await;
    assert!(matches!(
        accounts(&fake.issuer, None).player(SUB),
        Err(Error::Config(_))
    ));
    let accounts: Accounts = accounts(&fake.issuer, Some("s3cret"));
    assert_eq!(
        Some("bad_request"),
        accounts
            .player("../x")
            .err()
            .and_then(|e| e.code().map(str::to_owned))
            .as_deref()
    );
    let player = accounts.player(SUB).unwrap();
    for bad in ["a/b", "", "a?b", "..", "a%2Fb"] {
        assert_eq!(
            Some("bad_request"),
            player.accept(bad).await.unwrap_err().code(),
            "{bad}"
        );
        assert_eq!(
            Some("bad_request"),
            player.mute(bad).await.unwrap_err().code(),
            "{bad}"
        );
    }
    assert!(matches!(
        accounts
            .report_as_player(&toddstack_accounts_server_sdk::report::PlayerReport {
                reporter_sub: String::from("a/b"),
                sub: String::from(OTHER),
                reason: Reason::Name,
                note: None,
            })
            .await,
        Err(Error::Server { .. })
    ));
    assert!(fake.requests().is_empty());
}

#[tokio::test]
async fn a_public_profile_is_looked_up_by_sub_or_username_with_an_optional_viewer() {
    let fake: Fake = Fake::start(|_, _| {
        ok(&json!({ "sub": OTHER, "username": "sam smith", "picture": "https://accounts.toddgriffin.me/avatars/x" }))
    })
    .await;
    let accounts = accounts(&fake.issuer, Some("s3cret"));
    let expected = toddstack_accounts_server_sdk::player::PublicProfile {
        sub: String::from(OTHER),
        username: String::from("sam smith"),
        picture: String::from("https://accounts.toddgriffin.me/avatars/x"),
    };
    assert_eq!(
        expected,
        accounts.profile_by_sub(OTHER, None).await.unwrap()
    );
    assert_eq!(
        expected,
        accounts.profile_by_sub(OTHER, Some(SUB)).await.unwrap()
    );
    assert_eq!(
        expected,
        accounts
            .profile_by_username("Sam Smith", Some(SUB))
            .await
            .unwrap()
    );
    let targets: Vec<String> = fake.requests().iter().map(|r| r.target.clone()).collect();
    assert_eq!(
        vec![
            format!("/api/v1/profiles/{OTHER}"),
            format!("/api/v1/profiles/{OTHER}?viewer={SUB}"),
            format!("/api/v1/profiles/by-username/Sam%20Smith?viewer={SUB}"),
        ],
        targets
    );
    assert!(
        fake.requests()
            .iter()
            .all(|r| r.method == "GET" && r.authorization == Some(basic()))
    );
}

#[tokio::test]
async fn a_profile_lookup_that_is_not_found_is_final_and_bad_ids_never_go_out() {
    let fake: Fake = Fake::start(|_, _| {
        (
            404,
            json!({ "error": "not_found", "message": "Not found." }).to_string(),
        )
    })
    .await;
    let accounts = accounts(&fake.issuer, Some("s3cret"));
    let error = accounts.profile_by_sub(OTHER, Some(SUB)).await.unwrap_err();
    assert_eq!(Some("not_found"), error.code());
    assert_eq!(1, fake.requests().len());
    assert!(accounts.profile_by_sub("../x", None).await.is_err());
    assert!(accounts.profile_by_sub(OTHER, Some("a b")).await.is_err());
    assert_eq!(1, fake.requests().len());
    let no_secret = self::accounts(&fake.issuer, None);
    assert!(matches!(
        no_secret.profile_by_username("sam", None).await,
        Err(Error::Config(_))
    ));
}

#[tokio::test]
async fn a_blank_profile_lookup_is_not_found_without_a_request() {
    let fake: Fake = Fake::start(|_, _| ok(&json!({}))).await;
    let accounts = accounts(&fake.issuer, Some("s3cret"));
    for blank in ["", "   "] {
        let by_sub = accounts.profile_by_sub(blank, None).await.unwrap_err();
        assert_eq!(Some("not_found"), by_sub.code());
        let by_name = accounts.profile_by_username(blank, Some(SUB)).await;
        assert_eq!(Some("not_found"), by_name.unwrap_err().code());
    }
    assert!(fake.requests().is_empty());
}

#[tokio::test]
async fn read_all_sends_the_cutoff_or_nothing_and_reads_the_counts() {
    let fake: Fake = Fake::start(|_, _| {
        ok(&json!({ "marked": 4, "unread": { "project": 1, "account": 2, "total": 3 } }))
    })
    .await;
    let accounts: Accounts = accounts(&fake.issuer, Some("s3cret"));
    let player = accounts.player(SUB).unwrap();
    let before: jiff::Timestamp = "2026-12-01T10:00:00Z".parse().unwrap();
    let answer = player.read_all(Some(before)).await.unwrap();
    player.read_all(None).await.unwrap();
    assert_eq!(4, answer.marked);
    assert_eq!(3, answer.unread.total);
    assert_eq!(2, answer.unread.account);
    let seen: Vec<Seen> = fake.requests();
    assert_eq!(2, seen.len());
    for s in &seen {
        assert_eq!("POST", s.method);
        assert_eq!(format!("/api/v1/players/{SUB}/inbox/read-all"), s.target);
    }
    assert_eq!(
        json!({ "before": "2026-12-01T10:00:00Z" }),
        serde_json::from_str::<Value>(&seen[0].body).unwrap()
    );
    assert!(seen[1].body.is_empty(), "{:?}", seen[1].body);
}

#[tokio::test]
async fn inbox_paging_sends_limit_and_an_encoded_cursor_and_reads_the_next_one() {
    let fake: Fake = Fake::start(|_, _| {
        ok(&json!({
            "items": [{
                "id": "i1", "client_id": null, "from": null, "from_username": null, "kind": "k",
                "title": "t", "body": "", "url": null, "created_at": "2026-12-01T09:00:00Z",
                "read_at": null, "expires_at": "2026-12-02T08:00:00Z",
            }],
            "unread": { "project": 1, "account": 0, "total": 1 },
            "next_cursor": "abc_-",
        }))
    })
    .await;
    let accounts: Accounts = accounts(&fake.issuer, Some("s3cret"));
    let player = accounts.player(SUB).unwrap();
    let page = player.inbox_page(1, Some("a b+c")).await.unwrap();
    assert_eq!(Some(String::from("abc_-")), page.next_cursor);
    assert_eq!(
        Some("2026-12-02T08:00:00Z".parse().unwrap()),
        page.items[0].expires_at
    );
    assert_eq!(
        format!("/api/v1/players/{SUB}/inbox?limit=1&before=a+b%2Bc"),
        only(&fake).target
    );
}

#[tokio::test]
async fn an_event_sends_expires_at_only_when_set() {
    let fake: Fake = Fake::start(|_, _| (202, json!({ "delivered": 0 }).to_string())).await;
    let accounts: Accounts = accounts(&fake.issuer, Some("s3cret"));
    let player = accounts.player(SUB).unwrap();
    let mut event: Event = Event::default();
    player.post_event(&event, "k1").await.unwrap();
    event.expires_at = Some("2026-12-02T08:00:00Z".parse().unwrap());
    player.post_event(&event, "k2").await.unwrap();
    let seen: Vec<Seen> = fake.requests();
    let first: Value = serde_json::from_str(&seen[0].body).unwrap();
    let second: Value = serde_json::from_str(&seen[1].body).unwrap();
    assert!(first.get("expires_at").is_none(), "{first}");
    assert_eq!(json!("2026-12-02T08:00:00Z"), second["expires_at"]);
}

#[tokio::test]
async fn the_admin_flag_is_read_but_never_serialized_or_printed() {
    let fake: Fake = Fake::start(|_, _| {
        ok(&json!({ "sub": SUB, "username": "alex", "visibility": "normal", "suspended": false, "admin": true }))
    })
    .await;
    let profile = accounts(&fake.issuer, Some("s3cret"))
        .player(SUB)
        .unwrap()
        .profile()
        .await
        .unwrap();
    assert!(profile.admin);
    let json: serde_json::Value = serde_json::to_value(&profile).unwrap();
    assert!(json.get("admin").is_none(), "{json}");
    assert_eq!("alex", json["username"]);
    let printed: String = format!("{profile:?} {profile:#?}");
    assert!(!printed.contains("true"), "{printed}");
    assert!(printed.contains("admin: \"[redacted]\""), "{printed}");
    assert!(printed.contains("alex"), "{printed}");
}
