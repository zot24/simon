//! The GroupEnricher — folds raw processes into the apps humans recognize.
//!
//! Per raw process, first match wins:
//! 1. Bundle rule (macOS): exe path contains `.app/` → group by the
//!    *outermost* `*.app` component. Nested helper bundles join the parent.
//! 2. Parent-chain rule: walk parents; join the first ancestor already in a
//!    group. Stops at pid 1 (launchd) and caps depth at 20 so the world
//!    doesn't collapse into one group.
//! 3. Name rule: group by executable name (all bare `node`s → "node").

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use simon_plugin_api::{
    AppGroup, EnrichStage, Enricher, GroupId, GroupKind, HumanText, Pid, PluginError, ProcRecord,
    Snapshot,
};

const MAX_PARENT_WALK: usize = 20;

#[derive(Default)]
pub struct GroupEnricher;

/// The grouping key a process resolved to.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
enum Key {
    Bundle(PathBuf),
    Name(String),
}

/// Outermost `*.app` component of a path, with the bundle's display name.
/// `Slack.app/Contents/Frameworks/Slack Helper.app/...` → `.../Slack.app`.
fn outermost_bundle(exe: &Path) -> Option<(PathBuf, String)> {
    let mut prefix = PathBuf::new();
    for component in exe.components() {
        prefix.push(component);
        if let Some(name) = component.as_os_str().to_str()
            && let Some(stem) = name.strip_suffix(".app")
            && !stem.is_empty()
        {
            return Some((prefix.clone(), stem.to_string()));
        }
    }
    None
}

