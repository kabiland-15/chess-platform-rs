//! Talks UCI to one long-lived Stockfish process over its stdin and stdout.
//!
//! A single task (the "actor") owns the process. Every operation, from a health check to a search, runs on that task as
//! one unit, so two requests can never interleave their UCI commands. If the process dies during an operation it is
//! restarted once and the operation is tried again. If it dies a second time the caller gets
//! [`EngineError::Unavailable`]. Nothing else in the platform starts Stockfish.
//!
//! Two behaviours are new compared with the Java version:
//!
//! * A caller that goes away (its future is dropped, because the browser tab closed) takes its search with it: a queued
//!   search is skipped, and a running one is sent `stop`.
//! * The queue wait is enforced with a race-free claim, so a search is either started or rejected, never both.

use std::collections::BTreeMap;
use std::process::Stdio;
use std::sync::Arc;
use std::sync::atomic::{AtomicU8, AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use chess_core::{Color, Score};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin, Command};
use tokio::sync::{mpsc, oneshot};

use crate::ChessEngine;
use crate::error::{EngineError, EngineStatus, FIX_COMMAND};
use crate::info::{Info, parse_info};
use crate::model::{EngineLine, EngineSettings, Lane, SearchRequest, SearchResult};

/// A search that waited this long behind other searches is logged as SLOW.
const SLOW_QUEUE: Duration = Duration::from_secs(2);
/// A search that ran this long is logged as SLOW.
const SLOW_RUN: Duration = Duration::from_secs(5);
const RETRY_AFTER_SECS: u32 = 5;

const WAITING: u8 = 0;
const RUNNING: u8 = 1;
const GAVE_UP: u8 = 2;

type SearchReply = Result<SearchResult, EngineError>;

// ---------------------------------------------------------------------- the public handle

/// One Stockfish process behind a queue. Cheap to share: wrap it in an `Arc`.
pub struct StockfishEngine {
    settings: EngineSettings,
    jobs: mpsc::UnboundedSender<Job>,
    /// Searches submitted and not yet finished, the running one included. Only used for the timing log.
    pending: Arc<AtomicUsize>,
}

impl StockfishEngine {
    /// Creates the engine and its queue. The process itself is started by [`start`](Self::start) or by the first
    /// search. Must be called inside a Tokio runtime.
    pub fn new(settings: EngineSettings) -> StockfishEngine {
        let (jobs, queue) = mpsc::unbounded_channel();
        let actor = Actor {
            settings: settings.clone(),
            session: None,
        };
        tokio::spawn(actor.run(queue));
        StockfishEngine {
            settings,
            jobs,
            pending: Arc::new(AtomicUsize::new(0)),
        }
    }

    /// The label from the settings, such as "play" or "analysis".
    pub fn name(&self) -> &str {
        &self.settings.name
    }

    /// True while a search is running or waiting for its turn. Does not touch the queue, so it never blocks.
    pub fn has_pending_searches(&self) -> bool {
        self.pending.load(Ordering::SeqCst) > 0
    }

    /// Starts the process now and checks the handshake. Returns the engine's name.
    ///
    /// Fails with [`EngineError::NotConfigured`] when `STOCKFISH_PATH` is not set, and with
    /// [`EngineError::Unavailable`] when the binary cannot be started or does not speak UCI.
    pub async fn start(&self) -> Result<String, EngineError> {
        if !self.settings.is_configured() {
            return Err(EngineError::NotConfigured);
        }
        let (reply, answer) = oneshot::channel();
        self.jobs
            .send(Job::Start { reply })
            .map_err(|_| shut_down())?;
        let name = answer.await.map_err(|_| shut_down())??;
        tracing::info!("Stockfish started: {name}");
        Ok(name)
    }

    /// Stops the process. Safe to call more than once.
    pub async fn close(&self) {
        let (reply, answer) = oneshot::channel();
        if self.jobs.send(Job::Close { reply }).is_ok() {
            let _ = answer.await;
        }
    }
}

fn shut_down() -> EngineError {
    EngineError::Unavailable("The engine has been shut down.".into())
}

