use anyhow::{Context, Result};
use axum::{
    Json, Router,
    extract::{Path, State},
    http::StatusCode,
    response::Html,
    routing::get,
};
use hmac::{Hmac, Mac};
use serde::{Deserialize, Serialize};
use sha2::Sha256;
use sqlx::{
    FromRow,
    sqlite::{SqliteConnectOptions, SqliteJournalMode, SqlitePool, SqlitePoolOptions},
};
use std::{
    collections::BTreeMap,
    str::FromStr,
    time::{SystemTime, UNIX_EPOCH},
};
use tera::{Context as TeraContext, Tera};

const MAX_SUBMITTED_AT_SKEW_SECONDS: i64 = 300;

type HmacSha256 = Hmac<Sha256>;

#[derive(Clone)]
pub struct AppState {
    db_pool: SqlitePool,
    secret: String,
    template_glob: String,
}

#[derive(Debug, Deserialize)]
struct SubmitLeaderboardRequest {
    runner_name: String,
    runner_message: String,
    race_map: String,
    race_time_ms: i64,
    signature: String,
    submitted_at: i64,
}

#[derive(Debug, Serialize)]
struct SubmitLeaderboardResponse {
    id: i64,
}

#[derive(Debug, Serialize)]
struct ErrorResponse {
    error: String,
}

#[derive(Debug, FromRow)]
struct LeaderboardRow {
    id: i64,
    runner_name: String,
    runner_message: String,
    race_map: String,
    race_time_ms: i64,
}

#[derive(Debug, Serialize)]
struct LeaderboardEntry {
    id: i64,
    runner_name: String,
    runner_message: String,
    race_time_ms: i64,
    race_time_formatted: String,
}

fn format_race_time(ms: i64) -> String {
    let total_ms = ms.unsigned_abs();
    let minutes = total_ms / 60_000;
    let seconds = (total_ms % 60_000) / 1000;
    let millis = total_ms % 1000;
    if minutes > 0 {
        format!("{minutes}m {seconds:02}s {millis:03}ms")
    } else {
        format!("{seconds}s {millis:03}ms")
    }
}

#[derive(Debug, Serialize)]
struct LeaderboardResponse {
    leaderboards: BTreeMap<String, Vec<LeaderboardEntry>>,
}

pub async fn build_state(database_url: &str, secret: String) -> Result<AppState> {
    let connect_options = SqliteConnectOptions::from_str(database_url)
        .context("parsing DATABASE_URL as sqlite connection options")?
        .create_if_missing(true)
        .journal_mode(SqliteJournalMode::Wal)
        .foreign_keys(true);

    let db_pool = SqlitePoolOptions::new()
        .max_connections(5)
        .connect_with(connect_options)
        .await
        .context("connecting to sqlite")?;

    sqlx::migrate!("./migrations")
        .run(&db_pool)
        .await
        .context("running migrations")?;

    let template_glob = "templates/**/*.html".to_string();
    Tera::new(&template_glob).context("loading templates")?;

    Ok(AppState {
        db_pool,
        secret,
        template_glob,
    })
}

pub fn build_router(state: AppState) -> Router {
    Router::new()
        .route("/", get(get_root))
        .route("/{design_id}", get(get_design))
        .route(
            "/api/v1/leaderboard",
            get(get_leaderboard).post(submit_leaderboard),
        )
        .with_state(state)
}

pub async fn serve(listener: tokio::net::TcpListener, app: Router) -> Result<()> {
    axum::serve(listener, app)
        .await
        .context("serving axum app")?;
    Ok(())
}

async fn submit_leaderboard(
    State(state): State<AppState>,
    Json(payload): Json<SubmitLeaderboardRequest>,
) -> Result<(StatusCode, Json<SubmitLeaderboardResponse>), (StatusCode, Json<ErrorResponse>)> {
    let now = current_unix_epoch_seconds().map_err(internal_error)?;
    if (now - payload.submitted_at).abs() > MAX_SUBMITTED_AT_SKEW_SECONDS {
        return Err(bad_request("submitted_at outside acceptable time window"));
    }

    if !verify_signature(&payload, &state.secret)? {
        return Err(unauthorized("invalid signature"));
    }

    let insert_result = sqlx::query(
        r#"
        INSERT INTO scoreboard (runner_name, runner_message, race_map, race_time_ms)
        VALUES (?1, ?2, ?3, ?4)
        "#,
    )
    .bind(&payload.runner_name)
    .bind(&payload.runner_message)
    .bind(&payload.race_map)
    .bind(payload.race_time_ms)
    .execute(&state.db_pool)
    .await
    .map_err(internal_error)?;

    Ok((
        StatusCode::CREATED,
        Json(SubmitLeaderboardResponse {
            id: insert_result.last_insert_rowid(),
        }),
    ))
}

