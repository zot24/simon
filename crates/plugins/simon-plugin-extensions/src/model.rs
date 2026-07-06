//! Pure attribution logic — no live system access, fully fixture-testable.
//!
//! Matching rules verified live 2026-07-04 (see docs/07 and docs/98):
//! editors expose per-extension child processes; Chromium exposes an
//! `--extension-process` class marker; Raycast runs ALL extensions in one
//! Node child; Obsidian plugins are in-renderer and cannot be split.

use std::collections::HashMap;

use serde::Serialize;

/// A process as the matcher sees it. Built from sysinfo by the collector,
/// or from fixtures in tests.
#[derive(Debug, Clone)]
pub struct RawProc {
    pub pid: u32,
    pub ppid: Option<u32>,
    pub name: String,
    pub exe: Option<String>,
    pub argv: Vec<String>,
    pub rss_bytes: u64,
    pub cpu_pct: f32,
}

/// One row in the "inside your apps" view.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ExtRow {
    /// "Pylance", "All extensions", "Extension host (shared)"
    pub name: String,
    /// Machine identity when known: "ms-python.vscode-pylance"
    pub source: Option<String>,
    pub mem_bytes: u64,
    pub cpu_pct: f32,
    pub pids: Vec<u32>,
    /// Fidelity honesty, rendered verbatim by UIs.
    pub note: Option<String>,
    /// For aggregate rows: the installed extensions this bucket covers
    /// (names only — the host doesn't reveal per-extension usage).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub installed: Option<Vec<String>>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct HostReport {
    /// "Visual Studio Code", "Brave Browser", "Raycast"
    pub host: String,
    pub kind: HostKind,
    pub rows: Vec<ExtRow>,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum HostKind {
    Editor,
    Browser,
    Launcher,
}

/// Editors with the VS Code architecture: (root binary name, marketplace
/// extensions dir under $HOME, display name).
const EDITORS: &[(&str, &str, &str)] = &[
    ("Code", ".vscode/extensions", "Visual Studio Code"),
    ("Code - Insiders", ".vscode-insiders/extensions", "Visual Studio Code (Insiders)"),
    ("Cursor", ".cursor/extensions", "Cursor"),
    ("Windsurf", ".windsurf/extensions", "Windsurf"),
    ("VSCodium", ".vscode-oss/extensions", "VSCodium"),
];

const BROWSERS: &[&str] = &["Brave Browser", "Google Chrome", "Microsoft Edge", "Arc", "Chromium"];

pub fn analyze(procs: &[RawProc], home: &str) -> Vec<HostReport> {
    let by_pid: HashMap<u32, &RawProc> = procs.iter().map(|p| (p.pid, p)).collect();
    let children = children_index(procs);
    let mut reports = Vec::new();

    reports.extend(analyze_editors(procs, &by_pid, &children, home));
    reports.extend(analyze_browsers(procs));
    reports.extend(analyze_raycast(procs, &by_pid));

    reports.retain(|r| !r.rows.is_empty());
    reports
}

fn children_index(procs: &[RawProc]) -> HashMap<u32, Vec<u32>> {
    let mut idx: HashMap<u32, Vec<u32>> = HashMap::new();
    for p in procs {
        if let Some(ppid) = p.ppid {
            idx.entry(ppid).or_default().push(p.pid);
        }
    }
    idx
}

fn descendants(root: u32, children: &HashMap<u32, Vec<u32>>) -> Vec<u32> {
    let mut out = Vec::new();
    let mut stack = vec![root];
    while let Some(pid) = stack.pop() {
        if let Some(kids) = children.get(&pid) {
            for &kid in kids {
                out.push(kid);
                stack.push(kid);
            }
        }
    }
    out
}

// ---------- editors ----------

