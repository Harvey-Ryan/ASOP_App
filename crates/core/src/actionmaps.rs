//! The game's keyboard bindings, for the hotkey clash check.
//!
//! Star Citizen keeps the bindings a player CHANGED in
//! `<channel>\user\client\0\Profiles\default\actionmaps.xml` (the game's
//! own defaults live inside Data.p4k and are not in that file, so they are
//! not checked; Settings says so). This module reads that file read-only,
//! at most [`MAX_BYTES`], and scans it with a small bounded attribute
//! scanner (no XML crate): every `<rebind input="kb1_...">` inside an
//! `<action name="...">`. Only keyboard inputs with the keys a hotkey can
//! use (A-Z, 0-9, F1-F24) are kept; numpad, mouse and joystick binds are
//! ignored. A bind clashes with a hotkey when its modifiers (left or right
//! alike) and key are the same.

use crate::hotkeys::{mods, Binding, Key};
use std::fs::File;
use std::io::{self, Read};
use std::path::{Path, PathBuf};

/// Most of the file read (a real one is a few hundred KB at most).
pub const MAX_BYTES: u64 = 2 * 1024 * 1024;
/// Most tags looked at.
pub const MAX_TAGS: usize = 200_000;
/// Longest tag looked at; longer ones are skipped.
const MAX_TAG: usize = 4096;
/// Longest action name kept.
const MAX_NAME: usize = 64;

/// The file, under a channel folder (`...\StarCitizen\LIVE`).
pub fn path(channel_dir: &Path) -> PathBuf {
    channel_dir.join("user").join("client").join("0").join("Profiles").join("default").join("actionmaps.xml")
}

/// One keyboard bind of the game.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GameBind {
    /// The game's action name (`v_toggle_quantum_mode`), cleaned.
    pub action: String,
    /// The bind as a hotkey-style binding. Plain keys (no modifier) are
    /// kept as `mods == 0` (they never clash: hotkeys always have one).
    pub mods: u8,
    /// The key.
    pub key: Key,
}

/// A game keyboard input (`kb1_lctrl+lshift+o`, `lalt+f9`) as modifiers
/// and key; `None` for anything a hotkey could not be (numpad, mouse,
/// unbound, unknown names).
pub fn kb_input(input: &str) -> Option<(u8, Key)> {
    let s = input.trim();
    let s = match s.strip_prefix("kb") {
        Some(rest) => rest.split_once('_')?.1,
        None => s,
    };
    let mut m = 0u8;
    let mut key = None;
    for part in s.split('+') {
        let bit = match part.trim().to_ascii_lowercase().as_str() {
            "lctrl" | "rctrl" | "ctrl" => mods::CTRL,
            "lalt" | "ralt" | "alt" => mods::ALT,
            "lshift" | "rshift" | "shift" => mods::SHIFT,
            "lwin" | "rwin" | "win" => mods::WIN,
            "" => return None,
            p => {
                if key.is_some() {
                    return None;
                }
                key = Some(Key::parse(p)?);
                continue;
            }
        };
        m |= bit;
    }
    Some((m, key?))
}

/// Keep only `[A-Za-z0-9_.-]`, at most [`MAX_NAME`] characters.
fn clean_name(s: &str) -> String {
    s.chars().filter(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '-')).take(MAX_NAME).collect()
}

/// One tag: its name, attributes (name, value), self-closing, closing.
struct Tag<'a> {
    name: &'a str,
    attrs: Vec<(&'a str, &'a str)>,
    closing: bool,
    self_closing: bool,
}

/// Parse the inside of `<...>` (without the brackets). `None` if it is not
/// a plain element tag (comment, declaration, processing instruction).
fn tag(inner: &str) -> Option<Tag<'_>> {
    let (closing, rest) = match inner.strip_prefix('/') {
        Some(r) => (true, r),
        None => (false, inner),
    };
    if rest.starts_with(['!', '?']) {
        return None;
    }
    let self_closing = rest.ends_with('/');
    let rest = rest.strip_suffix('/').unwrap_or(rest);
    let end = rest.find(|c: char| c.is_whitespace()).unwrap_or(rest.len());
    let (name, mut a) = rest.split_at(end);
    let mut attrs = Vec::new();
    while attrs.len() < 32 {
        a = a.trim_start();
        let Some(eq) = a.find('=') else { break };
        let key = a[..eq].trim();
        let after = a[eq + 1..].trim_start();
        let q = after.chars().next()?;
        if q != '"' && q != '\'' {
            break;
        }
        let close = after[1..].find(q)?;
        attrs.push((key, &after[1..1 + close]));
        a = &after[close + 2..];
    }
    Some(Tag { name, attrs, closing, self_closing })
}

