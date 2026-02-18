use anyhow::{Context, Result};
use std::env;
use std::io::ErrorKind;

#[tokio::main]
async fn main() -> Result<()> {
    if let Err(err) = dotenvy::dotenv() {
        if err.not_found() {
            eprintln!("Warning: .env file not found");
        } else {
            return Err(err.into());
        }
    }
    tracing_subscriber::fmt::init();
    let database_url = env::var("DATABASE_URL").context("loading DATABASE_URL from env")?;
    let secret = env::var("SECRET").context("loading SECRET from env")?;
    let state = jelly_drift_leaderboard::build_state(&database_url, secret).await?;
    let app = jelly_drift_leaderboard::build_router(state);

    let listener = tokio::net::TcpListener::bind("0.0.0.0:3000")
        .await
        .context("binding server listener")?;
    jelly_drift_leaderboard::serve(listener, app).await?;

    Ok(())
}
