# toddstack-accounts-server-sdk

*Formerly `toddstack-accounts` (renamed in 0.9.1; same API; the old name stays on crates.io at 0.9.0). The library is
`toddstack_accounts_server_sdk`. Rust is the only SDK that gets new features.*

Client for Todd Griffin's Projects accounts (`accounts.toddgriffin.me`): what a project's backend needs to sign
people in, check tokens, verify webhooks, and act for players. Part of
[toddstack](https://github.com/goddtriffin/toddstack).

Web apps use the **backend-for-frontend** pattern: your Rust backend is the OIDC client and keeps the tokens;
the browser only ever holds your own session cookie. Native apps sign in through the system browser
(`ASWebAuthenticationSession`, Custom Tabs) as public clients and send their access token to your backend,
which checks it with [`Accounts::verify_access_token`].

## Sign in (two routes)

```rust
use toddstack_accounts_server_sdk::{Accounts, Config, login};

let accounts = Accounts::new(Config::toddgriffin(
    "boggledygook",
    Some(client_secret),                               // from your env (1Password)
    "https://www.boggledygook.com/auth/callback",      // registered exactly
))?;

// GET /auth/login?return=/play
let (url, pending) = login::start(accounts.config(), &["openid", "profile", "offline_access", "friends"], Some("/play"));
// Store `pending` server-side or in a signed HttpOnly cookie, then redirect to `url`.

// GET /auth/callback?code=..&state=..&iss=..
let signed_in = accounts.finish_login(&pending, raw_query).await?;
// signed_in.claims.sub is the person's permanent id: key everything on it.
// Keep signed_in.tokens (refresh_token rotates: always store the new one).
// Redirect to signed_in.return_to (already checked to be a path on your site).
```

`finish_login` checks `state` and `iss`, exchanges the code with PKCE, and verifies the ID token (ES256 signature
against the published keys, issuer, audience, expiry, nonce).

Signing keys rotate on a schedule, and a new key is published two days before it signs. The client keeps the key set
for an hour, and a token whose `kid` isn't in it triggers a refetch (at most once a minute, shared by concurrent
checks), so rotation never rejects a valid token.

| Call | What |
|---|---|
| `login::start_with(.., &Options { prompt, login_hint, max_age })` | `prompt=login` forces a fresh sign-in, `none` checks silently, `create` opens sign-up |
| `accounts.refresh(token)` | New tokens; `Error::TokenRefused` means sign in again (expired, reused, or the person removed your app) |
| `accounts.revoke(token)` | Revokes a refresh token (and its family); `sign_out` does this for you |
| `accounts.verify_access_token(token)` | For your API: checks `typ`, issuer, audience = your client id, expiry |
| `return_to::safe(path)` | Keeps redirects on your site |
| `config.account_url("/account")` | A link to the accounts site tagged `?client=<your id>`: use it for every link there ("Edit profile and account", "Account settings"), so the page shows "Back to <your project>" and Todd sees where people came from |

## Sign out (one route)

```rust
use toddstack_accounts_server_sdk::logout;

// GET /logout: end your own session first, then:
let signed_out = accounts.sign_out(refresh_token.as_deref(), &logout::Options {
    id_token_hint: Some(&id_token),               // the raw ID token you kept (tokens.id_token), expired is fine
    post_logout_redirect_uri: Some("/"),          // a path, or an absolute URL on your redirect URI's origin
    state: None,                                  // echoed back as ?state=
    local_only: false,                            // true: sign out of your app alone, no URL
}).await;
if let Some(error) = signed_out.revoke_error { /* log it; sign-out still goes ahead */ }
if let Some(url) = signed_out.url { /* redirect the browser to url */ }
```

