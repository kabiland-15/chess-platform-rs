//! The HTTP handlers and the router. All routes are under `/api/v1`. Every endpoint that returns a game returns the same
//! [`GameView`].

use std::sync::Arc;

use axum::extract::{Path, State};
use axum::http::header::LOCATION;
use axum::http::{HeaderMap, Method, StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router, middleware};
use chess_core::Color;
use engine::ChessEngine;

use crate::auth::{Auth, Caller, bearer_token, require_auth};
use crate::coach_plan_routes::{
    current as coach_plan, done as coach_plan_done, skip as coach_plan_skip,
};
use crate::coach_routes::{
    categories as coach_categories, delete_import as coach_delete_import,
    findings as coach_findings, game as coach_game, import as coach_import,
    imports as coach_imports, lesson_of_game as coach_lesson, lessons as coach_lessons,
    metrics as coach_metrics, overview as coach_overview, status as coach_status,
    style as coach_style, weakness as coach_weakness, weaknesses as coach_weaknesses,
};
#[cfg(any(test, feature = "test-doubles"))]
use crate::config::AuthMode;
use crate::config::{Config, MatchConfig};
use crate::domain::{GameMode, GameRepository};
use crate::dto::{
    AnalysisRequest, CreateGameRequest, DatabaseHealth, ErrorBody, GameModeDto, GameView,
    HealthView, MeView, MoveRequest, SetupRequest,
};
use crate::error::{ApiError, ApiJson, OptionalApiJson};
use crate::live::{TicketStore, live};
use crate::match_routes::{create_match, get_match, join_match, match_ticket, review_match};
use crate::matches::MatchRegistry;
use crate::middleware::{access_log, cors};
use crate::puzzle_routes::{
    attempt, get_puzzle, give_up, list as list_puzzles, next as next_puzzle,
    status as puzzle_status,
};
use crate::puzzles::PuzzleService;
use crate::review::ReviewService;
use crate::service::{AnalysisService, CreateGameCommand, GameService};
use crate::settings_routes::{get_settings, options, put_settings};
#[cfg(any(test, feature = "test-doubles"))]
use crate::store::MemoryStore;
use crate::store::{Store, StoreStatus};
use crate::{openapi, web};

#[derive(Clone)]
pub struct AppState {
    pub games: Arc<GameService>,
    pub analysis: Arc<AnalysisService>,
    pub engine: Arc<dyn ChessEngine>,
    pub auth: Auth,
    pub matches: Arc<MatchRegistry>,
    pub tickets: Arc<TicketStore>,
    pub match_limits: MatchConfig,
    pub store: Arc<dyn Store>,
    pub store_status: Arc<StoreStatus>,
    pub games_repository: Arc<GameRepository>,
    pub puzzles: Arc<PuzzleService>,
    /// What the coach's worker left in the database. `None` when everything is kept in memory: the worker is a second
    /// process and could not see it.
    pub coach: Option<Arc<dyn coach::CoachStore>>,
    pub coach_config: crate::config::CoachConfig,
}

impl AppState {
    #[cfg(any(test, feature = "test-doubles"))]
    /// For tests: wires the services around one engine and the in-memory stand-in for the database. Sign-in follows `config.auth` (off when unset).
    pub fn new(config: &Config, engine: Arc<dyn ChessEngine>) -> AppState {
        let auth = Auth::for_mode(
            config.auth.unwrap_or(AuthMode::Off),
            config.sign_in_url.clone(),
        );
        AppState::with_auth(config, engine, auth)
    }

    #[cfg(any(test, feature = "test-doubles"))]
    /// Like [`AppState::new`], with the given way of checking people. Everything is kept in memory.
    pub fn with_auth(config: &Config, engine: Arc<dyn ChessEngine>, auth: Auth) -> AppState {
        AppState::with_store(
            config,
            engine,
            auth,
            Arc::new(MemoryStore::new()),
            Arc::new(StoreStatus::new("MEMORY")),
        )
    }

