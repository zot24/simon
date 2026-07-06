//! Safety classification. First match wins; the System rule runs first even
//! for bundles — Finder.app lives under /System and must never be quittable.

use std::path::Path;

use simon_plugin_api::{
    AppGroup, EnrichStage, Enricher, GroupKind, PluginError, Snapshot,
};

const SYSTEM_PATH_PREFIXES: &[&str] = &["/System", "/usr/libexec", "/usr/sbin", "/sbin"];
const SYSTEM_NAMES: &[&str] = &["launchd", "kernel_task", "WindowServer", "logind", "loginwindow"];

const DEV_TOOL_NAMES: &[&str] = &[
    "node", "python", "python3", "ruby", "java", "docker", "dockerd", "cargo", "rustc",
    "rust-analyzer", "claude", "code", "go", "gopls", "tsserver", "deno", "bun", "zellij", "tmux",
];
const DEV_PATH_MARKERS: &[&str] = &["/.cargo/", "/opt/homebrew/", "/.rustup/", "/.local/bin/"];

pub struct ClassifyEnricher;

impl Default for ClassifyEnricher {
    fn default() -> Self {
        Self
    }
}

fn group_paths(group: &AppGroup) -> Vec<&Path> {
    match &group.kind {
        GroupKind::UserApp { bundle_path } => vec![bundle_path.as_path()],
        _ => Vec::new(),
    }
}

fn is_system(group: &AppGroup, exe_hint: Option<&Path>) -> bool {
    let paths: Vec<&Path> = group_paths(group).into_iter().chain(exe_hint).collect();
    if paths.iter().any(|p| {
        // Apple's own user-facing apps (TextEdit, Calculator, Safari) live
        // under /System/Applications — quittable, not untouchable.
        !p.starts_with("/System/Applications")
            && SYSTEM_PATH_PREFIXES.iter().any(|prefix| p.starts_with(prefix))
    }) {
        return true;
    }
    SYSTEM_NAMES.iter().any(|n| group.display_name == *n)
}

fn is_user_app(group: &AppGroup) -> bool {
    match &group.kind {
        GroupKind::UserApp { bundle_path } => {
            bundle_path.starts_with("/Applications")
                || bundle_path.to_string_lossy().contains("/Applications/")
        }
        _ => false,
    }
}

fn is_dev(group: &AppGroup, exe_hint: Option<&Path>) -> bool {
    let name = group.display_name.to_lowercase();
    if DEV_TOOL_NAMES.iter().any(|n| name == *n) {
        return true;
    }
    exe_hint.is_some_and(|p| {
        let s = p.to_string_lossy();
        DEV_PATH_MARKERS.iter().any(|m| s.contains(m))
    })
}

/// Classify one group. `exe_hint` is the path evidence available for
/// name-keyed groups (bundle groups carry their own path).
pub fn classify(group: &AppGroup, exe_hint: Option<&Path>) -> GroupKind {
    if is_system(group, exe_hint) {
        GroupKind::System
    } else if is_user_app(group) {
        group.kind.clone() // stays UserApp with its bundle path
    } else if is_dev(group, exe_hint) {
        GroupKind::Dev
    } else if matches!(group.kind, GroupKind::UserApp { .. }) {
        // A bundle outside /Applications and /System (e.g. inside another
        // app's Frameworks, or ~/Library) — treat as a background helper
        // unless it looks user-installed.
        group.kind.clone()
    } else {
        GroupKind::Background
    }
}

