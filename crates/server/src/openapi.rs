//! The API reference: a page of our own at `/api-docs`, fed by `/api-docs/endpoints.json`.
//!
//! The endpoints are still described next to their handlers (with `utoipa`), so the text cannot drift away from the
//! code. What is *published* is only the part a person needs to call them: what each endpoint is for, who may call it,
//! its path and query parameters, and the status codes it answers with. The shapes of the request and response bodies
//! (the schemas) are never published, and neither is a machine-readable OpenAPI document.

use std::sync::OnceLock;

use axum::Router;
use axum::http::header::{CACHE_CONTROL, CONTENT_TYPE};
use axum::response::{Html, IntoResponse, Response};
use axum::routing::get;
use serde_json::{Value, json};
use utoipa::openapi::security::{HttpAuthScheme, HttpBuilder, SecurityScheme};
use utoipa::{Modify, OpenApi};

use crate::dto::{
    AnalysisRequest, CastlingDto, ColorDto, CreateGameRequest, DatabaseHealth, EngineHealth,
    ErrorBody, GameModeDto, GameView, HealthView, HistoryEntry, LineView, MeView,
    MoveEvaluationView, MoveRequest, OutcomeDto, PieceDto, PositionEvalView, ResultView,
    ReviewView, ScoreView, SetupRequest, TerminationDto,
};
use crate::match_dto::{
    ClocksView, CreateMatchRequest, MatchColorDto, MatchStatusDto, MatchView, SeatView, TicketView,
    TimeControlRequest, TimeControlView,
};
use crate::puzzle_dto::{
    AttemptRequest, AttemptView, GiveUpView, PuzzleKindDto, PuzzleListItem, PuzzleListView,
    PuzzleStatusDto, PuzzleStatusView, PuzzleView, RevealView, SourceView,
};
use crate::{
    coach_plan_routes, coach_routes, live, match_routes, puzzle_routes, routes, settings_routes,
};

#[derive(OpenApi)]
#[openapi(
    info(
        title = "Chess platform API",
        version = env!("CARGO_PKG_VERSION"),
        description = "Play against Stockfish, play a friend, set up and analyse positions, and solve puzzles from your own games."
    ),
    paths(
        routes::create,
        routes::get_game,
        routes::play_move,
        routes::setup,
        routes::engine_move,
        routes::analyse,
        routes::resign,
        routes::undo,
        routes::health,
        routes::me,
        match_routes::create_match,
        match_routes::join_match,
        match_routes::get_match,
        match_routes::match_ticket,
        match_routes::review_match,
        live::live,
        puzzle_routes::status,
        puzzle_routes::list,
        puzzle_routes::next,
        puzzle_routes::get_puzzle,
        puzzle_routes::attempt,
        puzzle_routes::give_up,
        settings_routes::options,
        settings_routes::get_settings,
        settings_routes::put_settings,
        coach_routes::status,
        coach_routes::game,
        coach_routes::findings,
        coach_routes::lesson_of_game,
        coach_routes::lessons,
        coach_routes::categories,
        coach_routes::weaknesses,
        coach_routes::weakness,
        coach_routes::style,
        coach_routes::metrics,
        coach_routes::overview,
        coach_routes::import,
        coach_plan_routes::current,
        coach_plan_routes::done,
        coach_plan_routes::skip,
        coach_routes::imports,
        coach_routes::delete_import,
    ),
    components(schemas(
        GameView, HistoryEntry, MoveEvaluationView, LineView, ScoreView, ResultView, ReviewView, PositionEvalView,
        MeView, crate::auth::IamBrowser, ErrorBody, ColorDto, GameModeDto, OutcomeDto, TerminationDto, CreateGameRequest, MoveRequest, SetupRequest,
        PieceDto, CastlingDto, AnalysisRequest, HealthView, EngineHealth, DatabaseHealth,
        MatchView, MatchStatusDto, TimeControlView, SeatView, ClocksView, TicketView, CreateMatchRequest,
        TimeControlRequest, MatchColorDto, PuzzleView, PuzzleKindDto, PuzzleStatusDto, SourceView, RevealView,
        AttemptRequest, AttemptView, GiveUpView, PuzzleListItem, PuzzleListView, PuzzleStatusView,
        coach_routes::ImportRequest,
    )),
    modifiers(&BearerScheme),
    tags(
        (name = "Games", description = "Create and play games, set up positions, ask for engine moves and analysis. When the server runs with sign-in on, every call needs 'Authorization: Bearer <token>' and a game belongs to the person who created it."),
        (name = "Matches", description = "Two signed-in people play each other, with or without a clock. Making, joining, looking and getting a ticket are plain HTTP calls. Everything during the match (moves, resigning, draw offers) goes over the WebSocket described under GET /matches/{id}/live. The server keeps the clocks. Needs sign-in."),
        (name = "Puzzles", description = "Puzzles made once a day from your own games: the position before a move where you gave something away (an inaccuracy, a mistake, a blunder, or a missed forced mate). Find a better move. The answer is checked here and only shown once you solve it or give up. Needs sign-in."),
        (name = "Settings", description = "How the board looks and behaves for you: the board and the room around it, the pieces, what is drawn on the board, and how pieces move. Kept with your account, so every browser you sign in on looks the same. Needs sign-in, except the list of what can be chosen."),
        (name = "Coach", description = "What the coach has made of your finished games. A separate worker process (`chess-server worker`) looks at each finished game of the last 30 days once, evaluates every position, and keeps the result; these calls only read it. Needs sign-in."),
        (name = "Account", description = "Who is signed in."),
        (name = "Health", description = "Is the engine alive?")
    )
)]
pub struct ApiDoc;