Sign-out is global by default. `sign_out` revokes the refresh token (pass `None` if you don't keep one) and builds the
end-session URL (`logout::end_session_url`, with your `client_id`). **Redirect the browser to `signed_out.url`**: with
a valid `id_token_hint` the accounts service ends the browser session at once (no confirm page), which signs the
person out of every project in that browser (never their other devices) and sends each project a `session.signed_out`
webhook. Skip the redirect and the accounts session survives, so "Sign in" silently signs them back in. Without a
hint the service asks "Sign out?" first. Set `local_only: true` to sign out of your app alone: the token is revoked
and `url` is `None`.

What a project must do:

- Keep `tokens.id_token` (the raw string) and `claims.sid` with your session, to pass as the hint and to match
  `session.signed_out`. `sid` is `None` on tokens issued before the service added it.
- `claims.visibility` is `Visibility::Review` for a review account (the `toddgriffin_visibility: "review"` claim) and
  `Visibility::Normal` otherwise, including when the claim is absent; `claims.is_review()` is the shortcut. A
  `user.updated` webhook carries the same value: `event.visibility()` (`None` when the event has no such field).
- Register a post-logout redirect URI for your client, exactly (Todd runs
  `accounts-service admin client update ... --logout <URI>` or uses the admin UI). The service skips its "Sign out?" confirm
  page only when the ID token hint is valid and the redirect URI is registered (or absent). Otherwise the person sees
  the confirm page.
- Handle `session.signed_out` and `user.signed_out` (see Webhooks).

## Webhooks

```rust
use toddstack_accounts_server_sdk::webhook::{self, EventKind};

let event = webhook::verify(webhook_secret, signature_header, &raw_body, now_unix)?;
match event.kind {
    EventKind::UserDeleted => { /* delete or anonymize event.sub()'s rows */ }
    EventKind::UserUpdated => { /* refresh cached username / picture; event.admin() if you hold `admin_flag` */ }
    EventKind::UserSignedOut | EventKind::UserSuspended | EventKind::GrantRevoked => { /* end event.sub()'s sessions */ }
    EventKind::SessionSignedOut => { /* drop every local session of event.sub() with sid == event.sid() */ }
    EventKind::FriendshipCreated => { /* event.sub() and event.friend_sub() are now friends;
        event.settled_requests() lists the requests this settles (both when mutual) with their via_client */ }
    EventKind::FriendshipRemoved => { /* drop friend-only state between them */ }
    EventKind::FriendRequestCreated | EventKind::FriendRequestCancelled | EventKind::FriendRequestDeclined => {
        /* event.from_sub() asked event.to_sub(), took it back, or was turned down: refresh friend buttons;
           on Created, event.via_client() is the client that made the request (None: Account Center or a token) */
    }
    _ => {} // EventKind::Other(type) for types newer than this crate
}
```

`event.kind.as_str()` gives the wire name (`"user.deleted"`). Friendship and friend request events are sent once
per side: each person gets one with themselves as `sub`, so handle only `sub`'s view. An accepted request sends
only `friendship.created`.

Your sessions are your own: accounts can't end them. On `user.signed_out` (the person signed out everywhere,
changed or reset their password, or an admin signed them or everyone out), `user.suspended` and
`grant.revoked`, delete every session you hold for `event.sub()`. Their refresh tokens are already revoked.
On `session.signed_out` (the person signed out of one accounts browser session, from any project), delete only the
sessions you hold for `event.sub()` whose stored `sid` equals `event.sid()`; their other devices stay signed in.

Verify the raw body before parsing. An empty secret is refused. While you rotate a webhook secret the service signs
with both, so the header carries several `v1=` values and the event is accepted when any one matches the secret you
hold. Signatures older than 5 minutes are refused. Deliveries retry, so ignore
repeated `event.id`s.

## Acting for a player (the Server API)

Your server calls accounts **as itself** (your client credentials, so the config needs its client secret), naming the
player by `sub`. It never sends a player's access or refresh token, so keep none past the sign-in code exchange.
`accounts.player(sub)` has a method for every route under `/api/v1/players/{sub}`:

```rust
use toddstack_accounts_server_sdk::friends::Event;

let player = accounts.player(&sub)?;
let profile = player.profile().await?;      // claims for the granted scopes, plus `visibility`, `suspended` and `admin`
let friends = player.friends().await?;      // only friends who also use your project
player.request_by_username("alex").await?;  // or request(sub), request_by_code(code)
player.post_event(&Event {
    kind: String::from("beat_your_score"),
    title: String::from("Alex beat your high score"),
    ..Event::default()
}, "daily-2026-11-18").await?;              // the idempotency key is required; needs friends:events
player.report(&other, Reason::Harassment, None).await?;
```

Also `relationships(&[..])`, `relationship(sub)`, `requests()`, `accept`, `decline`, `cancel`, `remove`, `block`,
`unblock`, `blocks()`, `inbox(limit)`, `inbox_page(limit, before)`, `read_all(before)`, `mark_read(id)`, `mutes()`, `mute(kind)`, `unmute(kind)` (`ALL_KINDS` is every kind)
and `set_time_zone(tz)`. `accounts.report_as_player(&PlayerReport { reporter_sub, .. })` is the report with its
`reporter_sub`.

**Admin flag.** With the `admin_flag` permission on your project (granted by Todd with `admin client update`; confidential
clients only; no player has to agree to it), `profile.admin` is `true` for an admin who isn't suspended, and
`Event::admin()` on a `user.updated` is `Some(true)` or `Some(false)`: `None` means "not included" (your project lacks
the permission, or the event is not a `user.updated`), which is not the same as `Some(false)`. Without the permission `profile.admin`
is `false`, so treat a missing value as not an admin. The webhook is a prompt to re-read, not a guarantee: delivery stops
after about 48 hours, and granting the permission sends no backfill, so a cached `admin` can be stale. Re-read the
profile at sign-in and before anything that matters, or give the cache a maximum age. A suspended admin is `false`;
after `user.suspended` and `user.reactivated` you also get a `user.updated` with the effective value, and events queued
just before the permission is removed can still carry `admin` for up to about 48 hours. Use it on your server only:
never send it to a client, never log it, never show who is an admin to other players, and never use it as the only
check for real admin powers. `Profile::admin` is not serialized (a `Profile` returned as JSON leaves it out), and
`Debug` for `Profile` and `Event` prints it as `[redacted]`. There is no way to list admins.