impl Enricher for ClassifyEnricher {
    fn id(&self) -> &'static str {
        "classify"
    }

    fn stage(&self) -> EnrichStage {
        EnrichStage::Classify
    }

    fn enrich(&self, snapshot: &mut Snapshot) -> Result<(), PluginError> {
        // Exe evidence stashed by GroupEnricher; consumed (removed) here.
        let hints = snapshot.extra.remove("group.exe_hints");
        for group in &mut snapshot.apps {
            let exe_hint = hints
                .as_ref()
                .and_then(|h| h.get(group.id.0.to_string()))
                .and_then(|v| v.as_str())
                .map(Path::new);
            group.kind = classify(group, exe_hint);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use simon_plugin_api::{GroupId, HumanText, Pid};
    use std::path::PathBuf;

    fn bundle_group(name: &str, bundle: &str) -> AppGroup {
        AppGroup {
            id: GroupId::from_bundle_path(Path::new(bundle)),
            display_name: name.into(),
            kind: GroupKind::UserApp { bundle_path: PathBuf::from(bundle) },
            pids: vec![Pid(1)],
            root_pid: Pid(1),
            cpu_pct: 0.0,
            mem_bytes: 0,
            human: HumanText::default(),
        }
    }

    fn name_group(name: &str) -> AppGroup {
        AppGroup {
            id: GroupId::from_name(name),
            display_name: name.into(),
            kind: GroupKind::Background,
            pids: vec![Pid(1)],
            root_pid: Pid(1),
            cpu_pct: 0.0,
            mem_bytes: 0,
            human: HumanText::default(),
        }
    }

    #[test]
    fn user_apps() {
        let brave = bundle_group("Brave Browser", "/Applications/Brave Browser.app");
        assert!(matches!(classify(&brave, None), GroupKind::UserApp { .. }));
        let slack = bundle_group("Slack", "/Applications/Slack.app");
        assert!(matches!(classify(&slack, None), GroupKind::UserApp { .. }));
    }

    #[test]
    fn finder_is_system_despite_being_a_bundle() {
        let finder =
            bundle_group("Finder", "/System/Library/CoreServices/Finder.app");
        assert_eq!(classify(&finder, None), GroupKind::System);
    }

    #[test]
    fn apple_apps_under_system_applications_are_quittable() {
        let textedit = bundle_group("TextEdit", "/System/Applications/TextEdit.app");
        assert!(matches!(classify(&textedit, None), GroupKind::UserApp { .. }));
        let calc =
            bundle_group("Calculator", "/System/Applications/Calculator.app");
        assert!(matches!(classify(&calc, None), GroupKind::UserApp { .. }));
    }

    #[test]
    fn system_names_and_paths() {
        assert_eq!(classify(&name_group("launchd"), None), GroupKind::System);
        assert_eq!(classify(&name_group("kernel_task"), None), GroupKind::System);
        assert_eq!(
            classify(&name_group("trustd"), Some(Path::new("/usr/libexec/trustd"))),
            GroupKind::System
        );
    }

    #[test]
    fn dev_tools() {
        assert_eq!(classify(&name_group("node"), None), GroupKind::Dev);
        assert_eq!(classify(&name_group("claude"), None), GroupKind::Dev);
        assert_eq!(
            classify(&name_group("zellij"), Some(Path::new("/opt/homebrew/bin/zellij"))),
            GroupKind::Dev
        );
        assert_eq!(
            classify(
                &name_group("something"),
                Some(Path::new("/Users/me/.cargo/bin/something"))
            ),
            GroupKind::Dev
        );
    }

    #[test]
    fn python_under_dotdir_is_dev() {
        assert_eq!(classify(&name_group("python"), None), GroupKind::Dev);
        assert_eq!(
            classify(
                &name_group("hermes-py"),
                Some(Path::new("/Users/me/.hermes/venv/.local/bin/python"))
            ),
            GroupKind::Dev
        );
    }

    #[test]
    fn fallback_is_background() {
        assert_eq!(
            classify(&name_group("foo"), Some(Path::new("/usr/local/bin/foo"))),
            GroupKind::Background
        );
    }

    #[test]
    fn exe_hints_flow_from_grouper_to_classifier() {
        use crate::enrich::GroupEnricher;
        use simon_plugin_api::ProcRecord;

        // A bare-named system daemon: only its exe path proves it's System.
        let procs = vec![ProcRecord {
            pid: Pid(900),
            parent: Some(Pid(1)),
            name: "trustd".into(),
            exe: Some(PathBuf::from("/usr/libexec/trustd")),
            cpu_pct: 0.0,
            rss_bytes: 10,
        }];
        let mut snap = Snapshot::default();
        snap.extra
            .insert("proc.list".into(), serde_json::to_value(&procs).unwrap().into());
        GroupEnricher.enrich(&mut snap).unwrap();
        ClassifyEnricher.enrich(&mut snap).unwrap();
        assert_eq!(snap.apps[0].kind, GroupKind::System);
        assert!(!snap.extra.contains_key("group.exe_hints"), "hints consumed");
    }
}
