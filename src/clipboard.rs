//! Copying to the system clipboard, and opening links.

use std::io::Write;
use std::process::{Command, Stdio};

/// Copies `text` with the platform's clipboard command. Where there is none
/// (or ide runs over SSH, where it would be the remote machine's), returns
/// the OSC 52 sequence asking the host terminal to do it instead.
pub fn copy(text: &str) -> Option<Vec<u8>> {
    let remote = ["SSH_CONNECTION", "SSH_TTY"].iter().any(|v| std::env::var_os(v).is_some());
    let has = |v: &str| std::env::var_os(v).is_some_and(|s| !s.is_empty());
    let mut commands: Vec<(&str, &[&str])> = Vec::new();
    if !remote {
        if cfg!(target_os = "macos") {
            commands.push(("pbcopy", &[]));
        }
        if has("WAYLAND_DISPLAY") {
            commands.push(("wl-copy", &[]));
        }
        if has("DISPLAY") {
            commands.push(("xclip", &["-selection", "clipboard"]));
            commands.push(("xsel", &["--clipboard", "--input"]));
        }
    }
    if commands.into_iter().any(|(cmd, args)| run(cmd, args, text)) {
        return None;
    }
    Some(osc52(text))
}

fn run(cmd: &str, args: &[&str], text: &str) -> bool {
    let child = Command::new(cmd).args(args).stdin(Stdio::piped()).stdout(Stdio::null()).stderr(Stdio::null()).spawn();
    let Ok(mut child) = child else { return false };
    let written = child.stdin.take().is_some_and(|mut stdin| stdin.write_all(text.as_bytes()).is_ok());
    child.wait().is_ok_and(|status| status.success()) && written
}

/// Opens a URL or file with the default app: `open` on macOS, `xdg-open`
/// elsewhere. Does not wait for it.
pub fn open(target: &str) -> Result<(), String> {
    let opener = if cfg!(target_os = "macos") { "open" } else { "xdg-open" };
    let mut child = Command::new(opener)
        .arg(target)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| format!("{opener}: {e}"))?;
    // Reaped in the background, so it never becomes a zombie.
    std::thread::spawn(move || child.wait());
    Ok(())
}

/// The escape sequence that sets the clipboard in terminals supporting it.
pub fn osc52(text: &str) -> Vec<u8> {
    format!("\x1b]52;c;{}\x07", base64(text.as_bytes())).into_bytes()
}

fn base64(bytes: &[u8]) -> String {
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let n = chunk.iter().enumerate().fold(0u32, |n, (i, &b)| n | u32::from(b) << (16 - 8 * i));
        for i in 0..4 {
            if i <= chunk.len() {
                out.push(ALPHABET[(n >> (18 - 6 * i) & 63) as usize] as char);
            } else {
                out.push('=');
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base64_padding() {
        for (input, expected) in [("", ""), ("f", "Zg=="), ("fo", "Zm8="), ("foo", "Zm9v"), ("foob", "Zm9vYg==")] {
            assert_eq!(base64(input.as_bytes()), expected);
        }
        assert_eq!(osc52("hi"), b"\x1b]52;c;aGk=\x07");
    }
}
