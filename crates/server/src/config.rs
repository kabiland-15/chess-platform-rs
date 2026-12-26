//! Everything configurable, read from environment variables. Every setting has a default, so only `STOCKFISH_PATH` is
//! needed to play. The names and defaults match the Java version's `application.yml` where there is a counterpart.

use std::path::PathBuf;
use std::str::FromStr;

use iam_client::{IamClientConfig, IntrospectMode, IntrospectionAuth};

#[derive(Debug, Clone)]
pub struct Config {
    /// `CHESS_BIND_ADDRESS`. Local only by default. Use 0.0.0.0 to reach the API from another machine.
    pub bind_address: String,
    /// `CHESS_PORT`.
    pub port: u16,
    /// `CHESS_LOG_DIR`. Four logs are written here, each its own file: `chess-access.log` (every API call and how long it
    /// took), `chess-app.log`, `chess-jobs.log` (the daily puzzles, housekeeping, background passes) and
    /// `chess-engine.log` (Stockfish search timings).
    pub log_dir: PathBuf,
    /// `CHESS_LOG_CONSOLE`: which logs also appear on the console, comma separated from `access`, `app`, `jobs`, `engine`.
    /// The default is `app,jobs`: the per-request timing lines are in their file and not on the console. Empty shows nothing.
    pub log_console: Vec<logbook::Category>,
    /// `CHESS_LOG_CONSOLE_LEVEL`. The least important level shown on the console, or a `RUST_LOG` style list.
    pub log_console_level: String,
    /// `RUST_LOG`. What the log files keep. `info` by default; `info,branch=debug` also writes the result of every `if`
    /// check that is logged with `branch!`.
    pub log_file_filter: String,
    /// `CHESS_SLOW_REQUEST_MS`. An `/api` call at least this slow is logged at WARN with SLOW.
    pub slow_request_ms: u64,
    /// `CHESS_CORS_ORIGINS`, comma separated. Origins (patterns allowed, `*` for a port) that may call `/api` from a browser.
    pub allowed_origins: Vec<String>,
    /// `CHESS_DOCS`. Serve the API reference page (`/api-docs`). Turn off on a public host.
    pub docs_enabled: bool,
    /// `CHESS_AUTH`: `off`, `dev` or `iam`. Left unset it means off, but only while the server listens on this machine
    /// alone: see [`Config::resolve_auth`].
    pub auth: Option<AuthMode>,
    /// The `CHESS_IAM_*` settings. Only used with `CHESS_AUTH=iam`.
    pub iam: IamSettings,
    /// `CHESS_SIGN_IN_URL`. Where the web board sends a person who is not signed in: the sign-in page of the IAM service.
    pub sign_in_url: Option<String>,
    /// `CHESS_PUBLIC_FACING`. Say `true` when the server sits behind a reverse proxy (nginx, a load balancer) that other
    /// machines can reach. The server then listens on this machine only, but it is not private, so it applies the same
    /// refusals as when it listens on a public address: sign-in must be set up, and the fake development sign-in is refused.
    pub public_facing: bool,
    /// `CHESS_INSTANCE_ID`: 1 to 12 lower-case letters and digits. Names this server process, and is the start of every
    /// match id it makes. A live match belongs to the instance that started it and is only run by that instance, so a
    /// load balancer can send a match's requests to the right one by the start of its id (see "Scaling" in the README).
    /// Give each instance of a scaled setup its own.
    pub instance_id: String,
    pub database: DatabaseConfig,
    pub engine: EngineConfig,
    pub review: ReviewConfig,
    pub matches: MatchConfig,
    pub puzzles: PuzzleConfig,
    pub coach: CoachConfig,
}

/// Where games, matches and puzzles are kept.
#[derive(Clone)]
pub struct DatabaseConfig {
    /// `CHESS_DATABASE_URL`, like `mysql://chess_app:secret@127.0.0.1:3306/chess`. Required.
    pub url: Option<String>,
    /// `CHESS_DB_MAX_CONNECTIONS`. The most connections this instance keeps open. MySQL's own limit (`max_connections`,
    /// 151 by default) is shared with everything else that uses it, such as the sign-in service.
    pub max_connections: u32,
    /// `CHESS_DB_ACQUIRE_TIMEOUT_SECONDS`. How long a request waits for a free connection.
    pub acquire_timeout_seconds: u64,
    /// `CHESS_DB_MIGRATE`. Create or update the tables when the server starts. Turn off where tables are managed by a
    /// separate step (`chess-server migrate`) and the server's database user may not change the schema.
    pub migrate: bool,
    /// `CHESS_ID_BLOCK_SIZE`. How many id numbers a new account is given, and each extension.
    pub id_block_size: u64,
    /// `CHESS_ID_AUTO_EXTEND`. Give an account another block by itself when it uses one up (on by default). When off, its
    /// writes are refused until `chess-server ids extend` is run.
    pub id_auto_extend: bool,
}

// The URL holds a password, so it must never be printed by accident.
impl std::fmt::Debug for DatabaseConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DatabaseConfig")
            .field("url", &self.url.as_ref().map(|_| "<hidden>"))
            .field("max_connections", &self.max_connections)
            .field("acquire_timeout_seconds", &self.acquire_timeout_seconds)
            .field("migrate", &self.migrate)
            .finish()
    }
}

