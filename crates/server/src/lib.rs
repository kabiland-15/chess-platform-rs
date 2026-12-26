//! The HTTP API of the chess platform: the same `/api/v1` contract as the Java version, so the reference web board
//! (and any other client) works against either.
//!
//! * [`routes`]: the handlers and the router, with CORS and request timing.
//! * [`auth`]: who is calling. Tokens come from the separate IAM service; this crate only checks them.
//! * [`service`]: creating, moving, setting up, undoing, resigning and analysing. Rules come from `chess-core`, the
//!   engine from the `engine` crate.
//! * [`review`]: the background analysis of every move.
//! * [`domain`] and [`dto`]: the game as kept in memory, and the JSON it is shown as.
//! * [`logging`]: the two plain-text log files.

pub mod auth;
pub mod coach_engine;
pub mod coach_plan_routes;
pub mod coach_routes;
pub mod config;
pub mod domain;
pub mod dto;
pub mod engines;
pub mod error;
pub mod live;
pub mod logging;
pub mod match_dto;
pub mod match_routes;
pub mod matches;
pub mod middleware;
pub mod openapi;
pub mod puzzle_dto;
pub mod puzzle_routes;
pub mod puzzles;
pub mod review;
pub mod routes;
mod saved;
pub mod service;
pub mod settings;
pub mod settings_routes;
pub mod startup;
pub mod store;
mod web;

/// The coach's logic, re-exported so the server's tests and binaries name it through one crate.
pub use ::coach;
pub use config::Config;
pub use routes::{AppState, router};