/// Every keyboard bind in an actionmaps.xml text (bounded; malformed parts
/// are skipped, never fatal).
pub fn parse(text: &str) -> Vec<GameBind> {
    let mut out = Vec::new();
    let mut action: Option<String> = None;
    let mut rest = text;
    let mut tags = 0usize;
    while let Some(lt) = rest.find('<') {
        tags += 1;
        if tags > MAX_TAGS {
            break;
        }
        rest = &rest[lt + 1..];
        if let Some(r) = rest.strip_prefix("!--") {
            // A comment: skip to its end.
            match r.find("-->") {
                Some(e) => {
                    rest = &r[e + 3..];
                    continue;
                }
                None => break,
            }
        }
        let Some(gt) = rest.find('>') else { break };
        let inner = &rest[..gt];
        rest = &rest[gt + 1..];
        if inner.len() > MAX_TAG {
            continue;
        }
        let Some(t) = tag(inner) else { continue };
        let attr = |n: &str| t.attrs.iter().find(|(k, _)| k.eq_ignore_ascii_case(n)).map(|(_, v)| *v);
        match (t.name, t.closing) {
            ("action", true) => action = None,
            ("action", false) => {
                let name = attr("name").map(clean_name).unwrap_or_default();
                // The game's own profile format puts the bind on the action.
                if let Some((m, key)) = attr("keyboard").and_then(kb_input) {
                    out.push(GameBind { action: name.clone(), mods: m, key });
                }
                action = (!t.self_closing).then_some(name);
            }
            ("rebind", false) => {
                if let Some((m, key)) = attr("input").and_then(kb_input) {
                    out.push(GameBind { action: action.clone().unwrap_or_default(), mods: m, key });
                }
            }
            _ => {}
        }
    }
    out
}

/// The first game bind with the same modifiers and key as `b`.
pub fn clash<'a>(binds: &'a [GameBind], b: &Binding) -> Option<&'a GameBind> {
    binds.iter().find(|g| g.mods == b.mods && g.key == b.key)
}

/// Read and scan `channel_dir`'s actionmaps.xml. `Ok(None)` if there is
/// none (the player changed no binding). Only the first [`MAX_BYTES`] are
/// read; invalid UTF-8 is replaced.
pub fn read(channel_dir: &Path) -> io::Result<Option<Vec<GameBind>>> {
    let f = match File::open(path(channel_dir)) {
        Ok(f) => f,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e),
    };
    let mut buf = Vec::new();
    f.take(MAX_BYTES).read_to_end(&mut buf)?;
    Ok(Some(parse(&String::from_utf8_lossy(&buf))))
}