fn analyze_editors(
    procs: &[RawProc],
    by_pid: &HashMap<u32, &RawProc>,
    children: &HashMap<u32, Vec<u32>>,
    home: &str,
) -> Vec<HostReport> {
    let mut reports = Vec::new();

    for (bin, ext_dir, display) in EDITORS {
        // Rule 1: editor root — exe ends .app/Contents/MacOS/<bin>, no --type=.
        let roots: Vec<&RawProc> = procs
            .iter()
            .filter(|p| {
                p.exe
                    .as_deref()
                    .is_some_and(|e| e.ends_with(&format!(".app/Contents/MacOS/{bin}")))
                    && !p.argv.iter().any(|a| a.starts_with("--type="))
            })
            .collect();
        if roots.is_empty() {
            continue;
        }

        // Rule 2: extension hosts — the `Helper (Plugin)` BINARY is the
        // discriminator; the NodeService flag alone also matches ptyhost
        // and file watchers (verified live).
        let mut rows: Vec<ExtRow> = Vec::new();
        let mut host_total_rss = 0u64;
        let mut attributed_rss = 0u64;

        for root in &roots {
            for host_pid in descendants(root.pid, children) {
                let Some(host) = by_pid.get(&host_pid) else { continue };
                let is_ext_host = host
                    .exe
                    .as_deref()
                    .is_some_and(|e| e.contains("Helper (Plugin).app"))
                    && host.argv.iter().any(|a| a == "--type=utility")
                    && host
                        .argv
                        .iter()
                        .any(|a| a == "--utility-sub-type=node.mojom.NodeService");
                if !is_ext_host {
                    continue;
                }
                host_total_rss += host.rss_bytes;

                // Rules 3–5: walk the host's descendants; attribute by
                // extension path anywhere in argv; unmatched descendants
                // inherit from the nearest matched ancestor.
                let marketplace_root = format!("{home}/{ext_dir}/");
                let mut attribution: HashMap<u32, String> = HashMap::new();
                let mut ordered = descendants(host.pid, children);
                // Parents before children so inheritance can look upward.
                ordered.sort_by_key(|pid| depth_of(*pid, by_pid, host.pid));

                for pid in &ordered {
                    let Some(p) = by_pid.get(pid) else { continue };
                    let matched = p
                        .argv
                        .iter()
                        .chain(p.exe.iter())
                        .find_map(|token| extension_from_token(token, &marketplace_root));
                    if let Some(source) = matched {
                        attribution.insert(*pid, source);
                    } else if let Some(parent_src) = p
                        .ppid
                        .and_then(|pp| attribution.get(&pp))
                        .cloned()
                    {
                        // Nearest-ancestor inheritance (clangd → compiler,
                        // tsserver → typingsInstaller subtrees).
                        attribution.insert(*pid, parent_src);
                    }
                }

                let mut per_source: HashMap<String, ExtRow> = HashMap::new();
                let mut unattributed = ExtRow {
                    name: "Other helper processes".into(),
                    source: None,
                    mem_bytes: 0,
                    cpu_pct: 0.0,
                    pids: Vec::new(),
                    note: Some("spawned by extensions we couldn't identify".into()),
                    installed: None,
                };
                for pid in &ordered {
                    let Some(p) = by_pid.get(pid) else { continue };
                    match attribution.get(pid) {
                        Some(source) => {
                            let row =
                                per_source.entry(source.clone()).or_insert_with(|| ExtRow {
                                    name: source.clone(),
                                    source: Some(source.clone()),
                                    mem_bytes: 0,
                                    cpu_pct: 0.0,
                                    pids: Vec::new(),
                                    note: None,
                                    installed: None,
                                });
                            row.mem_bytes += p.rss_bytes;
                            row.cpu_pct += p.cpu_pct;
                            row.pids.push(p.pid);
                            attributed_rss += p.rss_bytes;
                        }
                        None => {
                            unattributed.mem_bytes += p.rss_bytes;
                            unattributed.cpu_pct += p.cpu_pct;
                            unattributed.pids.push(p.pid);
                        }
                    }
                }

                rows.extend(per_source.into_values());
                if !unattributed.pids.is_empty() {
                    rows.push(unattributed);
                }

                // In-host residual: extensions running as JS inside the
                // host can't be split externally — one honest row.
                rows.push(ExtRow {
                    name: "Extensions running inside the editor".into(),
                    source: None,
                    mem_bytes: host.rss_bytes,
                    cpu_pct: host.cpu_pct,
                    pids: vec![host.pid],
                    note: Some("shared extension host — not splittable per extension".into()),
                    installed: None,
                });
            }
        }

        let _ = (host_total_rss, attributed_rss);
        if !rows.is_empty() {
            rows.sort_by_key(|r| std::cmp::Reverse(r.mem_bytes));
            reports.push(HostReport { host: display.to_string(), kind: HostKind::Editor, rows });
        }
    }
    reports
}