#[async_trait]
impl ChessEngine for StockfishEngine {
    async fn search(&self, request: SearchRequest) -> Result<SearchResult, EngineError> {
        if !self.settings.is_configured() {
            return Err(EngineError::NotConfigured);
        }
        let submitted = Instant::now();
        let ahead = self.pending.fetch_add(1, Ordering::SeqCst);
        let _pending = PendingGuard(self.pending.clone());

        let claim = Arc::new(AtomicU8::new(WAITING));
        // If this future is dropped before the search starts, the queued job is skipped.
        let _claim = ClaimGuard(claim.clone());
        // If it is dropped at any point (the caller went away), the timing log says so.
        let mut cancelled = CancelledLog {
            armed: true,
            lane: self.settings.name.clone(),
            limit: request.limit.command(),
            submitted,
        };
        let (started_tx, started_rx) = oneshot::channel();
        let (done_tx, done_rx) = oneshot::channel();
        let job = SearchJob {
            request: request.clone(),
            claim: claim.clone(),
            started: started_tx,
            done: done_tx,
        };
        self.jobs.send(Job::Search(job)).map_err(|_| shut_down())?;

        let (outcome, started_at) = self.await_outcome(&claim, started_rx, done_rx).await;
        cancelled.armed = false;
        self.log_search(&request, submitted, started_at, ahead, &outcome);
        outcome
    }

    async fn status(&self) -> EngineStatus {
        if !self.settings.is_configured() {
            return EngineStatus::Down {
                message: EngineError::NotConfigured.to_string(),
            };
        }
        let (reply, answer) = oneshot::channel();
        if self.jobs.send(Job::Status { reply }).is_err() {
            return EngineStatus::Down {
                message: "The engine has been shut down.".into(),
            };
        }
        match tokio::time::timeout(self.settings.status_timeout, answer).await {
            Ok(Ok(status)) => status,
            Ok(Err(_)) => EngineStatus::Down {
                message: "Interrupted while checking the engine.".into(),
            },
            // `answer` is dropped here, so the actor skips the check when it gets to it.
            Err(_) => EngineStatus::Busy {
                message: format!(
                    "The engine is busy with a search and did not reach isready in {} ms.",
                    self.settings.status_timeout.as_millis()
                ),
            },
        }
    }
}

impl StockfishEngine {
    /// Waits for the search to start (within the queue cap) and then to finish.
    async fn await_outcome(
        &self,
        claim: &AtomicU8,
        mut started: oneshot::Receiver<Instant>,
        done: oneshot::Receiver<SearchReply>,
    ) -> (SearchReply, Option<Instant>) {
        let started_at = match self.settings.max_queue_wait {
            Some(cap) => match tokio::time::timeout(cap, &mut started).await {
                Ok(at) => at.ok(),
                Err(_) => {
                    // Whoever wins this race decides: either the search runs, or it never starts.
                    if claim
                        .compare_exchange(WAITING, GAVE_UP, Ordering::SeqCst, Ordering::SeqCst)
                        .is_ok()
                    {
                        let message = format!(
                            "Stockfish is busy with other searches: this request waited {} s for its turn on the {} \
                             engine and was not started. Try again in a few seconds.",
                            cap.as_secs(),
                            self.settings.name
                        );
                        return (
                            Err(EngineError::Busy {
                                message,
                                retry_after_secs: RETRY_AFTER_SECS,
                            }),
                            None,
                        );
                    }
                    // It started in the instant between the timeout and now: carry on and wait for it.
                    started.await.ok()
                }
            },
            None => started.await.ok(),
        };
        let outcome = match done.await {
            Ok(reply) => reply,
            Err(_) => Err(shut_down()),
        };
        (outcome, started_at)
    }

