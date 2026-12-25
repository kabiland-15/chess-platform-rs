//! Sign-in. People sign in with the separate IAM service and send its token; this service only checks it and keeps
//! each game private to the person who made it. Run here with the fake `dev` verifier, and a stand-in for the real one.

mod common;

use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use axum::http::Method;
use chess_server::auth::{Auth, AuthError, Principal, TokenVerifier};
use chess_server::config::AuthMode;
use common::{Api, START, ScriptedEngine, config, id_of};
use serde_json::{Value, json};

fn signed_in_api() -> (Api, Arc<ScriptedEngine>) {
    let engine = ScriptedEngine::new();
    let mut config = config();
    config.auth = Some(AuthMode::Dev);
    (Api::new(engine.clone(), &config), engine)
}

/// Every game route, as (method, path, body).
fn game_routes(id: &str) -> Vec<(Method, String, Option<&'static str>)> {
    vec![
        (
            Method::POST,
            "/api/v1/games".into(),
            Some(r#"{"mode":"SANDBOX"}"#),
        ),
        (Method::GET, format!("/api/v1/games/{id}"), None),
        (
            Method::POST,
            format!("/api/v1/games/{id}/moves"),
            Some(r#"{"uci":"e2e4"}"#),
        ),
        (
            Method::POST,
            format!("/api/v1/games/{id}/setup"),
            Some(r#"{"pieces":[],"sideToMove":"WHITE"}"#),
        ),
        (
            Method::POST,
            format!("/api/v1/games/{id}/engine-move"),
            None,
        ),
        (
            Method::POST,
            format!("/api/v1/games/{id}/analysis"),
            Some("{}"),
        ),
        (Method::POST, format!("/api/v1/games/{id}/resign"), None),
        (Method::POST, format!("/api/v1/games/{id}/undo"), None),
    ]
}

// ---------------------------------------------------------------------- the token is required

#[tokio::test]
async fn every_game_route_needs_a_token() {
    let (api, _engine) = signed_in_api();
    for (method, path, body) in game_routes("anything") {
        let reply = api.send(method.clone(), &path, body).await;
        assert_eq!(
            reply.header("www-authenticate"),
            "Bearer",
            "{method} {path}"
        );
        let error = reply.expect(401);
        assert_eq!(error["status"], 401, "{method} {path}");
        assert!(
            error["message"]
                .as_str()
                .unwrap()
                .contains("Authorization: Bearer"),
            "{method} {path}"
        );
        assert!(error["reasons"].is_array());
    }
}

#[tokio::test]
async fn a_token_that_is_not_accepted_is_a_401_that_says_so() {
    let (api, _engine) = signed_in_api();
    for bad in ["alice", "dev-", "dev-has space", "Bearer", "dev-slash/x"] {
        let error = api
            .post_as(bad, "/api/v1/games", r#"{"mode":"SANDBOX"}"#)
            .await
            .expect(401);
        assert!(
            error["message"].as_str().unwrap().contains("not accepted"),
            "{bad}: {error}"
        );
    }
    // not a bearer header at all
    let basic = api
        .send_with(
            Method::GET,
            "/api/v1/games/x",
            None,
            &[("authorization", "Basic dev-alice")],
        )
        .await;
    assert_eq!(basic.status, 401);
}

#[tokio::test]
async fn a_good_token_gets_in() {
    let (api, _engine) = signed_in_api();
    let game = api
        .post_as("dev-alice", "/api/v1/games", r#"{"mode":"SANDBOX"}"#)
        .await
        .expect(201);
    assert_eq!(game["mode"], "SANDBOX");
}

#[tokio::test]
async fn health_the_board_and_the_docs_stay_open() {
    let (api, _engine) = signed_in_api();
    api.get("/api/v1/health").await.expect(200);
    assert_eq!(api.get("/").await.status, 200);
    assert_eq!(api.get("/app.js").await.status, 200);
    api.get("/api-docs/endpoints.json").await.expect(200);
    assert_eq!(api.get("/api-docs").await.status, 200);
}

#[tokio::test]
async fn with_sign_in_off_nothing_needs_a_token_and_a_token_is_ignored() {
    let engine = ScriptedEngine::new();
    let api = Api::new(engine, &config());
    api.create_sandbox(None).await;
    // a token that would be refused with sign-in on does nothing when it is off
    api.post_as("not-even-valid", "/api/v1/games", r#"{"mode":"SANDBOX"}"#)
        .await
        .expect(201);
}

// ---------------------------------------------------------------------- who am I

#[tokio::test]
async fn me_says_how_sign_in_works_and_who_you_are() {
    let (api, _engine) = signed_in_api();
    let anonymous = api.get("/api/v1/me").await.expect(200);
    assert_eq!(anonymous["authentication"], "DEV");
    assert_eq!(anonymous["signedIn"], false);
    assert!(anonymous["subject"].is_null());

    let alice = api.get_as("dev-alice", "/api/v1/me").await.expect(200);
    assert_eq!(alice["signedIn"], true);
    assert_eq!(alice["subject"], "alice");
    assert_eq!(alice["name"], "alice");

    // a token that is sent and not accepted is an error, not "signed out"
    api.get_as("nonsense", "/api/v1/me").await.expect(401);
}

#[tokio::test]
async fn me_with_sign_in_off_says_so() {
    let me = Api::new(ScriptedEngine::new(), &config())
        .get("/api/v1/me")
        .await
        .expect(200);
    assert_eq!(me["authentication"], "OFF");
    assert_eq!(me["signedIn"], false);
    assert!(me["signInUrl"].is_null());
}

#[tokio::test]
async fn me_tells_the_board_where_to_send_people_who_are_not_signed_in() {
    let mut config = config();
    config.auth = Some(AuthMode::Dev);
    config.sign_in_url = Some("https://accounts.example/sign-in".into());
    let api = Api::new(ScriptedEngine::new(), &config);
    assert_eq!(
        api.get("/api/v1/me").await.expect(200)["signInUrl"],
        "https://accounts.example/sign-in"
    );
}

// ---------------------------------------------------------------------- a game belongs to its creator

#[tokio::test]
async fn nobody_else_can_see_or_change_your_game() {
    let (api, _engine) = signed_in_api();
    let id = id_of(
        &api.post_as(
            "dev-alice",
            "/api/v1/games",
            &json!({"mode": "SANDBOX", "fen": START}).to_string(),
        )
        .await
        .expect(201),
    );

    // alice can use it
    api.get_as("dev-alice", &format!("/api/v1/games/{id}"))
        .await
        .expect(200);
    api.post_as(
        "dev-alice",
        &format!("/api/v1/games/{id}/moves"),
        r#"{"uci":"e2e4"}"#,
    )
    .await
    .expect(200);

    // bob is told it does not exist, on every route, exactly as for a game that really does not exist
    for (method, path, body) in game_routes(&id).into_iter().skip(1) {
        let reply = api.send_as("dev-bob", method.clone(), &path, body).await;
        let error = reply.expect(404);
        assert_eq!(error["status"], 404, "{method} {path}");
        assert!(
            error["message"]
                .as_str()
                .unwrap()
                .starts_with("There is no game with id"),
            "{method} {path}"
        );
    }

    // and nothing bob tried changed it
    let game = api
        .get_as("dev-alice", &format!("/api/v1/games/{id}"))
        .await
        .expect(200);
    assert_eq!(game["history"].as_array().unwrap().len(), 1);
    assert!(game["result"].is_null());
}

#[tokio::test]
async fn two_people_play_at_the_same_time_without_seeing_each_other() {
    let (api, _engine) = signed_in_api();
    let alice = id_of(
        &api.post_as(
            "dev-alice",
            "/api/v1/games",
            r#"{"mode":"PLAY","humanColor":"WHITE","skillLevel":3}"#,
        )
        .await
        .expect(201),
    );
    let bob = id_of(
        &api.post_as(
            "dev-bob",
            "/api/v1/games",
            r#"{"mode":"PLAY","humanColor":"BLACK","skillLevel":9}"#,
        )
        .await
        .expect(201),
    );
    assert_ne!(alice, bob);

    api.post_as(
        "dev-alice",
        &format!("/api/v1/games/{alice}/moves"),
        r#"{"uci":"e2e4"}"#,
    )
    .await
    .expect(200);
    api.post_as(
        "dev-bob",
        &format!("/api/v1/games/{bob}/moves"),
        r#"{"uci":"e7e5"}"#,
    )
    .await
    .expect(200);

    let a = api
        .get_as("dev-alice", &format!("/api/v1/games/{alice}"))
        .await
        .expect(200);
    let b = api
        .get_as("dev-bob", &format!("/api/v1/games/{bob}"))
        .await
        .expect(200);
    assert_eq!(a["humanColor"], "WHITE");
    assert_eq!(b["humanColor"], "BLACK");
    assert_eq!(a["skillLevel"], 3);
    assert_eq!(b["skillLevel"], 9);
    api.get_as("dev-alice", &format!("/api/v1/games/{bob}"))
        .await
        .expect(404);
    api.get_as("dev-bob", &format!("/api/v1/games/{alice}"))
        .await
        .expect(404);
}

#[tokio::test]
async fn ownership_is_exact_a_similar_name_does_not_get_in() {
    let (api, _engine) = signed_in_api();
    let id = id_of(
        &api.post_as("dev-alice", "/api/v1/games", r#"{"mode":"SANDBOX"}"#)
            .await
            .expect(201),
    );
    api.get_as("dev-alice", &format!("/api/v1/games/{id}"))
        .await
        .expect(200);
    for lookalike in ["dev-alice2", "dev-Alice", "dev-alic", "dev-alice."] {
        api.get_as(lookalike, &format!("/api/v1/games/{id}"))
            .await
            .expect(404);
    }
}

#[tokio::test]
async fn the_background_review_works_for_a_signed_in_person() {
    let engine = ScriptedEngine::new();
    let mut config = config();
    config.auth = Some(AuthMode::Dev);
    config.review.enabled = true;
    let api = Api::new(engine, &config);
    let id = id_of(
        &api.post_as(
            "dev-alice",
            "/api/v1/games",
            &json!({"mode": "SANDBOX", "fen": START}).to_string(),
        )
        .await
        .expect(201),
    );
    api.post_as(
        "dev-alice",
        &format!("/api/v1/games/{id}/moves"),
        r#"{"uci":"e2e4"}"#,
    )
    .await
    .expect(200);
    let mut game = serde_json::Value::Null;
    for _ in 0..500 {
        game = api
            .get_as("dev-alice", &format!("/api/v1/games/{id}"))
            .await
            .expect(200);
        if game["review"]["running"] == json!(false) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(game["review"]["analysed"], 2);
    assert!(!game["history"][0]["classification"].is_null());
}

// ---------------------------------------------------------------------- CORS and the docs

#[tokio::test]
async fn a_browser_may_send_the_authorization_header() {
    let (api, _engine) = signed_in_api();
    let preflight = api
        .send_with(
            Method::OPTIONS,
            "/api/v1/games",
            None,
            &[
                ("origin", "http://localhost:5173"),
                ("access-control-request-method", "POST"),
                (
                    "access-control-request-headers",
                    "authorization,content-type",
                ),
            ],
        )
        .await;
    assert_eq!(preflight.status, 200);
    let allowed = preflight
        .header("access-control-allow-headers")
        .to_lowercase();
    assert!(allowed.contains("authorization"), "{allowed}");
}

/// The reference's endpoints by path and method.
fn documented(doc: &serde_json::Value, method: &str, path: &str) -> serde_json::Value {
    doc["groups"]
        .as_array()
        .unwrap()
        .iter()
        .flat_map(|g| g["endpoints"].as_array().unwrap().iter())
        .find(|e| e["path"] == path && e["method"] == method)
        .unwrap_or_else(|| panic!("{method} {path} is documented"))
        .clone()
}

#[tokio::test]
async fn the_docs_say_which_calls_need_a_token() {
    let (api, _engine) = signed_in_api();
    let doc = api.get("/api-docs/endpoints.json").await.expect(200);
    assert_eq!(
        documented(&doc, "POST", "/api/v1/games")["access"],
        "signed-in"
    );
    assert_eq!(documented(&doc, "GET", "/api/v1/me")["access"], "optional");
    assert_eq!(documented(&doc, "GET", "/api/v1/health")["access"], "open");
    assert!(doc["signIn"].as_str().unwrap().contains("Bearer"));
}

// ---------------------------------------------------------------------- the real verifier will look like this

/// Stands in for the IAM service's verifier: knows two tokens and an expired one.
struct StandIn;

#[async_trait]
impl TokenVerifier for StandIn {
    async fn verify(&self, token: &str) -> Result<Principal, AuthError> {
        match token {
            "carol-token" => Ok(Principal {
                subject: "u-1001".into(),
                name: Some("Carol".into()),
            }),
            "no-name-token" => Ok(Principal {
                subject: "u-1002".into(),
                name: None,
            }),
            "carol-old-token" => Err(AuthError::Expired),
            _ => Err(AuthError::Invalid("unknown token.".into())),
        }
    }
}

fn stand_in_api() -> Api {
    let config = config();
    let auth = Auth {
        mode: AuthMode::Dev,
        verifier: Arc::new(StandIn),
        sign_in_url: None,
        iam: None,
    };
    Api::with_auth(ScriptedEngine::new(), &config, auth)
}

#[tokio::test]
async fn any_verifier_plugs_in_and_the_subject_it_returns_owns_the_games() {
    let api = stand_in_api();
    let id = id_of(
        &api.post_as("carol-token", "/api/v1/games", r#"{"mode":"SANDBOX"}"#)
            .await
            .expect(201),
    );
    api.get_as("carol-token", &format!("/api/v1/games/{id}"))
        .await
        .expect(200);
    api.get_as("no-name-token", &format!("/api/v1/games/{id}"))
        .await
        .expect(404);
    let me = api.get_as("carol-token", "/api/v1/me").await.expect(200);
    assert_eq!(me["subject"], "u-1001");
    assert_eq!(me["name"], "Carol");
    assert!(api.get_as("no-name-token", "/api/v1/me").await.expect(200)["name"].is_null());
}

#[tokio::test]
async fn an_expired_token_is_a_401_that_says_to_sign_in_again() {
    let api = stand_in_api();
    let error = api
        .post_as("carol-old-token", "/api/v1/games", r#"{"mode":"SANDBOX"}"#)
        .await
        .expect(401);
    assert!(
        error["message"].as_str().unwrap().contains("expired"),
        "{error}"
    );
    assert!(
        error["message"].as_str().unwrap().contains("Sign in again"),
        "{error}"
    );
}

// ---------------------------------------------------------------------- settings

fn settings_of(reply: Value) -> Value {
    reply["settings"].clone()
}

#[tokio::test]
async fn settings_need_a_person_but_the_list_of_choices_does_not() {
    let (api, _engine) = signed_in_api();
    api.get("/api/v1/settings/options").await.expect(200);
    assert_eq!(api.get("/api/v1/settings").await.status, 401);
    assert_eq!(
        api.send(Method::PUT, "/api/v1/settings", Some("{}"))
            .await
            .status,
        401
    );
}

#[tokio::test]
async fn a_new_person_has_the_defaults_and_each_person_has_their_own() {
    let (api, _engine) = signed_in_api();
    let fresh = api
        .get_as("dev-alice", "/api/v1/settings")
        .await
        .expect(200);
    assert_eq!(fresh["saved"], false);
    assert_eq!(fresh["updatedAt"], Value::Null);
    assert_eq!(fresh["settings"]["board"]["theme"], "classic");
    assert_eq!(fresh["settings"]["pieces"]["set"], "modern");
    assert_eq!(fresh["settings"]["movement"]["speed"], "normal");
    assert_eq!(fresh["settings"]["onBoard"]["coordinates"], true);

    let saved = api
        .send_as(
            "dev-alice",
            Method::PUT,
            "/api/v1/settings",
            Some(r#"{"pieces":{"set":"gilded","tilt":false},"board":{"room":"velvet"}}"#),
        )
        .await
        .expect(200);
    assert_eq!(saved["saved"], true);
    assert!(saved["updatedAt"].is_string());
    assert_eq!(saved["settings"]["pieces"]["set"], "gilded");
    assert_eq!(saved["settings"]["pieces"]["tilt"], false);
    assert_eq!(saved["settings"]["board"]["room"], "velvet");

    // a second request names something else: the first choices stay
    let again = api
        .send_as(
            "dev-alice",
            Method::PUT,
            "/api/v1/settings",
            Some(r#"{"movement":{"speed":"slow"}}"#),
        )
        .await
        .expect(200);
    assert_eq!(again["settings"]["pieces"]["set"], "gilded");
    assert_eq!(again["settings"]["movement"]["speed"], "slow");
    assert_eq!(
        settings_of(
            api.get_as("dev-alice", "/api/v1/settings")
                .await
                .expect(200)
        ),
        again["settings"]
    );

    // another person is not affected
    let bob = api.get_as("dev-bob", "/api/v1/settings").await.expect(200);
    assert_eq!(bob["saved"], false);
    assert_eq!(bob["settings"]["pieces"]["set"], "modern");
}

#[tokio::test]
async fn a_bad_save_says_what_is_wrong_and_changes_nothing() {
    let (api, _engine) = signed_in_api();
    api.send_as(
        "dev-alice",
        Method::PUT,
        "/api/v1/settings",
        Some(r#"{"board":{"theme":"slate"}}"#),
    )
    .await
    .expect(200);
    let refused = api
        .send_as(
            "dev-alice",
            Method::PUT,
            "/api/v1/settings",
            Some(r#"{"board":{"theme":"purple"},"pieces":{"tilt":"yes"},"sound":{}}"#),
        )
        .await;
    assert_eq!(refused.status, 400);
    let body: Value = serde_json::from_str(&refused.body).unwrap();
    assert_eq!(body["reasons"].as_array().unwrap().len(), 3, "{body}");
    // nothing was applied, not even the part that was fine
    let now = api
        .get_as("dev-alice", "/api/v1/settings")
        .await
        .expect(200);
    assert_eq!(now["settings"]["board"]["theme"], "slate");
    assert_eq!(now["settings"]["pieces"]["tilt"], true);
    // not JSON, and not an object
    assert_eq!(
        api.send_as("dev-alice", Method::PUT, "/api/v1/settings", Some("nope"))
            .await
            .status,
        400
    );
    assert_eq!(
        api.send_as("dev-alice", Method::PUT, "/api/v1/settings", Some("[1]"))
            .await
            .status,
        400
    );
}

#[tokio::test]
async fn both_ways_of_moving_cannot_be_turned_off_even_one_save_at_a_time() {
    let (api, _engine) = signed_in_api();
    api.send_as(
        "dev-alice",
        Method::PUT,
        "/api/v1/settings",
        Some(r#"{"movement":{"dragToMove":false}}"#),
    )
    .await
    .expect(200);
    let refused = api
        .send_as(
            "dev-alice",
            Method::PUT,
            "/api/v1/settings",
            Some(r#"{"movement":{"clickToMove":false}}"#),
        )
        .await;
    assert_eq!(refused.status, 400, "{}", refused.body);
    let now = api
        .get_as("dev-alice", "/api/v1/settings")
        .await
        .expect(200);
    assert_eq!(now["settings"]["movement"]["clickToMove"], true);
}

#[tokio::test]
async fn with_sign_in_off_settings_say_they_have_nobody_to_belong_to() {
    let off = Api::new(ScriptedEngine::new(), &config());
    off.get("/api/v1/settings/options").await.expect(200);
    assert_eq!(off.get("/api/v1/settings").await.status, 409);
}
