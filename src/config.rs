//! `ide.json` loading and validation.

use crate::input::KeyBinding;
use serde::Deserialize;
use std::path::{Path, PathBuf};

pub const FILE_NAME: &str = "ide.json";

#[derive(Debug)]
pub struct Config {
    pub navigation_key: KeyBinding,
    pub sidebar_visible: bool,
    pub tabs: Vec<Tab>,
}

/// A session to launch. `command: None` means an interactive shell.
#[derive(Debug, Clone, PartialEq)]
pub struct Tab {
    pub name: String,
    pub command: Option<String>,
    pub cwd: PathBuf,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct RawConfig {
    navigation_key: Option<String>,
    sidebar_visible: Option<bool>,
    #[serde(default)]
    tabs: Vec<RawTab>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawTab {
    name: String,
    command: String,
    cwd: Option<String>,
}

impl Config {
    /// Loads `ide.json` from `root`. A missing file yields the default config.
    pub fn load(root: &Path) -> Result<Config, String> {
        let path = root.join(FILE_NAME);
        match std::fs::read_to_string(&path) {
            Ok(text) => Config::parse(&text, root).map_err(|e| format!("{}: {e}", path.display())),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Config::parse("{}", root),
            Err(e) => Err(format!("{}: {e}", path.display())),
        }
    }

    pub fn parse(text: &str, root: &Path) -> Result<Config, String> {
        let raw: RawConfig = serde_json::from_str(text).map_err(|e| e.to_string())?;
        let key_text = raw.navigation_key.as_deref().unwrap_or("ctrl+space");
        let navigation_key = KeyBinding::parse(key_text).ok_or_else(|| {
            format!("invalid navigationKey {key_text:?} (examples: \"ctrl+space\", \"ctrl+g\", \"alt+n\", \"f12\")")
        })?;

        let mut tabs = Vec::new();
        for (i, tab) in raw.tabs.into_iter().enumerate() {
            let n = i + 1;
            if tab.name.trim().is_empty() {
                return Err(format!("tabs[{i}] (tab #{n}): \"name\" must not be empty"));
            }
            if tab.command.trim().is_empty() {
                return Err(format!("tabs[{i}] ({:?}): \"command\" must not be empty", tab.name));
            }
            let cwd = match tab.cwd {
                Some(dir) if dir.trim().is_empty() => {
                    return Err(format!("tabs[{i}] ({:?}): \"cwd\" must not be empty", tab.name));
                }
                Some(dir) => root.join(dir),
                None => root.to_path_buf(),
            };
            tabs.push(Tab { name: tab.name, command: Some(tab.command), cwd });
        }
        if tabs.is_empty() {
            tabs.push(Tab { name: "Shell".into(), command: None, cwd: root.to_path_buf() });
        }
        Ok(Config { navigation_key, sidebar_visible: raw.sidebar_visible.unwrap_or(true), tabs })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(text: &str) -> Result<Config, String> {
        Config::parse(text, Path::new("/proj"))
    }

    #[test]
    fn full_example() {
        let c = parse(
            r#"{"navigationKey":"ctrl+g","sidebarVisible":false,"tabs":[
                {"name":"Editor","command":"nvim ."},
                {"name":"Server","command":"pnpm dev","cwd":"./apps/web"},
                {"name":"Abs","command":"ls","cwd":"/tmp"}]}"#,
        )
        .unwrap();
        assert!(!c.sidebar_visible);
        assert_eq!(c.navigation_key, KeyBinding::parse("ctrl+g").unwrap());
        assert_eq!(c.tabs.len(), 3);
        assert_eq!(c.tabs[0].cwd, Path::new("/proj"));
        assert_eq!(c.tabs[1].cwd, Path::new("/proj/./apps/web"));
        assert_eq!(c.tabs[2].cwd, Path::new("/tmp"));
        assert_eq!(c.tabs[1].command.as_deref(), Some("pnpm dev"));
    }

    #[test]
    fn defaults_and_empty_tabs() {
        for text in ["{}", r#"{"tabs":[]}"#] {
            let c = parse(text).unwrap();
            assert!(c.sidebar_visible);
            assert_eq!(c.navigation_key, KeyBinding::parse("ctrl+space").unwrap());
            assert_eq!(c.tabs.len(), 1);
            assert_eq!(c.tabs[0].command, None);
        }
    }

    #[test]
    fn missing_file_is_default() {
        let dir = std::env::temp_dir().join(format!("ide-cfg-missing-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let c = Config::load(&dir).unwrap();
        assert_eq!(c.tabs.len(), 1);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn invalid_configs() {
        let cases = [
            ("not json", "expected"),
            (r#"{"tabs":[{"name":"","command":"x"}]}"#, "\"name\" must not be empty"),
            (r#"{"tabs":[{"name":"a","command":"  "}]}"#, "\"command\" must not be empty"),
            (r#"{"tabs":[{"name":"a"}]}"#, "missing field `command`"),
            (r#"{"tabs":[{"name":"a","command":"x","cwd":""}]}"#, "\"cwd\" must not be empty"),
            (r#"{"navigationKey":"hyper+q"}"#, "invalid navigationKey"),
            (r#"{"sidebarVisible":"yes"}"#, "invalid type"),
            (r#"{"tab":[]}"#, "unknown field"),
        ];
        for (text, expected) in cases {
            let err = parse(text).unwrap_err();
            assert!(err.contains(expected), "{text}: {err}");
        }
    }
}