    /// One line per search in the timing log: how long it waited behind other searches (`queued`) and how long
    /// Stockfish then spent on it (`ran`).
    fn log_search(
        &self,
        request: &SearchRequest,
        submitted: Instant,
        started_at: Option<Instant>,
        ahead: usize,
        outcome: &SearchReply,
    ) {
        let now = Instant::now();
        let queued = started_at
            .unwrap_or(now)
            .saturating_duration_since(submitted);
        let ran = started_at.map_or(Duration::ZERO, |s| now.saturating_duration_since(s));
        let reached = outcome
            .as_ref()
            .ok()
            .and_then(|r| r.lines.iter().map(|l| l.depth).max())
            .unwrap_or(0);
        let fen = request
            .position
            .resulting()
            .map(|p| p.fen())
            .unwrap_or_else(|_| request.position.start_fen.clone());
        let result = match outcome {
            Ok(_) => "ok".to_string(),
            Err(EngineError::Busy { .. }) => "REJECTED-BUSY".to_string(),
            Err(e) => format!("FAILED({e})"),
        };
        let slow = queued >= SLOW_QUEUE || ran >= SLOW_RUN;
        let lane = &self.settings.name;
        let limit = request.limit.command();
        let (queued_ms, ran_ms) = (queued.as_millis(), ran.as_millis());
        let (multipv, skill) = (request.multi_pv, request.skill_level);
        if outcome.is_err() || slow {
            let marker = if slow { " SLOW" } else { "" };
            logbook::engine!(
                warn,
                "search",
                "lane={lane} {result} queued={queued_ms}ms ran={ran_ms}ms searchesAhead={ahead} \
                 limit='{limit}' multipv={multipv} skill={skill} reachedDepth={reached} fen=\"{fen}\"{marker}"
            );
        } else if request.lane == Lane::Review {
            // A game's review is one short search per position. Only the slow or failed ones are worth a line.
            logbook::engine!(
                debug,
                "search",
                "lane={lane} {result} queued={queued_ms}ms ran={ran_ms}ms searchesAhead={ahead} \
                 limit='{limit}' multipv={multipv} skill={skill} reachedDepth={reached} fen=\"{fen}\""
            );
        } else {
            logbook::engine!(
                info,
                "search",
                "lane={lane} {result} queued={queued_ms}ms ran={ran_ms}ms searchesAhead={ahead} \
                 limit='{limit}' multipv={multipv} skill={skill} reachedDepth={reached} fen=\"{fen}\""
            );
        }
    }
}

/// Writes the engine-log line for a search whose caller went away before it finished.
struct CancelledLog {
    armed: bool,
    lane: String,
    limit: String,
    submitted: Instant,
}

impl Drop for CancelledLog {
    fn drop(&mut self) {
        if self.armed {
            logbook::engine!(
                warn,
                "search",
                "lane={} CANCELLED after {}ms: the caller went away. Queued searches are skipped and a running one is stopped. limit='{}'",
                self.lane,
                self.submitted.elapsed().as_millis(),
                self.limit
            );
        }
    }
}

struct PendingGuard(Arc<AtomicUsize>);

impl Drop for PendingGuard {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

/// Marks the search as abandoned if the caller goes away before it starts.
struct ClaimGuard(Arc<AtomicU8>);

impl Drop for ClaimGuard {
    fn drop(&mut self) {
        let _ = self
            .0
            .compare_exchange(WAITING, GAVE_UP, Ordering::SeqCst, Ordering::SeqCst);
    }
}

// ---------------------------------------------------------------------- the queue and its owner

enum Job {
    Start {
        reply: oneshot::Sender<Result<String, EngineError>>,
    },
    Status {
        reply: oneshot::Sender<EngineStatus>,
    },
    Search(SearchJob),
    Close {
        reply: oneshot::Sender<()>,
    },
}

struct SearchJob {
    request: SearchRequest,
    claim: Arc<AtomicU8>,
    /// Told the moment the search reaches the front of the queue.
    started: oneshot::Sender<Instant>,
    /// Answered when the search ends. If the receiver is dropped meanwhile, the search is cancelled.
    done: oneshot::Sender<SearchReply>,
}

/// Why an operation on the process failed.
enum Failure {
    /// The process died, closed its output, or stopped answering. Handled by restarting once.
    Died(String),
    /// Not worth a retry: the binary cannot start, is not Stockfish, or the request itself is bad.
    Fatal(EngineError),
}

enum Op<'a> {
    Start,
    Ping,
    Search {
        request: &'a SearchRequest,
        done: &'a mut oneshot::Sender<SearchReply>,
    },
}

enum Output {
    Started(String),
    Pong(String),
    Searched(SearchOutcome),
}

enum SearchOutcome {
    Done(SearchResult),
    /// The caller went away. The engine was told to stop and its answer was discarded.
    Cancelled,
}

struct Actor {
    settings: EngineSettings,
    /// Created, used and replaced only on this task.
    session: Option<Session>,
}

