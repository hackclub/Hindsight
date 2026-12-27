use anyhow::{Context, Result};
use hindsight_server::config::Config;
use hindsight_server::state::AppState;
use sqlx::postgres::PgPoolOptions;

#[tokio::main]
async fn main() -> Result<()> {
    // A missing .env file is fine (production uses real environment variables).
    let _ = dotenvy::dotenv();
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "hindsight_server=info,tower_http=info".into()),
        )
        .init();

    let cfg = Config::from_env()?;
    if !cfg.hca_configured() {
        tracing::warn!("HCA_CLIENT_ID / HCA_CLIENT_SECRET not set: /auth/login is disabled");
    }

    let pool = PgPoolOptions::new()
        .max_connections(10)
        .acquire_timeout(std::time::Duration::from_secs(10))
        .connect(&cfg.database_url)
        .await
        .context("connecting to Postgres (is `docker compose up -d` running?)")?;

    hindsight_server::prepare_database(&pool)
        .await
        .context("running migrations")?;
    tracing::info!("migrations applied");

    // Stored time computed under older rules is redone in the background; uploads keep
    // working meanwhile (each recompute locks only its user, briefly).
    {
        let (pool, rules) = (pool.clone(), cfg.attention());
        tokio::spawn(async move {
            match hindsight_server::credit::recompute_if_rules_changed(&pool, &rules).await {
                Ok(0) => {}
                Ok(n) => tracing::info!(users = n, "stored time recomputed under current rules"),
                Err(e) => tracing::error!(error = ?e, "recomputing stored time failed"),
            }
            // Uploads stored but not credited yet when the server last stopped.
            match hindsight_server::credit::settle_all(&pool, &rules).await {
                Ok(0) => {}
                Ok(n) => tracing::info!(users = n, "credited uploads left from the last run"),
                Err(e) => tracing::error!(error = ?e, "crediting leftover uploads failed"),
            }
        });
    }

    let addr = cfg.bind_addr;
    let state = AppState::new(pool, cfg)?;
    hindsight_server::slack_channels::spawn(&state);
    let app = hindsight_server::router(state);
    let listener = tokio::net::TcpListener::bind(addr)
        .await
        .with_context(|| format!("binding {addr}"))?;
    tracing::info!(%addr, "hindsight-server listening");

    axum::serve(listener, app)
        .with_graceful_shutdown(shutdown_signal())
        .await?;
    Ok(())
}

/// Ctrl+C, or SIGTERM, which is how Docker and systemd stop the server.
async fn shutdown_signal() {
    let ctrl_c = async {
        let _ = tokio::signal::ctrl_c().await;
    };
    #[cfg(unix)]
    let terminate = async {
        match tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()) {
            Ok(mut s) => {
                s.recv().await;
            }
            Err(_) => std::future::pending().await,
        }
    };
    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();
    tokio::select! {
        () = ctrl_c => {},
        () = terminate => {},
    }
    tracing::info!("shutting down");
}
