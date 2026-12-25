//! The real sign-in (`CHESS_AUTH=iam`): tokens made by the IAM service, checked here against its published keys.
//!
//! The IAM service does not exist yet in this repository's world, so these tests run against `iam_client::testing::FakeIam`,
//! an in-process stand-in that serves the key set and the introspection call of the documented contract and signs real
//! ES256 tokens. What is covered is this server's side of the contract. It has not met the real IAM service.

mod common;

use axum::http::Method;
use chess_server::auth::{Auth, AuthError};
use chess_server::config::{AuthMode, Config, IamSettings};
use common::{Api, ScriptedEngine, config, id_of};
use iam_client::IntrospectMode;
use iam_client::testing::{
    API_CLIENT_ID, API_CLIENT_SECRET, FakeIam, now, payload_of, replace_payload,
};
use serde_json::{Value, json};

const AUD: &str = "chess";

fn settings(issuer: &str) -> IamSettings {
    IamSettings {
        issuer: Some(issuer.to_string()),
        ..IamSettings::default()
    }
}

/// The server wired the way `main` wires it: from the settings, through [`Auth::iam`].
fn api_with(settings: &IamSettings) -> Api {
    let mut config = config();
    config.auth = Some(AuthMode::Iam);
    config.iam = settings.clone();
    let auth = Auth::iam(settings, None).expect("the settings are usable");
    Api::with_auth(ScriptedEngine::new(), &config, auth)
}

async fn started() -> (FakeIam, Api) {
    let iam = FakeIam::start().await;
    let api = api_with(&settings(iam.url()));
    (iam, api)
}

fn with_claims(iam: &FakeIam, change: impl FnOnce(&mut Value)) -> String {
    let mut claims = iam.claims(AUD);
    change(&mut claims);
    iam.token(&claims)
}

// ---------------------------------------------------------------------- a good token

