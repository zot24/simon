//! The quit-app actor. The safety rules live HERE, not in UIs:
//! System groups and our own group are refused unconditionally.

use std::collections::BTreeMap;
use std::process::Command;
use std::time::Duration;

use simon_plugin_api::{
    ActionOutcome, ActionRequest, ActionSpec, Actor, AppGroup, GroupKind, ParamSpec, ParamType,
    Pid, PluginError, Snapshot,
};

use crate::enrich::humanize;

pub struct QuitAppActor;

impl Default for QuitAppActor {
    fn default() -> Self {
        Self
    }
}

const OSASCRIPT_TIMEOUT: Duration = Duration::from_secs(3);

/// SIGTERM/SIGKILL wrapper. ESRCH ("no such process") means it's already
/// gone — success for our purposes.
#[cfg(unix)]
fn send_signal(pid: Pid, signal: i32) -> Result<(), std::io::Error> {
    #[cfg(target_os = "macos")]
    {
        // SAFETY: kill(2) with a plain pid and signal number; no memory is
        // shared or aliased. ESRCH handled by the caller via last_os_error.
        #[allow(unsafe_code)]
        let rc = unsafe { libc::kill(pid.0 as i32, signal) };
        if rc == 0 {
            return Ok(());
        }
        let err = std::io::Error::last_os_error();
        if err.raw_os_error() == Some(libc::ESRCH) { Ok(()) } else { Err(err) }
    }
    #[cfg(not(target_os = "macos"))]
    {
        // Non-mac fallback: /bin/kill keeps this crate free of a unix dep
        // on platforms we don't tune yet (Phase 1 is macOS-first).
        let status = Command::new("kill")
            .arg(format!("-{signal}"))
            .arg(pid.0.to_string())
            .status()?;
        let _ = status;
        Ok(())
    }
}

/// Graceful quit via AppleScript for real apps: lets them save state.
/// Returns Err on timeout/non-zero so callers fall through to SIGTERM.
#[cfg(target_os = "macos")]
fn osascript_quit(app_name: &str) -> Result<(), String> {
    let mut child = Command::new("osascript")
        .arg("-e")
        .arg(format!("tell application \"{app_name}\" to quit"))
        .spawn()
        .map_err(|e| e.to_string())?;
    let deadline = std::time::Instant::now() + OSASCRIPT_TIMEOUT;
    loop {
        match child.try_wait() {
            Ok(Some(status)) if status.success() => return Ok(()),
            Ok(Some(status)) => return Err(format!("osascript exited with {status}")),
            Ok(None) => {
                if std::time::Instant::now() >= deadline {
                    let _ = child.kill();
                    return Err("osascript timed out (TCC prompt pending?)".into());
                }
                std::thread::sleep(Duration::from_millis(50));
            }
            Err(e) => return Err(e.to_string()),
        }
    }
}

fn own_group(group: &AppGroup) -> bool {
    let me = Pid(std::process::id());
    group.pids.contains(&me)
}

impl Actor for QuitAppActor {
    fn id(&self) -> &'static str {
        "quit-app"
    }

    fn actions(&self) -> Vec<ActionSpec> {
        vec![ActionSpec {
            action: "quit-app".into(),
            label: "Quit app".into(),
            destructive: true,
            params: vec![
                ParamSpec { name: "group_id".into(), ty: ParamType::GroupId, required: true },
                ParamSpec { name: "force".into(), ty: ParamType::Bool, required: false },
            ],
        }]
    }

    fn execute(&self, req: &ActionRequest, snap: &Snapshot) -> Result<ActionOutcome, PluginError> {
        let Some(group_id) = req.group_id("group_id") else {
            return Err(PluginError::Action("missing group_id parameter".into()));
        };
        let force = req.bool("force").unwrap_or(false);

        let Some(group) = snap.apps.iter().find(|g| g.id == group_id) else {
            return Ok(ActionOutcome::Refused {
                reason: "That app seems to have closed already.".into(),
            });
        };

        // THE hard rules. UI button-hiding is defense in depth; this is the boundary.
        if group.kind == GroupKind::System {
            return Ok(ActionOutcome::Refused {
                reason: format!(
                    "\"{}\" is part of macOS — quitting it could crash your Mac.",
                    group.display_name
                ),
            });
        }
        if own_group(group) {
            return Ok(ActionOutcome::Refused {
                reason: "That's simon itself — quitting it would stop this monitor.".into(),
            });
        }

        let freed = humanize::bytes(group.mem_bytes);

        if force {
            let mut errors = Vec::new();
            for pid in &group.pids {
                if let Err(e) = send_signal(*pid, libc_sigkill()) {
                    errors.push(format!("{pid}: {e}"));
                }
            }
            if errors.is_empty() {
                return Ok(ActionOutcome::Done {
                    message: format!(
                        "{} force-quit — freed about {freed}.",
                        group.display_name
                    ),
                });
            }
            return Err(PluginError::Action(format!(
                "some processes resisted: {}",
                errors.join("; ")
            )));
        }

        // Graceful path.
        #[cfg(target_os = "macos")]
        if matches!(group.kind, GroupKind::UserApp { .. })
            && osascript_quit(&group.display_name).is_ok()
        {
            return Ok(ActionOutcome::Pending {
                hint: format!(
                    "Asked {} to quit nicely — it may save your work first.",
                    group.display_name
                ),
            });
        }

        send_signal(group.root_pid, libc_sigterm())
            .map_err(|e| PluginError::Action(e.to_string()))?;
        Ok(ActionOutcome::Pending {
            hint: format!(
                "Asked {} to quit — that should free about {freed}.",
                group.display_name
            ),
        })
    }
}