Any account holder's public profile, for showing, blocking and reporting people who never used your project:
`accounts.profile_by_sub(sub, viewer)` and `accounts.profile_by_username(name, viewer)` return `PublicProfile { sub,
username, picture }` (nothing else). Pass the `viewer` (the player asking) so a block either way is the same
`not_found` as an unknown, suspended, review or deleted account.

- **Errors carry the code.** A refusal is `Error::Server { status, code, message }`; `error.code()` is `not_found`,
  `suspended`, `scope`, `rate_limited`, `bad_request`, `unprocessable`, ... Match on it. Everything but a 429 and a 5xx is
  final. A player who never signed in to your project, a deleted one and one who removed your app are all `not_found`;
  a suspended player can be read, not written for (`suspended`).
- **Writes are idempotent, but only an event is retried on a timeout, 5xx or 429.** Each is a no-op success when the
  state already holds (a repeated block, accept, mute), and an event is deduplicated by its key
  (`EventResult::replayed`; the same key with another event is `unprocessable`). A write without a key is retried only
  after a connection failure, when it provably never reached the service (see Retries).
- Every list shows only people who also use your project. Sending a request may name any account holder; `not_found`
  is the one answer for everyone who can't be asked.

## Local token checks and instant logout

A native app sends its accounts access token to your server, which checks it with no call to accounts:
`verify_access_token` verifies the ES256 signature against the signing keys (fetched from `/oidc/jwks`, cached, refetched
on an unknown `kid`), `iss`, `aud` (your client id) and `exp` (30 s of skew), and reads `sub` and `fam` (the token
family). Local checks can't see a sign-out, so accounts pushes revocations and the client refuses a token whose `fam`
is revoked. Two feeds fill one in-memory set (`accounts.revocations()`), deduplicated by `fam` and kept until each
entry's `expires_at`: the signed `tokens.revoked` webhook, and one reconcile at startup. There is no periodic poll.

```rust
let accounts = Arc::new(Accounts::new(config)?);

// At boot, before serving: catches up on families revoked while you were down (the last 15 minutes). Retried
// twice more (a few seconds); if it still fails you get the error, and until one lands revoked tokens verify, so
// you decide whether to boot without it. Needs the client secret.
accounts.reconcile_revocations().await?;

// In your webhook route: verifies the signature, then records `tokens.revoked` families at once.
let event = accounts.handle_webhook(secret, signature_header, body)?;
```

After startup only webhooks keep the set current (a revoked family's access tokens die on their own within 10
minutes). A mass revocation is cheap: `Revocations::revoke_many` takes a batch under one lock and expired entries are
pruned at most every 10 s.

## Events and the inbox

The person can mute your project's events, one kind or all (`player.mute("daily_completed")`, `player.mute(ALL_KINDS)`,
`unmute`, `mutes()`), here or in Account Center.

