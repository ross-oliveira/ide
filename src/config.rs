//! `ide.json` loading, validation and saving.

use crate::input::KeyBinding;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

pub const FILE_NAME: &str = "ide.json";

#[derive(Debug)]
pub struct Config {
    pub navigation_key: KeyBinding,
    /// The key that starts Select mode, from any mode.
    pub select_key: KeyBinding,
    /// The key that starts Click mode, from any mode.
    pub click_key: KeyBinding,
    pub sidebar_visible: bool,
    pub icons: Icons,
    /// Where the list of tabs is drawn.
    pub layout: Layout,
    /// When set, this configuration is opened on its own, without the others.
    pub overrides: bool,
    /// Top-level sidebar entries in order.
    pub entries: Vec<Entry>,
    /// The folder that terminals started by popups and scripts go into; empty
    /// for none (they go at the end of the config).
    pub scripts_folder: String,
    pub popups: Vec<Popup>,
}

impl Default for Config {
    fn default() -> Config {
        Config {
            navigation_key: KeyBinding::parse(DEFAULT_KEY).expect("valid default key"),
            select_key: KeyBinding::parse(DEFAULT_SELECT_KEY).expect("valid default key"),
            click_key: KeyBinding::parse(DEFAULT_CLICK_KEY).expect("valid default key"),
            sidebar_visible: true,
            icons: Icons::Auto,
            layout: Layout::Bottom,
            overrides: false,
            entries: Vec::new(),
            scripts_folder: DEFAULT_SCRIPTS_FOLDER.into(),
            popups: Vec::new(),
        }
    }
}

const DEFAULT_KEY: &str = "ctrl+space";
const DEFAULT_SELECT_KEY: &str = "ctrl+alt+space";
const DEFAULT_CLICK_KEY: &str = "alt+o";
pub const DEFAULT_SCRIPTS_FOLDER: &str = "Scripts";

/// A configuration together with the file it comes from (relative to the
/// project directory) and is saved to.
#[derive(Debug)]
pub struct Source {
    pub file: String,
    pub config: Config,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Entry {
    Tab(Tab),
    Folder(Folder),
}

/// A collapsible group of tabs. Folders are not nested.
#[derive(Debug, Clone, PartialEq)]
pub struct Folder {
    pub name: String,
    pub collapsed: bool,
    pub tabs: Vec<Tab>,
}

/// A session to launch. `command: None` means an interactive shell.
#[derive(Debug, Clone, PartialEq)]
pub struct Tab {
    pub name: String,
    pub command: Option<String>,
    pub cwd: PathBuf,
    /// Start the command only when the session is first opened.
    pub lazy: bool,
}

/// Where a popup or script runs: in a float over the current tab, or as a
/// new terminal in the scripts folder.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum RunIn {
    #[default]
    Float,
    Folder,
}

impl RunIn {
    pub fn name(self) -> &'static str {
        match self {
            RunIn::Float => "float",
            RunIn::Folder => "folder",
        }
    }

    pub fn parse(text: &str) -> Option<RunIn> {
        [RunIn::Float, RunIn::Folder].into_iter().find(|r| r.name() == text.trim())
    }

    pub fn next(self) -> RunIn {
        match self {
            RunIn::Float => RunIn::Folder,
            RunIn::Folder => RunIn::Float,
        }
    }
}

/// A command to run on demand, from the Run window or with its key.
#[derive(Debug, Clone, PartialEq)]
pub struct Popup {
    pub name: String,
    /// `{tmpfile}` in it stands for a new empty temporary file.
    pub command: String,
    pub key: Option<KeyBinding>,
    pub run: RunIn,
    pub cwd: PathBuf,
}

/// Whether the sidebar shows Nerd Font icons for folders and terminals.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Icons {
    /// Shown when the host terminal is known to bundle Nerd Font symbols.
    #[default]
    Auto,
    On,
    Off,
}