impl DatabaseConfig {
    /// The database as a person would name it, without the user or password: `127.0.0.1:3306/chess`.
    pub fn describe(&self) -> String {
        match &self.url {
            None => "memory only".to_string(),
            Some(url) => {
                let rest = url.split_once("://").map_or(url.as_str(), |(_, r)| r);
                rest.rsplit_once('@').map_or(rest, |(_, r)| r).to_string()
            }
        }
    }
}

/// The daily puzzle job.
#[derive(Debug, Clone)]
pub struct PuzzleConfig {
    /// `CHESS_PUZZLES_ENABLED`.
    pub enabled: bool,
    /// `CHESS_PUZZLE_START_HOUR_UTC`. The job does not start for the day before this hour (UTC), so it runs when the
    /// players are asleep and the engine is free.
    pub start_hour_utc: u32,
    /// `CHESS_PUZZLE_TICK_SECONDS`. How often the job looks for people who are due. A person is still done once a day.
    pub tick_seconds: u64,
    /// `CHESS_PUZZLE_GAMES_PER_RUN`. The most games looked at per person per day. The rest wait for tomorrow.
    pub games_per_run: u32,
    /// `CHESS_PUZZLES_PER_DAY`. The most puzzles made per person per day.
    pub per_day: u32,
    /// `CHESS_PUZZLE_DEPTH`. How deep the engine searches each position.
    pub depth: u32,
    /// `CHESS_PUZZLE_ACCEPT_WITHIN_CP`. A move this close to the best (in centipawns) also solves the puzzle.
    pub accept_within_cp: i32,
}

/// The coach: the background worker that analyses finished games (`chess-server worker`) and what the API says about it.
#[derive(Debug, Clone)]
pub struct CoachConfig {
    /// `CHESS_COACH_ENABLED`. Off: the worker refuses to start and the API reports the coach as off.
    pub enabled: bool,
    /// `CHESS_COACH_DEPTH`. How deep the engine looks at each position of a game.
    pub depth: u32,
    /// `CHESS_COACH_WINDOW_DAYS`. A game that ended longer ago than this is not analysed.
    pub window_days: i64,
    /// `CHESS_COACH_IMPORT_WINDOW_DAYS`. A game a person imported is analysed if it was played within this many days (it defaults to
    /// the 90 days the statistics look back, so an imported history can fill them at once). Older ones are refused at import.
    pub import_window_days: i64,
    /// `CHESS_COACH_IMPORT_MAX`. How many imported games one person may keep.
    pub import_max_games: u32,
    /// `CHESS_COACH_MIN_PLIES`. Shorter games are skipped.
    pub min_plies: u32,
    /// `CHESS_COACH_BATCH`. How many games are queued per look.
    pub batch: u32,
    /// `CHESS_COACH_MAX_BACKLOG`. No new games are queued while this many are waiting.
    pub max_backlog: u32,
    /// `CHESS_COACH_LEASE_SECONDS`. How long a worker owns a job without a sign of life before another may take it.
    pub lease_seconds: i64,
    /// `CHESS_COACH_DISCOVER_SECONDS`. How often the worker looks for new finished games.
    pub discover_seconds: u64,
    /// `CHESS_COACH_IDLE_SECONDS`. How long the worker sleeps when the queue is empty.
    pub idle_seconds: u64,
}

/// How people prove who they are.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AuthMode {
    /// Nobody signs in. Every game is open to anyone who can reach the server. Fine on your own machine.
    Off,
    /// Fake sign-in for building and testing: the token `dev-alice` is "alice". Anyone can be anyone, so it is only
    /// allowed while the server listens on this machine alone. The real IAM service replaces it.
    Dev,
    /// The real sign-in: tokens from the IAM service, checked against its published keys (see [`IamSettings`]). Allowed on
    /// any address, which is the point of it.
    Iam,
}

impl AuthMode {
    pub fn name(self) -> &'static str {
        match self {
            AuthMode::Off => "OFF",
            AuthMode::Dev => "DEV",
            AuthMode::Iam => "IAM",
        }
    }
}

/// How this server is connected to the IAM service. Everything here is public information except the API client's
/// secret, which is never printed (not by `Debug`, not in a log, not in `/me`).
#[derive(Clone)]
pub struct IamSettings {
    /// `CHESS_IAM_ISSUER`: the IAM service's address, exactly as it puts it in a token's `iss`, such as
    /// `https://login.example.com`. Required with `CHESS_AUTH=iam`.
    pub issuer: Option<String>,
    /// `CHESS_IAM_AUDIENCE`: the value a token's `aud` must contain. A token made for another application is refused.
    pub audience: String,
    /// `CHESS_IAM_CLIENT_ID`: the browser client the web board signs in as (a public client with PKCE).
    pub client_id: String,
    /// `CHESS_IAM_SCOPE`: what the web board asks for. `profile` is what puts the display name in the token.
    pub scope: String,
    /// `CHESS_IAM_INTROSPECT`: `off` checks tokens locally only (fast, works while the IAM service is down, but a revoked
    /// token works until it expires). `always` also asks the IAM service about every token (a yes is remembered for 30
    /// seconds at most) and refuses everything while it cannot be reached.
    pub introspect: IntrospectMode,
    /// `CHESS_IAM_API_CLIENT_ID`: this server's own confidential client at the IAM service. Needed for `always`.
    pub api_client_id: Option<String>,
    /// `CHESS_IAM_API_CLIENT_SECRET`: its secret.
    pub api_client_secret: Option<String>,
}