/// The first clash of `b` with the binds of any of these channel folders:
/// (channel name, game action).
pub fn clash_in(channels: &[(&str, PathBuf)], b: &Binding) -> Option<(String, String)> {
    for (name, dir) in channels {
        if let Ok(Some(binds)) = read(dir) {
            if let Some(g) = clash(&binds, b) {
                let action = if g.action.is_empty() { "an unnamed action".to_owned() } else { g.action.clone() };
                return Some(((*name).to_owned(), action));
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    const FIXTURE: &str = include_str!("testdata/actionmaps.xml");

    fn b(s: &str) -> Binding {
        Binding::parse(s).unwrap()
    }

    #[test]
    fn inputs() {
        assert_eq!(kb_input("kb1_lctrl+lshift+o"), Some((mods::CTRL | mods::SHIFT, Key::Letter(b'O'))));
        assert_eq!(kb_input("kb2_rctrl+ralt+F9"), Some((mods::CTRL | mods::ALT, Key::F(9))));
        assert_eq!(kb_input("lalt+1"), Some((mods::ALT, Key::Digit(1))));
        assert_eq!(kb_input("kb1_s"), Some((0, Key::Letter(b'S'))));
        assert_eq!(kb_input("kb1_lwin+f24"), Some((mods::WIN, Key::F(24))));
        for none in ["kb1_ ", "kb1_", "kb1_np_1", "kb1_lctrl", "kb1_lctrl+", "kb1_a+b", "kb1_space", "mo1_mouse1", "js1_button3", "", "kb1_f25", "kb1_lctrl++o"] {
            assert_eq!(kb_input(none), None, "{none:?}");
        }
    }

    #[test]
    fn fixture_is_scanned() {
        let binds = parse(FIXTURE);
        let got: Vec<(&str, String)> = binds.iter().map(|g| (g.action.as_str(), Binding { mods: g.mods, key: g.key }.to_string())).collect();
        // Plain keys are kept with no modifier (shown here through Display).
        assert_eq!(
            got,
            vec![
                ("v_toggle_quantum_mode", "Ctrl+Shift+O".to_owned()),
                ("v_eject", "Alt+Y".to_owned()),
                ("v_target_cycle_pinned_fwd", "Alt+F9".to_owned()),
                ("v_single_quoted", "Ctrl+Alt+7".to_owned()),
                ("v_plain_key", "S".to_owned()),
            ]
        );
    }

    #[test]
    fn clashes_by_modifiers_and_key() {
        let binds = parse(FIXTURE);
        assert_eq!(clash(&binds, &b("Ctrl+Shift+O")).map(|g| g.action.as_str()), Some("v_toggle_quantum_mode"));
        assert_eq!(clash(&binds, &b("Alt+F9")).map(|g| g.action.as_str()), Some("v_target_cycle_pinned_fwd"));
        assert_eq!(clash(&binds, &b("Alt+Ctrl+7")).map(|g| g.action.as_str()), Some("v_single_quoted"));
        // Different modifiers, or the commented-out bind: no clash.
        for free in ["Ctrl+Shift+S", "Ctrl+O", "Ctrl+Alt+Shift+O", "Alt+F8", "Ctrl+Y", "Ctrl+S"] {
            assert_eq!(clash(&binds, &b(free)), None, "{free}");
        }
    }

    #[test]
    fn hostile_or_broken_text_is_bounded_and_never_panics() {
        for junk in [
            "",
            "<",
            "<<<<>>>>",
            "<action name=\"x\"><rebind input=\"kb1_lctrl+o\"",
            "<!-- never closed <rebind input=\"kb1_lctrl+o\"/>",
            "<rebind input=kb1_lctrl+o/>",
            "<rebind input=\"kb1_lctrl+o/>",
            "<rebind input='kb1_lctrl+o\"/>",
            "<?xml?><!DOCTYPE x><rebind input=\"kb1_lctrl+o\"/>",
            "\u{0}\u{ffff}<rebind\tinput\n=\n\"kb1_lctrl+o\"/>",
        ] {
            let _ = parse(junk);
        }
        // A rebind outside any action still counts (unnamed).
        let g = parse("<rebind input=\"kb1_lctrl+o\"/>");
        assert_eq!(g.len(), 1);
        assert_eq!(g[0].action, "");
        // Names are cleaned and cut.
        let long = format!("<action name=\"<script>{}\"><rebind input=\"kb1_lalt+q\"/></action>", "x".repeat(500));
        let g = parse(&long.replacen("<script>", "a b&c", 1));
        assert_eq!(g[0].action.len(), MAX_NAME);
        assert!(g[0].action.chars().all(|c| c.is_ascii_alphanumeric() || c == '_'));
        // Huge tags are skipped, the scan goes on.
        let big = format!("<x a=\"{}\"/><action name=\"ok\"><rebind input=\"kb1_lalt+w\"/></action>", "y".repeat(MAX_TAG * 2));
        assert_eq!(parse(&big).len(), 1);
        // A flood of tags stops at the cap.
        let flood = "<rebind input=\"kb1_lalt+w\"/>".repeat(MAX_TAGS + 10);
        assert_eq!(parse(&flood).len(), MAX_TAGS);
    }

    #[test]
    fn reads_the_file_under_a_channel_folder_capped() {
        let d = std::env::temp_dir().join(format!("asop-actionmaps-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        let live = d.join("LIVE");
        let ptu = d.join("PTU");
        assert_eq!(read(&live).unwrap(), None, "no file: nothing to check");
        let p = path(&ptu);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(&p, FIXTURE).unwrap();
        assert!(p.ends_with("user/client/0/Profiles/default/actionmaps.xml") || p.ends_with(r"user\client\0\Profiles\default\actionmaps.xml"));
        assert_eq!(read(&ptu).unwrap().unwrap().len(), 5);
        let chans = [("LIVE", live.clone()), ("PTU", ptu.clone())];
        assert_eq!(clash_in(&chans, &b("Ctrl+Shift+O")), Some(("PTU".to_owned(), "v_toggle_quantum_mode".to_owned())));
        assert_eq!(clash_in(&chans, &b("Ctrl+Shift+S")), None);
        // Past the cap: a bind after MAX_BYTES is not seen.
        let mut big = " ".repeat(MAX_BYTES as usize);
        big.push_str("<rebind input=\"kb1_lalt+q\"/>");
        std::fs::write(&p, big).unwrap();
        assert_eq!(read(&ptu).unwrap(), Some(vec![]));
        let _ = std::fs::remove_dir_all(&d);
    }
}
