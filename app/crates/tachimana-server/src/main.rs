//! Standalone `tachimana-server` binary for UGREEN NASync DXP2800 (UGOS Pro / Docker).

use std::path::PathBuf;

use tachimana_server::{build_router, AppState, ServerConfig};

#[tokio::main]
async fn main() {
    tracing_subscriber::fmt::init();
    let manga_root = std::env::var("TACHIMANA_MANGA_ROOT")
        .map(PathBuf::from)
        .unwrap_or_else(|_| PathBuf::from("/data/manga"));
    let bind_addr = std::env::var("TACHIMANA_BIND").unwrap_or_else(|_| "0.0.0.0:25602".to_owned());
    let lan_ip = std::env::var("TACHIMANA_LAN_IP").ok();

    let state = AppState::new(ServerConfig {
        manga_root: manga_root.clone(),
        lan_ip,
        bind_addr: bind_addr.clone(),
    });
    let app = build_router(state);

    let listener = match tokio::net::TcpListener::bind(&bind_addr).await {
        Ok(l) => l,
        Err(e) => {
            tracing::error!("failed to bind {bind_addr}: {e}");
            std::process::exit(1);
        }
    };
    tracing::info!(
        bind = %bind_addr,
        root = %manga_root.display(),
        "tachimana-server listening"
    );
    if let Err(e) = axum::serve(listener, app).await {
        tracing::error!("server error: {e}");
        std::process::exit(1);
    }
}
