//! Scripts in `.ide/scripts/`: finding them, reading the annotations in
//! their header, and the command that runs them.

use crate::config::RunIn;
use crate::input::KeyBinding;
use std::io::Read;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;

/// Where scripts are, relative to the project directory.
pub const DIR: &str = ".ide/scripts";

/// The most of a file read to find its header.
const HEAD_BYTES: u64 = 64 * 1024;

/// A variable a script asks for (`# @var`), passed to it in the environment.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Var {
    pub name: String,
    pub label: String,
    pub default: Option<String>,
    /// The value is one of these.
    pub choices: Vec<String>,
    /// A toggle, passed as `true` or `false`.
    pub boolean: bool,
}

impl Var {
    /// The value it starts with when nothing was entered before: its default,
    /// else its first choice, else `false` for a toggle.
    pub fn initial(&self) -> Option<String> {
        self.default.clone().or_else(|| self.choices.first().cloned()).or_else(|| self.boolean.then(|| "false".into()))
    }

    /// The value after `value` when the field is changed: a toggle flips, a
    /// choice cycles. `None` for text, which is typed.
    pub fn next(&self, value: &str) -> Option<String> {
        if self.boolean {
            return Some(if value == "true" { "false" } else { "true" }.into());
        }
        let at = self.choices.iter().position(|c| c == value);
        let next = at.map_or(0, |i| (i + 1) % self.choices.len());
        self.choices.get(next).cloned()
    }
}

/// What a script's header says about it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Header {
    pub description: String,
    pub key: Option<KeyBinding>,
    pub run: Option<RunIn>,
    pub vars: Vec<Var>,
}

#[derive(Debug, Clone)]
pub struct Script {
    /// The file name, such as `deploy.sh`.
    pub file: String,
    pub header: Header,
    /// Why it cannot be run: a bad annotation, a key that is taken, or the
    /// file is not executable.
    pub problem: Option<String>,
}

impl Script {
    /// The file name without its extension: `deploy` for `deploy.sh`.
    pub fn name(&self) -> &str {
        match self.file.rsplit_once('.') {
            Some((stem, _)) if !stem.is_empty() => stem,
            _ => &self.file,
        }
    }
}

/// The scripts in `<root>/.ide/scripts`, by file name. Hidden files and
/// directories are left out; a missing directory has none.
pub fn discover(root: &Path) -> Vec<Script> {
    let Ok(entries) = std::fs::read_dir(root.join(DIR)) else { return Vec::new() };
    let mut scripts = Vec::new();
    for entry in entries.flatten() {
        let Ok(file) = entry.file_name().into_string() else { continue };
        let path = entry.path();
        // Follows links, so a linked script counts as a file.
        let Ok(meta) = std::fs::metadata(&path) else { continue };
        if file.starts_with('.') || !meta.is_file() {
            continue;
        }
        let (header, mut problem) = match parse_header(&read_head(&path)) {
            Ok(header) => (header, None),
            Err(e) => (Header::default(), Some(e)),
        };
        if problem.is_none() && meta.permissions().mode() & 0o111 == 0 {
            problem = Some("not executable (chmod +x)".into());
        }
        scripts.push(Script { file, header, problem });
    }
    scripts.sort_by(|a, b| a.file.cmp(&b.file));
    scripts
}

fn read_head(path: &Path) -> String {
    let mut bytes = Vec::new();
    if let Ok(file) = std::fs::File::open(path) {
        let _ = file.take(HEAD_BYTES).read_to_end(&mut bytes);
    }
    String::from_utf8_lossy(&bytes).into_owned()
}

/// Reads the annotations in the comment block at the top of a script: the
/// lines starting with `#` after an optional shebang, up to the first line
/// that does not. Lines of the form `# @name …` are annotations; other
/// comments are ignored. Errors name the line.
pub fn parse_header(text: &str) -> Result<Header, String> {
    let mut header = Header::default();
    let mut lines = text.lines().enumerate().peekable();
    if lines.peek().is_some_and(|(_, line)| line.starts_with("#!")) {
        lines.next();
    }
    for (n, line) in lines {
        let Some(comment) = line.strip_prefix('#') else { break };
        let Some(rest) = comment.trim().strip_prefix('@') else { continue };
        let (name, args) = rest.split_once(char::is_whitespace).unwrap_or((rest, ""));
        let args = args.trim();
        let at = |e: String| format!("line {}: {e}", n + 1);
        match name {
            "description" => header.description = args.to_string(),
            "key" => {
                let key = KeyBinding::parse(args)
                    .ok_or_else(|| at(format!("invalid key {args:?} (examples: alt+d, ctrl+alt+d, f5)")))?;
                header.key = Some(key);
            }
            "run" => {
                let run = RunIn::parse(args).ok_or_else(|| at(format!("@run is float or folder, not {args:?}")))?;
                header.run = Some(run);
            }
            "var" => {
                let var = parse_var(args).map_err(at)?;
                if header.vars.iter().any(|v| v.name == var.name) {
                    return Err(at(format!("{} is declared twice", var.name)));
                }
                header.vars.push(var);
            }
            other => return Err(at(format!("unknown annotation @{other} (known: @description, @key, @run, @var)"))),
        }
    }
    Ok(header)
}