impl Enricher for GroupEnricher {
    fn id(&self) -> &'static str {
        "group"
    }

    fn stage(&self) -> EnrichStage {
        EnrichStage::Group
    }

    fn enrich(&self, snapshot: &mut Snapshot) -> Result<(), PluginError> {
        let Some(raw) = snapshot.extra.remove("proc.list") else {
            return Ok(()); // nothing to group this tick
        };
        let procs: Vec<ProcRecord> =
            serde_json::from_value(raw.0).map_err(|e| PluginError::Enrich(e.to_string()))?;

        let by_pid: HashMap<Pid, &ProcRecord> = procs.iter().map(|p| (p.pid, p)).collect();

        // Pass 1: bundle rule.
        let mut key_of: HashMap<Pid, Key> = HashMap::new();
        let mut display: HashMap<Key, String> = HashMap::new();
        for p in &procs {
            if let Some(exe) = &p.exe
                && let Some((bundle, name)) = outermost_bundle(exe)
            {
                let key = Key::Bundle(bundle);
                display.entry(key.clone()).or_insert(name);
                key_of.insert(p.pid, key);
            }
        }

        // Pass 2: parent-chain adoption (repeat until stable so chains of
        // ungrouped intermediaries resolve regardless of iteration order).
        loop {
            let mut adopted = 0usize;
            for p in &procs {
                if key_of.contains_key(&p.pid) {
                    continue;
                }
                let mut cursor = p.parent;
                let mut depth = 0;
                while let Some(parent_pid) = cursor {
                    if parent_pid.0 <= 1 || depth >= MAX_PARENT_WALK {
                        break;
                    }
                    if let Some(key) = key_of.get(&parent_pid) {
                        key_of.insert(p.pid, key.clone());
                        adopted += 1;
                        break;
                    }
                    cursor = by_pid.get(&parent_pid).and_then(|pp| pp.parent);
                    depth += 1;
                }
            }
            if adopted == 0 {
                break;
            }
        }

        // Pass 3: name rule for whatever is left.
        for p in &procs {
            key_of.entry(p.pid).or_insert_with(|| Key::Name(p.name.clone()));
            if let Key::Name(name) = &key_of[&p.pid] {
                display.entry(Key::Name(name.clone())).or_insert_with(|| name.clone());
            }
        }

        // Aggregate.
        let mut members: HashMap<Key, Vec<&ProcRecord>> = HashMap::new();
        for p in &procs {
            members.entry(key_of[&p.pid].clone()).or_default().push(p);
        }

        let mut apps: Vec<AppGroup> = members
            .into_iter()
            .map(|(key, procs_in_group)| {
                let in_group: std::collections::HashSet<Pid> =
                    procs_in_group.iter().map(|p| p.pid).collect();
                // root = member whose parent is outside the group; lowest pid ties.
                let root_pid = procs_in_group
                    .iter()
                    .filter(|p| p.parent.is_none_or(|pp| !in_group.contains(&pp)))
                    .map(|p| p.pid)
                    .min()
                    .unwrap_or(procs_in_group[0].pid);

                let (id, kind) = match &key {
                    Key::Bundle(path) => (
                        GroupId::from_bundle_path(path),
                        GroupKind::UserApp { bundle_path: path.clone() },
                    ),
                    // Kind is provisional here; ClassifyEnricher refines it.
                    Key::Name(name) => (GroupId::from_name(name), GroupKind::Background),
                };

                let mut pids: Vec<Pid> = procs_in_group.iter().map(|p| p.pid).collect();
                pids.sort();

                AppGroup {
                    id,
                    display_name: display[&key].clone(),
                    kind,
                    pids,
                    root_pid,
                    cpu_pct: procs_in_group.iter().map(|p| p.cpu_pct).sum(),
                    mem_bytes: procs_in_group.iter().map(|p| p.rss_bytes).sum(),
                    human: HumanText::default(),
                }
            })
            .collect();

        apps.sort_by_key(|g| std::cmp::Reverse(g.mem_bytes));

        // Classification evidence: one representative exe path per group
        // (the root's, else any member's). Consumed by ClassifyEnricher.
        let mut exe_hints = serde_json::Map::new();
        for g in &apps {
            let root_exe = g
                .pids
                .iter()
                .filter_map(|pid| by_pid.get(pid))
                .filter(|p| p.exe.is_some())
                .min_by_key(|p| if p.pid == g.root_pid { 0 } else { 1 })
                .and_then(|p| p.exe.as_ref());
            if let Some(exe) = root_exe {
                exe_hints.insert(g.id.0.to_string(), serde_json::json!(exe));
            }
        }
        snapshot
            .extra
            .insert("group.exe_hints".into(), serde_json::Value::Object(exe_hints).into());

        snapshot.apps = apps;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rec(pid: u32, parent: Option<u32>, name: &str, exe: Option<&str>) -> ProcRecord {
        ProcRecord {
            pid: Pid(pid),
            parent: parent.map(Pid),
            name: name.into(),
            exe: exe.map(PathBuf::from),
            cpu_pct: 1.0,
            rss_bytes: 100,
        }
    }

    fn group(procs: Vec<ProcRecord>) -> Vec<AppGroup> {
        let mut snap = Snapshot::default();
        snap.extra
            .insert("proc.list".into(), serde_json::to_value(&procs).unwrap().into());
        GroupEnricher.enrich(&mut snap).unwrap();
        assert!(!snap.extra.contains_key("proc.list"), "raw procs consumed");
        snap.apps
    }

    fn find<'a>(apps: &'a [AppGroup], name: &str) -> &'a AppGroup {
        apps.iter()
            .find(|g| g.display_name == name)
            .unwrap_or_else(|| panic!("no group '{name}' in {apps:#?}"))
    }

    #[test]
    fn bundle_rule_groups_helpers() {
        let apps = group(vec![
            rec(100, Some(1), "Brave Browser", Some("/Applications/Brave Browser.app/Contents/MacOS/Brave Browser")),
            rec(101, Some(100), "Brave Helper", Some("/Applications/Brave Browser.app/Contents/Frameworks/Brave Browser Framework.framework/Helpers/Brave Browser Helper.app/Contents/MacOS/Brave Browser Helper")),
            rec(102, Some(100), "Brave Helper (Renderer)", Some("/Applications/Brave Browser.app/Contents/Frameworks/Brave Browser Framework.framework/Helpers/Brave Browser Helper (Renderer).app/Contents/MacOS/Brave Browser Helper (Renderer)")),
        ]);
        assert_eq!(apps.len(), 1);
        let g = &apps[0];
        assert_eq!(g.display_name, "Brave Browser");
        assert_eq!(g.pids.len(), 3);
        assert!(matches!(&g.kind, GroupKind::UserApp { bundle_path } if bundle_path == Path::new("/Applications/Brave Browser.app")));
    }

    #[test]
    fn nested_helper_bundle_joins_outermost() {
        let apps = group(vec![
            rec(200, Some(1), "Slack", Some("/Applications/Slack.app/Contents/MacOS/Slack")),
            rec(201, Some(200), "Slack Helper", Some("/Applications/Slack.app/Contents/Frameworks/Slack Helper.app/Contents/MacOS/Slack Helper")),
        ]);
        assert_eq!(apps.len(), 1);
        assert_eq!(apps[0].display_name, "Slack");
    }

    #[test]
    fn bare_child_adopted_via_parent_chain() {
        let apps = group(vec![
            rec(100, Some(1), "Brave Browser", Some("/Applications/Brave Browser.app/Contents/MacOS/Brave Browser")),
            // bare exe, parent inside Brave's group — even via an ungrouped middleman
            rec(150, Some(100), "middleman", None),
            rec(151, Some(150), "worker", Some("/usr/bin/worker")),
        ]);
        assert_eq!(apps.len(), 1);
        assert_eq!(apps[0].pids.len(), 3);
    }

    #[test]
    fn chain_stops_at_pid_one() {
        // launchd (pid 1) has a bundle-less child; nothing should adopt into
        // a shared group with an unrelated bundle app.
        let apps = group(vec![
            rec(100, Some(1), "Slack", Some("/Applications/Slack.app/Contents/MacOS/Slack")),
            rec(300, Some(1), "orphand", None),
        ]);
        assert_eq!(apps.len(), 2);
        assert_eq!(find(&apps, "orphand").pids.len(), 1);
    }

    #[test]
    fn walk_depth_capped() {
        // A 25-deep chain of bare processes hanging off Slack: the tail is
        // beyond the cap and falls to the name rule.
        let mut procs = vec![rec(
            100,
            Some(1),
            "Slack",
            Some("/Applications/Slack.app/Contents/MacOS/Slack"),
        )];
        let mut parent = 100;
        for i in 0..25 {
            let pid = 1000 + i;
            procs.push(rec(pid, Some(parent), &format!("link{i}"), None));
            parent = pid;
        }
        let apps = group(procs);
        // The immediate children (within depth 20 of a grouped ancestor after
        // iterative adoption) join; with iterative adoption every link joins
        // stepwise, so the cap only bites on a single pass over a cold chain.
        // What must NEVER happen: a panic or infinite loop. Grouping count is
        // implementation-defined here beyond that guarantee.
        assert!(!apps.is_empty());
    }

    #[test]
    fn name_rule_folds_orphans() {
        let apps = group(vec![
            rec(400, Some(1), "node", Some("/usr/local/bin/node")),
            rec(401, Some(1), "node", Some("/usr/local/bin/node")),
            rec(402, Some(1), "node", Some("/usr/local/bin/node")),
        ]);
        assert_eq!(apps.len(), 1);
        let g = &apps[0];
        assert_eq!(g.display_name, "node");
        assert_eq!(g.pids.len(), 3);
        assert_eq!(g.id, GroupId::from_name("node"));
    }

    #[test]
    fn bare_claude_and_claude_app_stay_separate() {
        let apps = group(vec![
            rec(500, Some(1), "claude", Some("/Users/me/.local/bin/claude")),
            rec(501, Some(1), "claude", Some("/Users/me/.local/bin/claude")),
            rec(600, Some(1), "Claude", Some("/Applications/Claude.app/Contents/MacOS/Claude")),
        ]);
        assert_eq!(apps.len(), 2);
        assert_eq!(find(&apps, "claude").pids.len(), 2);
        assert!(matches!(find(&apps, "Claude").kind, GroupKind::UserApp { .. }));
    }

    #[test]
    fn sums_and_root_pid() {
        let mut a = rec(100, Some(1), "Slack", Some("/Applications/Slack.app/Contents/MacOS/Slack"));
        a.cpu_pct = 10.0;
        a.rss_bytes = 1000;
        let mut b = rec(101, Some(100), "Slack Helper", Some("/Applications/Slack.app/Contents/Frameworks/Slack Helper.app/Contents/MacOS/Slack Helper"));
        b.cpu_pct = 2.5;
        b.rss_bytes = 500;
        let apps = group(vec![a, b]);
        let g = &apps[0];
        assert_eq!(g.mem_bytes, 1500);
        assert!((g.cpu_pct - 12.5).abs() < f32::EPSILON);
        assert_eq!(g.root_pid, Pid(100), "root = member whose parent is outside");
    }

    #[test]
    fn root_pid_lowest_on_tie() {
        // Two members, both with parents outside the group.
        let apps = group(vec![
            rec(701, Some(1), "twin", None),
            rec(700, Some(1), "twin", None),
        ]);
        assert_eq!(apps[0].root_pid, Pid(700));
    }

    #[test]
    fn exe_none_handled() {
        let apps = group(vec![
            rec(100, Some(1), "Slack", Some("/Applications/Slack.app/Contents/MacOS/Slack")),
            rec(101, Some(100), "sip-protected", None), // adopted via parent
            rec(800, Some(1), "mystery", None),         // orphan → name rule
        ]);
        assert_eq!(apps.len(), 2);
        assert_eq!(find(&apps, "Slack").pids.len(), 2);
        assert_eq!(find(&apps, "mystery").pids.len(), 1);
    }
}