impl Icons {
    /// Resolves `Auto` from the environment. kitty, WezTerm and Ghostty ship
    /// the Nerd Font symbols as a built-in fallback font, so the glyphs render
    /// there whatever font is configured. Elsewhere they would only show up
    /// with a patched font, which cannot be detected, so `Auto` leaves them off.
    pub fn enabled(self) -> bool {
        let env = |name| std::env::var(name).unwrap_or_default();
        match self {
            Icons::On => true,
            Icons::Off => false,
            Icons::Auto => {
                matches!(env("TERM_PROGRAM").as_str(), "WezTerm" | "ghostty")
                    || matches!(env("TERM").as_str(), "xterm-kitty" | "xterm-ghostty" | "wezterm")
            }
        }
    }
}

/// Where the list of tabs goes: a sidebar on the left or right, or a bar
/// along the top or bottom.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Layout {
    Left,
    Right,
    Top,
    #[default]
    Bottom,
}

impl Layout {
    /// In the order the Layout setting cycles through them, the default first.
    pub const ALL: [Layout; 4] = [Layout::Bottom, Layout::Top, Layout::Left, Layout::Right];

    pub fn name(self) -> &'static str {
        match self {
            Layout::Left => "left",
            Layout::Right => "right",
            Layout::Top => "top",
            Layout::Bottom => "bottom",
        }
    }

    /// A bar along the top or bottom rather than a sidebar.
    pub fn is_bar(self) -> bool {
        matches!(self, Layout::Top | Layout::Bottom)
    }

    /// The next layout in `ALL`, wrapping around.
    pub fn next(self) -> Layout {
        let i = Layout::ALL.iter().position(|&l| l == self).unwrap_or(0);
        Layout::ALL[(i + 1) % Layout::ALL.len()]
    }
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct RawConfig {
    #[serde(skip_serializing_if = "Option::is_none")]
    navigation_key: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    select_key: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    click_key: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    sidebar_visible: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    icons: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    layout: Option<String>,
    #[serde(rename = "override", skip_serializing_if = "Option::is_none")]
    overrides: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    scripts_folder: Option<String>,
    #[serde(default)]
    tabs: Vec<RawTab>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    popups: Vec<RawPopup>,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct RawPopup {
    name: String,
    command: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    key: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    run: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    cwd: Option<String>,
}

/// A tab, or a folder when `tabs` is present.
#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct RawTab {
    name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    command: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    cwd: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    lazy: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    collapsed: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    tabs: Option<Vec<RawTab>>,
}

impl Config {
    /// Loads `file` (relative to `root`), or `ide.json` in `root` when no
    /// file is given. A missing `ide.json` yields the default config; a
    /// missing explicit file is an error.
    pub fn load(root: &Path, file: Option<&Path>) -> Result<Config, String> {
        let path = root.join(file.unwrap_or(Path::new(FILE_NAME)));
        match std::fs::read_to_string(&path) {
            Ok(text) => Config::parse(&text, root).map_err(|e| format!("{}: {e}", path.display())),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound && file.is_none() => Config::parse("{}", root),
            Err(e) => Err(format!("{}: {e}", path.display())),
        }
    }

    /// Finds the configurations of a project: `ide.json` first (the default
    /// configuration when it is missing), then every `ide.<name>.json` in
    /// name order. A file that cannot be read or parsed is left out and
    /// reported as `"<file>: <error>"` in the second list; a broken
    /// `ide.json` is replaced by the default so there is still a main config.
    pub fn discover(root: &Path) -> Result<(Vec<Source>, Vec<String>), String> {
        let mut files: Vec<String> = std::fs::read_dir(root)
            .map_err(|e| format!("{}: {e}", root.display()))?
            .filter_map(|entry| entry.ok()?.file_name().into_string().ok())
            .filter(|name| name != FILE_NAME && section_name(name).is_some())
            .collect();
        files.sort();
        files.insert(0, FILE_NAME.into());
        let (mut sources, mut errors) = (Vec::new(), Vec::new());
        for file in files {
            let loaded = match std::fs::read_to_string(root.join(&file)) {
                Ok(text) => Config::parse(&text, root),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound && file == FILE_NAME => Ok(Config::default()),
                Err(e) => Err(e.to_string()),
            };
            match loaded {
                Ok(config) => sources.push(Source { file, config }),
                Err(e) => {
                    errors.push(format!("{file}: {e}"));
                    if file == FILE_NAME {
                        sources.push(Source { file, config: Config::default() });
                    }
                }
            }
        }
        Ok((sources, errors))
    }