/// `NAME "Label" default=… choices=a,b type=bool`; the label is optional.
fn parse_var(args: &str) -> Result<Var, String> {
    let mut tokens = tokenize(args)?.into_iter();
    let (name, _) = tokens.next().ok_or("@var needs a variable name")?;
    let mut chars = name.chars();
    let valid = chars.next().is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_');
    if !valid {
        return Err(format!("{name:?} is not a variable name (letters, digits and _, not starting with a digit)"));
    }
    let mut var = Var { label: name.clone(), name, default: None, choices: Vec::new(), boolean: false };
    for (i, (token, quoted)) in tokens.enumerate() {
        match token.split_once('=').filter(|_| !quoted) {
            Some(("default", value)) => var.default = Some(value.to_string()),
            Some(("choices", list)) => {
                var.choices = list.split(',').map(str::trim).filter(|c| !c.is_empty()).map(String::from).collect();
                if var.choices.is_empty() {
                    return Err("choices= needs a list such as choices=staging,prod".into());
                }
            }
            Some(("type", "bool")) => var.boolean = true,
            Some(("type", "text")) => {}
            Some(("type", other)) => return Err(format!("type is text or bool, not {other:?}")),
            Some((option, _)) => return Err(format!("unknown option {option}= (known: default=, choices=, type=)")),
            None if i == 0 => var.label = token,
            None => return Err(format!("unexpected {token:?}: put a label with spaces in double quotes")),
        }
    }
    if var.boolean && !var.choices.is_empty() {
        return Err("a type=bool variable cannot have choices".into());
    }
    if var.boolean && var.default.as_deref().is_some_and(|d| d != "true" && d != "false") {
        return Err("the default of a type=bool variable is true or false".into());
    }
    if let Some(default) = var.default.as_ref().filter(|d| !var.choices.is_empty() && !var.choices.contains(d)) {
        return Err(format!("the default {default:?} is not one of the choices"));
    }
    Ok(var)
}

/// Splits on whitespace outside double quotes, which may appear anywhere
/// in a token (`default="a b"`); `\` escapes a character inside them. Each
/// token comes with whether it started with a quote.
fn tokenize(text: &str) -> Result<Vec<(String, bool)>, String> {
    let mut tokens = Vec::new();
    let mut current: Option<(String, bool)> = None;
    let mut chars = text.chars();
    let mut quoted = false;
    while let Some(c) = chars.next() {
        match c {
            '"' => {
                quoted = !quoted;
                current.get_or_insert_with(|| (String::new(), true));
            }
            '\\' if quoted => {
                let (token, _) = current.get_or_insert_with(|| (String::new(), true));
                token.extend(chars.next());
            }
            c if c.is_whitespace() && !quoted => tokens.extend(current.take()),
            c => current.get_or_insert_with(|| (String::new(), false)).0.push(c),
        }
    }
    if quoted {
        return Err("a double quote is not closed".into());
    }
    tokens.extend(current);
    Ok(tokens)
}

/// Quotes text for the shell where needed: `'…'`, with a single quote
/// written as `'\''`, which also works in fish.
pub fn shell_quote(text: &str) -> String {
    let plain = |c: char| c.is_ascii_alphanumeric() || "_./:=@%+,-".contains(c);
    if !text.is_empty() && text.chars().all(plain) {
        return text.to_string();
    }
    format!("'{}'", text.replace('\'', r"'\''"))
}

