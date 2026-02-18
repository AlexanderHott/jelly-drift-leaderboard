use anyhow::Context;
use hmac::{Hmac, Mac};
use reqwest::{Client, StatusCode};
use serde::Serialize;
use serde_json::{Value, json};
use sha2::Sha256;
use std::{
    net::SocketAddr,
    path::Path,
    time::{SystemTime, UNIX_EPOCH},
};
use tempfile::TempDir;
use tokio::task::JoinHandle;

type HmacSha256 = Hmac<Sha256>;

const API_PATH: &str = "/api/v1/leaderboard";
const ROOT_PATH: &str = "/";
const TEST_SECRET: &str = "test-secret";

struct TestServer {
    _tmp_dir: TempDir,
    client: Client,
    base_url: String,
    server_task: JoinHandle<()>,
}

impl Drop for TestServer {
    fn drop(&mut self) {
        self.server_task.abort();
    }
}

#[derive(Serialize, Clone)]
struct SubmitPayload {
    runner_name: String,
    runner_message: String,
    race_map: String,
    race_time_ms: i64,
    signature: String,
    submitted_at: i64,
}

impl SubmitPayload {
    fn new(
        runner_name: &str,
        runner_message: &str,
        race_map: &str,
        race_time_ms: i64,
        submitted_at: i64,
        signing_secret: &str,
    ) -> Self {
        let mut payload = Self {
            runner_name: runner_name.to_string(),
            runner_message: runner_message.to_string(),
            race_map: race_map.to_string(),
            race_time_ms,
            signature: String::new(),
            submitted_at,
        };
        payload.signature = sign_payload(&payload, signing_secret);
        payload
    }
}

#[tokio::test]
async fn submit_and_fetch_leaderboard_happy_path() {
    let server = spawn_test_server().await;
    let now = now_unix_seconds();

    let payload = SubmitPayload::new("ott", "🗿🗿🗿", "🗿🗿🗿", 8421, now, TEST_SECRET);
    let submit = server
        .client
        .post(server.url(API_PATH))
        .json(&payload)
        .send()
        .await
        .context("sending leaderboard submission request")
        .expect("submit request should complete");

    assert_eq!(submit.status(), StatusCode::CREATED);
    let submit_body: Value = submit
        .json()
        .await
        .context("parsing leaderboard submission response")
        .expect("submit body should be JSON");
    let created_id = submit_body["id"]
        .as_i64()
        .context("extracting created id from submit response")
        .expect("submit response should include numeric id");
    assert!(created_id > 0);

    let leaderboard = server
        .client
        .get(server.url(API_PATH))
        .send()
        .await
        .expect("leaderboard request should complete");

    assert_eq!(leaderboard.status(), StatusCode::OK);
    let body: Value = leaderboard
        .json()
        .await
        .expect("leaderboard response should be JSON");
    let first_entry = &body["leaderboards"]["🗿🗿🗿"][0];
    assert_eq!(first_entry["id"].as_i64(), Some(created_id));
    assert_eq!(first_entry["runner_name"].as_str(), Some("ott"));
    assert_eq!(first_entry["runner_message"].as_str(), Some("🗿🗿🗿"));
    assert_eq!(first_entry["race_time_ms"].as_i64(), Some(8421));
}

#[tokio::test]
async fn submit_with_invalid_signature_returns_401() {
    let server = spawn_test_server().await;
    let now = now_unix_seconds();

    let payload = SubmitPayload::new("ott", "drifting", "🗿🗿🗿", 8421, now, "wrong-secret");
    let response = server
        .client
        .post(server.url(API_PATH))
        .json(&payload)
        .send()
        .await
        .expect("submit request should complete");

    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    let body: Value = response
        .json()
        .await
        .expect("error response should be JSON");
    assert_eq!(body["error"].as_str(), Some("invalid signature"));
}

#[tokio::test]
async fn submit_with_stale_timestamp_returns_400() {
    let server = spawn_test_server().await;
    let stale_ts = now_unix_seconds() - 1000;

    let payload = SubmitPayload::new("ott", "drifting", "🗿🗿🗿", 8421, stale_ts, TEST_SECRET);
    let response = server
        .client
        .post(server.url(API_PATH))
        .json(&payload)
        .send()
        .await
        .expect("submit request should complete");

    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    let body: Value = response
        .json()
        .await
        .expect("error response should be JSON");
    assert_eq!(
        body["error"].as_str(),
        Some("submitted_at outside acceptable time window")
    );
}