    /// The full wiring: games, matches and puzzles are kept in `store`.
    pub fn with_store(
        config: &Config,
        engine: Arc<dyn ChessEngine>,
        auth: Auth,
        store: Arc<dyn Store>,
        store_status: Arc<StoreStatus>,
    ) -> AppState {
        let store_for_puzzles = store.clone();
        let engine_for_puzzles = engine.clone();
        let repository = Arc::new(GameRepository::new(store.clone(), store_status.clone()));
        let reviews = Arc::new(ReviewService::new(
            engine.clone(),
            config.review.enabled,
            config.review.depth,
        ));
        AppState {
            games: Arc::new(GameService::new(
                repository.clone(),
                engine.clone(),
                reviews,
                config.engine.clone(),
            )),
            analysis: Arc::new(AnalysisService::new(repository.clone(), engine.clone())),
            engine,
            auth,
            matches: Arc::new(MatchRegistry::new(
                &config.matches,
                store.clone(),
                store_status.clone(),
                config.instance_id.clone(),
            )),
            tickets: Arc::new(TicketStore::new(
                std::time::Duration::from_secs(config.matches.ticket_seconds),
                store.clone(),
            )),
            match_limits: config.matches.clone(),
            store,
            store_status,
            games_repository: repository,
            puzzles: Arc::new(PuzzleService::new(
                store_for_puzzles,
                engine_for_puzzles,
                config.puzzles.clone(),
            )),
            coach: None,
            coach_config: config.coach.clone(),
        }
    }

    /// Lets the API read the coach's results from `coach` (the same database the worker writes to).
    pub fn with_coach(mut self, coach: Arc<dyn coach::CoachStore>) -> AppState {
        self.coach = Some(coach);
        self
    }
}

/// The whole application: the API, the reference web board, and (unless switched off) the API documentation.
pub fn router(state: AppState, config: &Config) -> Router {
    let origins = Arc::new(config.allowed_origins.clone());
    let slow_ms = config.slow_request_ms;

    // The games need a signed-in person (when sign-in is on). Health, who-am-I, the web board and the docs are open.
    let games = Router::new()
        .route("/api/v1/games", post(create))
        .route("/api/v1/games/{id}", get(get_game))
        .route("/api/v1/games/{id}/moves", post(play_move))
        .route("/api/v1/games/{id}/setup", post(setup))
        .route("/api/v1/games/{id}/engine-move", post(engine_move))
        .route("/api/v1/games/{id}/analysis", post(analyse))
        .route("/api/v1/games/{id}/resign", post(resign))
        .route("/api/v1/games/{id}/undo", post(undo))
        .route("/api/v1/matches", post(create_match))
        .route("/api/v1/matches/{id}", get(get_match))
        .route("/api/v1/matches/{id}/join", post(join_match))
        .route("/api/v1/matches/{id}/ticket", post(match_ticket))
        .route("/api/v1/matches/{id}/review", post(review_match))
        .route("/api/v1/puzzles", get(list_puzzles))
        .route("/api/v1/puzzles/status", get(puzzle_status))
        .route("/api/v1/puzzles/next", get(next_puzzle))
        .route("/api/v1/puzzles/{id}", get(get_puzzle))
        .route("/api/v1/puzzles/{id}/attempt", post(attempt))
        .route("/api/v1/puzzles/{id}/give-up", post(give_up))
        .route("/api/v1/settings", get(get_settings).put(put_settings))
        .route("/api/v1/coach/status", get(coach_status))
        .route("/api/v1/coach/games/{kind}/{id}", get(coach_game))
        .route(
            "/api/v1/coach/games/{kind}/{id}/findings",
            get(coach_findings),
        )
        .route("/api/v1/coach/games/{kind}/{id}/lesson", get(coach_lesson))
        .route("/api/v1/coach/lessons", get(coach_lessons))
        .route("/api/v1/coach/categories", get(coach_categories))
        .route("/api/v1/coach/overview", get(coach_overview))
        .route("/api/v1/coach/style", get(coach_style))
        .route("/api/v1/coach/metrics", get(coach_metrics))
        .route("/api/v1/coach/plan", get(coach_plan))
        .route(
            "/api/v1/coach/plan/items/{id}/done",
            axum::routing::post(coach_plan_done),
        )
        .route(
            "/api/v1/coach/plan/items/{id}/skip",
            axum::routing::post(coach_plan_skip),
        )
        .route(
            "/api/v1/coach/imports",
            get(coach_imports).post(coach_import),
        )
        .route(
            "/api/v1/coach/imports/{id}",
            axum::routing::delete(coach_delete_import),
        )
        .route("/api/v1/coach/weaknesses", get(coach_weaknesses))
        .route("/api/v1/coach/weaknesses/{category}", get(coach_weakness))
        .route_layer(middleware::from_fn_with_state(
            state.auth.clone(),
            require_auth,
        ));

    let mut app = Router::new()
        .merge(games)
        .route("/api/v1/health", get(health))
        .route("/api/v1/me", get(me))
        .route("/api/v1/settings/options", get(options))
        // Outside the sign-in check on purpose: a browser cannot put a header on a WebSocket. It carries a ticket.
        .route("/api/v1/matches/{id}/live", get(live))
        .route("/", get(index))
        .fallback(fallback)
        .method_not_allowed_fallback(method_not_allowed)
        .with_state(state);

    if config.docs_enabled {
        app = app.merge(openapi::docs());
    }

    app.layer(middleware::from_fn_with_state(origins, cors))
        .layer(middleware::from_fn_with_state(
            access_log(slow_ms),
            logbook::http::handle,
        ))
}

