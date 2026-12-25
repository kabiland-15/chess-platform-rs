//! `/api/v1/settings`: a person's look-and-feel choices, kept with their account so every browser they sign in on has the
//! same board. What the choices are and how they are stored is in [`crate::settings`].

use axum::Json;
use axum::extract::State;
use chrono::{SecondsFormat, Utc};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::auth::{Caller, Principal};
use crate::dto::{ErrorBody, Validate};
use crate::error::{ApiError, ApiJson};
use crate::routes::AppState;
use crate::settings::{self, Packed};
use crate::store::SettingsRecord;

/// Settings need to belong to somebody.
fn person(caller: &Caller) -> Result<&Principal, ApiError> {
    caller.0.as_ref().ok_or_else(|| {
        ApiError::Conflict(
            "Settings are kept with a signed-in person, and this server is running with sign-in off. The board keeps them in this browser instead.".into(),
        )
    })
}

/// Any part of the settings. Checked against the real ones before the handler runs.
#[derive(Debug, Deserialize)]
#[serde(transparent)]
pub struct SettingsPatch(pub Value);

impl Validate for SettingsPatch {
    fn validate(&self) -> Vec<String> {
        // Against the defaults: the one rule that looks at the result (a way to move must stay on) is checked again against
        // the saved settings by the handler.
        Packed::defaults().apply(&self.0).err().unwrap_or_default()
    }
}

fn view(packed: &Packed, record: Option<&SettingsRecord>) -> Value {
    json!({
        "saved": record.is_some(),
        "updatedAt": record.map(|r| r.updated_at.and_utc().to_rfc3339_opts(SecondsFormat::Millis, true)),
        "settings": packed.to_json(),
    })
}

#[utoipa::path(
    get, path = "/api/v1/settings/options", tag = "Settings",
    summary = "What can be chosen",
    description = "Every setting, in groups (board, pieces, onBoard, movement): its name, what it is called, whether it is an on/off switch or a choice among named options, the options, and what it is when nobody has chosen. The web board builds its settings page from this. Open to everyone.",
    responses((status = 200, description = "The list."))
)]
pub(crate) async fn options() -> Json<Value> {
    Json(settings::options())
}

#[utoipa::path(
    get, path = "/api/v1/settings", tag = "Settings", security(("bearer" = [])),
    summary = "Your settings",
    description = "Your choices, by group: board (the squares and the room around them), pieces, onBoard (what is drawn on the board) and movement. A person who has never saved anything gets every default, and `saved` says false.",
    responses(
        (status = 200, description = "Your settings, whether you have saved any (`saved`), and when (`updatedAt`)."),
        (status = 401, description = "Not signed in.", body = ErrorBody),
        (status = 409, description = "The server runs with sign-in off, so there is nobody to keep them for.", body = ErrorBody),
    )
)]
pub(crate) async fn get_settings(
    State(state): State<AppState>,
    caller: Caller,
) -> Result<Json<Value>, ApiError> {
    let who = person(&caller)?;
    let record = state.store.load_settings(&who.subject).await?;
    Ok(Json(view(
        &Packed::from_record(record.as_ref()),
        record.as_ref(),
    )))
}

#[utoipa::path(
    put, path = "/api/v1/settings", tag = "Settings", security(("bearer" = [])),
    summary = "Save settings",
    description = "Send only what changes, grouped as in GET, for example a pieces group holding the new piece design. Everything you leave out stays as it was. The whole request is refused, with one reason per problem, if any part of it is not a known setting or not an allowed value, or if it would turn off both ways of moving a piece. The last save wins. The answer is the settings after the change, the same as GET.",
    request_body(content = Object, description = "The settings to change."),
    responses(
        (status = 200, description = "Saved. The settings as they now are."),
        (status = 400, description = "Not JSON, or a setting that does not exist or an option it does not have.", body = ErrorBody),
        (status = 401, description = "Not signed in.", body = ErrorBody),
        (status = 409, description = "The server runs with sign-in off.", body = ErrorBody),
        (status = 503, description = "The database could not be reached.", body = ErrorBody),
    )
)]
pub(crate) async fn put_settings(
    State(state): State<AppState>,
    caller: Caller,
    ApiJson(patch): ApiJson<SettingsPatch>,
) -> Result<Json<Value>, ApiError> {
    let who = person(&caller)?;
    let current = state.store.load_settings(&who.subject).await?;
    let packed = Packed::from_record(current.as_ref())
        .apply(&patch.0)
        .map_err(ApiError::Validation)?;
    let record = SettingsRecord {
        subject: who.subject.clone(),
        words: packed
            .to_record_words()
            .into_iter()
            .map(|(entity, bits)| (entity.to_string(), bits))
            .collect(),
        updated_at: Utc::now().naive_utc(),
    };
    state.store.save_settings(&record).await?;
    Ok(Json(view(&packed, Some(&record))))
}