fn depth_of(mut pid: u32, by_pid: &HashMap<u32, &RawProc>, root: u32) -> usize {
    let mut depth = 0;
    while let Some(p) = by_pid.get(&pid) {
        if pid == root || depth > 50 {
            break;
        }
        match p.ppid {
            Some(pp) => {
                pid = pp;
                depth += 1;
            }
            None => break,
        }
    }
    depth
}

/// `<marketplace_root><publisher>.<name>-<version>/…` → "publisher.name";
/// `<App>.app/Contents/Resources/app/extensions/<name>/…` → "built-in: name".
fn extension_from_token(token: &str, marketplace_root: &str) -> Option<String> {
    if let Some(rest) = token.strip_prefix(marketplace_root) {
        let dir = rest.split('/').next()?;
        // `<publisher>.<name>-<version>[-<platform>]` → cut at the first
        // "-<digit>" boundary (versions always start with a digit).
        let ident = dir
            .match_indices('-')
            .find(|(i, _)| dir[i + 1..].starts_with(|c: char| c.is_ascii_digit()))
            .map_or(dir, |(i, _)| &dir[..i]);
        return Some(ident.to_string());
    }
    if let Some(i) = token.find(".app/Contents/Resources/app/extensions/") {
        let rest = &token[i + ".app/Contents/Resources/app/extensions/".len()..];
        let name = rest.split('/').next()?;
        if !name.is_empty() {
            return Some(format!("built-in: {name}"));
        }
    }
    None
}

// ---------- browsers ----------

fn analyze_browsers(procs: &[RawProc]) -> Vec<HostReport> {
    let mut reports = Vec::new();
    for browser in BROWSERS {
        let marker = format!(".app/Contents/MacOS/{browser}");
        let running = procs.iter().any(|p| {
            p.exe.as_deref().is_some_and(|e| e.ends_with(&marker))
                && !p.argv.iter().any(|a| a.starts_with("--type="))
        });
        if !running {
            continue;
        }
        // One process per extension (verified) — countable, not nameable
        // without a CDP diagnostic session (Tier 1, future).
        let ext_procs: Vec<&RawProc> = procs
            .iter()
            .filter(|p| {
                p.argv.iter().any(|a| a == "--extension-process")
                    && p.exe.as_deref().is_some_and(|e| e.contains(browser))
            })
            .collect();
        if ext_procs.is_empty() {
            continue;
        }
        let row = ExtRow {
            name: "All extensions".into(),
            source: None,
            mem_bytes: ext_procs.iter().map(|p| p.rss_bytes).sum(),
            cpu_pct: ext_procs.iter().map(|p| p.cpu_pct).sum(),
            pids: ext_procs.iter().map(|p| p.pid).collect(),
            note: Some(format!(
                "{} extension process{} — the browser doesn't say which extension is which",
                ext_procs.len(),
                if ext_procs.len() == 1 { "" } else { "es" }
            )),
            // Filled by the collector from the browser profile on disk.
            installed: None,
        };
        reports.push(HostReport {
            host: browser.to_string(),
            kind: HostKind::Browser,
            rows: vec![row],
        });
    }
    reports
}

// ---------- raycast ----------

fn analyze_raycast(
    procs: &[RawProc],
    by_pid: &HashMap<u32, &RawProc>,
) -> Vec<HostReport> {
    // All Raycast extensions share ONE Node child (verified) — one bucket.
    let rows: Vec<ExtRow> = procs
        .iter()
        .filter(|p| {
            let in_raycast_runtime = p
                .exe
                .as_deref()
                .is_some_and(|e| e.contains("com.raycast.macos/NodeJS/runtime"));
            let helper_named = p.name.contains("Raycast Helper (Extensions)");
            let parent_is_raycast = p
                .ppid
                .and_then(|pp| by_pid.get(&pp))
                .is_some_and(|pp| pp.name == "Raycast");
            in_raycast_runtime || (helper_named && parent_is_raycast)
        })
        .map(|p| ExtRow {
            name: "All Raycast extensions".into(),
            source: None,
            mem_bytes: p.rss_bytes,
            cpu_pct: p.cpu_pct,
            pids: vec![p.pid],
            note: Some("Raycast runs every extension in one process — not splittable".into()),
            installed: None,
        })
        .collect();

    if rows.is_empty() {
        return Vec::new();
    }
    vec![HostReport { host: "Raycast".into(), kind: HostKind::Launcher, rows }]
}

#[cfg(test)]
mod tests {
    use super::*;

