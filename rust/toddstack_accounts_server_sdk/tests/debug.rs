//! `Debug` never prints a credential, so a stray `{:?}` in an app's logs, error
//! context or Sentry breadcrumb can't leak one.

use toddstack_accounts_server_sdk::devices::{Device, DeviceKind, Environment, Platform};
use toddstack_accounts_server_sdk::{IdClaims, PendingLogin, SignedIn, TokenSet, Visibility};

fn tokens() -> TokenSet {
    TokenSet {
        access_token: String::from("secret-access-token"),
        id_token: String::from("secret-id-token"),
        refresh_token: Some(String::from("secret-refresh-token")),
        expires_in: 600,
        scope: String::from("openid offline_access"),
    }
}

fn assert_no_secret(printed: &str, secrets: &[&str]) {
    for secret in secrets {
        assert!(!printed.contains(secret), "{secret} leaked: {printed}");
    }
}

#[test]
fn a_token_set_prints_its_shape_but_no_token() {
    let printed: String = format!("{:?} {:#?}", tokens(), tokens());
    assert_no_secret(
        &printed,
        &[
            "secret-access-token",
            "secret-id-token",
            "secret-refresh-token",
        ],
    );
    assert!(printed.contains("expires_in: 600"), "{printed}");
    assert!(printed.contains("openid offline_access"), "{printed}");
    assert!(printed.contains("[redacted]"), "{printed}");
}

#[test]
fn a_token_set_without_a_refresh_token_says_so() {
    let set: TokenSet = TokenSet {
        refresh_token: None,
        ..tokens()
    };
    assert!(format!("{set:?}").contains("refresh_token: None"));
}

#[test]
fn a_signed_in_value_does_not_leak_through_its_token_set() {
    let signed_in: SignedIn = SignedIn {
        claims: IdClaims {
            sub: String::from("u1"),
            username: None,
            name: None,
            picture: None,
            email: Some(String::from("secret@example.com")),
            email_verified: Some(true),
            auth_time: None,
            amr: Vec::new(),
            nonce: None,
            sid: None,
            visibility: Visibility::Normal,
        },
        tokens: tokens(),
        return_to: Some(String::from("/play")),
    };
    let printed: String = format!("{signed_in:?}");
    assert_no_secret(
        &printed,
        &[
            "secret-access-token",
            "secret-id-token",
            "secret-refresh-token",
            "secret@example.com",
        ],
    );
    assert!(printed.contains("/play"), "{printed}");
    assert!(printed.contains("email: \"[redacted]\""), "{printed}");
}

#[test]
fn claims_without_an_email_print_none() {
    let claims: IdClaims = IdClaims {
        sub: String::from("u1"),
        username: None,
        name: None,
        picture: None,
        email: None,
        email_verified: None,
        auth_time: None,
        amr: Vec::new(),
        nonce: None,
        sid: None,
        visibility: Visibility::Normal,
    };
    assert!(format!("{claims:?}").contains("email: None"));
}

#[test]
fn a_pending_login_hides_the_verifier_state_and_nonce() {
    let pending: PendingLogin = PendingLogin {
        state: String::from("secret-state"),
        nonce: String::from("secret-nonce"),
        verifier: String::from("secret-verifier"),
        return_to: Some(String::from("/play")),
    };
    let printed: String = format!("{pending:?} {pending:#?}");
    assert_no_secret(
        &printed,
        &["secret-state", "secret-nonce", "secret-verifier"],
    );
    assert!(printed.contains("/play"), "{printed}");
}

#[test]
fn a_device_hides_its_push_token() {
    let device: Device = Device {
        sub: String::from("u1"),
        platform: Platform::Ios,
        token: String::from("secret-push-token"),
        app_id: String::from("me.toddgriffin.app"),
        environment: Environment::Sandbox,
        kind: DeviceKind::Alert,
    };
    let printed: String = format!("{device:?} {device:#?}");
    assert_no_secret(&printed, &["secret-push-token"]);
    assert!(printed.contains("Ios"), "{printed}");
    assert!(printed.contains("me.toddgriffin.app"), "{printed}");
}
