//! Reads installed extension NAMES from Chromium browser profiles on disk.
//!
//! The browser never reveals which extension process is which — but the
//! profile directory tells us what's installed, so the aggregate row can at
//! least say "these are the extensions that memory belongs to".

use std::path::{Path, PathBuf};

/// Profile roots under ~/Library/Application Support, per browser display name.
fn profile_root(browser: &str, home: &Path) -> Option<PathBuf> {
    let support = home.join("Library/Application Support");
    let rel = match browser {
        "Brave Browser" => "BraveSoftware/Brave-Browser",
        "Google Chrome" => "Google/Chrome",
        "Microsoft Edge" => "Microsoft Edge",
        "Arc" => "Arc/User Data",
        "Chromium" => "Chromium",
        _ => return None,
    };
    Some(support.join(rel))
}

/// All installed extension names for a browser, across its profiles.
/// Best-effort: unreadable manifests are skipped; result is sorted + deduped.
pub fn installed_extensions(browser: &str, home: &Path) -> Vec<String> {
    let Some(root) = profile_root(browser, home) else { return Vec::new() };
    let mut names = Vec::new();
    let Ok(profiles) = std::fs::read_dir(&root) else { return Vec::new() };
    for profile in profiles.flatten() {
        let ext_dir = profile.path().join("Extensions");
        if !ext_dir.is_dir() {
            continue;
        }
        let Ok(extensions) = std::fs::read_dir(&ext_dir) else { continue };
        for ext in extensions.flatten() {
            if let Some(name) = newest_version_name(&ext.path()) {
                names.push(name);
            }
        }
    }
    names.sort();
    names.dedup();
    names
}

/// Name from the newest version dir's manifest, resolving `__MSG_key__`
/// localization through `_locales/<locale>/messages.json`.
fn newest_version_name(ext_dir: &Path) -> Option<String> {
    let mut versions: Vec<PathBuf> = std::fs::read_dir(ext_dir)
        .ok()?
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.is_dir())
        .collect();
    versions.sort();
    let version = versions.pop()?;

    let manifest: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(version.join("manifest.json")).ok()?).ok()?;
    let raw = manifest.get("name")?.as_str()?;

    let Some(key) = raw.strip_prefix("__MSG_").and_then(|s| s.strip_suffix("__")) else {
        return Some(raw.to_string());
    };
    let default_locale = manifest
        .get("default_locale")
        .and_then(|v| v.as_str())
        .unwrap_or("en");
    for locale in [default_locale, "en", "en_US"] {
        let path = version.join("_locales").join(locale).join("messages.json");
        let Ok(text) = std::fs::read_to_string(&path) else { continue };
        let Ok(messages) = serde_json::from_str::<serde_json::Value>(&text) else { continue };
        let Some(entries) = messages.as_object() else { continue };
        // Chromium matches message keys case-insensitively.
        for (k, v) in entries {
            if k.eq_ignore_ascii_case(key)
                && let Some(message) = v.get("message").and_then(|m| m.as_str())
            {
                return Some(message.to_string());
            }
        }
    }
    Some(raw.to_string()) // unresolved token beats nothing
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write(path: &Path, content: &str) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, content).unwrap();
    }

    #[test]
    fn resolves_names_including_localized() {
        let tmp = std::env::temp_dir().join(format!("simon-ext-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        let profile = tmp.join("Library/Application Support/BraveSoftware/Brave-Browser/Default");

        // Plain name.
        write(
            &profile.join("Extensions/aaaa/1.0_0/manifest.json"),
            r#"{"name": "1Password", "version": "1.0"}"#,
        );
        // Localized name, case-insensitive key.
        write(
            &profile.join("Extensions/bbbb/2.0_0/manifest.json"),
            r#"{"name": "__MSG_appName__", "default_locale": "en", "version": "2.0"}"#,
        );
        write(
            &profile.join("Extensions/bbbb/2.0_0/_locales/en/messages.json"),
            r#"{"APPNAME": {"message": "MetaMask"}}"#,
        );
        // Two versions: newest wins.
        write(
            &profile.join("Extensions/cccc/1.0_0/manifest.json"),
            r#"{"name": "Old Name", "version": "1.0"}"#,
        );
        write(
            &profile.join("Extensions/cccc/9.0_0/manifest.json"),
            r#"{"name": "New Name", "version": "9.0"}"#,
        );

        let names = installed_extensions("Brave Browser", &tmp);
        assert_eq!(names, vec!["1Password", "MetaMask", "New Name"]);

        let none = installed_extensions("Google Chrome", &tmp);
        assert!(none.is_empty());
        std::fs::remove_dir_all(&tmp).unwrap();
    }
}