/// The command that runs `file` from the project directory with the given
/// variables in its environment. `env` sets them, which every shell can run.
pub fn command(file: &str, values: &[(&str, &str)]) -> String {
    let path = shell_quote(&format!("./{DIR}/{file}"));
    if values.is_empty() {
        return path;
    }
    let vars: Vec<String> = values.iter().map(|(name, value)| format!("{name}={}", shell_quote(value))).collect();
    format!("env {} {path}", vars.join(" "))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn var(name: &str) -> Var {
        Var { name: name.into(), label: name.into(), default: None, choices: Vec::new(), boolean: false }
    }

    #[test]
    fn header_annotations() {
        let text = r#"#!/usr/bin/env bash
# Deploys things.
# @description Deploy a branch to an environment
# @key alt+d
# @run folder
#@var BRANCH  "Branch to deploy"  default=main
# @var TARGET  "Environment"       choices=staging,prod
# @var DRY_RUN "Dry run"           type=bool default=true
# @var NOTE default="two words"
set -e
# @var IGNORED below the header
"#;
        let h = parse_header(text).unwrap();
        assert_eq!(h.description, "Deploy a branch to an environment");
        assert_eq!(h.key, KeyBinding::parse("alt+d"));
        assert_eq!(h.run, Some(RunIn::Folder));
        let names: Vec<&str> = h.vars.iter().map(|v| v.name.as_str()).collect();
        assert_eq!(names, ["BRANCH", "TARGET", "DRY_RUN", "NOTE"]);
        assert_eq!(h.vars[0], Var { label: "Branch to deploy".into(), default: Some("main".into()), ..var("BRANCH") });
        assert_eq!(h.vars[1].choices, ["staging", "prod"]);
        assert_eq!(h.vars[1].initial().as_deref(), Some("staging"));
        assert!(h.vars[2].boolean && h.vars[2].initial().as_deref() == Some("true"));
        assert_eq!(h.vars[3].label, "NOTE");
        assert_eq!(h.vars[3].default.as_deref(), Some("two words"));
        // No header at all is fine.
        assert_eq!(parse_header("echo hi\n").unwrap(), Header::default());
        assert_eq!(parse_header("").unwrap(), Header::default());
    }

    #[test]
    fn changing_values() {
        let toggle = Var { boolean: true, ..var("X") };
        assert_eq!(toggle.initial().as_deref(), Some("false"));
        assert_eq!(toggle.next("false").as_deref(), Some("true"));
        assert_eq!(toggle.next("true").as_deref(), Some("false"));
        let choice = Var { choices: vec!["a".into(), "b".into()], ..var("X") };
        assert_eq!(choice.next("a").as_deref(), Some("b"));
        assert_eq!(choice.next("b").as_deref(), Some("a"));
        assert_eq!(choice.next("other").as_deref(), Some("a"));
        assert_eq!(var("X").next("x"), None);
        assert_eq!(var("X").initial(), None);
    }

    #[test]
    fn header_errors_name_the_line() {
        let cases = [
            ("# @nope x", "line 1: unknown annotation @nope"),
            ("#!/bin/sh\n# @key q", "line 2: invalid key"),
            ("# @run tab", "@run is float or folder"),
            ("# @var", "needs a variable name"),
            ("# @var 1X", "not a variable name"),
            ("# @var A-B", "not a variable name"),
            ("# @var X \"Label\" extra", "unexpected \"extra\""),
            ("# @var X colour=red", "unknown option colour="),
            ("# @var X type=number", "type is text or bool"),
            ("# @var X type=bool default=yes", "true or false"),
            ("# @var X type=bool choices=a,b", "cannot have choices"),
            ("# @var X choices=a,b default=c", "not one of the choices"),
            ("# @var X choices=,", "needs a list"),
            ("# @var X \"open", "not closed"),
            ("# @var X\n# @var X", "line 2: X is declared twice"),
        ];
        for (text, expected) in cases {
            let err = parse_header(text).unwrap_err();
            assert!(err.contains(expected), "{text:?}: {err}");
        }
    }

    #[test]
    fn commands_quote_values() {
        assert_eq!(command("deploy.sh", &[]), "./.ide/scripts/deploy.sh");
        assert_eq!(
            command("deploy.sh", &[("BRANCH", "main"), ("MSG", "it's done"), ("EMPTY", "")]),
            r"env BRANCH=main MSG='it'\''s done' EMPTY='' ./.ide/scripts/deploy.sh"
        );
        assert_eq!(command("my script", &[]), "'./.ide/scripts/my script'");
        assert_eq!(shell_quote("$HOME; rm"), "'$HOME; rm'");
    }

    #[test]
    fn discovery_lists_files_with_their_problems() {
        let root = std::env::temp_dir().join(format!("ide-scripts-{}", std::process::id()));
        let dir = root.join(DIR);
        let _ = std::fs::remove_dir_all(&root);
        assert!(discover(&root).is_empty(), "no directory, no scripts");
        std::fs::create_dir_all(dir.join("sub")).unwrap();
        let write = |file: &str, text: &str, mode: u32| {
            std::fs::write(dir.join(file), text).unwrap();
            std::fs::set_permissions(dir.join(file), std::fs::Permissions::from_mode(mode)).unwrap();
        };
        write("b.sh", "#!/bin/sh\n# @description B\necho b\n", 0o755);
        write("a.py", "#!/usr/bin/env python3\n# @var X\n", 0o755);
        write("plain.sh", "echo\n", 0o644);
        write("broken.sh", "# @bogus\n", 0o755);
        write(".hidden", "", 0o755);
        let scripts = discover(&root);
        let files: Vec<&str> = scripts.iter().map(|s| s.file.as_str()).collect();
        assert_eq!(files, ["a.py", "b.sh", "broken.sh", "plain.sh"]);
        assert_eq!(scripts[0].name(), "a");
        assert_eq!(scripts[0].header.vars.len(), 1);
        assert_eq!(scripts[1].header.description, "B");
        assert!(scripts[1].problem.is_none());
        assert!(scripts[2].problem.as_deref().is_some_and(|p| p.contains("@bogus")));
        assert_eq!(scripts[3].problem.as_deref(), Some("not executable (chmod +x)"));
        std::fs::remove_dir_all(root).unwrap();
    }
}