impl Default for IamSettings {
    fn default() -> Self {
        IamSettings {
            issuer: None,
            audience: "chess".into(),
            client_id: "chess-web".into(),
            scope: "openid profile chess".into(),
            introspect: IntrospectMode::Off,
            api_client_id: None,
            api_client_secret: None,
        }
    }
}

// The secret must not reach a log by accident (the whole Config is Debug).
impl std::fmt::Debug for IamSettings {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("IamSettings")
            .field("issuer", &self.issuer)
            .field("audience", &self.audience)
            .field("client_id", &self.client_id)
            .field("scope", &self.scope)
            .field("introspect", &self.introspect)
            .field("api_client_id", &self.api_client_id)
            .field(
                "api_client_secret",
                &self.api_client_secret.as_ref().map(|_| "<hidden>"),
            )
            .finish()
    }
}

impl IamSettings {
    fn from_env(d: &IamSettings) -> Result<IamSettings, String> {
        IamSettings::from_lookup(d, &|name| std::env::var(name).ok())
    }

    /// Reads the settings through `lookup` (the environment, or a map in the tests).
    fn from_lookup(
        d: &IamSettings,
        lookup: &dyn Fn(&str) -> Option<String>,
    ) -> Result<IamSettings, String> {
        let optional = |name: &str| lookup(name).filter(|v| !v.trim().is_empty());
        let or_default = |name: &str, default: &str| {
            optional(name).map_or_else(|| default.to_string(), |v| v.trim().to_string())
        };
        Ok(IamSettings {
            issuer: optional("CHESS_IAM_ISSUER").map(|v| v.trim().to_string()),
            audience: or_default("CHESS_IAM_AUDIENCE", &d.audience),
            client_id: or_default("CHESS_IAM_CLIENT_ID", &d.client_id),
            scope: or_default("CHESS_IAM_SCOPE", &d.scope),
            introspect: match optional("CHESS_IAM_INTROSPECT") {
                None => d.introspect,
                Some(v) => match v.trim().to_ascii_lowercase().as_str() {
                    "off" => IntrospectMode::Off,
                    "always" => IntrospectMode::Always,
                    other => {
                        return Err(format!(
                            "CHESS_IAM_INTROSPECT='{other}' is not one of: off, always."
                        ));
                    }
                },
            },
            api_client_id: optional("CHESS_IAM_API_CLIENT_ID").map(|v| v.trim().to_string()),
            // Not trimmed: a secret is taken as it was written.
            api_client_secret: optional("CHESS_IAM_API_CLIENT_SECRET"),
        })
    }

    /// The settings `iam_client` needs, or why they are not usable. The address and credential rules live in that crate,
    /// so this and the checks in [`Config::resolve_auth`] cannot drift apart.
    pub fn client_config(&self) -> Result<IamClientConfig, String> {
        let issuer = self.issuer.as_deref().ok_or_else(|| {
            "CHESS_AUTH=iam needs CHESS_IAM_ISSUER, the address of the IAM service (for example https://login.example.com)."
                .to_string()
        })?;
        let mut config = IamClientConfig::new(issuer, self.audience.clone());
        config.introspect = self.introspect;
        config.introspection = match (&self.api_client_id, &self.api_client_secret) {
            (Some(id), Some(secret)) => Some(IntrospectionAuth::new(id.clone(), secret.clone())),
            (None, None) => None,
            _ => {
                return Err(
                    "CHESS_IAM_API_CLIENT_ID and CHESS_IAM_API_CLIENT_SECRET go together: set both or neither."
                        .to_string(),
                );
            }
        };
        if self.introspect == IntrospectMode::Always && config.introspection.is_none() {
            return Err(
                "CHESS_IAM_INTROSPECT=always asks the IAM service about every token, which needs this server's own client at the IAM service: set CHESS_IAM_API_CLIENT_ID and CHESS_IAM_API_CLIENT_SECRET (or use CHESS_IAM_INTROSPECT=off)."
                    .to_string(),
            );
        }
        if self.client_id.is_empty() || self.scope.is_empty() || self.audience.is_empty() {
            return Err(
                "CHESS_IAM_AUDIENCE, CHESS_IAM_CLIENT_ID and CHESS_IAM_SCOPE must not be empty."
                    .to_string(),
            );
        }
        Ok(config)
    }
}

impl FromStr for AuthMode {
    type Err = String;

    fn from_str(text: &str) -> Result<Self, String> {
        match text.trim().to_ascii_lowercase().as_str() {
            "off" => Ok(AuthMode::Off),
            "dev" => Ok(AuthMode::Dev),
            "iam" => Ok(AuthMode::Iam),
            other => Err(format!(
                "CHESS_AUTH='{other}' is not one of: off, dev, iam."
            )),
        }
    }
}