    pub fn parse(text: &str, root: &Path) -> Result<Config, String> {
        let raw: RawConfig = serde_json::from_str(text).map_err(|e| e.to_string())?;
        let key_text = raw.navigation_key.as_deref().unwrap_or(DEFAULT_KEY);
        let navigation_key = KeyBinding::parse(key_text).ok_or_else(|| {
            format!("invalid navigationKey {key_text:?} (examples: \"ctrl+space\", \"ctrl+g\", \"alt+n\", \"f12\")")
        })?;
        let key_text = raw.select_key.as_deref().unwrap_or(DEFAULT_SELECT_KEY);
        let select_key = KeyBinding::parse(key_text).ok_or_else(|| {
            format!("invalid selectKey {key_text:?} (examples: \"ctrl+alt+space\", \"ctrl+s\", \"alt+v\", \"f11\")")
        })?;
        let key_text = raw.click_key.as_deref().unwrap_or(DEFAULT_CLICK_KEY);
        let click_key = KeyBinding::parse(key_text)
            .ok_or_else(|| format!("invalid clickKey {key_text:?} (examples: \"alt+o\", \"ctrl+alt+o\", \"f10\")"))?;
        let keys = [("navigationKey", navigation_key), ("selectKey", select_key), ("clickKey", click_key)];
        for (i, (a, key)) in keys.iter().enumerate() {
            if let Some((b, _)) = keys[i + 1..].iter().find(|(_, k)| k == key) {
                return Err(format!("{a} and {b} are both {:?}", self::key_text(key)));
            }
        }
        let icons = match raw.icons.as_deref() {
            None | Some("auto") => Icons::Auto,
            Some("on") => Icons::On,
            Some("off") => Icons::Off,
            Some(other) => return Err(format!("invalid icons {other:?} (expected \"auto\", \"on\" or \"off\")")),
        };
        let layout = match raw.layout.as_deref() {
            None => Layout::Bottom,
            Some(text) => Layout::ALL.into_iter().find(|l| l.name() == text).ok_or_else(|| {
                format!("invalid layout {text:?} (expected \"left\", \"right\", \"top\" or \"bottom\")")
            })?,
        };

        let mut entries = Vec::new();
        for (i, raw_tab) in raw.tabs.into_iter().enumerate() {
            let at = format!("tabs[{i}]");
            if raw_tab.tabs.is_none() {
                entries.push(Entry::Tab(parse_tab(raw_tab, &at, root)?));
                continue;
            }
            check_name(&raw_tab.name, &at)?;
            let name = raw_tab.name;
            let at = format!("{at} ({name:?})");
            let fields = [
                ("command", raw_tab.command.is_some()),
                ("cwd", raw_tab.cwd.is_some()),
                ("lazy", raw_tab.lazy.is_some()),
            ];
            for (field, set) in fields {
                if set {
                    return Err(format!("{at}: folders cannot have {field:?}"));
                }
            }
            let mut tabs = Vec::new();
            for (j, child) in raw_tab.tabs.unwrap_or_default().into_iter().enumerate() {
                let child_at = format!("{at}.tabs[{j}]");
                if child.tabs.is_some() {
                    return Err(format!("{child_at}: folders cannot be nested"));
                }
                tabs.push(parse_tab(child, &child_at, root)?);
            }
            entries.push(Entry::Folder(Folder { name, collapsed: raw_tab.collapsed.unwrap_or(false), tabs }));
        }
        let mut popups: Vec<Popup> = Vec::new();
        for (i, raw_popup) in raw.popups.into_iter().enumerate() {
            let at = format!("popups[{i}]");
            check_name(&raw_popup.name, &at)?;
            let at = format!("{at} ({:?})", raw_popup.name);
            if raw_popup.command.trim().is_empty() {
                return Err(format!("{at}: \"command\" must not be empty"));
            }
            let key = match raw_popup.key.as_deref() {
                None => None,
                Some(text) => Some(KeyBinding::parse(text).ok_or_else(|| {
                    format!("{at}: invalid key {text:?} (examples: \"alt+e\", \"ctrl+alt+e\", \"f5\")")
                })?),
            };
            if let Some(key) = key {
                if let Some((name, _)) = keys.iter().find(|(_, k)| *k == key) {
                    return Err(format!("{at}: key {:?} is already {name}", self::key_text(&key)));
                }
                if let Some(other) = popups.iter().find(|p| p.key == Some(key)) {
                    return Err(format!("{at}: key {:?} is already popup {:?}", self::key_text(&key), other.name));
                }
            }
            let run = match raw_popup.run.as_deref() {
                None => RunIn::Float,
                Some(text) => RunIn::parse(text)
                    .ok_or_else(|| format!("{at}: invalid run {text:?} (expected \"float\" or \"folder\")"))?,
            };
            let cwd = parse_cwd(raw_popup.cwd, &at, root)?;
            popups.push(Popup { name: raw_popup.name, command: raw_popup.command, key, run, cwd });
        }
        Ok(Config {
            navigation_key,
            select_key,
            click_key,
            sidebar_visible: raw.sidebar_visible.unwrap_or(true),
            icons,
            layout,
            overrides: raw.overrides.unwrap_or(false),
            entries,
            scripts_folder: raw.scripts_folder.map_or_else(|| DEFAULT_SCRIPTS_FOLDER.into(), |f| f.trim().to_string()),
            popups,
        })
    }