impl Actor {
    async fn run(mut self, mut queue: mpsc::UnboundedReceiver<Job>) {
        while let Some(job) = queue.recv().await {
            match job {
                Job::Start { reply } => {
                    let result = match self.execute(&mut Op::Start).await {
                        Ok(Output::Started(name)) => Ok(name),
                        Ok(_) => unreachable!("Start answers Started"),
                        Err(e) => Err(e),
                    };
                    let _ = reply.send(result);
                }
                Job::Status { reply } => {
                    if reply.is_closed() {
                        continue; // the caller gave up waiting
                    }
                    let status = match self.execute(&mut Op::Ping).await {
                        Ok(Output::Pong(name)) => EngineStatus::Up { name },
                        Ok(_) => unreachable!("Ping answers Pong"),
                        Err(e) => EngineStatus::Down {
                            message: e.to_string(),
                        },
                    };
                    let _ = reply.send(status);
                }
                Job::Search(job) => self.search(job).await,
                Job::Close { reply } => {
                    self.discard_session(true).await;
                    let _ = reply.send(());
                    return;
                }
            }
        }
        // Every handle is gone. Dropping the session kills the process.
    }

    async fn search(&mut self, job: SearchJob) {
        let SearchJob {
            request,
            claim,
            started,
            mut done,
        } = job;
        // Claim the turn. If the caller already gave up (timed out, or went away), the search never starts.
        if claim
            .compare_exchange(WAITING, RUNNING, Ordering::SeqCst, Ordering::SeqCst)
            .is_err()
        {
            return;
        }
        let _ = started.send(Instant::now());
        let reply = match self
            .execute(&mut Op::Search {
                request: &request,
                done: &mut done,
            })
            .await
        {
            Ok(Output::Searched(SearchOutcome::Done(result))) => Ok(result),
            Ok(Output::Searched(SearchOutcome::Cancelled)) => return,
            Ok(_) => unreachable!("Search answers Searched"),
            Err(e) => Err(e),
        };
        let _ = done.send(reply);
    }

    /// Runs one operation. If the process dies, restarts it once and tries again.
    async fn execute(&mut self, op: &mut Op<'_>) -> Result<Output, EngineError> {
        let settings = self.settings.clone();
        let mut last = String::new();
        for attempt in 1..=2 {
            let failure = match self.ensure_started().await {
                Ok(session) => match run_op(&settings, session, op).await {
                    Ok(output) => return Ok(output),
                    Err(failure) => failure,
                },
                Err(failure) => failure,
            };
            match failure {
                Failure::Fatal(e) => return Err(e),
                Failure::Died(why) => {
                    self.discard_session(false).await;
                    if attempt == 1 {
                        tracing::warn!("Stockfish died ({why}). Restarting it once.");
                    }
                    last = why;
                }
            }
        }
        Err(EngineError::Unavailable(format!(
            "Stockfish stopped responding twice in a row ({last}). The request was not answered. Check that \
             STOCKFISH_PATH points to a working Stockfish binary: {}",
            settings.path.as_deref().unwrap_or("")
        )))
    }

    async fn ensure_started(&mut self) -> Result<&mut Session, Failure> {
        let alive = match self.session.as_mut() {
            Some(session) => session.is_alive(),
            None => false,
        };
        if !alive {
            self.discard_session(false).await;
            self.session = Some(launch(&self.settings).await?);
        }
        Ok(self.session.as_mut().expect("just started"))
    }

    async fn discard_session(&mut self, polite: bool) {
        if let Some(mut session) = self.session.take() {
            if polite {
                let _ = session.send("quit").await;
            }
            let _ = session.child.start_kill();
        }
    }
}

async fn run_op(
    settings: &EngineSettings,
    session: &mut Session,
    op: &mut Op<'_>,
) -> Result<Output, Failure> {
    match op {
        Op::Start => Ok(Output::Started(session.name.clone())),
        Op::Ping => {
            session.drain();
            session.sync(settings.handshake_timeout).await?;
            Ok(Output::Pong(session.name.clone()))
        }
        Op::Search { request, done } => run_search(settings, session, request, done)
            .await
            .map(Output::Searched),
    }
}

// ---------------------------------------------------------------------- the search itself