#[derive(Debug, Clone)]
pub struct EngineConfig {
    /// `STOCKFISH_PATH`. Left unset, the server still starts and `/api/v1/health` reports the engine as down.
    pub path: Option<String>,
    /// `CHESS_PLAY_MOVE_TIME_MS`. Thinking time for Stockfish's replies in PLAY.
    pub play_move_time_ms: u64,
    /// `CHESS_SANDBOX_DEPTH`. Fixed search depth for "engine move" in SANDBOX.
    pub sandbox_depth: u32,
    /// `CHESS_SEARCH_TIMEOUT_SECONDS`. A search that runs longer is stopped and its partial result used.
    pub search_timeout_seconds: u64,
    /// `CHESS_DEFAULT_SKILL_LEVEL`. Skill level for a PLAY game created without one.
    pub default_skill_level: u8,
    /// `CHESS_PLAY_HASH_MB`. Memory for the play engine, the process that answers moves. One thread.
    pub play_hash_mb: u32,
    /// `CHESS_PLAY_QUEUE_WAIT_SECONDS`. A move that cannot start within this time gets 503 with Retry-After.
    pub play_queue_wait_seconds: u64,
    /// `CHESS_ANALYSIS_THREADS`. Threads for the analysis engine, capped at the number of CPU cores.
    pub analysis_threads: u32,
    /// `CHESS_ANALYSIS_HASH_MB`.
    pub analysis_hash_mb: u32,
    /// `CHESS_ANALYSIS_QUEUE_WAIT_SECONDS`. An analysis that cannot start within this time gets 503 with Retry-After.
    pub analysis_queue_wait_seconds: u64,
    /// `CHESS_REVIEW_HASH_MB`. Memory for the review engine, the process behind the automatic analysis of every move.
    pub review_hash_mb: u32,
    /// `CHESS_REVIEW_QUEUE_WAIT_SECONDS`. A review search that cannot start within this time is skipped and retried later.
    pub review_queue_wait_seconds: u64,
}

/// Two-player matches.
#[derive(Debug, Clone)]
pub struct MatchConfig {
    /// `CHESS_MATCH_MIN_INITIAL_SECONDS`. The shortest starting time a match may have.
    pub min_initial_seconds: u32,
    /// `CHESS_MATCH_MAX_INITIAL_SECONDS`. The longest.
    pub max_initial_seconds: u32,
    /// `CHESS_MATCH_MAX_INCREMENT_SECONDS`. The most time added after each move.
    pub max_increment_seconds: u32,
    /// `CHESS_MATCH_FIRST_MOVE_SECONDS`. Clocks start after both players have moved once. A player who has not made the
    /// first move within this time ends the match unplayed.
    pub first_move_seconds: u64,
    /// `CHESS_MATCH_WAITING_SECONDS`. An invitation nobody accepts is cancelled after this long.
    pub waiting_seconds: u64,
    /// `CHESS_MATCH_ABANDON_GRACE_SECONDS`. How long a player may be gone before the opponent can claim the win.
    pub abandon_grace_seconds: u64,
    /// `CHESS_MATCH_HEARTBEAT_SECONDS`. How often the server pings each WebSocket. A connection that has been silent for
    /// three times this is closed.
    pub heartbeat_seconds: u64,
    /// `CHESS_WS_TICKET_SECONDS`. How long the one-use ticket for opening a WebSocket stays valid.
    pub ticket_seconds: u64,
}

#[derive(Debug, Clone)]
pub struct ReviewConfig {
    /// `CHESS_REVIEW_ENABLED`. Every move of every game is graded in the background.
    pub enabled: bool,
    /// `CHESS_REVIEW_DEPTH`. Search depth per position. One line is always searched.
    pub depth: u32,
}

impl Default for Config {
    fn default() -> Self {
        Config {
            bind_address: "127.0.0.1".into(),
            port: 8080,
            log_dir: PathBuf::from("logs"),
            log_console: vec![logbook::Category::App, logbook::Category::Job],
            log_console_level: "info".into(),
            log_file_filter: "info".into(),
            slow_request_ms: 3000,
            allowed_origins: vec![
                "http://localhost:*".into(),
                "http://127.0.0.1:*".into(),
                "http://[::1]:*".into(),
            ],
            docs_enabled: true,
            auth: None,
            iam: IamSettings::default(),
            sign_in_url: None,
            engine: EngineConfig {
                path: None,
                play_move_time_ms: 500,
                sandbox_depth: 14,
                search_timeout_seconds: 60,
                default_skill_level: 10,
                play_hash_mb: 32,
                play_queue_wait_seconds: 10,
                analysis_threads: 2,
                analysis_hash_mb: 128,
                analysis_queue_wait_seconds: 30,
                review_hash_mb: 64,
                review_queue_wait_seconds: 60,
            },
            review: ReviewConfig {
                enabled: true,
                depth: 10,
            },
            public_facing: false,
            instance_id: "main".into(),
            database: DatabaseConfig {
                url: None,
                max_connections: 10,
                acquire_timeout_seconds: 5,
                migrate: true,
                id_block_size: 1_000_000,
                id_auto_extend: true,
            },
            puzzles: PuzzleConfig {
                enabled: true,
                start_hour_utc: 3,
                tick_seconds: 300,
                games_per_run: 5,
                per_day: 5,
                depth: 12,
                accept_within_cp: 30,
            },
            coach: CoachConfig {
                enabled: true,
                depth: 12,
                window_days: 30,
                import_window_days: 90,
                import_max_games: 200,
                min_plies: 8,
                batch: 50,
                max_backlog: 500,
                lease_seconds: 300,
                discover_seconds: 60,
                idle_seconds: 5,
            },
            matches: MatchConfig {
                min_initial_seconds: 15,
                max_initial_seconds: 10_800,
                max_increment_seconds: 180,
                first_move_seconds: 60,
                waiting_seconds: 1_800,
                abandon_grace_seconds: 60,
                heartbeat_seconds: 15,
                ticket_seconds: 30,
            },
        }
    }
}