/// Declares the bearer token every game call needs when sign-in is on.
struct BearerScheme;

impl Modify for BearerScheme {
    fn modify(&self, openapi: &mut utoipa::openapi::OpenApi) {
        let components = openapi.components.get_or_insert_with(Default::default);
        components.add_security_scheme(
            "bearer",
            SecurityScheme::Http(
                HttpBuilder::new()
                    .scheme(HttpAuthScheme::Bearer)
                    .description(Some("The token from the sign-in service. Needed only when the server runs with sign-in on."))
                    .build(),
            ),
        );
    }
}

// ---------------------------------------------------------------------- what is published

/// The order endpoints are shown in. Anything not listed comes after, in path order.
const ORDER: &[(&str, &str)] = &[
    ("post", "/api/v1/games"),
    ("get", "/api/v1/games/{id}"),
    ("post", "/api/v1/games/{id}/moves"),
    ("post", "/api/v1/games/{id}/engine-move"),
    ("post", "/api/v1/games/{id}/analysis"),
    ("post", "/api/v1/games/{id}/setup"),
    ("post", "/api/v1/games/{id}/undo"),
    ("post", "/api/v1/games/{id}/resign"),
    ("post", "/api/v1/matches"),
    ("post", "/api/v1/matches/{id}/join"),
    ("get", "/api/v1/matches/{id}"),
    ("post", "/api/v1/matches/{id}/ticket"),
    ("get", "/api/v1/matches/{id}/live"),
    ("post", "/api/v1/matches/{id}/review"),
    ("get", "/api/v1/puzzles/status"),
    ("get", "/api/v1/puzzles"),
    ("get", "/api/v1/puzzles/next"),
    ("get", "/api/v1/puzzles/{id}"),
    ("post", "/api/v1/puzzles/{id}/attempt"),
    ("post", "/api/v1/puzzles/{id}/give-up"),
    ("get", "/api/v1/settings"),
    ("put", "/api/v1/settings"),
    ("get", "/api/v1/settings/options"),
    ("get", "/api/v1/coach/status"),
    ("get", "/api/v1/coach/games/{kind}/{id}"),
    ("get", "/api/v1/coach/games/{kind}/{id}/findings"),
    ("get", "/api/v1/coach/games/{kind}/{id}/lesson"),
    ("get", "/api/v1/coach/lessons"),
    ("get", "/api/v1/coach/categories"),
    ("get", "/api/v1/coach/weaknesses"),
    ("get", "/api/v1/coach/weaknesses/{category}"),
    ("get", "/api/v1/coach/style"),
    ("get", "/api/v1/coach/metrics"),
    ("get", "/api/v1/coach/overview"),
    ("get", "/api/v1/coach/plan"),
    ("post", "/api/v1/coach/plan/items/{id}/done"),
    ("post", "/api/v1/coach/plan/items/{id}/skip"),
    ("get", "/api/v1/coach/imports"),
    ("post", "/api/v1/coach/imports"),
    ("delete", "/api/v1/coach/imports/{id}"),
    ("get", "/api/v1/me"),
    ("get", "/api/v1/health"),
];

/// What a status code means when the endpoint did not say.
fn plain_status(code: &str) -> &'static str {
    match code {
        "200" => "Done.",
        "201" => "Created.",
        "101" => "Switching to a WebSocket.",
        _ => "",
    }
}

/// `"string"`, `"integer"` and so on, from a schema that may say `["string", "null"]`. Empty when it is not a plain type.
fn plain_type(schema: &Value) -> String {
    let named = |v: &Value| v.as_str().filter(|t| *t != "null").map(str::to_string);
    match schema.get("type") {
        Some(Value::String(_)) => named(&schema["type"]).unwrap_or_default(),
        Some(Value::Array(types)) => types.iter().find_map(named).unwrap_or_default(),
        _ => String::new(),
    }
}