// ---------------------------------------------------------------------- games

#[utoipa::path(
    post, path = "/api/v1/games", tag = "Games", security(("bearer" = [])),
    summary = "Create a game",
    description = "PLAY starts from the standard position or a legal FEN. If the engine is to move first (you chose Black), it plays at once. SANDBOX starts from an empty board or any FEN, legal or not.",
    request_body = CreateGameRequest,
    responses(
        (status = 201, description = "The new game.", body = GameView),
        (status = 400, description = "Malformed FEN or request.", body = ErrorBody),
        (status = 422, description = "PLAY with an illegal FEN. Reasons are listed.", body = ErrorBody),
        (status = 503, description = "Stockfish is not running. The message says how to fix it.", body = ErrorBody),
    )
)]
pub(crate) async fn create(
    State(state): State<AppState>,
    caller: Caller,
    ApiJson(request): ApiJson<CreateGameRequest>,
) -> Result<Response, ApiError> {
    let mode = match request.mode.expect("validated") {
        GameModeDto::Play => GameMode::Play,
        GameModeDto::Sandbox => GameMode::Sandbox,
    };
    let command = CreateGameCommand {
        mode,
        human_color: request.human_color.map_or(Color::White, Color::from),
        skill_level: request.skill_level.map(|v| v as u8),
        fen: request.fen,
    };
    let view = GameView::of(&state.games.create(&caller, command).await?);
    let location = format!("/api/v1/games/{}", view.id);
    Ok((StatusCode::CREATED, [(LOCATION, location)], Json(view)).into_response())
}

#[utoipa::path(
    get, path = "/api/v1/games/{id}", tag = "Games", security(("bearer" = [])), summary = "Get a game",
    params(("id" = String, Path, description = "The game id.")),
    responses(
        (status = 200, body = GameView),
        (status = 404, description = "Unknown game.", body = ErrorBody),
    )
)]
pub(crate) async fn get_game(
    State(state): State<AppState>,
    caller: Caller,
    Path(id): Path<String>,
) -> Result<Json<GameView>, ApiError> {
    Ok(Json(GameView::of(&state.games.get(&id, &caller).await?)))
}

#[utoipa::path(
    post, path = "/api/v1/games/{id}/moves", tag = "Games", security(("bearer" = [])), summary = "Play a move",
    description = "Send the move as from-square and to-square, such as e2e4 (e7e8q to promote to a queen). The move is checked by the rules engine. In PLAY, Stockfish's reply is played in the same call and both moves are returned. If Stockfish fails, the game is left unchanged.",
    params(("id" = String, Path, description = "The game id.")),
    request_body = MoveRequest,
    responses(
        (status = 200, body = GameView),
        (status = 400, description = "Illegal or malformed move. The body lists the legal moves.", body = ErrorBody),
        (status = 404, description = "Unknown game.", body = ErrorBody),
        (status = 409, description = "Game over, or not your turn.", body = ErrorBody),
        (status = 422, description = "The stored position is illegal. Reasons are listed.", body = ErrorBody),
        (status = 503, description = "Stockfish is not running, or is busy (see Retry-After).", body = ErrorBody),
    )
)]
pub(crate) async fn play_move(
    State(state): State<AppState>,
    caller: Caller,
    Path(id): Path<String>,
    ApiJson(request): ApiJson<MoveRequest>,
) -> Result<Json<GameView>, ApiError> {
    let uci = request.uci.expect("validated");
    let skill = request.skill_level.map(|v| v as u8);
    Ok(Json(GameView::of(
        &state.games.play_move(&id, &caller, &uci, skill).await?,
    )))
}