impl Config {
    /// Reads the settings from the environment. A value that is set but cannot be understood is an error that names it.
    pub fn from_env() -> Result<Config, String> {
        let d = Config::default();
        let path = std::env::var("STOCKFISH_PATH")
            .ok()
            .filter(|p| !p.trim().is_empty());
        let instance_id = text("CHESS_INSTANCE_ID", d.instance_id.clone());
        if !valid_instance_id(&instance_id) {
            return Err(format!(
                "CHESS_INSTANCE_ID='{instance_id}' must be 1 to 12 lower-case letters and digits, such as 'main' or 'chess2'."
            ));
        }
        Ok(Config {
            bind_address: text("CHESS_BIND_ADDRESS", d.bind_address),
            port: number("CHESS_PORT", d.port)?,
            log_dir: PathBuf::from(text(
                "CHESS_LOG_DIR",
                d.log_dir.to_string_lossy().into_owned(),
            )),
            log_console: match std::env::var("CHESS_LOG_CONSOLE") {
                Ok(list) => parse_categories(&list)?,
                Err(_) => d.log_console,
            },
            log_console_level: text("CHESS_LOG_CONSOLE_LEVEL", d.log_console_level),
            log_file_filter: text("RUST_LOG", d.log_file_filter),
            slow_request_ms: number("CHESS_SLOW_REQUEST_MS", d.slow_request_ms)?,
            allowed_origins: std::env::var("CHESS_CORS_ORIGINS").map_or(d.allowed_origins, |v| {
                v.split(',')
                    .map(|s| s.trim().to_string())
                    .filter(|s| !s.is_empty())
                    .collect()
            }),
            docs_enabled: flag("CHESS_DOCS", d.docs_enabled)?,
            auth: match std::env::var("CHESS_AUTH") {
                Ok(v) if !v.trim().is_empty() => Some(v.parse()?),
                _ => None,
            },
            iam: IamSettings::from_env(&d.iam)?,
            sign_in_url: std::env::var("CHESS_SIGN_IN_URL")
                .ok()
                .filter(|v| !v.trim().is_empty()),
            public_facing: flag("CHESS_PUBLIC_FACING", d.public_facing)?,
            instance_id,
            database: DatabaseConfig {
                url: std::env::var("CHESS_DATABASE_URL")
                    .ok()
                    .filter(|v| !v.trim().is_empty()),
                max_connections: number("CHESS_DB_MAX_CONNECTIONS", d.database.max_connections)?,
                acquire_timeout_seconds: number(
                    "CHESS_DB_ACQUIRE_TIMEOUT_SECONDS",
                    d.database.acquire_timeout_seconds,
                )?,
                migrate: flag("CHESS_DB_MIGRATE", d.database.migrate)?,
                id_block_size: number("CHESS_ID_BLOCK_SIZE", d.database.id_block_size)?,
                id_auto_extend: flag("CHESS_ID_AUTO_EXTEND", d.database.id_auto_extend)?,
            },
            puzzles: PuzzleConfig {
                enabled: flag("CHESS_PUZZLES_ENABLED", d.puzzles.enabled)?,
                start_hour_utc: number("CHESS_PUZZLE_START_HOUR_UTC", d.puzzles.start_hour_utc)?,
                tick_seconds: number("CHESS_PUZZLE_TICK_SECONDS", d.puzzles.tick_seconds)?,
                games_per_run: number("CHESS_PUZZLE_GAMES_PER_RUN", d.puzzles.games_per_run)?,
                per_day: number("CHESS_PUZZLES_PER_DAY", d.puzzles.per_day)?,
                depth: number("CHESS_PUZZLE_DEPTH", d.puzzles.depth)?,
                accept_within_cp: number(
                    "CHESS_PUZZLE_ACCEPT_WITHIN_CP",
                    d.puzzles.accept_within_cp,
                )?,
            },
            coach: CoachConfig {
                enabled: flag("CHESS_COACH_ENABLED", d.coach.enabled)?,
                depth: number("CHESS_COACH_DEPTH", d.coach.depth)?,
                window_days: number("CHESS_COACH_WINDOW_DAYS", d.coach.window_days)?,
                import_window_days: number(
                    "CHESS_COACH_IMPORT_WINDOW_DAYS",
                    d.coach.import_window_days,
                )?,
                import_max_games: number("CHESS_COACH_IMPORT_MAX", d.coach.import_max_games)?,
                min_plies: number("CHESS_COACH_MIN_PLIES", d.coach.min_plies)?,
                batch: number("CHESS_COACH_BATCH", d.coach.batch)?,
                max_backlog: number("CHESS_COACH_MAX_BACKLOG", d.coach.max_backlog)?,
                lease_seconds: number("CHESS_COACH_LEASE_SECONDS", d.coach.lease_seconds)?,
                discover_seconds: number("CHESS_COACH_DISCOVER_SECONDS", d.coach.discover_seconds)?,
                idle_seconds: number("CHESS_COACH_IDLE_SECONDS", d.coach.idle_seconds)?,
            },
            engine: EngineConfig {
                path,
                play_move_time_ms: number("CHESS_PLAY_MOVE_TIME_MS", d.engine.play_move_time_ms)?,
                sandbox_depth: number("CHESS_SANDBOX_DEPTH", d.engine.sandbox_depth)?,
                search_timeout_seconds: number(
                    "CHESS_SEARCH_TIMEOUT_SECONDS",
                    d.engine.search_timeout_seconds,
                )?,
                default_skill_level: number(
                    "CHESS_DEFAULT_SKILL_LEVEL",
                    d.engine.default_skill_level,
                )?,
                play_hash_mb: number("CHESS_PLAY_HASH_MB", d.engine.play_hash_mb)?,
                play_queue_wait_seconds: number(
                    "CHESS_PLAY_QUEUE_WAIT_SECONDS",
                    d.engine.play_queue_wait_seconds,
                )?,
                analysis_threads: number("CHESS_ANALYSIS_THREADS", d.engine.analysis_threads)?,
                analysis_hash_mb: number("CHESS_ANALYSIS_HASH_MB", d.engine.analysis_hash_mb)?,
                analysis_queue_wait_seconds: number(
                    "CHESS_ANALYSIS_QUEUE_WAIT_SECONDS",
                    d.engine.analysis_queue_wait_seconds,
                )?,
                review_hash_mb: number("CHESS_REVIEW_HASH_MB", d.engine.review_hash_mb)?,
                review_queue_wait_seconds: number(
                    "CHESS_REVIEW_QUEUE_WAIT_SECONDS",
                    d.engine.review_queue_wait_seconds,
                )?,
            },
            review: ReviewConfig {
                enabled: flag("CHESS_REVIEW_ENABLED", d.review.enabled)?,
                depth: number("CHESS_REVIEW_DEPTH", d.review.depth)?,
            },
            matches: MatchConfig {
                min_initial_seconds: number(
                    "CHESS_MATCH_MIN_INITIAL_SECONDS",
                    d.matches.min_initial_seconds,
                )?,
                max_initial_seconds: number(
                    "CHESS_MATCH_MAX_INITIAL_SECONDS",
                    d.matches.max_initial_seconds,
                )?,
                max_increment_seconds: number(
                    "CHESS_MATCH_MAX_INCREMENT_SECONDS",
                    d.matches.max_increment_seconds,
                )?,
                first_move_seconds: number(
                    "CHESS_MATCH_FIRST_MOVE_SECONDS",
                    d.matches.first_move_seconds,
                )?,
                waiting_seconds: number("CHESS_MATCH_WAITING_SECONDS", d.matches.waiting_seconds)?,
                abandon_grace_seconds: number(
                    "CHESS_MATCH_ABANDON_GRACE_SECONDS",
                    d.matches.abandon_grace_seconds,
                )?,
                heartbeat_seconds: number(
                    "CHESS_MATCH_HEARTBEAT_SECONDS",
                    d.matches.heartbeat_seconds,
                )?,
                ticket_seconds: number("CHESS_WS_TICKET_SECONDS", d.matches.ticket_seconds)?,
            },
        })
    }
}

