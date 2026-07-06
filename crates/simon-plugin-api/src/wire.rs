//! Postcard framing helpers: `[u32 LE length][postcard bytes]`.
//!
//! Defined here (feature `wire`) so Phase 2's daemon protocol reuses the
//! exact structs and framing without new dependencies.

use serde::{Deserialize, Serialize, de::DeserializeOwned};

use crate::action::{ActionOutcome, ActionRequest, ActionSpec};
use crate::error::PluginError;
use crate::snapshot::{GroupId, Pressure, Snapshot};

/// Defensive cap: no legitimate frame approaches this.
pub const MAX_FRAME_LEN: u32 = 16 * 1024 * 1024;

/// Bumped only on breaking wire changes.
pub const PROTO_VERSION: u16 = 1;

/// What a subscriber wants pushed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum EventFilter {
    #[default]
    All,
    SnapshotsOnly,
    AlertsOnly,
}

/// Client → daemon.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum Request {
    Hello { proto_version: u16 },
    GetSnapshot,
    Subscribe { events: EventFilter },
    Unsubscribe,
    Action(ActionRequest),
    ListActions,
}

/// Engine events in wire form (the in-process `Event` carries an
/// `Arc<Snapshot>`; on the wire, snapshots travel as their own frame).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum WireEvent {
    PressureChanged(Pressure),
    AppAppeared(GroupId, String),
    AppGone(GroupId, String),
}

/// Daemon → client.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum Frame {
    Welcome {
        proto_version: u16,
        server_version: String,
        engine_caps: Vec<ActionSpec>,
    },
    Incompatible {
        min: u16,
        max: u16,
    },
    /// Response to GetSnapshot AND subscription stream items.
    Snapshot(Snapshot),
    Event(WireEvent),
    ActionResult(ActionOutcome),
    Actions(Vec<ActionSpec>),
    Error {
        message: String,
    },
}

/// Blocking-reads one length-prefixed frame from a stream.
pub fn read_frame_from<T: DeserializeOwned>(
    reader: &mut impl std::io::Read,
) -> std::io::Result<T> {
    let mut len_buf = [0u8; 4];
    reader.read_exact(&mut len_buf)?;
    let len = u32::from_le_bytes(len_buf);
    if len > MAX_FRAME_LEN {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "frame exceeds MAX_FRAME_LEN",
        ));
    }
    let mut body = vec![0u8; len as usize];
    reader.read_exact(&mut body)?;
    postcard::from_bytes(&body)
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e.to_string()))
}

/// Writes one length-prefixed frame to a stream (does not flush).
pub fn write_frame_to<T: Serialize>(
    writer: &mut impl std::io::Write,
    value: &T,
) -> std::io::Result<()> {
    let frame = encode_frame(value)
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e.to_string()))?;
    writer.write_all(&frame)
}

pub fn encode_frame<T: Serialize>(value: &T) -> Result<Vec<u8>, PluginError> {
    let body = postcard::to_stdvec(value)
        .map_err(|e| PluginError::Collect(format!("postcard encode: {e}")))?;
    let len = u32::try_from(body.len())
        .map_err(|_| PluginError::Collect("frame too large".into()))?;
    if len > MAX_FRAME_LEN {
        return Err(PluginError::Collect("frame exceeds MAX_FRAME_LEN".into()));
    }
    let mut frame = Vec::with_capacity(4 + body.len());
    frame.extend_from_slice(&len.to_le_bytes());
    frame.extend_from_slice(&body);
    Ok(frame)
}

