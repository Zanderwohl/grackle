use std::time::Duration;

use std::path::Path;

use grackle_auth::config::{parse_args, read_dotenv, usage, Args};
use grackle_auth::{router, store, AppState, Config};
use tracing_subscriber::EnvFilter;

const HOUSEKEEPING: Duration = Duration::from_secs(60 * 60);

#[tokio::main]
async fn main() {
    tracing_subscriber::fmt().with_env_filter(EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info"))).init();
    if let Err(error) = run().await {
        tracing::error!("{error}");
        std::process::exit(1);
    }
}

async fn run() -> Result<(), String> {
    let flags = match parse_args(std::env::args().skip(1))? {
        Args::Run(flags) => flags,
        Args::Help => {
            print!("{}", usage());
            return Ok(());
        }
    };
    let config = Config::load(&flags, |var| std::env::var(var).ok(), &read_dotenv(Path::new(".env"))?)?;
    let db = store::open(&config.database).await.map_err(|error| format!("{}: {error}", config.database))?;
    store::rotate_keys_if_due(&db).await.map_err(|error| format!("Signing keys: {error}"))?;

    let housekeeping = db.clone();
    tokio::spawn(async move {
        let mut every = tokio::time::interval(HOUSEKEEPING);
        loop {
            every.tick().await;
            if let Err(error) = store::rotate_keys_if_due(&housekeeping).await {
                tracing::warn!("Could not rotate signing keys: {error}");
            }
            if let Err(error) = store::sweep(&housekeeping).await {
                tracing::warn!("Could not delete expired codes and sessions: {error}");
            }
        }
    });

    let listener = tokio::net::TcpListener::bind(config.listen).await.map_err(|error| format!("{}: {error}", config.listen))?;
    tracing::info!("Serving {} on {}", config.public_url, config.listen);
    axum::serve(listener, router(AppState::new(db, config)))
        .with_graceful_shutdown(shutdown())
        .await
        .map_err(|error| error.to_string())
}

async fn shutdown() {
    let interrupt = async {
        let _ = tokio::signal::ctrl_c().await;
    };
    #[cfg(unix)]
    let terminate = async {
        match tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()) {
            Ok(mut signal) => {
                signal.recv().await;
            }
            Err(_) => std::future::pending().await,
        }
    };
    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();
    tokio::select! {
        () = interrupt => {}
        () = terminate => {}
    }
    tracing::info!("Shutting down");
}