impl Config {
    /// Is the server private to this machine? Only if it listens on a loopback address and is not behind a proxy that
    /// other machines can reach.
    pub fn listens_locally_only(&self) -> bool {
        if self.public_facing {
            return false;
        }
        let host = self
            .bind_address
            .trim()
            .trim_start_matches('[')
            .trim_end_matches(']');
        host.eq_ignore_ascii_case("localhost")
            || host
                .parse::<std::net::IpAddr>()
                .is_ok_and(|ip| ip.is_loopback())
    }

    /// Decides how sign-in works, and refuses the combinations that would leave the server open by accident:
    ///
    /// * `CHESS_AUTH` unset and the server listening on a public address: refused. Say `CHESS_AUTH=off` to run open on
    ///   purpose, or set up sign-in.
    /// * `CHESS_AUTH=dev` on a public address: refused. Dev tokens let anyone be anyone.
    /// * `CHESS_AUTH=iam` is allowed anywhere, but needs the IAM service's address, and on a public address (or behind a
    ///   proxy) that address must be `https`: the keys and the live checks must not cross a network unprotected.
    pub fn resolve_auth(&self) -> Result<AuthMode, String> {
        let local = self.listens_locally_only();
        match self.auth {
            Some(AuthMode::Iam) => {
                // Everything that makes the settings unusable is found here, so the server never starts half-configured.
                let client = self.iam.client_config()?;
                if !local
                    && !client
                        .issuer
                        .trim()
                        .to_ascii_lowercase()
                        .starts_with("https://")
                {
                    return Err(format!(
                        "CHESS_IAM_ISSUER={} is not an https address, and this server is open to other machines: tokens and keys would cross the network unprotected. {} Use the https address of the IAM service (plain http is only for a server on this machine).",
                        client.issuer,
                        self.reach()
                    ));
                }
                // Same rules as at runtime, so a bad address is a startup message and not a first-request failure.
                iam_client::IamClient::new(client).map_err(|e| format!("CHESS_IAM_*: {e}"))?;
                Ok(AuthMode::Iam)
            }
            Some(AuthMode::Dev) if !local => Err(format!(
                "CHESS_AUTH=dev lets anyone sign in as anyone, so it is only allowed while the server is private to this \
                 machine. {} Use CHESS_AUTH=iam, the real sign-in.",
                self.reach()
            )),
            Some(mode) => Ok(mode),
            None if local => Ok(AuthMode::Off),
            None => Err(format!(
                "{} Other machines can reach it, but sign-in is not set up, so anyone could use every game. Set \
                 CHESS_AUTH, or set CHESS_AUTH=off to run open on purpose.",
                self.reach()
            )),
        }
    }

