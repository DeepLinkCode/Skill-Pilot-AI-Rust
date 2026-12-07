//! SkillPilot AI web server: config → pool → migrations → reference data → HTTP server.
//! `skillpilot healthcheck` probes /healthz (the container HEALTHCHECK; the image has no shell).

use std::net::SocketAddr;
use std::process::ExitCode;
use std::time::Duration;

use skillpilot::{app, config, db, web};
use tracing_subscriber::EnvFilter;

#[tokio::main]
async fn main() -> ExitCode {
    if std::env::args().nth(1).as_deref() == Some("healthcheck") {
        return healthcheck().await;
    }
    config::load_dotenv();
    let cfg = match config::Config::from_env() {
        Ok(c) => c,
        Err(errs) => {
            eprintln!("invalid configuration:\n  - {}", errs.join("\n  - "));
            return ExitCode::FAILURE;
        }
    };
    let filter = EnvFilter::new(format!(
        "skillpilot={0},tower_http=warn,sqlx=warn,{0}",
        cfg.log_level
    ));
    if cfg.production() {
        tracing_subscriber::fmt()
            .json()
            .with_env_filter(filter)
            .init();
    } else {
        tracing_subscriber::fmt().with_env_filter(filter).init();
    }
    match run(cfg).await {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            tracing::error!(err = %e, "fatal");
            ExitCode::FAILURE
        }
    }
}

async fn run(cfg: config::Config) -> anyhow::Result<()> {
    if cfg.ephemeral_secret {
        tracing::warn!("SESSION_SECRET not set; using a random secret (sessions reset on restart)");
    }
    tracing::info!(version = env!("CARGO_PKG_VERSION"), env = %cfg.env, base_url = %cfg.base_url, origins = ?cfg.allowed_origins,
        auth = ?cfg.auth.mode, trusted_proxies = cfg.trusted_proxies.len(), secure_cookies = cfg.session.secure, "configuration");
    if cfg.auth.mode == config::AuthMode::Local {
        tracing::warn!(
            "no identity provider configured: local demo sign-in is enabled (development only)"
        );
    }
    let pool = tokio::time::timeout(Duration::from_secs(60), db::connect(&cfg.database_url))
        .await
        .map_err(|_| anyhow::anyhow!("database connect timed out"))??;
    db::migrate(&pool).await?;
    let graph = app::reference_data(&pool).await?;
    tracing::info!(skills = graph.len(), "reference data ready");

    let client = reqwest::Client::builder()
        .connect_timeout(Duration::from_secs(10))
        .build()?;
    let provider = app::provider_from_config(&cfg.llm, client);
    tracing::info!(name = %provider.name(), enabled = cfg.llm.enabled(), "llm provider");
    let addr: SocketAddr = cfg.bind_addr().parse()?;
    let application = app::App::new(cfg, pool, graph, provider, true)?;

    let purge = application.auth.clone();
    tokio::spawn(async move {
        let mut t = tokio::time::interval(Duration::from_secs(3600));
        loop {
            t.tick().await;
            match purge.purge().await {
                Ok(n) if n > 0 => tracing::info!(rows = n, "expired sessions purged"),
                Ok(_) => {}
                Err(e) => tracing::warn!(err = %e, "session purge failed"),
            }
        }
    });

    let listener = tokio::net::TcpListener::bind(addr).await?;
    tracing::info!(%addr, "listening");
    axum::serve(
        listener,
        web::router(application).into_make_service_with_connect_info::<SocketAddr>(),
    )
    .with_graceful_shutdown(shutdown())
    .await?;
    tracing::info!("stopped");
    Ok(())
}

async fn shutdown() {
    let ctrl_c = async {
        let _ = tokio::signal::ctrl_c().await;
    };
    #[cfg(unix)]
    let term = async {
        if let Ok(mut s) = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
        {
            s.recv().await;
        }
    };
    #[cfg(not(unix))]
    let term = std::future::pending::<()>();
    tokio::select! { _ = ctrl_c => {}, _ = term => {} }
    tracing::info!("shutting down");
}

async fn healthcheck() -> ExitCode {
    let addr = std::env::var("HTTP_ADDR").unwrap_or_else(|_| ":8080".into());
    let addr = if addr.starts_with(':') {
        format!("127.0.0.1{addr}")
    } else {
        addr
    };
    match reqwest::Client::new()
        .get(format!("http://{addr}/healthz"))
        .timeout(Duration::from_secs(3))
        .send()
        .await
    {
        Ok(r) if r.status().is_success() => ExitCode::SUCCESS,
        _ => ExitCode::FAILURE,
    }
}
