//! Postcard framing helpers: `[u32 LE length][postcard bytes]`.
//!
//! Defined here (feature `wire`) so Phase 2's daemon protocol reuses the
//! exact structs and framing without new dependencies.

use serde::{Serialize, de::DeserializeOwned};

use crate::error::PluginError;

/// Defensive cap: no legitimate frame approaches this.
pub const MAX_FRAME_LEN: u32 = 16 * 1024 * 1024;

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
}
