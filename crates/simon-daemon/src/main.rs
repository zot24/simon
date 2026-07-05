//! `simond` — one engine, many clients, over a Unix domain socket.
//!
//! Auth model: socket file mode 0600 (owner-only). The socket can quit apps,
//! so this matters.

mod server;

use std::path::PathBuf;

use clap::Parser;

#[derive(Parser)]
#[command(name = "simond", version, about = "simon daemon: shared engine over a Unix socket")]
struct Cli {
    /// Socket path override (default: $XDG_RUNTIME_DIR/simon.sock or ~/.simon/simon.sock)
    #[arg(long)]
    socket: Option<PathBuf>,
}

fn default_socket_path() -> PathBuf {
    if let Some(dir) = std::env::var_os("XDG_RUNTIME_DIR") {
        return PathBuf::from(dir).join("simon.sock");
    }
    let home = std::env::var_os("HOME").map(PathBuf::from).unwrap_or_default();
    home.join(".simon").join("simon.sock")
}

fn main() {
    let cli = Cli::parse();
    let socket = cli.socket.unwrap_or_else(default_socket_path);
    if let Err(e) = server::run(&socket) {
        eprintln!("simond: {e}");
        std::process::exit(1);
    }
}