async fn run_search(
    settings: &EngineSettings,
    s: &mut Session,
    request: &SearchRequest,
    done: &mut oneshot::Sender<SearchReply>,
) -> Result<SearchOutcome, Failure> {
    // Everything that can be wrong with the request is found before a single command is sent.
    let position_command = request.position.command().map_err(Failure::Fatal)?;
    let end = request.position.resulting().map_err(Failure::Fatal)?;

    let hs = settings.handshake_timeout;
    s.drain();
    s.send("ucinewgame").await?;
    s.sync(hs).await?;
    s.send(&format!(
        "setoption name Skill Level value {}",
        request.skill_level
    ))
    .await?;
    s.send(&format!(
        "setoption name MultiPV value {}",
        request.multi_pv
    ))
    .await?;
    s.sync(hs).await?;
    s.send(&position_command).await?;
    s.send(&request.limit.command()).await?;

    let mut latest: BTreeMap<u32, Info> = BTreeMap::new();
    let mut collect = |line: &str| {
        if let Some(info) = parse_info(line) {
            match latest.get(&info.multipv) {
                Some(old) if info.depth < old.depth => {}
                _ => {
                    latest.insert(info.multipv, info);
                }
            }
        }
    };

    let timeout = match request.limit {
        crate::model::SearchLimit::MoveTimeMillis(ms) => {
            Duration::from_millis(ms) + settings.stop_grace
        }
        crate::model::SearchLimit::Depth(_) => settings.search_timeout,
    };
    let is_bestmove = |l: &str| l.starts_with("bestmove");
    let finished = match s
        .read_until(is_bestmove, timeout, &mut collect, Some(done))
        .await?
    {
        Read::Matched(line) => line,
        Read::Cancelled => {
            // Nobody is waiting for the answer any more. Stop the engine and throw its answer away.
            s.send("stop").await?;
            return match s
                .read_until(is_bestmove, settings.stop_grace, |_| {}, None)
                .await?
            {
                Read::Matched(_) => Ok(SearchOutcome::Cancelled),
                _ => Err(Failure::Died("no bestmove after stop".into())),
            };
        }
        Read::TimedOut => {
            logbook::engine!(
                warn,
                "search",
                "TIMEOUT limit='{}' exceeded {} ms. Sending stop and using what the engine has so far.",
                request.limit.command(),
                timeout.as_millis()
            );
            s.send("stop").await?;
            match s
                .read_until(is_bestmove, settings.stop_grace, &mut collect, None)
                .await?
            {
                Read::Matched(line) => line,
                _ => return Err(Failure::Died("no bestmove after stop".into())),
            }
        }
    };

    let best = finished
        .split_whitespace()
        .nth(1)
        .filter(|m| *m != "(none)")
        .map(str::to_string);

    let mut lines = Vec::new();
    for info in latest.values() {
        if info.multipv > request.multi_pv {
            continue;
        }
        let from_side_to_move = match (info.cp, info.mate) {
            (Some(cp), _) => Score::centipawns(cp),
            (None, Some(mate)) => Score::mate_in(mate),
            (None, None) => continue,
        };
        let white = if end.turn() == Color::White {
            from_side_to_move
        } else {
            from_side_to_move.negate()
        };
        let san = end.san_line(&info.pv);
        let uci = info.pv[..san.len()].to_vec();
        lines.push(EngineLine {
            multipv: info.multipv,
            depth: info.depth,
            score: white,
            uci,
            san,
        });
    }
    Ok(SearchOutcome::Done(SearchResult {
        lines,
        best_move_uci: best,
    }))
}

// ---------------------------------------------------------------------- one process

/// The running process and its output, read by a helper task so reads can time out.
struct Session {
    child: Child,
    stdin: ChildStdin,
    /// `Some(line)` for each output line, `None` when the process closed its output.
    lines: mpsc::UnboundedReceiver<Option<String>>,
    name: String,
}

enum Read {
    Matched(String),
    TimedOut,
    /// The caller dropped the receiver of the search's answer.
    Cancelled,
}

impl Session {
    fn is_alive(&mut self) -> bool {
        matches!(self.child.try_wait(), Ok(None))
    }

    async fn send(&mut self, command: &str) -> Result<(), Failure> {
        tracing::trace!("-> {command}");
        let died = |e: std::io::Error| Failure::Died(format!("could not write '{command}': {e}"));
        self.stdin
            .write_all(format!("{command}\n").as_bytes())
            .await
            .map_err(died)?;
        self.stdin.flush().await.map_err(died)
    }

    /// Forget output left over from an earlier operation.
    fn drain(&mut self) {
        while self.lines.try_recv().is_ok() {}
    }

    /// `isready`, then wait for `readyok`.
    async fn sync(&mut self, within: Duration) -> Result<(), Failure> {
        self.send("isready").await?;
        match self
            .read_until(|l| l == "readyok", within, |_| {}, None)
            .await?
        {
            Read::Matched(_) => Ok(()),
            _ => Err(Failure::Died(format!(
                "no readyok within {} ms",
                within.as_millis()
            ))),
        }
    }