    /// Why the server is not private, in words.
    fn reach(&self) -> String {
        if self.public_facing {
            "CHESS_PUBLIC_FACING is set, so the server is behind a proxy that other machines can reach.".to_string()
        } else {
            format!("It is listening on {}.", self.bind_address)
        }
    }
}

/// `app,jobs` into categories. An empty list is allowed (nothing on the console). An unknown name is an error that says so.
fn parse_categories(list: &str) -> Result<Vec<logbook::Category>, String> {
    list.split(',')
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .map(|name| {
            logbook::Category::parse(name).ok_or_else(|| {
                format!(
                    "CHESS_LOG_CONSOLE has '{name}', which is not one of access, app, jobs, engine."
                )
            })
        })
        .collect()
}

/// An instance id starts every match id this server makes, so it is kept short and plain.
pub fn valid_instance_id(id: &str) -> bool {
    (1..=12).contains(&id.len())
        && id
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
}

fn text(name: &str, default: String) -> String {
    std::env::var(name)
        .ok()
        .filter(|v| !v.trim().is_empty())
        .unwrap_or(default)
}

fn number<T: FromStr>(name: &str, default: T) -> Result<T, String> {
    match std::env::var(name) {
        Ok(v) if !v.trim().is_empty() => v
            .trim()
            .parse()
            .map_err(|_| format!("{name}='{v}' is not a valid number.")),
        _ => Ok(default),
    }
}

