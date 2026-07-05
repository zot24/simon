//! Sync client for the `simond` Unix-socket protocol. Depends only on
//! `simon-plugin-api` — no engine, no sysinfo.

use std::io::{BufReader, BufWriter, Write as _};
use std::os::unix::net::UnixStream;
use std::path::PathBuf;

use simon_plugin_api::wire::{
    EventFilter, Frame, PROTO_VERSION, Request, read_frame_from, write_frame_to,
};
use simon_plugin_api::{ActionOutcome, ActionRequest, ActionSpec, Snapshot};

#[derive(Debug, thiserror::Error)]
pub enum ClientError {
    #[error(
        "can't reach simond at {path} — is it running? (start it with `simond`)"
    )]
    Connect { path: String, source: std::io::Error },
    #[error("io: {0}")]
    Io(#[from] std::io::Error),
    #[error("protocol version mismatch: daemon supports {min}..={max}, client speaks {ours}")]
    Incompatible { min: u16, max: u16, ours: u16 },
    #[error("daemon error: {0}")]
    Daemon(String),
    #[error("unexpected frame from daemon: {0}")]
    UnexpectedFrame(String),
}

// thiserror needs the source annotated; do it via a manual From instead of
// clashing with the Io variant.
impl ClientError {
    fn connect(path: &std::path::Path, source: std::io::Error) -> Self {
        Self::Connect { path: path.display().to_string(), source }
    }
}

/// Default socket path: `$XDG_RUNTIME_DIR/simon.sock`, else `~/.simon/simon.sock`.
pub fn default_socket_path() -> PathBuf {
    if let Some(dir) = std::env::var_os("XDG_RUNTIME_DIR") {
        return PathBuf::from(dir).join("simon.sock");
    }
    let home = std::env::var_os("HOME").map(PathBuf::from).unwrap_or_default();
    home.join(".simon").join("simon.sock")
}

pub struct Client {
    reader: BufReader<UnixStream>,
    writer: BufWriter<UnixStream>,
    /// Actions advertised by the daemon in its Welcome frame.
    pub engine_caps: Vec<ActionSpec>,
    pub server_version: String,
}

impl Client {
    pub fn connect_default() -> Result<Self, ClientError> {
        Self::connect(&default_socket_path())
    }

    pub fn connect(path: &std::path::Path) -> Result<Self, ClientError> {
        let stream = UnixStream::connect(path).map_err(|e| ClientError::connect(path, e))?;
        let reader = BufReader::new(stream.try_clone()?);
        let writer = BufWriter::new(stream);
        let mut client = Self {
            reader,
            writer,
            engine_caps: Vec::new(),
            server_version: String::new(),
        };
        client.send(&Request::Hello { proto_version: PROTO_VERSION })?;
        match client.recv()? {
            Frame::Welcome { engine_caps, server_version, .. } => {
                client.engine_caps = engine_caps;
                client.server_version = server_version;
                Ok(client)
            }
            Frame::Incompatible { min, max } => {
                Err(ClientError::Incompatible { min, max, ours: PROTO_VERSION })
            }
            other => Err(ClientError::UnexpectedFrame(format!("{other:?}"))),
        }
    }

    fn send(&mut self, req: &Request) -> Result<(), ClientError> {
        write_frame_to(&mut self.writer, req)?;
        self.writer.flush()?;
        Ok(())
    }

    fn recv(&mut self) -> Result<Frame, ClientError> {
        Ok(read_frame_from(&mut self.reader)?)
    }

    pub fn snapshot(&mut self) -> Result<Snapshot, ClientError> {
        self.send(&Request::GetSnapshot)?;
        match self.recv()? {
            Frame::Snapshot(s) => Ok(s),
            Frame::Error { message } => Err(ClientError::Daemon(message)),
            other => Err(ClientError::UnexpectedFrame(format!("{other:?}"))),
        }
    }

    pub fn actions(&mut self) -> Result<Vec<ActionSpec>, ClientError> {
        self.send(&Request::ListActions)?;
        match self.recv()? {
            Frame::Actions(a) => Ok(a),
            Frame::Error { message } => Err(ClientError::Daemon(message)),
            other => Err(ClientError::UnexpectedFrame(format!("{other:?}"))),
        }
    }

    pub fn action(&mut self, req: ActionRequest) -> Result<ActionOutcome, ClientError> {
        self.send(&Request::Action(req))?;
        match self.recv()? {
            Frame::ActionResult(outcome) => Ok(outcome),
            Frame::Error { message } => Err(ClientError::Daemon(message)),
            other => Err(ClientError::UnexpectedFrame(format!("{other:?}"))),
        }
    }

    /// Starts streaming; returns an iterator over pushed frames
    /// (`Snapshot` and/or `Event` per the filter). Ends on daemon close.
    pub fn subscribe(
        mut self,
        events: EventFilter,
    ) -> Result<impl Iterator<Item = Result<Frame, ClientError>>, ClientError> {
        self.send(&Request::Subscribe { events })?;
        Ok(std::iter::from_fn(move || match self.recv() {
            Ok(frame) => Some(Ok(frame)),
            Err(ClientError::Io(e)) if e.kind() == std::io::ErrorKind::UnexpectedEof => None,
            Err(e) => Some(Err(e)),
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_path_resolution() {
        // With XDG_RUNTIME_DIR unset (typical macOS), falls back to ~/.simon.
        let p = default_socket_path();
        assert!(p.ends_with("simon.sock"));
    }

    #[test]
    fn connect_error_is_friendly() {
        let Err(err) = Client::connect(std::path::Path::new("/tmp/definitely-not-simon.sock"))
        else {
            panic!("connect to a nonexistent socket must fail");
        };
        assert!(err.to_string().contains("start it with `simond`"));
    }
}