/// Decodes one frame; returns the value and total bytes consumed.
/// Errors on truncated or oversized frames.
pub fn decode_frame<T: DeserializeOwned>(bytes: &[u8]) -> Result<(T, usize), PluginError> {
    if bytes.len() < 4 {
        return Err(PluginError::Collect("truncated frame header".into()));
    }
    let len = u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]);
    if len > MAX_FRAME_LEN {
        return Err(PluginError::Collect("frame exceeds MAX_FRAME_LEN".into()));
    }
    let end = 4 + len as usize;
    if bytes.len() < end {
        return Err(PluginError::Collect("truncated frame body".into()));
    }
    let value = postcard::from_bytes(&bytes[4..end])
        .map_err(|e| PluginError::Collect(format!("postcard decode: {e}")))?;
    Ok((value, end))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::snapshot::{AppGroup, GroupId, GroupKind, HumanText, Pid, Snapshot};

    fn snap_with_groups() -> Snapshot {
        let mut snap = Snapshot { seq: 7, ..Snapshot::default() };
        snap.apps.push(AppGroup {
            id: GroupId::from_name("node"),
            display_name: "node".into(),
            kind: GroupKind::Dev,
            pids: vec![Pid(200), Pid(201)],
            root_pid: Pid(200),
            cpu_pct: 12.0,
            mem_bytes: 640_000_000,
            human: HumanText::default(),
        });
        snap.apps.push(AppGroup {
            id: GroupId::from_name("Slack"),
            display_name: "Slack".into(),
            kind: GroupKind::UserApp {
                bundle_path: "/Applications/Slack.app".into(),
            },
            pids: vec![Pid(300)],
            root_pid: Pid(300),
            cpu_pct: 0.1,
            mem_bytes: 100,
            human: HumanText::default(),
        });
        snap
    }

    #[test]
    fn postcard_round_trip_with_extra_values() {
        // Regression: serde_json::Value can't deserialize from postcard;
        // ExtraValue must carry extra entries across the binary wire.
        let mut snap = snap_with_groups();
        snap.extra
            .insert("human.memory".into(), serde_json::json!("Memory is fine").into());
        snap.extra.insert(
            "cron.jobs".into(),
            serde_json::json!([{ "label": "backup", "schedule": "daily" }]).into(),
        );
        let frame = encode_frame(&snap).unwrap();
        let (back, _): (Snapshot, usize) = decode_frame(&frame).unwrap();
        assert_eq!(snap, back);
        assert_eq!(back.extra["human.memory"].0, serde_json::json!("Memory is fine"));
    }

    #[test]
    fn postcard_round_trip() {
        let snap = snap_with_groups();
        let frame = encode_frame(&snap).unwrap();
        let (back, consumed): (Snapshot, usize) = decode_frame(&frame).unwrap();
        assert_eq!(snap, back);
        assert_eq!(consumed, frame.len());
    }

    #[test]
    fn truncated_frames_rejected() {
        let frame = encode_frame(&snap_with_groups()).unwrap();
        assert!(decode_frame::<Snapshot>(&frame[..2]).is_err());
        assert!(decode_frame::<Snapshot>(&frame[..frame.len() - 1]).is_err());
    }

    #[test]
    fn oversized_frames_rejected() {
        let mut bytes = (MAX_FRAME_LEN + 1).to_le_bytes().to_vec();
        bytes.extend_from_slice(&[0; 8]);
        assert!(decode_frame::<Snapshot>(&bytes).is_err());
    }

    #[test]
    fn protocol_round_trips_over_streams() {
        let requests = vec![
            Request::Hello { proto_version: PROTO_VERSION },
            Request::GetSnapshot,
            Request::Subscribe { events: EventFilter::SnapshotsOnly },
            Request::Unsubscribe,
            Request::ListActions,
        ];
        let frames = vec![
            Frame::Welcome {
                proto_version: PROTO_VERSION,
                server_version: "0.1.0".into(),
                engine_caps: vec![],
            },
            Frame::Incompatible { min: 1, max: 1 },
            Frame::Snapshot(snap_with_groups()),
            Frame::Event(WireEvent::AppGone(GroupId::from_name("Slack"), "Slack".into())),
            Frame::Error { message: "nope".into() },
        ];

        // Serialize everything into one buffer, read it back in order —
        // exercises the stream helpers exactly as the daemon/client do.
        let mut buf = Vec::new();
        for r in &requests {
            write_frame_to(&mut buf, r).unwrap();
        }
        for f in &frames {
            write_frame_to(&mut buf, f).unwrap();
        }
        let mut cursor = std::io::Cursor::new(buf);
        for r in &requests {
            let back: Request = read_frame_from(&mut cursor).unwrap();
            assert_eq!(&back, r);
        }
        for f in &frames {
            let back: Frame = read_frame_from(&mut cursor).unwrap();
            assert_eq!(&back, f);
        }
    }

    #[test]
    fn stream_reader_rejects_truncation_and_oversize() {
        let mut buf = Vec::new();
        write_frame_to(&mut buf, &Request::GetSnapshot).unwrap();
        buf.truncate(buf.len() - 1);
        let mut cursor = std::io::Cursor::new(buf);
        assert!(read_frame_from::<Request>(&mut cursor).is_err());

        let mut oversize = (MAX_FRAME_LEN + 1).to_le_bytes().to_vec();
        oversize.extend_from_slice(&[0; 4]);
        let mut cursor = std::io::Cursor::new(oversize);
        assert!(read_frame_from::<Request>(&mut cursor).is_err());
    }
}