#[tokio::test]
async fn a_good_token_reaches_the_games_and_the_game_belongs_to_its_subject() {
    let (iam, api) = started().await;
    let alice = iam.token_for(AUD, "9b2f7c1e-0000-4000-8000-00000000000a", Some("Alice"));
    let game = api
        .post_as(&alice, "/api/v1/games", r#"{"mode":"SANDBOX"}"#)
        .await
        .expect(201);
    let id = id_of(&game);
    api.get_as(&alice, &format!("/api/v1/games/{id}"))
        .await
        .expect(200);

    // another person (another sub) does not see it: the owner is the token's subject, not the name
    let bob = iam.token_for(AUD, "9b2f7c1e-0000-4000-8000-00000000000b", Some("Alice"));
    api.get_as(&bob, &format!("/api/v1/games/{id}"))
        .await
        .expect(404);
    // the same person with a fresh token (a new jti, as after a refresh) is still the owner
    let alice_again = iam.token_for(AUD, "9b2f7c1e-0000-4000-8000-00000000000a", None);
    api.get_as(&alice_again, &format!("/api/v1/games/{id}"))
        .await
        .expect(200);
    // and no token at all does not
    api.get(&format!("/api/v1/games/{id}")).await.expect(401);
}

#[tokio::test]
async fn every_route_that_needs_a_person_checks_the_token_not_just_the_games() {
    let (iam, api) = started().await;
    let good = iam.token_for(AUD, "alice", None);
    for (method, path, body) in [
        (Method::POST, "/api/v1/games", Some(r#"{"mode":"SANDBOX"}"#)),
        (Method::POST, "/api/v1/matches", Some("{}")),
        (Method::GET, "/api/v1/puzzles/status", None),
        (Method::GET, "/api/v1/puzzles", None),
    ] {
        let refused = api.send(method.clone(), path, body).await;
        assert_eq!(refused.status, 401, "{method} {path} without a token");
        let wrong = api
            .send_as(
                &iam.token_for("billing", "alice", None),
                method.clone(),
                path,
                body,
            )
            .await;
        assert_eq!(
            wrong.status, 401,
            "{method} {path} with a token for another application"
        );
        let allowed = api.send_as(&good, method.clone(), path, body).await;
        assert!(
            allowed.status.is_success(),
            "{method} {path}: {}",
            allowed.body
        );
    }
}

// ---------------------------------------------------------------------- tokens that are not accepted

#[tokio::test]
async fn an_expired_token_is_a_401_that_says_to_sign_in_again() {
    let (iam, api) = started().await;
    let token = with_claims(&iam, |c| c["exp"] = json!(now() - 3600));
    let reply = api
        .post_as(&token, "/api/v1/games", r#"{"mode":"SANDBOX"}"#)
        .await;
    assert_eq!(reply.header("www-authenticate"), "Bearer");
    let error = reply.expect(401);
    assert!(
        error["message"].as_str().unwrap().contains("Sign in again"),
        "{error}"
    );
}

#[tokio::test]
async fn a_token_for_another_application_is_a_401() {
    let (iam, api) = started().await;
    let reply = api
        .post_as(
            &iam.token_for("billing", "alice", None),
            "/api/v1/games",
            r#"{"mode":"SANDBOX"}"#,
        )
        .await;
    assert_eq!(reply.header("www-authenticate"), "Bearer");
    let error = reply.expect(401);
    assert!(
        error["message"]
            .as_str()
            .unwrap()
            .contains("another application"),
        "{error}"
    );
}

#[tokio::test]
async fn a_token_from_another_issuer_is_a_401() {
    let (iam, api) = started().await;
    let token = with_claims(&iam, |c| c["iss"] = json!("https://evil.example.com"));
    api.post_as(&token, "/api/v1/games", r#"{"mode":"SANDBOX"}"#)
        .await
        .expect(401);
}

#[tokio::test]
async fn a_tampered_token_is_a_401() {
    let (iam, api) = started().await;
    let token = iam.token_for(AUD, "alice", None);
    // the person changes who they are, keeping the signature
    let mut claims = payload_of(&token);
    claims["sub"] = json!("admin");
    let forged = replace_payload(&token, &claims);
    let error = api
        .post_as(&forged, "/api/v1/games", r#"{"mode":"SANDBOX"}"#)
        .await
        .expect(401);
    assert!(
        error["message"].as_str().unwrap().contains("signature"),
        "{error}"
    );
}

#[tokio::test]
async fn no_token_or_something_that_is_not_one_is_a_401() {
    let (_iam, api) = started().await;
    let reply = api.post("/api/v1/games", r#"{"mode":"SANDBOX"}"#).await;
    assert_eq!(reply.header("www-authenticate"), "Bearer");
    reply.expect(401);
    for bad in ["not-a-jwt", "a.b.c", "", "dev-alice", "Bearer"] {
        api.post_as(bad, "/api/v1/games", r#"{"mode":"SANDBOX"}"#)
            .await
            .expect(401);
    }
}

#[tokio::test]
async fn a_subject_the_database_could_not_hold_is_refused_up_front() {
    let (iam, api) = started().await;
    let token = with_claims(&iam, |c| c["sub"] = json!("x".repeat(200)));
    api.post_as(&token, "/api/v1/games", r#"{"mode":"SANDBOX"}"#)
        .await
        .expect(401);
}

// ---------------------------------------------------------------------- the IAM service cannot be reached

#[tokio::test]
async fn with_the_iam_unreachable_and_no_key_cached_the_answer_is_503_never_200() {
    let iam = FakeIam::start().await;
    let token = iam.token_for(AUD, "alice", Some("Alice"));
    // an address where nothing listens: the keys can never be fetched
    let api = api_with(&settings(&FakeIam::closed_url().await));

    let reply = api
        .post_as(&token, "/api/v1/games", r#"{"mode":"SANDBOX"}"#)
        .await;
    assert_eq!(reply.status, 503, "{}", reply.body);
    assert!(
        reply.headers.get("www-authenticate").is_none(),
        "a 503 does not tell the person to sign in again"
    );
    assert_eq!(reply.header("retry-after"), "5");
    let error = reply.expect(503);
    assert_eq!(error["status"], 503);
    let message = error["message"].as_str().unwrap();
    assert!(message.contains("not available"), "{message}");
    assert!(
        !message.contains("127.0.0.1"),
        "the detail stays in the log: {message}"
    );
    assert!(error["reasons"].is_array());

    // every game route says the same, and none lets anyone in
    for (method, path, body) in [
        (Method::GET, "/api/v1/games/x", None),
        (Method::POST, "/api/v1/matches", Some("{}")),
        (Method::GET, "/api/v1/puzzles/status", None),
    ] {
        let reply = api.send_as(&token, method.clone(), path, body).await;
        assert_eq!(reply.status, 503, "{method} {path}");
    }
    // a dev token is not a token at all here: refused as malformed without needing any key, not let in
    api.post_as("dev-alice", "/api/v1/games", r#"{"mode":"SANDBOX"}"#)
        .await
        .expect(401);

    // the board and /me without a token still work, so the page can say what is wrong
    api.get("/api/v1/health").await.expect(200);
    let me = api.get("/api/v1/me").await.expect(200);
    assert_eq!(me["authentication"], "IAM");
    assert_eq!(me["signedIn"], false);
    // with a token that cannot be checked, /me is a 503 too, not "signed out"
    api.get_as(&token, "/api/v1/me").await.expect(503);
}

#[tokio::test]
async fn once_the_keys_are_cached_an_outage_changes_nothing() {
    let (iam, api) = started().await;
    let token = iam.token_for(AUD, "alice", None);
    api.post_as(&token, "/api/v1/games", r#"{"mode":"SANDBOX"}"#)
        .await
        .expect(201);
    iam.stop();
    // local verification keeps working while the IAM service is down
    api.post_as(&token, "/api/v1/games", r#"{"mode":"SANDBOX"}"#)
        .await
        .expect(201);
    // and it still refuses what it should
    let expired = with_claims(&iam, |c| c["exp"] = json!(now() - 3600));
    api.post_as(&expired, "/api/v1/games", r#"{"mode":"SANDBOX"}"#)
        .await
        .expect(401);
}

#[tokio::test]
async fn an_iam_mode_that_was_never_wired_to_a_verifier_refuses_everyone() {
    // `Auth::for_mode` cannot build the real verifier. It must never turn IAM into "open" or into the fake.
    let mut config = config();
    config.auth = Some(AuthMode::Iam);
    let api = Api::new(ScriptedEngine::new(), &config);
    api.post_as("dev-alice", "/api/v1/games", r#"{"mode":"SANDBOX"}"#)
        .await
        .expect(503);
    api.post("/api/v1/games", r#"{"mode":"SANDBOX"}"#)
        .await
        .expect(401);
}

// ---------------------------------------------------------------------- asking the IAM service about every token

fn introspecting(iam: &FakeIam) -> IamSettings {
    IamSettings {
        introspect: IntrospectMode::Always,
        api_client_id: Some(API_CLIENT_ID.into()),
        api_client_secret: Some(API_CLIENT_SECRET.into()),
        ..settings(iam.url())
    }
}

#[tokio::test]
async fn with_live_checks_an_active_token_gets_in_and_a_revoked_one_does_not() {
    let iam = FakeIam::start().await;
    let api = api_with(&introspecting(&iam));
    let active = iam.token_for(AUD, "alice", None);
    api.post_as(&active, "/api/v1/games", r#"{"mode":"SANDBOX"}"#)
        .await
        .expect(201);
    assert_eq!(iam.introspect_requests(), 1);

    // a token the IAM service says is no longer good is refused, and says why
    let mut claims = iam.claims(AUD);
    claims["jti"] = json!("revoked-at-the-iam-service");
    iam.revoke("revoked-at-the-iam-service");
    let reply = api
        .post_as(
            &iam.token(&claims),
            "/api/v1/games",
            r#"{"mode":"SANDBOX"}"#,
        )
        .await;
    assert_eq!(reply.header("www-authenticate"), "Bearer");
    let error = reply.expect(401);
    assert!(
        error["message"]
            .as_str()
            .unwrap()
            .contains("revoked or the session has ended"),
        "{error}"
    );

    // the first person is not affected, and the repeat of an active answer is not asked again (30 seconds at most)
    api.post_as(&active, "/api/v1/games", r#"{"mode":"SANDBOX"}"#)
        .await
        .expect(201);
    assert_eq!(iam.introspect_requests(), 2);
}

#[tokio::test]
async fn a_live_check_that_finds_the_token_inactive_is_a_401_straight_away() {
    let iam = FakeIam::start().await;
    let api = api_with(&introspecting(&iam));
    let mut claims = iam.claims(AUD);
    claims["jti"] = json!("revoked-from-the-start");
    iam.revoke("revoked-from-the-start");
    api.post_as(
        &iam.token(&claims),
        "/api/v1/games",
        r#"{"mode":"SANDBOX"}"#,
    )
    .await
    .expect(401);
}

#[tokio::test]
async fn with_live_checks_the_iam_being_down_means_503_not_trust() {
    let iam = FakeIam::start().await;
    let api = api_with(&introspecting(&iam));
    let token = iam.token_for(AUD, "alice", None);
    api.post_as(&token, "/api/v1/games", r#"{"mode":"SANDBOX"}"#)
        .await
        .expect(201);
    iam.stop();
    // a different token (the first one's answer is remembered for a few seconds), keys cached: local checks pass, but the
    // live check cannot be made, and that is a refusal
    let other = iam.token_for(AUD, "bob", None);
    let reply = api
        .post_as(&other, "/api/v1/games", r#"{"mode":"SANDBOX"}"#)
        .await;
    assert_eq!(reply.status, 503, "{}", reply.body);
}

#[tokio::test]
async fn wrong_api_credentials_refuse_everybody_instead_of_admitting_everybody() {
    let iam = FakeIam::start().await;
    let mut wrong = introspecting(&iam);
    wrong.api_client_secret = Some("not-the-secret".into());
    let api = api_with(&wrong);
    api.post_as(
        &iam.token_for(AUD, "alice", None),
        "/api/v1/games",
        r#"{"mode":"SANDBOX"}"#,
    )
    .await
    .expect(503);
}

#[tokio::test]
async fn the_api_client_secret_is_sent_to_the_iam_service_and_nowhere_else() {
    let iam = FakeIam::start().await;
    let api = api_with(&introspecting(&iam));
    let token = iam.token_for(AUD, "alice", Some("Alice"));
    api.post_as(&token, "/api/v1/games", r#"{"mode":"SANDBOX"}"#)
        .await
        .expect(201);
    assert!(!iam.jwks_saw_credentials());
    // /me tells the browser nothing secret, and neither does any error
    let me = api.get_as(&token, "/api/v1/me").await;
    assert!(!me.body.contains(API_CLIENT_SECRET), "{}", me.body);
    let refused = api.get_as("garbage", "/api/v1/me").await;
    assert!(!refused.body.contains(API_CLIENT_SECRET));
    let docs = api.get("/api-docs/endpoints.json").await;
    assert!(!docs.body.contains(API_CLIENT_SECRET));
}

// ---------------------------------------------------------------------- who am I

#[tokio::test]
async fn me_shows_the_person_the_name_claim_and_how_the_board_signs_in() {
    let (iam, api) = started().await;
    let token = iam.token_for(
        AUD,
        "9b2f7c1e-0000-4000-8000-00000000000a",
        Some("Ada Lovelace"),
    );
    let me = api.get_as(&token, "/api/v1/me").await.expect(200);
    assert_eq!(me["authentication"], "IAM");
    assert_eq!(me["signedIn"], true);
    assert_eq!(me["subject"], "9b2f7c1e-0000-4000-8000-00000000000a");
    assert_eq!(me["name"], "Ada Lovelace");
    let base = iam.url();
    assert_eq!(
        me["iam"],
        json!({
            "issuer": base,
            "clientId": "chess-web",
            "scope": "openid profile chess",
            "authorizeUrl": format!("{base}/oauth2/authorize"),
            "tokenUrl": format!("{base}/oauth2/token"),
            "logoutUrl": format!("{base}/connect/logout"),
            "revokeUrl": format!("{base}/oauth2/revoke"),
        })
    );
}

#[tokio::test]
async fn me_before_signing_in_still_says_how_and_a_token_without_a_name_has_none() {
    let (iam, api) = started().await;
    let anonymous = api.get("/api/v1/me").await.expect(200);
    assert_eq!(anonymous["authentication"], "IAM");
    assert_eq!(anonymous["signedIn"], false);
    assert!(anonymous["subject"].is_null() && anonymous["name"].is_null());
    assert_eq!(anonymous["iam"]["clientId"], "chess-web");
    assert_eq!(
        anonymous["iam"]["authorizeUrl"],
        format!("{}/oauth2/authorize", iam.url())
    );

    let nameless = iam.token_for(AUD, "someone", None);
    let me = api.get_as(&nameless, "/api/v1/me").await.expect(200);
    assert_eq!(me["signedIn"], true);
    assert_eq!(me["subject"], "someone");
    assert!(me["name"].is_null());

    // a token that is sent and not good is a 401, not "signed out"
    api.get_as("garbage", "/api/v1/me").await.expect(401);
}

#[tokio::test]
async fn the_iam_block_follows_the_settings_and_is_absent_in_other_modes() {
    let iam = FakeIam::start().await;
    let mut custom = settings(&format!("{}/", iam.url()));
    custom.client_id = "board".into();
    custom.scope = "openid chess".into();
    let api = api_with(&custom);
    let me = api.get("/api/v1/me").await.expect(200);
    // a trailing slash on the setting does not double up in the addresses
    assert_eq!(me["iam"]["issuer"], iam.url());
    assert_eq!(me["iam"]["tokenUrl"], format!("{}/oauth2/token", iam.url()));
    assert_eq!(me["iam"]["clientId"], "board");
    assert_eq!(me["iam"]["scope"], "openid chess");

    let dev = {
        let mut c = config();
        c.auth = Some(AuthMode::Dev);
        Api::new(ScriptedEngine::new(), &c)
    };
    assert!(dev.get("/api/v1/me").await.expect(200).get("iam").is_none());
    let off = Api::new(ScriptedEngine::new(), &config());
    assert!(off.get("/api/v1/me").await.expect(200).get("iam").is_none());
}

#[tokio::test]
async fn the_docs_say_who_may_call_me_without_showing_its_shape() {
    let (_iam, api) = started().await;
    let doc = api.get("/api-docs/endpoints.json").await.expect(200);
    let me = doc["groups"]
        .as_array()
        .unwrap()
        .iter()
        .flat_map(|g| g["endpoints"].as_array().unwrap().iter())
        .find(|e| e["path"] == "/api/v1/me")
        .expect("/me is documented");
    assert_eq!(me["access"], "optional");
    assert!(
        !api.get("/api-docs/endpoints.json")
            .await
            .body
            .contains("authorizeUrl")
    );
}

// ---------------------------------------------------------------------- the verifier itself

#[tokio::test]
async fn the_verifier_maps_the_three_outcomes() {
    let iam = FakeIam::start().await;
    let auth = Auth::iam(&settings(iam.url()), None).unwrap();
    let principal = auth
        .verifier
        .verify(&iam.token_for(AUD, "alice", Some("Alice")))
        .await
        .unwrap();
    assert_eq!(principal.subject, "alice");
    assert_eq!(principal.name.as_deref(), Some("Alice"));
    assert!(matches!(
        auth.verifier.verify("nonsense").await,
        Err(AuthError::Invalid(_))
    ));
    let expired = with_claims(&iam, |c| c["exp"] = json!(now() - 3600));
    assert_eq!(
        auth.verifier.verify(&expired).await,
        Err(AuthError::Expired)
    );

    let down = Auth::iam(&settings(&FakeIam::closed_url().await), None).unwrap();
    let outcome = down
        .verifier
        .verify(&iam.token_for(AUD, "alice", None))
        .await;
    assert!(
        matches!(outcome, Err(AuthError::Unavailable(_))),
        "{outcome:?}"
    );
    let error = outcome.unwrap_err();
    assert!(!error.message().contains("127.0.0.1"));
}

// ---------------------------------------------------------------------- start-up refusals

fn iam_config(address: &str, public_facing: bool, issuer: Option<&str>) -> Config {
    Config {
        bind_address: address.into(),
        public_facing,
        auth: Some(AuthMode::Iam),
        iam: IamSettings {
            issuer: issuer.map(str::to_string),
            ..IamSettings::default()
        },
        ..Config::default()
    }
}

#[test]
fn iam_without_an_issuer_is_refused_with_a_message_that_names_the_setting() {
    for (address, public) in [
        ("127.0.0.1", false),
        ("0.0.0.0", false),
        ("127.0.0.1", true),
    ] {
        let refused = iam_config(address, public, None)
            .resolve_auth()
            .unwrap_err();
        assert!(
            refused.contains("CHESS_IAM_ISSUER") && refused.contains("CHESS_AUTH=iam"),
            "{refused}"
        );
    }
}

#[test]
fn live_checks_without_the_api_client_are_refused() {
    let mut config = iam_config("127.0.0.1", false, Some("https://login.example.com"));
    config.iam.introspect = IntrospectMode::Always;
    let refused = config.resolve_auth().unwrap_err();
    assert!(
        refused.contains("CHESS_IAM_API_CLIENT_ID")
            && refused.contains("CHESS_IAM_API_CLIENT_SECRET")
            && refused.contains("always"),
        "{refused}"
    );
    // only half of the pair is no better
    config.iam.api_client_id = Some("chess-api".into());
    assert!(config.resolve_auth().unwrap_err().contains("go together"));
    config.iam.api_client_id = None;
    config.iam.api_client_secret = Some("s3cret".into());
    let refused = config.resolve_auth().unwrap_err();
    assert!(refused.contains("go together"), "{refused}");
    assert!(!refused.contains("s3cret"));
    // both is fine
    config.iam.api_client_id = Some("chess-api".into());
    assert_eq!(config.resolve_auth(), Ok(AuthMode::Iam));
    // the credentials without live checks are fine too (they are for the authorization calls)
    config.iam.introspect = IntrospectMode::Off;
    assert_eq!(config.resolve_auth(), Ok(AuthMode::Iam));
}

#[test]
fn a_public_server_needs_an_https_issuer() {
    for issuer in [
        "http://login.example.com",
        "http://localhost:9000",
        "http://127.0.0.1:9000",
    ] {
        // behind a proxy that makes it public, and listening on a public address
        for (address, public) in [("127.0.0.1", true), ("0.0.0.0", false)] {
            let refused = iam_config(address, public, Some(issuer))
                .resolve_auth()
                .unwrap_err();
            assert!(
                refused.contains("https") && refused.contains(issuer),
                "{address} public={public} {issuer}: {refused}"
            );
        }
    }
    for (address, public) in [("127.0.0.1", true), ("0.0.0.0", false), ("0.0.0.0", true)] {
        assert_eq!(
            iam_config(address, public, Some("https://login.example.com")).resolve_auth(),
            Ok(AuthMode::Iam),
            "{address} public={public}"
        );
    }
}

#[test]
fn on_this_machine_alone_a_localhost_issuer_is_fine() {
    for issuer in [
        "http://localhost:9000",
        "http://127.0.0.1:9000/",
        "https://login.example.com",
    ] {
        assert_eq!(
            iam_config("127.0.0.1", false, Some(issuer)).resolve_auth(),
            Ok(AuthMode::Iam),
            "{issuer}"
        );
    }
}

#[test]
fn an_issuer_that_is_not_an_address_is_refused_at_start_up() {
    for issuer in ["login.example.com", "ftp://login.example.com", "https://"] {
        let refused = iam_config("127.0.0.1", false, Some(issuer))
            .resolve_auth()
            .unwrap_err();
        assert!(refused.contains("CHESS_IAM_"), "{issuer}: {refused}");
    }
    // plain http to another machine is refused even on a private bind (it still crosses a network)
    assert!(
        iam_config("127.0.0.1", false, Some("http://login.example.com"))
            .resolve_auth()
            .is_err()
    );
}

#[test]
fn the_other_refusals_still_stand() {
    let public_dev = Config {
        bind_address: "127.0.0.1".into(),
        public_facing: true,
        auth: Some(AuthMode::Dev),
        iam: settings("https://login.example.com"),
        ..Config::default()
    };
    let refused = public_dev.resolve_auth().unwrap_err();
    assert!(refused.contains("anyone sign in as anyone"), "{refused}");
    let unset = Config {
        bind_address: "0.0.0.0".into(),
        auth: None,
        iam: settings("https://login.example.com"),
        ..Config::default()
    };
    assert!(unset.resolve_auth().unwrap_err().contains("CHESS_AUTH"));
}

#[test]
fn start_up_messages_never_contain_the_secret() {
    let mut config = iam_config("0.0.0.0", false, Some("http://login.example.com"));
    config.iam.api_client_id = Some("chess-api".into());
    config.iam.api_client_secret = Some("hunter2".into());
    let refused = config.resolve_auth().unwrap_err();
    assert!(!refused.contains("hunter2"), "{refused}");
    assert!(!format!("{config:?}").contains("hunter2"));
}

#[tokio::test]
async fn the_server_builds_the_real_sign_in_only_from_usable_settings() {
    assert!(
        Auth::iam(&IamSettings::default(), None)
            .err()
            .unwrap()
            .contains("CHESS_IAM_ISSUER")
    );
    assert!(Auth::iam(&settings("https://login.example.com"), None).is_ok());
}