    /// Serializes the configuration as pretty-printed `ide.json` text. Working
    /// directories inside `root` are written relative to it.
    pub fn to_json(&self, root: &Path) -> String {
        let cwd = |dir: &Path| match dir.strip_prefix(root) {
            Ok(rel) if rel.as_os_str().is_empty() => None,
            Ok(rel) => Some(rel.to_string_lossy().into()),
            Err(_) => Some(dir.to_string_lossy().into()),
        };
        let tab = |t: &Tab| RawTab {
            name: t.name.clone(),
            command: t.command.clone(),
            cwd: cwd(&t.cwd),
            lazy: t.lazy.then_some(true),
            collapsed: None,
            tabs: None,
        };
        let raw = RawConfig {
            navigation_key: Some(key_text(&self.navigation_key)).filter(|k| k != DEFAULT_KEY),
            select_key: Some(key_text(&self.select_key)).filter(|k| k != DEFAULT_SELECT_KEY),
            click_key: Some(key_text(&self.click_key)).filter(|k| k != DEFAULT_CLICK_KEY),
            sidebar_visible: (!self.sidebar_visible).then_some(false),
            overrides: self.overrides.then_some(true),
            icons: match self.icons {
                Icons::Auto => None,
                Icons::On => Some("on".into()),
                Icons::Off => Some("off".into()),
            },
            layout: (self.layout != Layout::Bottom).then(|| self.layout.name().into()),
            scripts_folder: Some(self.scripts_folder.clone()).filter(|f| f != DEFAULT_SCRIPTS_FOLDER),
            popups: self
                .popups
                .iter()
                .map(|p| RawPopup {
                    name: p.name.clone(),
                    command: p.command.clone(),
                    key: p.key.as_ref().map(key_text),
                    run: (p.run != RunIn::Float).then(|| p.run.name().into()),
                    cwd: cwd(&p.cwd),
                })
                .collect(),
            tabs: self
                .entries
                .iter()
                .map(|e| match e {
                    Entry::Tab(t) => tab(t),
                    Entry::Folder(f) => RawTab {
                        name: f.name.clone(),
                        command: None,
                        cwd: None,
                        lazy: None,
                        collapsed: Some(f.collapsed),
                        tabs: Some(f.tabs.iter().map(tab).collect()),
                    },
                })
                .collect(),
        };
        let mut text = serde_json::to_string_pretty(&raw).expect("config serializes");
        text.push('\n');
        text
    }
}