#[utoipa::path(
    post, path = "/api/v1/games/{id}/setup", tag = "Games", security(("bearer" = [])), summary = "Set up a position (SANDBOX)",
    description = "Writes a new position and clears the move list. An illegal position is stored anyway so the board does not jump back. Its reasons are returned in the game.",
    params(("id" = String, Path, description = "The game id.")),
    request_body = SetupRequest,
    responses(
        (status = 200, body = GameView),
        (status = 400, description = "A bad square, piece type or duplicate square.", body = ErrorBody),
        (status = 404, description = "Unknown game.", body = ErrorBody),
        (status = 409, description = "PLAY games cannot be rearranged.", body = ErrorBody),
    )
)]
pub(crate) async fn setup(
    State(state): State<AppState>,
    caller: Caller,
    Path(id): Path<String>,
    ApiJson(request): ApiJson<SetupRequest>,
) -> Result<Json<GameView>, ApiError> {
    let spec = request.to_spec()?;
    Ok(Json(GameView::of(
        &state.games.setup(&id, &caller, &spec).await?,
    )))
}

#[utoipa::path(
    post, path = "/api/v1/games/{id}/engine-move", tag = "Games", security(("bearer" = [])), summary = "Ask Stockfish to move (SANDBOX)",
    description = "Plays Stockfish's best move at skill 20 using a fixed search depth. Returns the same payload as /moves.",
    params(("id" = String, Path, description = "The game id.")),
    responses(
        (status = 200, body = GameView),
        (status = 404, description = "Unknown game.", body = ErrorBody),
        (status = 409, description = "PLAY already moves the engine inside /moves. Also returned when the game is over.", body = ErrorBody),
        (status = 422, description = "The position is illegal. Reasons are listed.", body = ErrorBody),
        (status = 503, description = "Stockfish is not running, or is busy (see Retry-After).", body = ErrorBody),
    )
)]
pub(crate) async fn engine_move(
    State(state): State<AppState>,
    caller: Caller,
    Path(id): Path<String>,
) -> Result<Json<GameView>, ApiError> {
    Ok(Json(GameView::of(
        &state.games.engine_move(&id, &caller).await?,
    )))
}

#[utoipa::path(
    post, path = "/api/v1/games/{id}/analysis", tag = "Games", security(("bearer" = [])), summary = "Analyse the current position",
    description = "Runs Stockfish on the current position and returns up to 3 lines (SAN, centipawns or mate, from White's point of view). Also grades the last human move: evaluation before and after it from the mover's side, and Best / Good / Inaccuracy / Mistake / Blunder. Never changes the position. The body is optional.",
    params(("id" = String, Path, description = "The game id.")),
    request_body(content = Option<AnalysisRequest>, description = "Depth and number of lines. Optional."),
    responses(
        (status = 200, body = GameView),
        (status = 400, description = "Depth or lines out of range.", body = ErrorBody),
        (status = 404, description = "Unknown game.", body = ErrorBody),
        (status = 422, description = "The position is illegal. Reasons are listed.", body = ErrorBody),
        (status = 503, description = "Stockfish is not running, or is busy (see Retry-After).", body = ErrorBody),
    )
)]
pub(crate) async fn analyse(
    State(state): State<AppState>,
    caller: Caller,
    Path(id): Path<String>,
    OptionalApiJson(request): OptionalApiJson<AnalysisRequest>,
) -> Result<Json<GameView>, ApiError> {
    let request = request.unwrap_or_default();
    let snapshot = state
        .analysis
        .analyse(
            &id,
            &caller,
            request.depth_or_default(),
            request.multipv_or_default(),
        )
        .await?;
    Ok(Json(GameView::of(&snapshot)))
}

#[utoipa::path(
    post, path = "/api/v1/games/{id}/resign", tag = "Games", security(("bearer" = [])), summary = "Resign (PLAY)",
    params(("id" = String, Path, description = "The game id.")),
    responses(
        (status = 200, body = GameView),
        (status = 404, description = "Unknown game.", body = ErrorBody),
        (status = 409, description = "SANDBOX game, or the game is already over.", body = ErrorBody),
    )
)]
pub(crate) async fn resign(
    State(state): State<AppState>,
    caller: Caller,
    Path(id): Path<String>,
) -> Result<Json<GameView>, ApiError> {
    Ok(Json(GameView::of(&state.games.resign(&id, &caller).await?)))
}