    const HOME: &str = "/Users/me";

    fn p(pid: u32, ppid: u32, name: &str, exe: &str, argv: &[&str], rss: u64) -> RawProc {
        RawProc {
            pid,
            ppid: Some(ppid),
            name: name.into(),
            exe: if exe.is_empty() { None } else { Some(exe.into()) },
            argv: argv.iter().map(|s| s.to_string()).collect(),
            rss_bytes: rss,
            cpu_pct: 1.0,
        }
    }

    /// The live tree from the verification session, condensed.
    fn vscode_tree() -> Vec<RawProc> {
        let code = "/Applications/Visual Studio Code.app/Contents/MacOS/Electron";
        let helper = "/Applications/Visual Studio Code.app/Contents/Frameworks/Code Helper (Plugin).app/Contents/MacOS/Code Helper (Plugin)";
        vec![
            p(100, 1, "Electron", "/Applications/Visual Studio Code.app/Contents/MacOS/Code", &["/Applications/Visual Studio Code.app/Contents/MacOS/Code"], 200_000_000),
            // three NodeService utilities; only one is the (Plugin) binary
            p(200, 100, "Code Helper (Plugin)", helper, &["--type=utility", "--utility-sub-type=node.mojom.NodeService"], 230_000_000),
            p(201, 100, "Code Helper", "/Applications/Visual Studio Code.app/Contents/Frameworks/Code Helper.app/Contents/MacOS/Code Helper", &["--type=utility", "--utility-sub-type=node.mojom.NodeService"], 50_000_000),
            p(202, 100, "Code Helper", "/Applications/Visual Studio Code.app/Contents/Frameworks/Code Helper.app/Contents/MacOS/Code Helper", &["--type=utility", "--utility-sub-type=node.mojom.NodeService"], 40_000_000),
            // marketplace extension: language server (argv path)
            p(300, 200, "Code Helper (Plugin)", helper, &[helper, "/Users/me/.vscode/extensions/ms-python.vscode-pylance-2026.2.1/dist/server.bundle.js", "--node-ipc", "--clientProcessId=200"], 548_000_000),
            // native binary living IN the extension dir (argv[0]/exe match)
            p(301, 200, "pet", "/Users/me/.vscode/extensions/ms-python.vscode-python-envs-1.36.0-darwin-arm64/python-env-tools/bin/pet", &["/Users/me/.vscode/extensions/ms-python.vscode-python-envs-1.36.0-darwin-arm64/python-env-tools/bin/pet", "server"], 30_000_000),
            // built-in extension server
            p(302, 200, "Code Helper (Plugin)", helper, &[helper, "/Applications/Visual Studio Code.app/Contents/Resources/app/extensions/json-language-features/server/dist/node/jsonServerMain", "--node-ipc"], 60_000_000),
            // grandchild spawned by pylance through sh (inherits)
            p(400, 300, "sh", "/bin/sh", &["/bin/sh", "-c", "sleep 1"], 1_000_000),
            let_alone(),
            _ignore(code),
        ]
    }

    // A bare unrelated process to prove nothing leaks in.
    fn let_alone() -> RawProc {
        p(900, 1, "unrelated", "/usr/bin/unrelated", &["/usr/bin/unrelated"], 5_000_000)
    }
    fn _ignore(_: &str) -> RawProc {
        p(901, 1, "noise", "/usr/bin/noise", &["/usr/bin/noise"], 1_000)
    }

    #[test]
    fn vscode_per_extension_attribution() {
        let reports = analyze(&vscode_tree(), HOME);
        let vsc = reports.iter().find(|r| r.host == "Visual Studio Code").expect("vscode report");
        assert_eq!(vsc.kind, HostKind::Editor);

        let pylance = vsc.rows.iter().find(|r| r.source.as_deref() == Some("ms-python.vscode-pylance")).expect("pylance row");
        // 548 MB server + 1 MB inherited sh grandchild
        assert_eq!(pylance.mem_bytes, 549_000_000);
        assert_eq!(pylance.pids, vec![300, 400]);

        let pet = vsc.rows.iter().find(|r| r.source.as_deref() == Some("ms-python.vscode-python-envs")).expect("pet row");
        assert_eq!(pet.mem_bytes, 30_000_000);

        let builtin = vsc.rows.iter().find(|r| r.source.as_deref() == Some("built-in: json-language-features")).expect("built-in row");
        assert_eq!(builtin.mem_bytes, 60_000_000);

        // In-host residual is the (Plugin) host only — NOT the ptyhost twins.
        let residual = vsc.rows.iter().find(|r| r.name.contains("inside the editor")).expect("residual row");
        assert_eq!(residual.pids, vec![200]);
        assert_eq!(residual.mem_bytes, 230_000_000);

        // Nothing unattributed in this tree.
        assert!(vsc.rows.iter().all(|r| r.name != "Other helper processes"));
    }