/// The reference as the page reads it. Built from the annotated handlers, with every schema left out.
fn build() -> Value {
    let doc = serde_json::to_value(ApiDoc::openapi()).expect("the API description is plain data");
    let empty = serde_json::Map::new();
    let paths = doc["paths"].as_object().unwrap_or(&empty);

    let mut endpoints: Vec<(usize, String, Value)> = Vec::new();
    for (path, item) in paths {
        for (method, op) in item.as_object().unwrap_or(&empty) {
            let rank = ORDER
                .iter()
                .position(|(m, p)| m == method && p == path)
                .unwrap_or(ORDER.len());
            let params: Vec<Value> = op["parameters"]
                .as_array()
                .map(|all| {
                    all.iter()
                        .map(|p| {
                            json!({
                                "name": p["name"],
                                "in": p["in"],
                                "required": p["required"].as_bool().unwrap_or(false),
                                "type": plain_type(&p["schema"]),
                                "text": p["description"].as_str().unwrap_or(""),
                            })
                        })
                        .collect()
                })
                .unwrap_or_default();
            let mut answers: Vec<(String, Value)> = op["responses"]
                .as_object()
                .map(|r| {
                    r.iter()
                        .map(|(code, r)| {
                            let said = r["description"].as_str().unwrap_or("").trim();
                            let text = if said.is_empty() {
                                plain_status(code)
                            } else {
                                said
                            };
                            (code.clone(), json!({ "status": code, "text": text }))
                        })
                        .collect()
                })
                .unwrap_or_default();
            answers.sort_by(|a, b| a.0.cmp(&b.0));

            // No `security` at all: open to everyone. An empty requirement next to the bearer one: a token is optional.
            let security = op["security"].as_array();
            let open_alternative = security.is_some_and(|s| {
                s.iter()
                    .any(|r| r.as_object().is_some_and(|o| o.is_empty()))
            });
            let access = match security {
                None => "open",
                Some(_) if open_alternative => "optional",
                Some(_) => "signed-in",
            };
            endpoints.push((
                rank,
                format!("{path} {method}"),
                json!({
                    "group": op["tags"][0],
                    "method": method.to_uppercase(),
                    "path": path,
                    "summary": op["summary"].as_str().unwrap_or(""),
                    "text": op["description"].as_str().unwrap_or(""),
                    "access": access,
                    "params": params,
                    "sendsBody": op.get("requestBody").is_some(),
                    "answers": answers.into_iter().map(|(_, v)| v).collect::<Vec<_>>(),
                }),
            ));
        }
    }
    endpoints.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));

    let groups: Vec<Value> = doc["tags"]
        .as_array()
        .map(|tags| {
            tags.iter()
                .map(|tag| {
                    let name = tag["name"].as_str().unwrap_or("");
                    let list: Vec<&Value> = endpoints.iter().map(|e| &e.2).filter(|e| e["group"] == name).collect();
                    json!({ "name": name, "text": tag["description"].as_str().unwrap_or(""), "endpoints": list })
                })
                .filter(|g| !g["endpoints"].as_array().is_some_and(Vec::is_empty))
                .collect()
        })
        .unwrap_or_default();

    json!({
        "title": doc["info"]["title"],
        "version": doc["info"]["version"],
        "intro": doc["info"]["description"],
        "base": "/api/v1",
        "signIn": "Calls marked 'Signed in' need the header Authorization: Bearer <token>, with the token from the sign-in service. \
                   When the server runs with sign-in off, no token is needed and a token that is sent is ignored.",
        "errors": "Everything is JSON. When a call is refused, the answer is a JSON object with a plain message that says what \
                   went wrong, and sometimes a short list of reasons or the moves that would have been legal.",
        "groups": groups,
    })
}

/// The reference, built once.
pub fn reference() -> &'static Value {
    static REFERENCE: OnceLock<Value> = OnceLock::new();
    REFERENCE.get_or_init(build)
}

const PAGE: &str = include_str!("../assets/api-docs.html");

fn no_store(response: impl IntoResponse) -> Response {
    let mut response = response.into_response();
    response.headers_mut().insert(
        CACHE_CONTROL,
        "no-store".parse().expect("a plain header value"),
    );
    response
}

/// `/api-docs` (the page) and `/api-docs/endpoints.json` (what it shows). Both are open.
pub fn docs() -> Router {
    Router::new()
        .route("/api-docs", get(|| async { no_store(Html(PAGE)) }))
        .route(
            "/api-docs/endpoints.json",
            get(|| async {
                no_store((
                    [(CONTENT_TYPE, "application/json")],
                    reference().to_string(),
                ))
            }),
        )
}