async fn get_leaderboard(
    State(state): State<AppState>,
) -> Result<Json<LeaderboardResponse>, (StatusCode, Json<ErrorResponse>)> {
    let leaderboards = load_leaderboards(&state.db_pool).await?;
    Ok(Json(LeaderboardResponse { leaderboards }))
}

async fn get_root(
    State(state): State<AppState>,
) -> Result<Html<String>, (StatusCode, Json<ErrorResponse>)> {
    render_template(&state, "index.html").await
}

async fn get_design(
    State(state): State<AppState>,
    Path(design_id): Path<u32>,
) -> Result<Html<String>, (StatusCode, Json<ErrorResponse>)> {
    if !(1..=5).contains(&design_id) {
        return Err(bad_request("design_id must be between 1 and 5"));
    }
    render_template(&state, &format!("design{design_id}.html")).await
}

async fn render_template(
    state: &AppState,
    template_name: &str,
) -> Result<Html<String>, (StatusCode, Json<ErrorResponse>)> {
    let leaderboards = load_leaderboards(&state.db_pool).await?;

    let mut context = TeraContext::new();
    context.insert("leaderboards", &leaderboards);
    let html = Tera::new(&state.template_glob)
        .map_err(internal_error)?
        .render(template_name, &context)
        .map_err(internal_error)?;

    Ok(Html(html))
}

async fn load_leaderboards(
    db_pool: &SqlitePool,
) -> Result<BTreeMap<String, Vec<LeaderboardEntry>>, (StatusCode, Json<ErrorResponse>)> {
    let rows: Vec<LeaderboardRow> = sqlx::query_as(
        r#"
        SELECT id, runner_name, runner_message, race_map, race_time_ms
        FROM (
                SELECT
                    id,
                    runner_name,
                    runner_message,
                    race_map,
                    race_time_ms,
                    ROW_NUMBER() OVER (
                        PARTITION BY race_map
                        ORDER BY race_time_ms, id
                        ) AS rank_per_map
                FROM scoreboard
            ) ranked
        WHERE rank_per_map <= 3
        ORDER BY race_map, race_time_ms, id;
        "#,
    )
    .fetch_all(db_pool)
    .await
    .map_err(internal_error)?;

    let mut leaderboards: BTreeMap<String, Vec<LeaderboardEntry>> = BTreeMap::new();
    for row in rows {
        leaderboards
            .entry(row.race_map)
            .or_default()
            .push(LeaderboardEntry {
                id: row.id,
                runner_name: row.runner_name,
                runner_message: row.runner_message,
                race_time_formatted: format_race_time(row.race_time_ms),
                race_time_ms: row.race_time_ms,
            });
    }

    Ok(leaderboards)
}

fn build_canonical_message(payload: &SubmitLeaderboardRequest) -> String {
    format!(
        "{}|{}|{}|{}|{}",
        payload.runner_name,
        payload.runner_message,
        payload.race_map,
        payload.race_time_ms,
        payload.submitted_at
    )
}

fn verify_signature(
    payload: &SubmitLeaderboardRequest,
    secret: &str,
) -> Result<bool, (StatusCode, Json<ErrorResponse>)> {
    let signature_bytes = hex::decode(payload.signature.trim())
        .map_err(|_| bad_request("signature must be a valid hex string"))?;
    let mut mac = HmacSha256::new_from_slice(secret.as_bytes()).map_err(internal_error)?;
    mac.update(build_canonical_message(payload).as_bytes());
    Ok(mac.verify_slice(&signature_bytes).is_ok())
}

fn current_unix_epoch_seconds() -> Result<i64> {
    Ok(SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .context("system clock before unix epoch")?
        .as_secs() as i64)
}

fn bad_request(message: &str) -> (StatusCode, Json<ErrorResponse>) {
    (
        StatusCode::BAD_REQUEST,
        Json(ErrorResponse {
            error: message.to_string(),
        }),
    )
}

fn unauthorized(message: &str) -> (StatusCode, Json<ErrorResponse>) {
    (
        StatusCode::UNAUTHORIZED,
        Json(ErrorResponse {
            error: message.to_string(),
        }),
    )
}

fn internal_error<E: std::fmt::Display>(error: E) -> (StatusCode, Json<ErrorResponse>) {
    (
        StatusCode::INTERNAL_SERVER_ERROR,
        Json(ErrorResponse {
            error: format!("internal server error: {error}"),
        }),
    )
}