    #[test]
    fn nodeservice_flag_alone_is_not_the_ext_host() {
        // If we keyed on the flag alone, pids 201/202 would create phantom
        // hosts. They must appear nowhere.
        let reports = analyze(&vscode_tree(), HOME);
        let vsc = reports.iter().find(|r| r.host == "Visual Studio Code").unwrap();
        let all_pids: Vec<u32> = vsc.rows.iter().flat_map(|r| r.pids.clone()).collect();
        assert!(!all_pids.contains(&201));
        assert!(!all_pids.contains(&202));
    }

    #[test]
    fn chromium_extension_class_aggregate() {
        let brave_root = "/Applications/Brave Browser.app/Contents/MacOS/Brave Browser";
        let renderer = "/Applications/Brave Browser.app/Contents/Frameworks/Brave Browser Framework.framework/Versions/1/Helpers/Brave Browser Helper (Renderer).app/Contents/MacOS/Brave Browser Helper (Renderer)";
        let procs = vec![
            p(10, 1, "Brave Browser", brave_root, &[brave_root], 500_000_000),
            p(11, 10, "Brave Helper (Renderer)", renderer, &["--type=renderer", "--extension-process"], 120_000_000),
            p(12, 10, "Brave Helper (Renderer)", renderer, &["--type=renderer", "--extension-process"], 80_000_000),
            p(13, 10, "Brave Helper (Renderer)", renderer, &["--type=renderer"], 300_000_000), // a tab, not an extension
        ];
        let reports = analyze(&procs, HOME);
        let brave = reports.iter().find(|r| r.host == "Brave Browser").expect("brave report");
        assert_eq!(brave.rows.len(), 1);
        assert_eq!(brave.rows[0].mem_bytes, 200_000_000);
        assert_eq!(brave.rows[0].pids, vec![11, 12]);
        assert!(brave.rows[0].note.as_deref().unwrap().contains("2 extension processes"));
    }

    #[test]
    fn raycast_single_bucket() {
        let procs = vec![
            p(20, 1, "Raycast", "/Applications/Raycast.app/Contents/MacOS/Raycast", &[], 150_000_000),
            p(21, 20, "Raycast Helper (Extensions)", "/Users/me/Library/Application Support/com.raycast.macos/NodeJS/runtime/22.22.2/bin/node", &["node", "server.js"], 90_000_000),
        ];
        let reports = analyze(&procs, HOME);
        let raycast = reports.iter().find(|r| r.host == "Raycast").expect("raycast report");
        assert_eq!(raycast.rows.len(), 1);
        assert_eq!(raycast.rows[0].mem_bytes, 90_000_000);
        assert!(raycast.rows[0].note.as_deref().unwrap().contains("not splittable"));
    }

    #[test]
    fn no_hosts_running_no_reports() {
        let procs = vec![let_alone()];
        assert!(analyze(&procs, HOME).is_empty());
    }

    #[test]
    fn extension_ident_parsing() {
        assert_eq!(
            extension_from_token(
                "/Users/me/.vscode/extensions/ms-python.vscode-pylance-2026.2.1/dist/server.bundle.js",
                "/Users/me/.vscode/extensions/"
            ),
            Some("ms-python.vscode-pylance".into())
        );
        assert_eq!(
            extension_from_token(
                "/Users/me/.vscode/extensions/anthropic.claude-code-2.1.199-darwin-arm64/native/claude",
                "/Users/me/.vscode/extensions/"
            ),
            Some("anthropic.claude-code".into())
        );
        assert_eq!(
            extension_from_token(
                "/Applications/Visual Studio Code.app/Contents/Resources/app/extensions/git/main.js",
                "/Users/me/.vscode/extensions/"
            ),
            Some("built-in: git".into())
        );
        assert_eq!(extension_from_token("/usr/bin/python3", "/Users/me/.vscode/extensions/"), None);
    }
}