`player.inbox(limit)` returns `Inbox { items, unread: Some(Unread { project, account, total }), next_cursor }`: `total`
is your badge. An item with `client_id: None` is an account-level item from the service itself ("alex accepted your
friend request"): it shows in every project, is one item read everywhere at once, and is never muted or dropped.
`post_event` returns `EventResult { replayed, delivered, dropped, counts }`.

A block overrides everything (no requests or events either way). Events go to friends' inboxes (`inbox()`),
and will also go out as push notifications once the native apps exist.

## In-app friend requests

Every project can list, send, accept, decline, cancel, remove, block and unblock friends inside its own web and native
apps, not only on accounts.toddgriffin.me. Enable the `axum` feature and mount one router; it forwards each call to
the accounts service, so no browser or app ever sees accounts credentials. Implement `FriendsAuth::player_sub` and the
router acts for that player over the Server API (`accounts.player(sub)`) with your client credentials: no player token
is stored (the config needs its client secret, and the player's `friends` scope applies as usual).

```toml
toddstack-accounts-server-sdk = { version = "0.15", features = ["axum"] }
```

```rust
use toddstack_accounts_server_sdk::friends_router::{self, Credential, FriendsAuth};

struct MyAuth { /* your sessions */ }
impl FriendsAuth for MyAuth {
    // The caller's `sub` and the credential kind that proved it (`Credential::Cookie` or `Credential::Bearer`).
    // Cookie writes get the same-origin check. None is a guest or signed-out caller (they get 401).
    async fn player_sub(&self, headers: &axum::http::HeaderMap) -> Option<(String, Credential)> { /* ... */ }

    fn public_origin(&self) -> &str { "https://www.boggledygook.com" }
}

let app = app.merge(friends_router::router(accounts.clone(), std::sync::Arc::new(MyAuth { /* .. */ })));
```

| route (all JSON) | does |
|---|---|
| `GET /api/v1/friends` | `{friends: [Person]}` |
| `GET /api/v1/friends/requests` | `{incoming: [Person], outgoing: [Person]}` |
| `POST /api/v1/friends/requests` `{username}` or `{friend_code}` | `{result: requested\|accepted\|already_friends}` |
| `POST /api/v1/friends/requests/{sub}/accept` and `.../decline` | 204 |
| `DELETE /api/v1/friends/requests/{sub}` | cancel a request you sent: 204 |
| `DELETE /api/v1/friends/{sub}` | remove a friend: 204 |
| `GET /api/v1/friends/relationships?subs=a,b` | `{relationships: {sub: friends\|request_sent\|request_received\|blocked\|none}}`, 1 to 100 subs |
| `GET /api/v1/friends/blocks` | `{blocked: [Person], hidden: [sub]}` |
| `POST /api/v1/friends/blocks` `{sub}` | 204 |
| `DELETE /api/v1/friends/blocks/{sub}` | unblock: 204 |

Errors are `{"error": <code>, "message": <text to show the person>}`: `account_required` (401, a guest or signed-out
caller: offer sign-in), `cross_site` (403), `missing_scope` (403), `bad_request` (400),
`refused` (400: not found, blocked, the person's privacy setting, or a limit of 200 pending, 1000 friends; the message
is deliberately vague so a block or setting can't be probed), `not_found` (404), `conflict` (409), `unprocessable` (422), `rate_limited` (429, 20
requests an hour), `accounts_unavailable` (502, also a Server API 401: a wrong client secret, logged as an error). A `sub` that isn't 1 to 64 of `A-Za-z0-9_-` is `bad_request`.

Writes authenticated by a cookie must be provably same-origin: `Sec-Fetch-Site: same-origin`, or, without that header,
an `Origin` equal to `public_origin`. `same-site`, `cross-site`, `none`, or neither header, is `cross_site` (403). The
check follows the credential `player_sub` reports, not the request's headers, so a `Bearer` header cannot excuse a
cookie. `Credential::Bearer` (native apps) is exempt, as a forged cross-site request cannot carry it. The
routes sit beside, not on top of, a project's `/api/v1/app/*` sign-in routes. Your web UI uses the TypeScript
`FriendsClient`.

## Notifications

Your server sends notifications as your project (client credentials, so `Config::client_secret` must be set):

```rust
use toddstack_accounts_server_sdk::notifications::{Notification, Recipient};

accounts.player(&sub)?.set_time_zone("America/Chicago").await?; // from their browser or device, for send_at_local

let mut streak = Notification::new(
    Recipient::User(sub.clone()), // or Recipient::FriendsOf(sub) or Recipient::AllPlayers
    "streak_at_risk",             // 1-40 of a-z 0-9 _, first use creates it; players can mute a type
    "Your streak ends tonight",
);
streak.body = String::from("Play today's daily to keep it.");
streak.url = Some(String::from("https://www.boggledygook.com/daily")); // on a registered redirect or logout origin
streak.send_at_local = Some(String::from("20:00"));                      // on the player's own clock
streak.collapse_key = Some(String::from("streak"));
streak.idempotency_key = Some(String::from("streak-2026-11-15"));        // always set one
streak.sender_sub = Some(sub.clone());                                   // show this person's name and avatar, to friends only
let receipt = accounts.send_notification(&streak).await?; // Receipt { id, status, recipients, counts, result, replayed }

accounts.cancel_notifications("streak", Some(&sub)).await?; // they played: drop the scheduled reminder (user optional)
let later = accounts.notification_status(&receipt.id).await?; // poll a fan-out's counts

// Friends of a batch of your players (1 to 100 `sub`s), with no person's token: a BTreeMap of sub to sorted friend subs.
let friends = accounts.friends_of(&[sub_a, sub_b]).await?;
```

- **Always set `idempotency_key`** (a date or game id). A retry with the same key gets the recorded send back
  (`replayed: true`) and sends nothing; the same key with a different request, or a field the service can't parse, is `Error::Unprocessable` (422).
- There are **no caps and no quiet hours**: every notification is delivered, one per friend who finishes a daily. The
  phone's own Focus handles quiet time. Only a runaway guard (over 100 to one player in an hour) drops the rest, counted
  as `dropped_runaway`.
- `collapse_key` replaces that player's unread item with the same key from your project, and names a scheduled one so
  `cancel_notifications` can remove it. Nothing collapses without a key.
- `sender_sub` (a uuid string) names who the push is from. The service shows that person's name and avatar only to
  their friends, and only when neither side is a review account, is suspended, or has blocked the other; otherwise the
  push goes out plain.
- A send to one `User` is delivered inline: `Status::Done` and `result` (`Delivered`, `Scheduled` or `NotDelivered`). A
  fan-out (`FriendsOf`, `AllPlayers`) answers `Status::Queued`; poll `notification_status` for its `counts`.
  `NotDelivered` folds together muted, left your project and suspended, so a send can't probe players.
- The named `User` or `FriendsOf` player must have signed in to your project: otherwise `Error::NotFound` (404). A rate
  limit (6000 requests an hour, 10 fan-outs an hour) is `Error::RateLimited` (429).

`friends_of` returns the people a `FriendsOf` send would reach: accepted friends who have signed in to your project,
not blocked either way, never review or suspended accounts. It is a read, so it is retried like `notification_status`;
duplicate subs are sent once. Any sub that never signed in to your project fails the whole call with `Error::NotFound`;
0 or over 100 distinct subs is a 400 (`Error::Api`). Don't log the subs.

## Project email

Mail your server sends to its players through accounts (a yearly recap, say), as your project. Needs the `emails` scope on
your client (Todd switches it on) and `Config::client_secret`. **You own the whole email**: a complete HTML document and a
text part. Accounts adds only a footer (why they get it, plus a link to unsubscribe from that one kind), the one-click
unsubscribe headers, and sends from `"<Your project> <noreply@toddgriffin.me>"`. There is no bulk unsubscribe: each kind is its
own choice, and everyone is subscribed until they opt out.

```rust
use toddstack_accounts_server_sdk::emails::EmailMessage;

// At startup, every time (an idempotent upsert; a new kind needs no accounts release; at most 20 per project).
accounts.register_email_kind("wrapped", "Yearly Wrapped", Some("Your year in words, once a year")).await?;

let receipt = accounts.send_emails(
    "wrapped",
    "wrapped-2026",          // always: at most one email per player and key, however you split batches
    None,                    // expires_at: default 7 days (at most 30); stops retrying then
    &[EmailMessage { to: sub, subject: String::from("Your year"), html, text }], // 1 to 100 per call
).await?;                    // EmailReceipt { results: [{ to, status }], counts }

// Your own settings screen: the player's choice per kind. Subscribe a player again only when they asked for it there.
let prefs = accounts.player(&sub)?.email_preferences().await?; // [{ kind, label, description, subscribed }]
accounts.player(&sub)?.set_email_preference("wrapped", false).await?;
```

- `EmailStatus::Queued` goes to a worker that sends at a steady pace and retries until `expires_at`. `Replayed`: same key and
  content as before, nothing new is sent. `Conflict`: same key, different content, nothing queued.
- **`NotSent` folds together** opted out, suspended, never signed in to your project, no verified address, deleted and
  unknown, so a send can't probe players. The service re-checks all of that again right before delivering.
- Validation is all or nothing: a bad message (or an unregistered kind, `unknown_kind`) is `Error::Unprocessable` and nothing is
  queued. Subject 1 to 120 characters on one line; html at most 92,000 bytes (the footer takes the rest of 100 KB; with no
  `</body>` it is appended); text at most 50,000 bytes; body at most 8 MB; 600 requests an hour per project.
- A send with a key is retried on an intermittent failure (a repeat is `Replayed`); register and list calls follow the other
  project calls.
- Test against a local accounts (`Config::local`): nothing is sent, mail appears at `/__dev/emails`.

## Devices (push)

Your server registers a player's phone for push, as your project (client credentials). Native apps never call the
accounts service: the app sends its token to your server (an iOS APNs token as a hex string; an Android FCM
token is already text), and your server registers it for the signed-in player.

```rust
use toddstack_accounts_server_sdk::devices::{Device, DeviceKind, Environment, Platform};

accounts.register_device(&Device {
    sub: sub.clone(),                                   // must have signed in to your project
    platform: Platform::Ios,                            // or Platform::Android
    token: token_hex,
    app_id: String::from("me.toddgriffin.boggledygook"), // bundle / package id an admin registered for your project
    environment: Environment::Production,               // or Sandbox (development builds)
    kind: DeviceKind::Alert,                            // Widget for an iOS WidgetKit push token
}).await?;
accounts.unregister_device(Platform::Ios, &token_hex).await?; // sign-out; fine if it was never registered
```

- One phone, one person: registering a token that belonged to another player moves it. At most 10 devices are kept per
  player. Both calls are idempotent by state, but keyless: they are retried only after a connection failure.
- Widgets (iOS): register the WidgetKit push token with `kind: DeviceKind::Widget` (alert devices are the default and
  never get widget refreshes; widget devices never get alerts). Then
  `accounts.refresh_widgets(&Recipient::User(sub), "friend-finished").await?` sends a silent refresh to that player's
  widget devices (`Recipient::FriendsOf(sub)` reaches each friend's), with no inbox item and no badge change; it does
  nothing on Android. The key replaces an older unsent refresh, so a burst is one push. It returns how many pushes were
  queued. Needs accounts-service 0.5.0.
- `Error::Conflict` (409): the token is registered to another project. `Error::NotFound` (404): the player never
  signed in to your project. A malformed token or app id (400) or an unregistered app id (403) is `Error::Api`; a `sub` that isn't a UUID or an unknown platform is
  422 (`Error::Unprocessable`).

## Friend buttons

`relationships` says where the person stands with each person you show, so a button can read the right thing:

```rust
use toddstack_accounts_server_sdk::friends::Relationship;

let found = player.relationships(&[&alex_sub, &sam_sub]).await?; // any number; sent 100 per call
let label = match player.relationship(&alex_sub).await? {
    Relationship::Friends => "Friends",
    Relationship::RequestSent => "Requested",       // player.cancel(sub) takes it back
    Relationship::RequestReceived => "Accept",      // player.accept(sub)
    Relationship::Blocked => "Unblock",             // the person blocked them
    _ => "Add friend",
};
```

`None` also covers the person themselves, unknown or suspended accounts, people who don't use your app, and
someone who blocked the person, so a block can't be probed. Keep buttons current with the `friend_request.*`
and `friendship.*` webhooks.

## Blocks

A block is silent: nobody is told. Keep the two apart yourself in friends lists, "Playing now" and chat
(not leaderboards) with `blocks()`:

```rust
let blocks = player.blocks().await?;
// blocks.blocked: people this person blocked, for an Unblock list.
// blocks.hidden: everyone blocked either way; hide them, never say why.
let visible: Vec<_> = playing_now.into_iter().filter(|p| !blocks.hidden.contains(&p.sub)).collect();
```

## Reports

Report a username, picture or behaviour to Todd's review queue. Your server reports for a signed-in player with
`player.report(..)` (their `sub` goes as `reporter_sub`); a guest
has no token, so your server reports for them with your client secret:

```rust
use toddstack_accounts_server_sdk::report::{GuestReport, Reason};

player.report(&sub, Reason::Harassment, Some("kept insulting me in chat")).await?;

accounts.report_as_guest(&GuestReport {
    sub,
    reason: Reason::Name,
    note: None,
    guest_id: Some(guest_id),   // your stable guest id: limits and dedupes per guest
    guest_ip: Some(client_ip),  // the verified IP nginx passed on
}).await?;
```

Only accounts can be reported (a guest's id is 404), not yourself (400). Notes are at most `MAX_NOTE_CHARS`
(500). 10 reports per reporter per hour (429). Reporting the same person for the same reason again while
it's open succeeds and changes nothing, so always show the same thanks.

## Retries

This is the canonical retry rule: at most 3 retries (4 attempts), waiting 0.5 s, 1 s and 2 s with +-25% jitter. Reads
from the accounts service (the signing keys and every `Player` read) are retried on an intermittent
failure: a connection error, a timeout, a 5xx, a 408 or a 429. Each attempt has its own deadline (3 s for a read). A
`Retry-After` of up to 5 s is waited out in place of the backoff; a longer one ends the retries. A retry starts only
if it can finish within 15 s of the first attempt. A 4xx other than 408 and 429 is an answer and is never retried. After the last retry you get the plain error.

Writes are retried far more carefully than reads. A write is retried on a timeout, a 5xx or a 429 only when it carries
an idempotency key the service honours (up to 3 retries, 10 s deadline each, all within the 15 s total budget; a retry starts only if it can finish inside that budget, so an attempt that times out after 10 s is not retried, since 10 s + 0.5 s + a new 10 s attempt exceeds 15 s, and you get the timeout error). Today that is the Server API
event (`Player::post_event`) and a notification send with an `idempotency_key`. Every other write (friend requests,
accept, decline, cancel, remove, block, unblock, report, mute, unmute, read, time zone, device register and
unregister, `cancel_notifications`) is idempotent by state but keyless, so it is retried only after a connection
failure: that happens before anything is sent, so it cannot have landed. The whole call, attempts and waits together
(a `Retry-After` included), never takes longer than 15 s; when the budget is spent you get the last error.

A notification send is retried too, but only when it carries an `idempotency_key` (same schedule, each attempt with a
10 s deadline): the service replays the recorded send, so a retry cannot notify twice. Without a key it is sent once
(after a connection failure it is tried again). `friends_of` is a `POST` that only reads, so it is retried like a read.
`notification_status` is a read and follows the read rule. A malformed status id is a 400 (`Error::Api`).

Everything else is sent exactly once: the code exchange (a code is single-use), refresh (a refresh that landed but whose
answer was lost has already rotated the token, so a second try would sign the person out), revocation, and every keyless
write after anything but a connection failure (a repeated friend request, block, report or event would be a duplicate).

## Not in this crate

Secrets and session storage stay in your app. HTTP routes do too, except the optional `friends_router` (feature `axum`), which asks your app who the caller is.

## Local mode

Local testing never touches production. `Config::local(client_id, secret, redirect_uri)` points at the accounts
service on your machine (`LOCAL_BASE_URL`, `http://127.0.0.1:8790`); `Config::toddgriffin_at(base_url, ..)` takes any
base. The issuer is `<base>/oidc`, and the JWKS, authorize, token, end-session, API (`/api/v1`) and account links all
derive from it. `http` is accepted only for `127.0.0.1`, `localhost` and `::1`; any other `http` base or issuer is
`Error::Config` (from `toddgriffin_at` and `Accounts::new`).

**Issuer match:** the issuer must exactly match the local server's `ACCOUNTS_BASE_URL`. If you run accounts on `http://localhost:8790` (needed for passkeys), use `toddgriffin_at("http://localhost:8790", ..)`, not the `127.0.0.1` default.

## Added

**0.15.0** (needs accounts-service after 0.12.0; breaking only for struct literals of `Profile`: add `admin: false`): `Profile::admin` (serde default `false`) and `Event::admin() -> Option<bool>` for `user.updated`, both behind the `admin_flag` permission (see Admin flag under Acting for a player). Needs no new call. `Profile::admin` is skipped when serializing and redacted in `Debug` (so is `data.admin` in `Event`'s `Debug`); deserializing is unchanged.

**0.14.1**: formatting only, nothing changes for users of the crate.

**0.14.0** (accounts-service 0.10.0; additive, nothing breaks): the `emails` module for project email. `Accounts::register_email_kind(key, label, description) -> Registered { kind, created }` (`PUT /email-kinds/{key}`), `Accounts::list_email_kinds()`, `Accounts::send_emails(kind, idempotency_key, expires_at, &[EmailMessage]) -> EmailReceipt` (`POST /emails`; `EmailStatus`: `Queued`, `Replayed`, `NotSent`, `Conflict`), and `Player::email_preferences()` / `Player::set_email_preference(kind, subscribed)`. Metrics routes added for all four. Needs the `emails` scope.

**0.12.0** (accounts-service 0.5.0; breaking only for struct literals of `Device`: add `kind: DeviceKind::Alert`): `Device::kind: DeviceKind` (`Alert`, the default and not sent, or `Widget`, an iOS WidgetKit push token). `Accounts::refresh_widgets(&Recipient, key) -> u64`: a silent widget refresh to the recipient's widget devices only (`POST /widgets/refresh`); no inbox item, no badge change, nothing on Android. Alert sends never reach widget devices.

**0.11.0** (accounts-service 0.3.0 and 0.4.0; breaking only for struct literals of `Event`, `Notification`, `InboxItem` or `Inbox`: add `expires_at: None` / `next_cursor: None`, or use `..Default::default()` / `Notification::new`): `Player::read_all(before: Option<jiff::Timestamp>) -> ReadAll { marked, unread }` (`POST /inbox/read-all`; friend requests stay unread). `expires_at: Option<jiff::Timestamp>` on `Event` and `Notification` (skipped when `None`; must be in the future, else 400); `InboxItem::expires_at`. Inbox paging: `Player::inbox_page(limit, before: Option<&str>)` and `Inbox::next_cursor` (opaque; `None` at the end); `inbox(limit)` is unchanged. `jiff` gains its `serde` feature.

**0.10.1** (adds two accessors, nothing breaks): `Event::via_client()` (`friend_request.created`: the client id that made the request, or `None`) and `Event::settled_requests()` (`friendship.created`: the requests it settles, as `SettledRequest { from_sub, to_sub, via_client }`; both when mutual, empty when none was pending or the service is older).

**0.10.0** (adds metrics; breaking: a JSON parse failure and a failed JWKS fetch are now `Error::Api`, not `Error::Http`, for callers that match on them): every HTTP attempt to the accounts service is recorded as webserver-base's `http_client_request_duration_seconds`, `http_client_request_body_size_bytes` and `http_client_response_body_size_bytes` (`target="accounts"`, templated `route`, `status`). Retries are unchanged. Two errors change: unparseable JSON is `Error::Api` (was `Http`), and a failed JWKS fetch is `Error::Api` naming the URL. New dependencies: `metrics`, `bytes`.

**0.9.3** (behaviour change, nothing breaks): retries now follow the canonical rule. Was: reads made 3 attempts (2 retries)
after full-jitter backoff from 200 ms capped at 1 s, `Retry-After` cap 2 s, budget 6 s, 408 final, and 429 final on
notification calls. Now: 3 retries (4 attempts), 0.5 s, 1 s, 2 s with +-25% jitter, 408 and 429 retried everywhere,
`Retry-After` cap 5 s, budget 15 s for every policy; on writes and notification sends a 429 is retried only with a
`Retry-After` of at most 5 s.

**0.9.2** (additive, nothing breaks): `Accounts::profile_by_sub`, `Accounts::profile_by_username` and `player::PublicProfile`. A blank sub or username is `not_found` locally, with no request.

## Breaking changes

**0.13.0** (breaking: the deprecated bearer-token API is gone, and the revocation poller is replaced by one startup reconcile). Removed, all deprecated since 0.9.0: `friends::Friends` (every method), `Accounts::userinfo` and `FriendsAuth::access_token`; implement `FriendsAuth::player_sub` and use `accounts.player(sub)?` (ID token claims from `finish_login`, then `player(sub)?.profile()`, replaces `userinfo`). `friends_router` now always acts as your project over the Server API, so a router with no `player_sub` answers `401`. The `friends` module stays for the types `Player` speaks in (`Person`, `Event`, `Inbox`, `Relationship`, ..., `is_valid_id`, `ALL_KINDS`). No `#[deprecated]` item is left in the crate. `Friends` to `Player` (`accounts.player(sub)?`): `list` is `friends()`, `inbox_with_unread` is `inbox(limit)`, `post_event_result` is `post_event(event, key)` (returns `EventResult`), `set_time_zone` and `report` keep their names; the rest keep theirs too. Also breaking: `FriendsAuth::player_sub` is now required (no default `None`), so every implementor must define it; `Credential::Cookie(String)` and `Bearer(String)` are now unit variants `Credential::Cookie` and `Credential::Bearer`; and a Server API 401 (a wrong client secret) now answers `accounts_unavailable` (502) and is logged at error level. The crate now depends on `tracing`. A consumer must: drop `access_token` and every `Friends`/`userinfo` call, implement `player_sub`, and write `Credential::Cookie`/`Credential::Bearer` without `String::new()`. boggledygook (on `=0.9.4`, `web_server/src/accounts/friends.rs`) needs only the two `Credential` lines: `Credential::Bearer(String::new())` becomes `Credential::Bearer` and `Credential::Cookie(String::new())` becomes `Credential::Cookie`, plus the version bump; it already implements `player_sub` and uses none of the removed items. Also: `url` is now `2.5.9` or later (RUSTSEC-2026-0592), and `post_logout_target` refuses any URL that isn't `http` or `https`. `verify_id_token` now refuses an access token (`typ: at+jwt`, or `client_id`/`scope` claims with no `auth_time`). `Debug` on `TokenSet`, `PendingLogin`, `logout::Options` and `devices::Device` prints `"[redacted]"` for tokens, the PKCE verifier, `state`, `nonce` and push tokens, and on `IdClaims` (so `SignedIn`) for `email`. An unreachable accounts service no longer makes every token check re-fetch the signing keys: while they are stale, a fetch is tried at most once a minute and checks fail fast in between. After a failed fetch with stale keys, token checks therefore fail for up to 60 s, even once the service is back. The periodic revocation poll is gone (webhooks plus one startup reconcile): removed `Accounts::start_revocation_poller`, `start_revocation_poller_with`, `with_revocation_poller`, `revocation::RevocationPoller`, `PollerOptions`, `OnError` and `POLL_INTERVAL`; call `accounts.reconcile_revocations().await?` (or `reconcile_revocations_with(startup_backoff)`) once at boot, before serving. `poll_revocations` stays (one request).

**0.9.0**: added `Accounts::player` (the Server API), `report_as_player`, `revocation` (`Revocations`, the poller,
`Accounts::handle_webhook`) and `EventKind::TokensRevoked`. `verify_access_token` now also refuses a token whose
`fam` is revoked (nothing is revoked until you feed the set). Source-breaking: `AccessClaims` has a new `fam` field and
`EventResult` a new `replayed` field, so code that builds either with a struct literal must add it; `Error` has a new
`Server` variant (`Error` is `non_exhaustive`). New dependency: `jiff` (RFC 3339 times). **Deprecated, removed in
0.10.0:** `Friends` (every method), `Accounts::userinfo` and `FriendsAuth::access_token`, which the router still serves until
you implement the new `FriendsAuth::player_sub` (both trait methods now default to `None`). `Config` no longer prints
the client secret in `Debug` (`"[redacted]"`). `start_revocation_poller` now errors if the first poll fails after
3 quick tries (it used to fail open silently), and `PollerOptions` has a new `startup_backoff` field.

**0.8.0**: `IdClaims` has a new `visibility` field and `Notification` a new `sender_sub` field, so code that builds either with a struct literal must add it (`Notification::new` and token verification are unchanged). Added `Visibility`, `IdClaims::is_review` and `Event::visibility`.

**0.7.0**: the 0.6 `Friends` methods (`accept`, `decline`, `cancel`, `remove`, `block`, `unblock`, `relationships`, `mark_read`, `mute`, `unmute`) now reject an id outside `[A-Za-z0-9_-]{1,64}` with a bad-request error (`400`) before any request is sent, so a decoded `../`, `?` or `#` can't reach another accounts path. Real accounts-service subs always match, so callers passing real subs see no change. Added the `axum` feature and `friends_router`.

**0.6.0**: `Accounts::new` and `Accounts::with_keys` now return `Error::Config` for an `http` issuer that is not
loopback (it was accepted). Added `Config::local`, `Config::toddgriffin_at` and `LOCAL_BASE_URL`.

**0.5.0**: `Error` is now `#[non_exhaustive]` and has a `Conflict` variant, so a 409 from a project call is
`Error::Conflict` (it was `Error::Api { status: 409, .. }`). Add a wildcard arm to exhaustive matches.