    /// Reads lines, handing each to `sink`, until one matches `stop`, the time runs out, or the caller goes away.
    /// Fails if the process ended.
    async fn read_until(
        &mut self,
        stop: impl Fn(&str) -> bool,
        within: Duration,
        mut sink: impl FnMut(&str),
        mut cancel: Option<&mut oneshot::Sender<SearchReply>>,
    ) -> Result<Read, Failure> {
        let deadline = tokio::time::Instant::now() + within;
        loop {
            let next = tokio::time::timeout_at(deadline, self.lines.recv());
            let received = match cancel.as_deref_mut() {
                Some(caller) => {
                    tokio::select! {
                        biased;
                        _ = caller.closed() => return Ok(Read::Cancelled),
                        received = next => received,
                    }
                }
                None => next.await,
            };
            match received {
                Err(_) => return Ok(Read::TimedOut),
                Ok(None) | Ok(Some(None)) => {
                    let code = self.exit_code().await;
                    return Err(Failure::Died(format!(
                        "the process ended (exit code {code})"
                    )));
                }
                Ok(Some(Some(line))) => {
                    tracing::trace!("<- {line}");
                    sink(&line);
                    if stop(&line) {
                        return Ok(Read::Matched(line));
                    }
                }
            }
        }
    }

    async fn exit_code(&mut self) -> String {
        match tokio::time::timeout(Duration::from_millis(500), self.child.wait()).await {
            Ok(Ok(status)) => status
                .code()
                .map_or_else(|| "none".into(), |c| c.to_string()),
            Ok(Err(_)) => "unknown".into(),
            Err(_) => "still running".into(),
        }
    }
}

async fn launch(settings: &EngineSettings) -> Result<Session, Failure> {
    let started = Instant::now();
    let path = settings.path.clone().unwrap_or_default();
    let mut child = Command::new(&path)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .map_err(|e| {
            Failure::Fatal(EngineError::Unavailable(format!(
                "Could not start Stockfish from STOCKFISH_PATH='{path}': {e}. Fix the path, for example: {FIX_COMMAND}"
            )))
        })?;
    let stdin = child.stdin.take().expect("stdin was piped");
    let stdout = child.stdout.take().expect("stdout was piped");

    let (tx, lines) = mpsc::unbounded_channel();
    tokio::spawn(async move {
        let mut reader = BufReader::new(stdout).lines();
        while let Ok(Some(line)) = reader.next_line().await {
            if tx.send(Some(line)).is_err() {
                return;
            }
        }
        let _ = tx.send(None); // the process went away; the reader of `lines` finds out from this
    });

    let mut session = Session {
        child,
        stdin,
        lines,
        name: "Stockfish".into(),
    };

    session.send("uci").await?;
    let (mut name, mut has_skill, mut has_multipv) = (None, false, false);
    let handshake = session
        .read_until(
            |l| l == "uciok",
            settings.handshake_timeout,
            |l| {
                if let Some(n) = l.strip_prefix("id name ") {
                    name = Some(n.trim().to_string());
                }
                has_skill |= l.starts_with("option name Skill Level ");
                has_multipv |= l.starts_with("option name MultiPV ");
            },
            None,
        )
        .await?;
    if !matches!(handshake, Read::Matched(_)) {
        return Err(Failure::Died(format!(
            "no uciok within {} ms",
            settings.handshake_timeout.as_millis()
        )));
    }
    if !has_skill || !has_multipv {
        return Err(Failure::Fatal(EngineError::Unavailable(format!(
            "'{path}' answered uci but has no Skill Level or MultiPV option, so it is not Stockfish."
        ))));
    }
    if let Some(n) = name {
        session.name = n;
    }
    if settings.threads > 0 {
        session
            .send(&format!(
                "setoption name Threads value {}",
                settings.threads
            ))
            .await?;
    }
    if settings.hash_mb > 0 {
        session
            .send(&format!("setoption name Hash value {}", settings.hash_mb))
            .await?;
    }
    session.sync(settings.handshake_timeout).await?;

    logbook::engine!(
        info,
        "launch",
        "lane={} ran={}ms name='{}' threads={} hashMb={}",
        settings.name,
        started.elapsed().as_millis(),
        session.name,
        if settings.threads > 0 {
            settings.threads.to_string()
        } else {
            "default".into()
        },
        if settings.hash_mb > 0 {
            settings.hash_mb.to_string()
        } else {
            "default".into()
        },
    );
    Ok(session)
}