fn check_name(name: &str, at: &str) -> Result<(), String> {
    if name.trim().is_empty() {
        return Err(format!("{at}: \"name\" must not be empty"));
    }
    Ok(())
}

fn parse_tab(raw: RawTab, at: &str, root: &Path) -> Result<Tab, String> {
    check_name(&raw.name, at)?;
    let at = format!("{at} ({:?})", raw.name);
    if raw.collapsed.is_some() {
        return Err(format!("{at}: \"collapsed\" is only valid for folders"));
    }
    if raw.command.as_deref().is_some_and(|c| c.trim().is_empty()) {
        return Err(format!("{at}: \"command\" must not be empty (omit it for a shell)"));
    }
    let cwd = parse_cwd(raw.cwd, &at, root)?;
    Ok(Tab { name: raw.name, command: raw.command, cwd, lazy: raw.lazy.unwrap_or(false) })
}

fn parse_cwd(dir: Option<String>, at: &str, root: &Path) -> Result<PathBuf, String> {
    match dir {
        Some(dir) if dir.trim().is_empty() => Err(format!("{at}: \"cwd\" must not be empty")),
        Some(dir) => Ok(root.join(dir)),
        None => Ok(root.to_path_buf()),
    }
}

/// The text form of a key binding, as written in `navigationKey`.
pub fn key_text(key: &KeyBinding) -> String {
    key.to_string().to_ascii_lowercase()
}

/// The section name of an extra configuration file: `local` for
/// `ide.local.json`. `None` for `ide.json` and other names.
pub fn section_name(file: &str) -> Option<&str> {
    file.strip_prefix("ide.")?.strip_suffix(".json").filter(|name| !name.is_empty())
}

/// The file for a configuration section name: `ide.<name>.json`.
pub fn section_file(name: &str) -> Result<String, String> {
    let name = name.trim();
    if name.is_empty() {
        return Err("enter a name".into());
    }
    if name.contains(['/', '\\', '\0']) || name.starts_with('.') || name.ends_with('.') {
        return Err("use a plain name such as \"local\"".into());
    }
    Ok(format!("ide.{name}.json"))
}

