//! simon-server: the HTTP/WebSocket edge. Everything user-facing that a
//! browser touches lives here; the core never sees JSON.

mod api;
pub mod notify;
pub mod source;

use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;

use api::AppState;
use source::Hub;

#[derive(Debug, thiserror::Error)]
pub enum ServeError {
    #[error("binding {addr} exposes simon to the network — pass --token to protect it")]
    TokenRequired { addr: SocketAddr },
    #[error("daemon: {0}")]
    Daemon(#[from] simon_client::ClientError),
    #[error("config: {0}")]
    Config(String),
    #[error("io: {0}")]
    Io(#[from] std::io::Error),
}

pub struct ServeOptions {
    /// Default 127.0.0.1:9090. Non-loopback requires `token`.
    pub bind: SocketAddr,
    pub token: Option<String>,
    /// Attach to a running simond instead of embedding an engine.
    pub daemon: bool,
    pub daemon_socket: Option<PathBuf>,
}

impl Default for ServeOptions {
    fn default() -> Self {
        Self {
            bind: SocketAddr::from(([127, 0, 0, 1], 9090)),
            token: None,
            daemon: false,
            daemon_socket: None,
        }
    }
}

/// Optional `~/.simon/config.toml`:
/// ```toml
/// notify_on = ["pressure_critical", "app_over_gb:4"]
/// [telegram]
/// bot_token = "..."
/// chat_id = "..."
/// ```
#[derive(Debug, Default, serde::Deserialize)]
pub struct Config {
    #[serde(default)]
    pub notify_on: Vec<notify::Rule>,
    pub telegram: Option<TelegramConfig>,
}

#[derive(Debug, serde::Deserialize)]
pub struct TelegramConfig {
    pub bot_token: String,
    pub chat_id: String,
}

pub fn load_config() -> Result<Config, ServeError> {
    let home = std::env::var_os("HOME").map(PathBuf::from).unwrap_or_default();
    let path = home.join(".simon").join("config.toml");
    match std::fs::read_to_string(&path) {
        Ok(text) => toml::from_str(&text)
            .map_err(|e| ServeError::Config(format!("{}: {e}", path.display()))),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Config::default()),
        Err(e) => Err(ServeError::Io(e)),
    }
}

/// Blocking: brings up the runtime and serves until killed.
pub fn serve(options: ServeOptions) -> Result<(), ServeError> {
    let hub = if options.daemon {
        Hub::daemon(options.daemon_socket.clone())?
    } else {
        Hub::embedded()
    };
    serve_with(hub, options)
}

/// Like [`serve`], but with a caller-provided hub — a menu bar app shares
/// one hub between its tray and the panel's HTTP server.
pub fn serve_with(hub: Hub, options: ServeOptions) -> Result<(), ServeError> {
    if !options.bind.ip().is_loopback() && options.token.is_none() {
        return Err(ServeError::TokenRequired { addr: options.bind });
    }

    let config = load_config()?;
    let mut notifiers: Vec<Box<dyn notify::Notifier>> = Vec::new();
    if let Some(tg) = config.telegram {
        notifiers.push(Box::new(notify::TelegramNotifier {
            bot_token: tg.bot_token,
            chat_id: tg.chat_id,
        }));
    }
    notify::spawn_watcher(&hub, config.notify_on, notifiers);

    let state = Arc::new(AppState { hub, token: options.token });
    let app = api::router(state);

    let runtime = tokio::runtime::Runtime::new()?;
    runtime.block_on(async move {
        let listener = tokio::net::TcpListener::bind(options.bind).await?;
        eprintln!("simon-server: dashboard at http://{}", options.bind);
        axum::serve(listener, app).await?;
        Ok(())
    })
}