fn flag(name: &str, default: bool) -> Result<bool, String> {
    match std::env::var(name) {
        Ok(v) if !v.trim().is_empty() => match v.trim().to_ascii_lowercase().as_str() {
            "1" | "true" | "yes" | "on" => Ok(true),
            "0" | "false" | "no" | "off" => Ok(false),
            _ => Err(format!("{name}='{v}' must be true or false.")),
        },
        _ => Ok(default),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn on(address: &str, auth: Option<AuthMode>) -> Config {
        Config {
            bind_address: address.into(),
            auth,
            ..Config::default()
        }
    }

    #[test]
    fn loopback_addresses_are_local() {
        for local in [
            "127.0.0.1",
            "127.0.0.5",
            "::1",
            "[::1]",
            "localhost",
            "LOCALHOST",
        ] {
            assert!(on(local, None).listens_locally_only(), "{local}");
        }
        for public in ["0.0.0.0", "192.168.1.20", "::", "chess.example.com", ""] {
            assert!(!on(public, None).listens_locally_only(), "{public}");
        }
    }

    #[test]
    fn unset_auth_is_open_only_on_this_machine() {
        assert_eq!(on("127.0.0.1", None).resolve_auth(), Ok(AuthMode::Off));
        let refused = on("0.0.0.0", None).resolve_auth().unwrap_err();
        assert!(
            refused.contains("0.0.0.0") && refused.contains("CHESS_AUTH=off"),
            "{refused}"
        );
    }

    #[test]
    fn running_open_on_a_public_address_must_be_asked_for_by_name() {
        assert_eq!(
            on("0.0.0.0", Some(AuthMode::Off)).resolve_auth(),
            Ok(AuthMode::Off)
        );
    }

    #[test]
    fn dev_tokens_are_refused_on_a_public_address() {
        assert_eq!(
            on("127.0.0.1", Some(AuthMode::Dev)).resolve_auth(),
            Ok(AuthMode::Dev)
        );
        let refused = on("0.0.0.0", Some(AuthMode::Dev))
            .resolve_auth()
            .unwrap_err();
        assert!(refused.contains("anyone sign in as anyone"), "{refused}");
    }

    #[test]
    fn behind_a_proxy_is_not_private_even_on_loopback() {
        let behind = |auth| Config {
            bind_address: "127.0.0.1".into(),
            public_facing: true,
            auth,
            ..Config::default()
        };
        assert!(!behind(None).listens_locally_only());
        // The fake sign-in would be open to the whole internet through the proxy.
        let refused = behind(Some(AuthMode::Dev)).resolve_auth().unwrap_err();
        assert!(
            refused.contains("anyone sign in as anyone") && refused.contains("CHESS_PUBLIC_FACING"),
            "{refused}"
        );
        // Nor may it run unprotected by accident.
        let refused = behind(None).resolve_auth().unwrap_err();
        assert!(
            refused.contains("CHESS_PUBLIC_FACING") && refused.contains("CHESS_AUTH"),
            "{refused}"
        );
        assert_eq!(
            behind(Some(AuthMode::Off)).resolve_auth(),
            Ok(AuthMode::Off)
        );
    }

    #[test]
    fn the_console_shows_the_app_and_jobs_logs_and_not_the_api_timings_by_default() {
        let d = Config::default();
        assert_eq!(
            d.log_console,
            vec![logbook::Category::App, logbook::Category::Job]
        );
        assert!(!d.log_console.contains(&logbook::Category::Access));
        assert!(!d.log_console.contains(&logbook::Category::Engine));
    }

    #[test]
    fn console_logs_are_named_in_a_list() {
        use logbook::Category::*;
        assert_eq!(parse_categories("app, jobs"), Ok(vec![App, Job]));
        assert_eq!(
            parse_categories("ACCESS,job,Engine"),
            Ok(vec![Access, Job, Engine])
        );
        assert_eq!(parse_categories(""), Ok(vec![]));
        assert_eq!(parse_categories(" , "), Ok(vec![]));
        let error = parse_categories("app,timing").unwrap_err();
        assert!(
            error.contains("'timing'") && error.contains("access, app, jobs, engine"),
            "{error}"
        );
    }

    #[test]
    fn instance_ids_are_short_and_plain() {
        for good in ["main", "chess2", "a", "abcdefghij12"] {
            assert!(valid_instance_id(good), "{good}");
        }
        for bad in [
            "",
            "Main",
            "has-dash",
            "has space",
            "abcdefghijk123",
            "é",
            "a/b",
        ] {
            assert!(!valid_instance_id(bad), "{bad}");
        }
    }

    #[test]
    fn the_database_password_is_never_printed() {
        let config = DatabaseConfig {
            url: Some("mysql://chess:hunter2@db:3306/chess".into()),
            max_connections: 5,
            acquire_timeout_seconds: 5,
            migrate: true,
            id_block_size: 1_000_000,
            id_auto_extend: true,
        };
        assert!(!format!("{config:?}").contains("hunter2"));
        assert!(
            !format!(
                "{:?}",
                Config {
                    database: config.clone(),
                    ..Config::default()
                }
            )
            .contains("hunter2")
        );
        assert_eq!(config.describe(), "db:3306/chess");
        assert_eq!(
            DatabaseConfig {
                url: None,
                ..config
            }
            .describe(),
            "memory only"
        );
    }

    fn iam_settings(pairs: &[(&str, &str)]) -> Result<IamSettings, String> {
        let map: std::collections::HashMap<String, String> = pairs
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect();
        IamSettings::from_lookup(&IamSettings::default(), &|name| map.get(name).cloned())
    }

    #[test]
    fn the_iam_settings_have_the_documented_defaults() {
        let d = iam_settings(&[]).unwrap();
        assert_eq!(d.issuer, None);
        assert_eq!(d.audience, "chess");
        assert_eq!(d.client_id, "chess-web");
        assert_eq!(d.scope, "openid profile chess");
        assert_eq!(d.introspect, IntrospectMode::Off);
        assert_eq!((d.api_client_id, d.api_client_secret), (None, None));
        // blank is the same as unset
        let blank =
            iam_settings(&[("CHESS_IAM_AUDIENCE", "  "), ("CHESS_IAM_ISSUER", " ")]).unwrap();
        assert_eq!((blank.audience.as_str(), blank.issuer), ("chess", None));
    }

    #[test]
    fn the_iam_settings_are_read_from_the_environment_names() {
        let s = iam_settings(&[
            ("CHESS_IAM_ISSUER", " https://login.example.com "),
            ("CHESS_IAM_AUDIENCE", "chess2"),
            ("CHESS_IAM_CLIENT_ID", "board"),
            ("CHESS_IAM_SCOPE", "openid chess"),
            ("CHESS_IAM_INTROSPECT", " Always "),
            ("CHESS_IAM_API_CLIENT_ID", "chess-api"),
            ("CHESS_IAM_API_CLIENT_SECRET", " s3cret "),
        ])
        .unwrap();
        assert_eq!(s.issuer.as_deref(), Some("https://login.example.com"));
        assert_eq!(s.audience, "chess2");
        assert_eq!(s.client_id, "board");
        assert_eq!(s.scope, "openid chess");
        assert_eq!(s.introspect, IntrospectMode::Always);
        assert_eq!(s.api_client_id.as_deref(), Some("chess-api"));
        assert_eq!(
            s.api_client_secret.as_deref(),
            Some(" s3cret "),
            "a secret is not trimmed"
        );
        let refused = iam_settings(&[("CHESS_IAM_INTROSPECT", "sometimes")]).unwrap_err();
        assert!(
            refused.contains("CHESS_IAM_INTROSPECT") && refused.contains("off, always"),
            "{refused}"
        );
    }

    #[test]
    fn the_api_client_secret_is_never_printed() {
        let settings = IamSettings {
            issuer: Some("https://login.example.com".into()),
            api_client_id: Some("chess-api".into()),
            api_client_secret: Some("hunter2".into()),
            ..IamSettings::default()
        };
        let shown = format!(
            "{settings:?} {:?}",
            Config {
                iam: settings.clone(),
                ..Config::default()
            }
        );
        assert!(!shown.contains("hunter2"), "{shown}");
        assert!(shown.contains("chess-api"));
    }

    #[test]
    fn auth_names_parse() {
        assert_eq!("iam".parse::<AuthMode>(), Ok(AuthMode::Iam));
        assert_eq!("dev".parse::<AuthMode>(), Ok(AuthMode::Dev));
        assert_eq!(" OFF ".parse::<AuthMode>(), Ok(AuthMode::Off));
        assert!(
            "jwt"
                .parse::<AuthMode>()
                .unwrap_err()
                .contains("not one of")
        );
    }
}