/// Validates a file name typed into the save prompt. Saving is limited to
/// the project directory, so paths are rejected, and `.json` is appended
/// when missing.
pub fn save_file_name(text: &str) -> Result<String, String> {
    let name = text.trim();
    if name.contains(['/', '\\', '\0']) || name == "." || name == ".." {
        return Err("use a file name, not a path: files are saved in the current directory".into());
    }
    let name = if name.to_ascii_lowercase().ends_with(".json") { name.to_string() } else { format!("{name}.json") };
    if name.len() == ".json".len() {
        return Err("enter a file name".into());
    }
    Ok(name)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(text: &str) -> Result<Config, String> {
        Config::parse(text, Path::new("/proj"))
    }
    fn tabs(c: &Config) -> Vec<&Tab> {
        c.entries
            .iter()
            .flat_map(|e| match e {
                Entry::Tab(t) => std::slice::from_ref(t).iter(),
                Entry::Folder(f) => f.tabs.iter(),
            })
            .collect()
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
        assert_eq!(c.icons, Icons::Auto);
        assert_eq!(c.navigation_key, KeyBinding::parse("ctrl+g").unwrap());
        let t = tabs(&c);
        assert_eq!(t.len(), 3);
        assert_eq!(t[0].cwd, Path::new("/proj"));
        assert_eq!(t[1].cwd, Path::new("/proj/./apps/web"));
        assert_eq!(t[2].cwd, Path::new("/tmp"));
        assert_eq!(t[1].command.as_deref(), Some("pnpm dev"));
    }

    #[test]
    fn bundled_example_parses() {
        let c = parse(include_str!("../examples/ide.json")).unwrap();
        assert_eq!(tabs(&c).len(), 5);
        assert!(matches!(&c.entries[2], Entry::Folder(f) if f.name == "Web" && f.tabs.len() == 2));
    }

    #[test]
    fn folders_and_shell_tabs() {
        let c = parse(
            r#"{"icons":"on","tabs":[
                {"name":"Editor","command":"nvim ."},
                {"name":"Backend","collapsed":true,"tabs":[{"name":"API","command":"cargo run","lazy":true},{"name":"Sh"}]},
                {"name":"Empty","tabs":[]}]}"#,
        )
        .unwrap();
        assert_eq!(c.icons, Icons::On);
        assert_eq!(c.entries.len(), 3);
        let Entry::Folder(f) = &c.entries[1] else { panic!("not a folder") };
        assert_eq!(f.name, "Backend");
        assert!(f.collapsed);
        assert_eq!(f.tabs[1].command, None);
        assert!(f.tabs[0].lazy && !f.tabs[1].lazy);
        assert_eq!(c.entries[2], Entry::Folder(Folder { name: "Empty".into(), collapsed: false, tabs: vec![] }));
    }

    #[test]
    fn defaults_and_empty_tabs() {
        for text in ["{}", r#"{"tabs":[]}"#] {
            let c = parse(text).unwrap();
            assert!(c.sidebar_visible && !c.overrides);
            assert_eq!(c.navigation_key, KeyBinding::parse("ctrl+space").unwrap());
            assert_eq!(c.select_key, KeyBinding::parse("ctrl+alt+space").unwrap());
            assert_eq!(c.click_key, KeyBinding::parse("alt+o").unwrap());
            assert!(c.entries.is_empty());
            // Defaults are left out when saving.
            assert_eq!(c.to_json(Path::new("/proj")), "{\n  \"tabs\": []\n}\n");
        }
        assert!(parse(r#"{"override":true}"#).unwrap().overrides);
    }

    #[test]
    fn section_names_and_discovery() {
        assert_eq!(section_name("ide.local.json"), Some("local"));
        assert_eq!(section_name("ide.a.b.json"), Some("a.b"));
        for file in ["ide.json", "ide..json", "other.json", "ide.local.txt"] {
            assert_eq!(section_name(file), None, "{file}");
        }
        assert_eq!(section_file(" local ").unwrap(), "ide.local.json");
        for bad in ["", "a/b", ".x", "x."] {
            assert!(section_file(bad).is_err(), "{bad:?}");
        }
        let dir = std::env::temp_dir().join(format!("ide-cfg-discover-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("ide.zz.json"), r#"{"tabs":[{"name":"z"}]}"#).unwrap();
        std::fs::write(dir.join("ide.local.json"), r#"{"override":true}"#).unwrap();
        std::fs::write(dir.join("notes.json"), "not a config").unwrap();
        let (sources, errors) = Config::discover(&dir).unwrap();
        assert!(errors.is_empty());
        let files: Vec<&str> = sources.iter().map(|s| s.file.as_str()).collect();
        assert_eq!(files, ["ide.json", "ide.local.json", "ide.zz.json"]);
        assert!(sources[1].config.overrides && sources[0].config.entries.is_empty());
        // Broken files are reported and left out; a broken ide.json
        // becomes the default main config.
        std::fs::write(dir.join("ide.bad.json"), "{").unwrap();
        std::fs::write(dir.join("ide.json"), r#"{"tabs":[{"name":""}]}"#).unwrap();
        let (sources, errors) = Config::discover(&dir).unwrap();
        let files: Vec<&str> = sources.iter().map(|s| s.file.as_str()).collect();
        assert_eq!(files, ["ide.json", "ide.local.json", "ide.zz.json"]);
        assert!(sources[0].config.entries.is_empty());
        assert_eq!(errors.len(), 2);
        assert!(errors[0].starts_with("ide.json: ") && errors[1].starts_with("ide.bad.json: "), "{errors:?}");
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn missing_file_is_default_unless_named() {
        let dir = std::env::temp_dir().join(format!("ide-cfg-missing-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let c = Config::load(&dir, None).unwrap();
        assert!(c.entries.is_empty());
        assert!(Config::load(&dir, Some(Path::new("other.json"))).is_err());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn invalid_configs() {
        let cases = [
            ("not json", "expected"),
            (r#"{"tabs":[{"name":"","command":"x"}]}"#, "\"name\" must not be empty"),
            (r#"{"tabs":[{"name":"a","command":"  "}]}"#, "\"command\" must not be empty"),
            (r#"{"tabs":[{"command":"x"}]}"#, "missing field `name`"),
            (r#"{"tabs":[{"name":"a","command":"x","cwd":""}]}"#, "\"cwd\" must not be empty"),
            (r#"{"tabs":[{"name":"a","collapsed":true}]}"#, "only valid for folders"),
            (r#"{"tabs":[{"name":"f","command":"x","tabs":[]}]}"#, "folders cannot have \"command\""),
            (r#"{"tabs":[{"name":"f","lazy":true,"tabs":[]}]}"#, "folders cannot have \"lazy\""),
            (r#"{"tabs":[{"name":"a","lazy":"yes"}]}"#, "invalid type"),
            (r#"{"tabs":[{"name":"f","tabs":[{"name":"g","tabs":[]}]}]}"#, "tabs[0] (\"f\").tabs[0]: folders cannot"),
            (r#"{"tabs":[{"name":"f","tabs":[{"name":""}]}]}"#, "\"name\" must not be empty"),
            (r#"{"navigationKey":"hyper+q"}"#, "invalid navigationKey"),
            (r#"{"selectKey":"v"}"#, "invalid selectKey"),
            (r#"{"selectKey":"ctrl+space"}"#, "navigationKey and selectKey"),
            (r#"{"clickKey":"x"}"#, "invalid clickKey"),
            (r#"{"clickKey":"ctrl+alt+space"}"#, "selectKey and clickKey are both \"ctrl+alt+space\""),
            (r#"{"icons":"maybe"}"#, "invalid icons"),
            (r#"{"layout":"middle"}"#, "invalid layout"),
            (r#"{"sidebarVisible":"yes"}"#, "invalid type"),
            (r#"{"tab":[]}"#, "unknown field"),
            (r#"{"popups":[{"name":"","command":"x"}]}"#, "popups[0]: \"name\" must not be empty"),
            (r#"{"popups":[{"name":"a","command":" "}]}"#, "\"command\" must not be empty"),
            (r#"{"popups":[{"name":"a"}]}"#, "missing field `command`"),
            (r#"{"popups":[{"name":"a","command":"x","key":"e"}]}"#, "invalid key \"e\""),
            (r#"{"popups":[{"name":"a","command":"x","key":"ctrl+space"}]}"#, "is already navigationKey"),
            (
                r#"{"popups":[{"name":"a","command":"x","key":"alt+e"},{"name":"b","command":"y","key":"alt+e"}]}"#,
                "popups[1] (\"b\"): key \"alt+e\" is already popup \"a\"",
            ),
            (r#"{"popups":[{"name":"a","command":"x","run":"tab"}]}"#, "invalid run \"tab\""),
            (r#"{"popups":[{"name":"a","command":"x","lazy":true}]}"#, "unknown field"),
        ];
        for (text, expected) in cases {
            let err = parse(text).unwrap_err();
            assert!(err.contains(expected), "{text}: {err}");
        }
    }

    #[test]
    fn saved_config_round_trips() {
        for key in ["ctrl+space", "ctrl+g", "alt+n", "f12", "ctrl+shift+x"] {
            let text = format!(
                r#"{{"navigationKey":"{key}","sidebarVisible":false,"icons":"off","layout":"bottom","tabs":[
                    {{"name":"Editor","command":"nvim .","lazy":true}},
                    {{"name":"Web","tabs":[{{"name":"Dev","command":"pnpm dev","cwd":"./apps/web"}},{{"name":"Shell"}}]}},
                    {{"name":"Up","command":"ls","cwd":"../other"}},
                    {{"name":"Abs","command":"ls","cwd":"/tmp"}}]}}"#
            );
            let c = parse(&text).unwrap();
            let json = c.to_json(Path::new("/proj"));
            let again = parse(&json).unwrap();
            assert_eq!(again.entries, c.entries, "{json}");
            assert_eq!(again.navigation_key, c.navigation_key);
            assert_eq!(again.select_key, c.select_key);
            assert_eq!(again.click_key, c.click_key);
            assert_eq!(again.icons, Icons::Off);
            assert_eq!(again.layout, Layout::Bottom);
            assert!(!again.sidebar_visible);
            assert!(json.contains(r#""cwd": "apps/web""#), "{json}");
            assert!(!json.contains("\"cwd\": \"\""), "{json}");
        }
    }

    #[test]
    fn popups_and_scripts_folder() {
        let text = r#"{"scriptsFolder":"Runs","tabs":[],"popups":[
            {"name":"scratch","command":"nvim {tmpfile}","key":"alt+e"},
            {"name":"tests","command":"cargo test","run":"folder","cwd":"crates/a"}]}"#;
        let c = parse(text).unwrap();
        assert_eq!(c.scripts_folder, "Runs");
        assert_eq!(c.popups.len(), 2);
        assert_eq!(c.popups[0].key, KeyBinding::parse("alt+e"));
        assert_eq!((c.popups[0].run, c.popups[1].run), (RunIn::Float, RunIn::Folder));
        assert_eq!(c.popups[0].cwd, Path::new("/proj"));
        assert_eq!(c.popups[1].cwd, Path::new("/proj/crates/a"));
        // Saved as they were; defaults are left out.
        let json = c.to_json(Path::new("/proj"));
        let again = parse(&json).unwrap();
        assert_eq!((again.popups, again.scripts_folder), (c.popups, c.scripts_folder));
        assert!(!json.contains("\"run\": \"float\"") && json.contains("\"run\": \"folder\""), "{json}");
        // The default folder, and none.
        assert_eq!(parse("{}").unwrap().scripts_folder, DEFAULT_SCRIPTS_FOLDER);
        let none = parse(r#"{"scriptsFolder":""}"#).unwrap();
        assert_eq!(none.scripts_folder, "");
        assert!(none.to_json(Path::new("/")).contains("\"scriptsFolder\": \"\""));
    }

    #[test]
    fn layouts() {
        assert_eq!(parse("{}").unwrap().layout, Layout::Bottom);
        for layout in Layout::ALL {
            let c = parse(&format!(r#"{{"layout":"{}"}}"#, layout.name())).unwrap();
            assert_eq!(c.layout, layout);
            // The default is left out when saving.
            assert_eq!(c.to_json(Path::new("/")).contains("layout"), layout != Layout::Bottom);
        }
        assert_eq!(Layout::Right.next(), Layout::Bottom);
    }

    #[test]
    fn save_file_names() {
        assert_eq!(save_file_name("ide.json").unwrap(), "ide.json");
        assert_eq!(save_file_name(" work ").unwrap(), "work.json");
        assert_eq!(save_file_name("Work.JSON").unwrap(), "Work.JSON");
        assert_eq!(save_file_name("a.txt").unwrap(), "a.txt.json");
        for bad in ["", "  ", ".json", "dir/x.json", "../x", "/tmp/x", "a\\b", ".", ".."] {
            assert!(save_file_name(bad).is_err(), "{bad:?}");
        }
    }
}