#[tokio::test]
async fn leaderboard_returns_top_3_per_map() {
    let server = spawn_test_server().await;
    let now = now_unix_seconds();

    let submissions = vec![
        ("runner_1", 10300),
        ("runner_2", 9900),
        ("runner_3", 11100),
        ("runner_4", 10050),
    ];

    for (idx, (name, time_ms)) in submissions.iter().enumerate() {
        let payload = SubmitPayload::new(
            name,
            &format!("run_{idx}"),
            "volcano",
            *time_ms,
            now + idx as i64,
            TEST_SECRET,
        );
        let response = server
            .client
            .post(server.url(API_PATH))
            .json(&payload)
            .send()
            .await
            .expect("submit request should complete");
        assert_eq!(response.status(), StatusCode::CREATED);
    }

    let leaderboard = server
        .client
        .get(server.url(API_PATH))
        .send()
        .await
        .expect("leaderboard request should complete");
    assert_eq!(leaderboard.status(), StatusCode::OK);

    let body: Value = leaderboard
        .json()
        .await
        .expect("leaderboard response should be JSON");
    let entries = body["leaderboards"]["volcano"]
        .as_array()
        .expect("volcano leaderboard should be array");

    assert_eq!(entries.len(), 3);

    let top_times: Vec<i64> = entries
        .iter()
        .map(|entry| {
            entry["race_time_ms"]
                .as_i64()
                .expect("entry should include race_time_ms")
        })
        .collect();
    assert_eq!(top_times, vec![9900, 10050, 10300]);

    let top_names: Vec<&str> = entries
        .iter()
        .map(|entry| {
            entry["runner_name"]
                .as_str()
                .expect("entry should include runner_name")
        })
        .collect();
    assert_eq!(top_names, vec!["runner_2", "runner_4", "runner_1"]);
}

#[tokio::test]
async fn root_page_renders_leaderboard_html() {
    let server = spawn_test_server().await;
    let now = now_unix_seconds();

    let payload = SubmitPayload::new("ott", "drifting", "volcano", 8421, now, TEST_SECRET);
    let submit = server
        .client
        .post(server.url(API_PATH))
        .json(&payload)
        .send()
        .await
        .expect("submit request should complete");
    assert_eq!(submit.status(), StatusCode::CREATED);

    let response = server
        .client
        .get(server.url(ROOT_PATH))
        .send()
        .await
        .expect("root request should complete");
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(
        response
            .headers()
            .get(reqwest::header::CONTENT_TYPE)
            .and_then(|value| value.to_str().ok()),
        Some("text/html; charset=utf-8")
    );

    let body = response.text().await.expect("root response should be text");
    assert!(body.contains("Jelly Drift Leaderboard"));
    assert!(body.contains("volcano"));
    assert!(body.contains("ott"));
    assert!(body.contains("drifting"));
}

async fn spawn_test_server() -> TestServer {
    let tmp_dir = tempfile::tempdir().expect("tempdir should be created");
    let db_url = sqlite_url(tmp_dir.path().join("test.sqlite").as_path());

    let state = jelly_drift_leaderboard::build_state(&db_url, TEST_SECRET.to_string())
        .await
        .expect("app state should initialize");
    let app = jelly_drift_leaderboard::build_router(state);

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("listener should bind");
    let addr = listener
        .local_addr()
        .expect("listener should provide local address");

    let server_task = tokio::spawn(async move {
        let _ = jelly_drift_leaderboard::serve(listener, app).await;
    });

    wait_until_ready(addr).await;

    TestServer {
        _tmp_dir: tmp_dir,
        client: Client::new(),
        base_url: format!("http://{addr}"),
        server_task,
    }
}

fn sqlite_url(path: &Path) -> String {
    let normalized = path.to_string_lossy().replace('\\', "/");
    format!("sqlite:///{normalized}")
}

async fn wait_until_ready(addr: SocketAddr) {
    let probe_url = format!("http://{addr}{API_PATH}");
    let client = Client::new();
    for _ in 0..20 {
        if let Ok(response) = client.get(&probe_url).send().await {
            if response.status().is_success() {
                return;
            }
        }
        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
    }
}

fn sign_payload(payload: &SubmitPayload, secret: &str) -> String {
    let message = format!(
        "{}|{}|{}|{}|{}",
        payload.runner_name,
        payload.runner_message,
        payload.race_map,
        payload.race_time_ms,
        payload.submitted_at
    );
    let mut mac = HmacSha256::new_from_slice(secret.as_bytes()).expect("secret should be valid");
    mac.update(message.as_bytes());
    hex::encode(mac.finalize().into_bytes())
}

fn now_unix_seconds() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("system time should be after unix epoch")
        .as_secs() as i64
}

impl TestServer {
    fn url(&self, path: &str) -> String {
        format!("{}{}", self.base_url, path)
    }
}

#[test]
fn sqlite_url_formats_windows_path() {
    let value = sqlite_url(Path::new(r"C:\tmp\leaderboard.sqlite"));
    assert_eq!(value, "sqlite:///C:/tmp/leaderboard.sqlite");
}

#[test]
fn submit_payload_signature_can_be_overridden() {
    let payload = SubmitPayload::new("a", "b", "c", 123, 456, TEST_SECRET);
    let manual_payload = json!({
        "runner_name": payload.runner_name,
        "runner_message": payload.runner_message,
        "race_map": payload.race_map,
        "race_time_ms": payload.race_time_ms,
        "submitted_at": payload.submitted_at,
        "signature": payload.signature,
    });
    assert!(manual_payload["signature"].as_str().is_some());
}