#[utoipa::path(
    post, path = "/api/v1/games/{id}/undo", tag = "Games", security(("bearer" = [])), summary = "Take back the last move",
    description = "In PLAY it takes back the engine's reply and your move before it, so it is your turn again. In SANDBOX it takes back exactly one move.",
    params(("id" = String, Path, description = "The game id.")),
    responses(
        (status = 200, body = GameView),
        (status = 404, description = "Unknown game.", body = ErrorBody),
        (status = 409, description = "Nothing to undo, or the game ended by resignation.", body = ErrorBody),
    )
)]
pub(crate) async fn undo(
    State(state): State<AppState>,
    caller: Caller,
    Path(id): Path<String>,
) -> Result<Json<GameView>, ApiError> {
    Ok(Json(GameView::of(&state.games.undo(&id, &caller).await?)))
}

// ---------------------------------------------------------------------- health

// ---------------------------------------------------------------------- who am I

#[utoipa::path(
    get, path = "/api/v1/me", tag = "Account", summary = "Who is signed in?",
    description = "Open to everyone, so the web board can ask before it has a token. With sign-in off it says so. With sign-in on it says whether the token sent (if any) is good, and who it belongs to. With IAM sign-in it also says where and how to sign in (`iam`: the addresses and client id the web board needs, nothing secret). A token that is sent but not accepted is a 401; one that cannot be checked because the sign-in service cannot be reached is a 503.",
    security((), ("bearer" = [])),
    responses(
        (status = 200, body = MeView),
        (status = 401, description = "A token was sent and was not accepted.", body = ErrorBody),
        (status = 503, description = "A token was sent, and the sign-in service could not be asked about it.", body = ErrorBody),
    )
)]
pub(crate) async fn me(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> Result<Json<MeView>, ApiError> {
    let auth = &state.auth;
    let principal = match bearer_token(&headers) {
        Some(token) if auth.required() => Some(
            auth.verifier
                .verify(token)
                .await
                .map_err(ApiError::Unauthorized)?,
        ),
        _ => None,
    };
    Ok(Json(MeView {
        authentication: auth.mode.name().to_string(),
        signed_in: principal.is_some(),
        subject: principal.as_ref().map(|p| p.subject.clone()),
        name: principal.and_then(|p| p.name),
        sign_in_url: if auth.required() {
            auth.sign_in_url.clone()
        } else {
            None
        },
        iam: auth.iam.clone(),
    }))
}

// ---------------------------------------------------------------------- health

#[utoipa::path(
    get, path = "/api/v1/health", tag = "Health", summary = "Is the engine alive?",
    description = "Always answers 200 while the API runs. engine.status is UP only if the Stockfish process answered isready just now. With STOCKFISH_PATH unset it is DOWN and the message holds the exact command to run.",
    responses((status = 200, body = HealthView))
)]
pub(crate) async fn health(State(state): State<AppState>) -> Json<HealthView> {
    let engine = state.engine.status().await;
    Json(HealthView::of(&engine, database_health(&state).await))
}

/// Asks the database, briefly, whether it is there. Also reports a write that failed earlier and has not been made up.
async fn database_health(state: &AppState) -> DatabaseHealth {
    let kind = state.store_status.kind();
    let asked = tokio::time::timeout(std::time::Duration::from_secs(2), state.store.ping()).await;
    let (status, message) = match asked {
        Ok(Ok(())) if state.store_status.is_failing() => (
            "UP",
            format!(
                "It answers now. An earlier write failed and games kept in memory will be saved by their next change. {}",
                state.store_status.last_error().unwrap_or_default()
            ),
        ),
        Ok(Ok(())) if kind == "MEMORY" => (
            "UP",
            "No database is configured (CHESS_DATABASE_URL). Everything is kept in memory and is lost when the server stops.".to_string(),
        ),
        Ok(Ok(())) => ("UP", "The database answered just now.".to_string()),
        Ok(Err(e)) => ("DOWN", e.to_string()),
        Err(_) => ("DOWN", "The database did not answer within 2 seconds.".to_string()),
    };
    DatabaseHealth {
        status: status.to_string(),
        kind: kind.to_string(),
        message,
    }
}

// ---------------------------------------------------------------------- the reference board and everything else

async fn index() -> Response {
    web::serve("index.html").unwrap_or_else(|| ApiError::NoRoute("/".into()).into_response())
}

/// Anything that is not an API route: a file of the web board if there is one, else the usual 404 body.
async fn fallback(method: Method, uri: Uri) -> Response {
    if (method == Method::GET || method == Method::HEAD)
        && let Some(file) = web::serve(uri.path().trim_start_matches('/'))
    {
        return file;
    }
    ApiError::NoRoute(uri.path().to_string()).into_response()
}

async fn method_not_allowed(method: Method) -> Response {
    ApiError::MethodNotAllowed(format!("Request method '{method}' is not supported"))
        .into_response()
}