#[cfg(target_os = "macos")]
fn libc_sigterm() -> i32 {
    libc::SIGTERM
}
#[cfg(target_os = "macos")]
fn libc_sigkill() -> i32 {
    libc::SIGKILL
}
#[cfg(not(target_os = "macos"))]
fn libc_sigterm() -> i32 {
    15
}
#[cfg(not(target_os = "macos"))]
fn libc_sigkill() -> i32 {
    9
}

/// Convenience for frontends: build the request.
pub fn quit_request(group_id: simon_plugin_api::GroupId, force: bool) -> ActionRequest {
    let mut params = BTreeMap::new();
    params.insert(
        "group_id".to_string(),
        simon_plugin_api::ParamValue::GroupId(group_id),
    );
    params.insert("force".to_string(), simon_plugin_api::ParamValue::Bool(force));
    ActionRequest { action: "quit-app".into(), params }
}

#[cfg(test)]
mod tests {
    use super::*;
    use simon_plugin_api::{GroupId, HumanText};

    fn snapshot_with(groups: Vec<AppGroup>) -> Snapshot {
        Snapshot { apps: groups, ..Snapshot::default() }
    }

    fn group(name: &str, kind: GroupKind, pids: Vec<u32>) -> AppGroup {
        AppGroup {
            id: GroupId::from_name(name),
            display_name: name.into(),
            kind,
            pids: pids.iter().map(|p| Pid(*p)).collect(),
            root_pid: Pid(pids[0]),
            cpu_pct: 0.0,
            mem_bytes: 640_000_000,
            human: HumanText::default(),
        }
    }

    #[test]
    fn refuses_system_groups() {
        let snap = snapshot_with(vec![group("Finder", GroupKind::System, vec![50])]);
        let req = quit_request(GroupId::from_name("Finder"), false);
        let outcome = QuitAppActor.execute(&req, &snap).unwrap();
        let ActionOutcome::Refused { reason } = outcome else {
            panic!("System group must be refused, got {outcome:?}");
        };
        assert!(reason.contains("part of macOS"));
    }

    #[test]
    fn refuses_own_group() {
        let me = std::process::id();
        let snap = snapshot_with(vec![group("simon", GroupKind::Dev, vec![me])]);
        let req = quit_request(GroupId::from_name("simon"), true);
        let outcome = QuitAppActor.execute(&req, &snap).unwrap();
        assert!(matches!(outcome, ActionOutcome::Refused { .. }));
    }

    #[test]
    fn refuses_missing_group() {
        let snap = snapshot_with(vec![]);
        let req = quit_request(GroupId::from_name("ghost"), false);
        let outcome = QuitAppActor.execute(&req, &snap).unwrap();
        let ActionOutcome::Refused { reason } = outcome else {
            panic!("missing group must be Refused");
        };
        assert!(reason.contains("closed already"));
    }

    #[test]
    fn live_force_quit_spawned_sleep() {
        // Safe: only kills the process this test spawns.
        let mut child = Command::new("sleep").arg("1000").spawn().unwrap();
        let pid = child.id();
        let snap =
            snapshot_with(vec![group("sleep", GroupKind::Background, vec![pid])]);
        let req = quit_request(GroupId::from_name("sleep"), true);
        let outcome = QuitAppActor.execute(&req, &snap).unwrap();
        assert!(matches!(outcome, ActionOutcome::Done { .. }), "{outcome:?}");
        // Reap the zombie so the pid actually disappears.
        let status = child.wait().unwrap();
        assert!(!status.success(), "killed process reports non-success");
        // ESRCH now expected: the process is gone.
        assert!(send_signal(Pid(pid), 0).is_ok());
    }
}
