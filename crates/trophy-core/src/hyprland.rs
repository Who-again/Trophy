use std::io::{ErrorKind, Read, Write};
use std::net::Shutdown;
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::time::Duration;

use anyhow::{anyhow, bail, Result};
use serde::{Deserialize, Serialize};
use thiserror::Error;

const IPC_TIMEOUT: Duration = Duration::from_secs(2);

const MODIFIER_ORDER: [&str; 7] = ["SUPER", "CTRL", "ALT", "SHIFT", "MOD2", "MOD3", "MOD5"];

const KNOWN_GAME_CLASSES: [(&str, &str); 10] = [
    ("cs2", "Counter-Strike 2"),
    ("dota2", "Dota 2"),
    ("tf_linux64", "Team Fortress 2"),
    ("hl2_linux", "Half-Life 2"),
    ("rocketleague", "Rocket League"),
    ("factorio", "Factorio"),
    ("terraria.bin.x86_64", "Terraria"),
    ("valheim.x86_64", "Valheim"),
    ("stardewvalley", "Stardew Valley"),
    ("minecraft", "Minecraft"),
];

const WRAPPER_CLASSES: [&str; 14] = [
    "gamescope",
    "wine",
    "wine-preloader",
    "explorer.exe",
    "lutris",
    "heroic",
    "bottles",
    "retroarch",
    "dolphin-emu",
    "pcsx2",
    "rpcs3",
    "yuzu",
    "ryujinx",
    "cemu",
];

#[derive(Debug, Error)]
pub enum HyprlandError {
    #[error("Hyprland IPC unavailable: {0}")]
    Unavailable(String),
    #[error("Hyprland IPC I/O error: {0}")]
    Io(#[from] std::io::Error),
    #[error("Hyprland IPC returned invalid JSON: {0}")]
    InvalidJson(#[from] serde_json::Error),
    #[error("Hyprland command failed: {0}")]
    CommandFailed(String),
}

/// Parsed Hyprland keybinding consisting of canonical modifier names and a key symbol.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Keybind {
    pub mods: Vec<String>,
    pub key: String,
}

impl Keybind {
    /// Formats the keybind as `<MODS>, <KEY>` for legacy pre-0.57 Hyprland `keyword bind`/`unbind` IPC.
    pub fn to_hyprland_mods_key(&self) -> String {
        if self.mods.is_empty() {
            format!(", {}", self.key)
        } else {
            format!("{}, {}", self.mods.join(" "), self.key)
        }
    }

    /// Formats the keybind as `<MODS> + <KEY>` for Hyprland 0.57+ Lua `hl.bind` / `hl.unbind`.
    pub fn to_hyprland_lua_keys(&self) -> String {
        if self.mods.is_empty() {
            self.key.clone()
        } else {
            format!("{} + {}", self.mods.join(" + "), self.key)
        }
    }

    /// Formats the keybind for human-readable UI display (e.g. `Ctrl+Shift+F9`).
    pub fn format_display(&self) -> String {
        let mut parts: Vec<String> = self.mods.iter().map(|m| format_mod_display(m)).collect();
        parts.push(format_key_display(&self.key));
        parts.join("+")
    }
}

/// Parses a human-readable keybind string such as `"Alt+F10"` or `"Ctrl+Shift+F9"`.
///
/// Rejects empty strings, empty segments, and modifier-only combinations.
pub fn parse_keybind(input: &str) -> Result<Keybind> {
    let trimmed = input.trim();
    if trimmed.is_empty() {
        bail!("keybind cannot be empty");
    }

    let raw_tokens: Vec<&str> = trimmed.split('+').map(str::trim).collect();
    for token in &raw_tokens {
        if token.is_empty() {
            bail!("keybind '{input}' contains an empty segment");
        }
        if token.contains(char::is_whitespace) {
            bail!("keybind segment '{token}' must not contain whitespace; separate modifiers with '+'");
        }
    }

    let (mod_tokens, key_token) = raw_tokens.split_at(raw_tokens.len() - 1);
    let key_raw = key_token[0];

    if canonical_modifier(key_raw).is_some() {
        bail!("keybind '{input}' must include a non-modifier key");
    }

    let mut mods: Vec<String> = Vec::with_capacity(mod_tokens.len());
    for token in mod_tokens {
        let canonical = canonical_modifier(token)
            .ok_or_else(|| anyhow!("unknown modifier '{token}' in keybind '{input}'"))?;
        if !mods.iter().any(|existing| existing == canonical) {
            mods.push(canonical.to_string());
        }
    }

    mods.sort_by_key(|m| modifier_rank(m));

    Ok(Keybind {
        mods,
        key: canonical_key(key_raw),
    })
}

fn canonical_modifier(token: &str) -> Option<&'static str> {
    match token.to_ascii_lowercase().as_str() {
        "ctrl" | "control" | "lctrl" | "rctrl" | "control_l" | "control_r" => Some("CTRL"),
        "shift" | "lshift" | "rshift" | "shift_l" | "shift_r" => Some("SHIFT"),
        "alt" | "mod1" | "lalt" | "ralt" | "alt_l" | "alt_r" | "meta" => Some("ALT"),
        "super" | "mod4" | "win" | "windows" | "super_l" | "super_r" | "meta_l" | "cmd" => {
            Some("SUPER")
        }
        "mod2" => Some("MOD2"),
        "mod3" => Some("MOD3"),
        "mod5" => Some("MOD5"),
        _ => None,
    }
}

fn modifier_rank(modifier: &str) -> usize {
    MODIFIER_ORDER
        .iter()
        .position(|&candidate| candidate == modifier)
        .unwrap_or(MODIFIER_ORDER.len())
}

fn canonical_key(token: &str) -> String {
    let lower = token.to_ascii_lowercase();
    if let Some(num_str) = lower.strip_prefix('f') {
        if let Ok(num) = num_str.parse::<u8>() {
            if (1..=24).contains(&num) {
                return format!("F{num}");
            }
        }
    }

    if let Some(digit) = lower.strip_prefix("kp_") {
        if digit.len() == 1 && digit.chars().all(|c| c.is_ascii_digit()) {
            return format!("KP_{digit}");
        }
    }

    if token.len() == 1 && token.chars().all(|c| c.is_ascii_alphabetic()) {
        return token.to_ascii_uppercase();
    }

    match lower.as_str() {
        "esc" | "escape" => "Escape".to_string(),
        "enter" | "return" => "Return".to_string(),
        "space" => "space".to_string(),
        "tab" => "Tab".to_string(),
        "backspace" => "BackSpace".to_string(),
        "del" | "delete" => "Delete".to_string(),
        "ins" | "insert" => "Insert".to_string(),
        "home" => "Home".to_string(),
        "end" => "End".to_string(),
        "pgup" | "pageup" | "prior" => "Prior".to_string(),
        "pgdn" | "pagedown" | "next" => "Next".to_string(),
        "left" => "Left".to_string(),
        "right" => "Right".to_string(),
        "up" => "Up".to_string(),
        "down" => "Down".to_string(),
        "print" | "printscreen" | "prtsc" => "Print".to_string(),
        "pause" => "Pause".to_string(),
        "menu" => "Menu".to_string(),
        // ASCII punctuation & symbols -> XKB keysym names required by Hyprland hl.bind
        "," | "comma" => "comma".to_string(),
        "." | "period" => "period".to_string(),
        "/" | "slash" => "slash".to_string(),
        ";" | "semicolon" => "semicolon".to_string(),
        "'" | "apostrophe" => "apostrophe".to_string(),
        "[" | "bracketleft" => "bracketleft".to_string(),
        "]" | "bracketright" => "bracketright".to_string(),
        "\\" | "backslash" => "backslash".to_string(),
        "`" | "grave" => "grave".to_string(),
        "-" | "minus" => "minus".to_string(),
        "=" | "equal" => "equal".to_string(),
        "+" | "plus" => "plus".to_string(),
        "<" | "less" => "less".to_string(),
        ">" | "greater" => "greater".to_string(),
        "?" | "question" => "question".to_string(),
        ":" | "colon" => "colon".to_string(),
        "\"" | "quotedbl" => "quotedbl".to_string(),
        "{" | "braceleft" => "braceleft".to_string(),
        "}" | "braceright" => "braceright".to_string(),
        "|" | "bar" => "bar".to_string(),
        "~" | "asciitilde" => "asciitilde".to_string(),
        "!" | "exclam" => "exclam".to_string(),
        "@" | "at" => "at".to_string(),
        "#" | "numbersign" => "numbersign".to_string(),
        "$" | "dollar" => "dollar".to_string(),
        "%" | "percent" => "percent".to_string(),
        "^" | "asciicircum" => "asciicircum".to_string(),
        "&" | "ampersand" => "ampersand".to_string(),
        "*" | "asterisk" => "asterisk".to_string(),
        "(" | "parenleft" => "parenleft".to_string(),
        ")" | "parenright" => "parenright".to_string(),
        "_" | "underscore" => "underscore".to_string(),
        // Keypad operators & Enter (GPUI strips the `kp_` prefix on Linux)
        "add" | "kp_add" => "KP_Add".to_string(),
        "subtract" | "kp_subtract" => "KP_Subtract".to_string(),
        "multiply" | "kp_multiply" => "KP_Multiply".to_string(),
        "divide" | "kp_divide" => "KP_Divide".to_string(),
        "decimal" | "kp_decimal" => "KP_Decimal".to_string(),
        "kp_enter" => "KP_Enter".to_string(),
        _ => token.to_string(),
    }
}

fn format_mod_display(modifier: &str) -> String {
    match modifier {
        "CTRL" => "Ctrl".to_string(),
        "ALT" => "Alt".to_string(),
        "SHIFT" => "Shift".to_string(),
        "SUPER" => "Super".to_string(),
        other => {
            let mut chars = other.chars();
            match chars.next() {
                Some(first) => {
                    format!(
                        "{}{}",
                        first.to_ascii_uppercase(),
                        chars.as_str().to_ascii_lowercase()
                    )
                }
                None => String::new(),
            }
        }
    }
}

fn format_key_display(key: &str) -> String {
    match key {
        "space" => "Space".to_string(),
        "BackSpace" => "Backspace".to_string(),
        "Return" => "Enter".to_string(),
        "Prior" => "PageUp".to_string(),
        "Next" => "PageDown".to_string(),
        "comma" => ",".to_string(),
        "period" => ".".to_string(),
        "slash" => "/".to_string(),
        "semicolon" => ";".to_string(),
        "apostrophe" => "'".to_string(),
        "bracketleft" => "[".to_string(),
        "bracketright" => "]".to_string(),
        "backslash" => "\\".to_string(),
        "grave" => "`".to_string(),
        "minus" => "-".to_string(),
        "equal" => "=".to_string(),
        // Keep "Plus" spelled out so '+' stays unambiguous as the modifier separator.
        "plus" => "Plus".to_string(),
        "less" => "<".to_string(),
        "greater" => ">".to_string(),
        "question" => "?".to_string(),
        "colon" => ":".to_string(),
        "quotedbl" => "\"".to_string(),
        "braceleft" => "{".to_string(),
        "braceright" => "}".to_string(),
        "bar" => "|".to_string(),
        "asciitilde" => "~".to_string(),
        "exclam" => "!".to_string(),
        "at" => "@".to_string(),
        "numbersign" => "#".to_string(),
        "dollar" => "$".to_string(),
        "percent" => "%".to_string(),
        "asciicircum" => "^".to_string(),
        "ampersand" => "&".to_string(),
        "asterisk" => "*".to_string(),
        "parenleft" => "(".to_string(),
        "parenright" => ")".to_string(),
        "underscore" => "_".to_string(),
        other => other.to_string(),
    }
}

/// Active window metadata returned by Hyprland's `j/activewindow` IPC query.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ActiveWindow {
    pub class: String,
    pub title: String,
    pub display_game_name: String,
}

#[derive(Debug, Deserialize)]
struct RawActiveWindow {
    #[serde(default)]
    class: String,
    #[serde(default)]
    title: String,
}

/// Synchronous client for Hyprland's `.socket.sock` command IPC.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HyprlandClient {
    cmd_sock: PathBuf,
    event_sock: PathBuf,
}

impl HyprlandClient {
    /// Resolves Hyprland socket paths from `$HYPRLAND_INSTANCE_SIGNATURE` and `$XDG_RUNTIME_DIR`.
    pub fn from_env() -> Result<Self, HyprlandError> {
        let signature = std::env::var("HYPRLAND_INSTANCE_SIGNATURE")
            .ok()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .ok_or_else(|| {
                HyprlandError::Unavailable("HYPRLAND_INSTANCE_SIGNATURE is not set".to_string())
            })?;

        let tmp_dir = PathBuf::from("/tmp/hypr").join(&signature);
        let socket_dir = match std::env::var_os("XDG_RUNTIME_DIR").filter(|v| !v.is_empty()) {
            Some(xdg_runtime) => {
                let xdg_dir = PathBuf::from(xdg_runtime).join("hypr").join(&signature);
                if xdg_dir.join(".socket.sock").exists() || !tmp_dir.join(".socket.sock").exists() {
                    xdg_dir
                } else {
                    tmp_dir
                }
            }
            None => tmp_dir,
        };

        Ok(Self::with_sockets(
            socket_dir.join(".socket.sock"),
            socket_dir.join(".socket2.sock"),
        ))
    }

    /// Creates a client pointing at explicit command and event socket paths.
    pub fn with_sockets(cmd_sock: PathBuf, event_sock: PathBuf) -> Self {
        Self {
            cmd_sock,
            event_sock,
        }
    }

    /// Returns the path to Hyprland's `.socket2.sock` event stream.
    pub fn event_socket(&self) -> &PathBuf {
        &self.event_sock
    }

    /// Queries `j/activewindow` and derives a clean display game name.
    pub fn active_window(&self) -> Result<ActiveWindow, HyprlandError> {
        let raw_json = self.send_command("j/activewindow")?;
        let raw: RawActiveWindow = serde_json::from_str(&raw_json)?;
        let display_game_name = derive_display_game_name(&raw.class, &raw.title);
        Ok(ActiveWindow {
            class: raw.class,
            title: raw.title,
            display_game_name,
        })
    }

    /// Dynamically registers an `exec` keybind via Hyprland 0.57+ `/eval hl.bind(...)`,
    /// falling back to legacy `/keyword bind ...` on older Hyprland releases.
    pub fn register_exec_bind(&self, kb: &Keybind, command: &str) -> Result<(), HyprlandError> {
        let eval_cmd = format!(
            "/eval hl.bind({}, hl.dsp.exec_cmd({}))",
            lua_quote(&kb.to_hyprland_lua_keys()),
            lua_quote(command),
        );
        let legacy_cmd = format!(
            "/keyword bind {}, exec, {command}",
            kb.to_hyprland_mods_key()
        );
        self.send_with_legacy_fallback(&eval_cmd, &legacy_cmd)
    }

    /// Dynamically unregisters a keybind via Hyprland 0.57+ `/eval hl.unbind(...)`,
    /// falling back to legacy `/keyword unbind ...` on older Hyprland releases.
    pub fn unregister_bind(&self, kb: &Keybind) -> Result<(), HyprlandError> {
        let eval_cmd = format!("/eval hl.unbind({})", lua_quote(&kb.to_hyprland_lua_keys()));
        let legacy_cmd = format!("/keyword unbind {}", kb.to_hyprland_mods_key());
        self.send_with_legacy_fallback(&eval_cmd, &legacy_cmd)
    }

    fn send_with_legacy_fallback(
        &self,
        eval_cmd: &str,
        legacy_cmd: &str,
    ) -> Result<(), HyprlandError> {
        let reply = self.send_command(eval_cmd)?;
        let trimmed = reply.trim();
        if trimmed == "ok" {
            return Ok(());
        }
        if trimmed == "unknown request" {
            return self.send_checked_keyword(legacy_cmd);
        }
        Err(HyprlandError::CommandFailed(trimmed.to_string()))
    }

    fn send_checked_keyword(&self, command: &str) -> Result<(), HyprlandError> {
        let reply = self.send_command(command)?;
        let trimmed = reply.trim();
        if trimmed == "ok" {
            Ok(())
        } else {
            Err(HyprlandError::CommandFailed(trimmed.to_string()))
        }
    }

    fn send_command(&self, command: &str) -> Result<String, HyprlandError> {
        let mut stream = UnixStream::connect(&self.cmd_sock).map_err(|err| match err.kind() {
            ErrorKind::NotFound | ErrorKind::ConnectionRefused => HyprlandError::Unavailable(
                format!("cannot connect to {}: {err}", self.cmd_sock.display()),
            ),
            _ => HyprlandError::Io(err),
        })?;

        stream.set_read_timeout(Some(IPC_TIMEOUT))?;
        stream.set_write_timeout(Some(IPC_TIMEOUT))?;
        stream.write_all(command.as_bytes())?;
        stream.flush()?;
        // Signal EOF to the server's read half while keeping the reply stream open.
        let _ = stream.shutdown(Shutdown::Write);

        let mut response = String::new();
        stream.read_to_string(&mut response)?;
        Ok(response)
    }
}

fn lua_quote(value: &str) -> String {
    let mut out = String::with_capacity(value.len() + 2);
    out.push('"');
    for ch in value.chars() {
        match ch {
            '\\' => out.push_str(r"\\"),
            '"' => out.push_str(r#"\""#),
            '\n' => out.push_str(r"\n"),
            '\r' => out.push_str(r"\r"),
            other => out.push(other),
        }
    }
    out.push('"');
    out
}

fn derive_display_game_name(class: &str, title: &str) -> String {
    let class = class.trim();
    let title = title.trim();

    if class.is_empty() && title.is_empty() {
        return "Desktop".to_string();
    }

    let class_lower = class.to_ascii_lowercase();
    if let Some((_, display)) = KNOWN_GAME_CLASSES
        .iter()
        .find(|(known, _)| *known == class_lower)
    {
        return (*display).to_string();
    }

    if let Some(app_id) = strip_prefix_ignore_ascii_case(class, "steam_app_") {
        if !title.is_empty() {
            return title.to_string();
        }
        if !app_id.is_empty() {
            return app_id.to_string();
        }
        return "Steam Game".to_string();
    }

    let is_wrapper = WRAPPER_CLASSES.contains(&class_lower.as_str())
        || class_lower.ends_with(".exe")
        || class_lower.ends_with(".x86_64");
    if is_wrapper {
        if !title.is_empty() {
            return title.to_string();
        }
        let stripped = strip_executable_suffix(class);
        if !stripped.is_empty() {
            return stripped.to_string();
        }
    }

    if class.is_empty() {
        return title.to_string();
    }

    if class.matches('.').count() >= 2 && !class.contains(char::is_whitespace) {
        if let Some(last) = class.rsplit('.').next().filter(|s| !s.is_empty()) {
            return last.to_string();
        }
    }

    class.to_string()
}

fn strip_prefix_ignore_ascii_case<'a>(value: &'a str, prefix: &str) -> Option<&'a str> {
    let head = value.get(..prefix.len())?;
    if head.eq_ignore_ascii_case(prefix) {
        value.get(prefix.len()..)
    } else {
        None
    }
}

fn strip_executable_suffix(class: &str) -> &str {
    for suffix in [".bin.x86_64", ".x86_64", ".exe"] {
        let Some(split_idx) = class.len().checked_sub(suffix.len()) else {
            continue;
        };
        if let (Some(stem), Some(tail)) = (class.get(..split_idx), class.get(split_idx..)) {
            if tail.eq_ignore_ascii_case(suffix) {
                return stem;
            }
        }
    }
    class
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::net::UnixListener;
    use std::sync::Mutex;
    use std::thread;

    static ENV_LOCK: Mutex<()> = Mutex::new(());

    #[test]
    fn parse_keybind_valid_and_canonical() {
        let kb1 = parse_keybind("Alt+F10").expect("Alt+F10 should parse");
        assert_eq!(kb1.mods, vec!["ALT"]);
        assert_eq!(kb1.key, "F10");
        assert_eq!(kb1.to_hyprland_mods_key(), "ALT, F10");
        assert_eq!(kb1.to_hyprland_lua_keys(), "ALT + F10");
        assert_eq!(kb1.format_display(), "Alt+F10");

        let kb2 = parse_keybind("Ctrl+Shift+F9").expect("Ctrl+Shift+F9 should parse");
        assert_eq!(kb2.mods, vec!["CTRL", "SHIFT"]);
        assert_eq!(kb2.key, "F9");
        assert_eq!(kb2.to_hyprland_mods_key(), "CTRL SHIFT, F9");
        assert_eq!(kb2.to_hyprland_lua_keys(), "CTRL + SHIFT + F9");
        assert_eq!(kb2.format_display(), "Ctrl+Shift+F9");

        let kb3 = parse_keybind("F12").expect("F12 should parse");
        assert!(kb3.mods.is_empty());
        assert_eq!(kb3.key, "F12");
        assert_eq!(kb3.to_hyprland_mods_key(), ", F12");
        assert_eq!(kb3.to_hyprland_lua_keys(), "F12");
        assert_eq!(kb3.format_display(), "F12");

        let kb4 = parse_keybind("shift + ctrl + f8").expect("aliases and spaces should parse");
        assert_eq!(kb4.to_hyprland_mods_key(), "CTRL SHIFT, F8");
        assert_eq!(kb4.format_display(), "Ctrl+Shift+F8");

        let kb5 = parse_keybind("Super+r").expect("Super+r should parse");
        assert_eq!(kb5.to_hyprland_mods_key(), "SUPER, R");
        assert_eq!(kb5.format_display(), "Super+R");

        let kb6 = parse_keybind("Ctrl+Alt+Space").expect("Ctrl+Alt+Space should parse");
        assert_eq!(kb6.to_hyprland_mods_key(), "CTRL ALT, space");
        assert_eq!(kb6.format_display(), "Ctrl+Alt+Space");
    }

    #[test]
    fn parse_keybind_maps_punctuation_symbols_and_keypad_to_xkb_keysyms() {
        let comma = parse_keybind("Alt+,").expect("Alt+, should parse");
        assert_eq!(comma.mods, vec!["ALT"]);
        assert_eq!(comma.key, "comma");
        assert_eq!(comma.to_hyprland_lua_keys(), "ALT + comma");
        assert_eq!(comma.to_hyprland_mods_key(), "ALT, comma");
        assert_eq!(comma.format_display(), "Alt+,");

        let cases = [
            ("Alt+,", "comma", "Alt+,"),
            ("Alt+.", "period", "Alt+."),
            ("Ctrl+/", "slash", "Ctrl+/"),
            ("Alt+;", "semicolon", "Alt+;"),
            ("Alt+'", "apostrophe", "Alt+'"),
            ("Alt+[", "bracketleft", "Alt+["),
            ("Alt+]", "bracketright", "Alt+]"),
            ("Alt+\\", "backslash", "Alt+\\"),
            ("Alt+`", "grave", "Alt+`"),
            ("Alt+-", "minus", "Alt+-"),
            ("Alt+=", "equal", "Alt+="),
            ("Alt+Plus", "plus", "Alt+Plus"),
            ("Shift+<", "less", "Shift+<"),
            ("Shift+>", "greater", "Shift+>"),
            ("Shift+?", "question", "Shift+?"),
            ("Shift+:", "colon", "Shift+:"),
            ("Shift+\"", "quotedbl", "Shift+\""),
            ("Shift+{", "braceleft", "Shift+{"),
            ("Shift+}", "braceright", "Shift+}"),
            ("Shift+|", "bar", "Shift+|"),
            ("Shift+~", "asciitilde", "Shift+~"),
            ("Shift+!", "exclam", "Shift+!"),
            ("Shift+@", "at", "Shift+@"),
            ("Shift+#", "numbersign", "Shift+#"),
            ("Shift+$", "dollar", "Shift+$"),
            ("Shift+%", "percent", "Shift+%"),
            ("Shift+^", "asciicircum", "Shift+^"),
            ("Shift+&", "ampersand", "Shift+&"),
            ("Shift+*", "asterisk", "Shift+*"),
            ("Shift+(", "parenleft", "Shift+("),
            ("Shift+)", "parenright", "Shift+)"),
            ("Shift+_", "underscore", "Shift+_"),
            ("Ctrl+add", "KP_Add", "Ctrl+KP_Add"),
            ("Ctrl+subtract", "KP_Subtract", "Ctrl+KP_Subtract"),
            ("Ctrl+multiply", "KP_Multiply", "Ctrl+KP_Multiply"),
            ("Ctrl+divide", "KP_Divide", "Ctrl+KP_Divide"),
            ("Ctrl+decimal", "KP_Decimal", "Ctrl+KP_Decimal"),
            ("Ctrl+kp_enter", "KP_Enter", "Ctrl+KP_Enter"),
            ("Ctrl+kp_5", "KP_5", "Ctrl+KP_5"),
            ("Alt+PageUp", "Prior", "Alt+PageUp"),
            ("Alt+PageDown", "Next", "Alt+PageDown"),
            ("Alt+Enter", "Return", "Alt+Enter"),
            ("Alt+Menu", "Menu", "Alt+Menu"),
        ];

        for (input, expected_key, expected_display) in cases {
            let kb = parse_keybind(input).unwrap_or_else(|err| {
                panic!("expected '{input}' to parse, got error: {err}")
            });
            assert_eq!(kb.key, expected_key, "wrong keysym for '{input}'");
            assert_eq!(
                kb.format_display(),
                expected_display,
                "wrong display for '{input}'"
            );
            assert_eq!(
                parse_keybind(&kb.format_display()).expect("display should round-trip"),
                kb,
                "round-trip mismatch for '{input}'"
            );
        }
    }

    #[test]
    fn parse_keybind_rejects_modifier_only_and_empty() {
        for invalid in [
            "",
            "   ",
            "Ctrl",
            "Ctrl+Shift",
            "Alt+",
            "+F10",
            "Ctrl++F9",
            "F10+Alt",
            "Ctrl Shift+F9",
        ] {
            assert!(
                parse_keybind(invalid).is_err(),
                "expected '{invalid}' to fail parsing"
            );
        }
    }

    #[test]
    fn hyprland_client_active_window_and_binds_via_mock_socket() {
        let dir = tempfile::tempdir().expect("tempdir");
        let cmd_sock = dir.path().join(".socket.sock");
        let event_sock = dir.path().join(".socket2.sock");
        let listener = UnixListener::bind(&cmd_sock).expect("bind mock socket");

        let server = thread::spawn(move || {
            let mut received = Vec::new();
            for _ in 0..3 {
                let (mut stream, _) = listener.accept().expect("accept");
                let mut cmd = String::new();
                stream.read_to_string(&mut cmd).expect("read command");
                let reply = match cmd.as_str() {
                    "j/activewindow" => r#"{"class":"cs2","title":"Counter-Strike 2"}"#.to_string(),
                    s if s.starts_with("/eval ") => "ok\n".to_string(),
                    other => format!("unknown command: {other}"),
                };
                received.push(cmd);
                stream.write_all(reply.as_bytes()).expect("write reply");
            }
            received
        });

        let client = HyprlandClient::with_sockets(cmd_sock, event_sock);
        let active = client.active_window().expect("active_window");
        assert_eq!(active.class, "cs2");
        assert_eq!(active.title, "Counter-Strike 2");
        assert_eq!(active.display_game_name, "Counter-Strike 2");

        let kb = parse_keybind("Alt+F10").expect("keybind");
        client
            .register_exec_bind(&kb, "trophy-cli save")
            .expect("register_exec_bind");
        client.unregister_bind(&kb).expect("unregister_bind");

        let received = server.join().expect("server thread");
        assert_eq!(
            received,
            vec![
                "j/activewindow",
                r#"/eval hl.bind("ALT + F10", hl.dsp.exec_cmd("trophy-cli save"))"#,
                r#"/eval hl.unbind("ALT + F10")"#,
            ]
        );
    }

    #[test]
    fn hyprland_client_falls_back_to_legacy_keyword_on_unknown_eval() {
        let dir = tempfile::tempdir().expect("tempdir");
        let cmd_sock = dir.path().join(".socket.sock");
        let event_sock = dir.path().join(".socket2.sock");
        let listener = UnixListener::bind(&cmd_sock).expect("bind mock socket");

        let server = thread::spawn(move || {
            let mut received = Vec::new();
            for _ in 0..4 {
                let (mut stream, _) = listener.accept().expect("accept");
                let mut cmd = String::new();
                stream.read_to_string(&mut cmd).expect("read command");
                let reply = if cmd.starts_with("/eval ") {
                    "unknown request\n"
                } else if cmd.starts_with("/keyword ") {
                    "ok\n"
                } else {
                    "unexpected\n"
                };
                received.push(cmd);
                stream.write_all(reply.as_bytes()).expect("write reply");
            }
            received
        });

        let client = HyprlandClient::with_sockets(cmd_sock, event_sock);
        let kb = parse_keybind("Ctrl+Shift+F9").expect("keybind");
        client
            .register_exec_bind(&kb, "/usr/bin/trophy toggle")
            .expect("register_exec_bind fallback");
        client
            .unregister_bind(&kb)
            .expect("unregister_bind fallback");

        let received = server.join().expect("server thread");
        assert_eq!(
            received,
            vec![
                r#"/eval hl.bind("CTRL + SHIFT + F9", hl.dsp.exec_cmd("/usr/bin/trophy toggle"))"#,
                "/keyword bind CTRL SHIFT, F9, exec, /usr/bin/trophy toggle",
                r#"/eval hl.unbind("CTRL + SHIFT + F9")"#,
                "/keyword unbind CTRL SHIFT, F9",
            ]
        );
    }

    #[test]
    fn lua_quote_escapes_special_characters() {
        assert_eq!(
            lua_quote(r#"'/tmp/it's a "dir"\trophy'"#),
            r#""'/tmp/it's a \"dir\"\\trophy'""#
        );
        assert_eq!(lua_quote("a\nb\rc"), r#""a\nb\rc""#);
    }

    #[test]
    fn active_window_maps_steam_and_x11_classes_and_empty_desktop() {
        let dir = tempfile::tempdir().expect("tempdir");
        let cmd_sock = dir.path().join(".socket.sock");
        let event_sock = dir.path().join(".socket2.sock");
        let listener = UnixListener::bind(&cmd_sock).expect("bind mock socket");

        let responses = vec![
            r#"{"class":"steam_app_1245620","title":"ELDEN RING™"}"#,
            r#"{"class":"steam_app_730","title":""}"#,
            r#"{"class":"gamescope","title":"Hollow Knight"}"#,
            r#"{"class":"Cyberpunk2077.exe","title":""}"#,
            r#"{"class":"org.prismlauncher.PrismLauncher","title":"Prism Launcher 9.2"}"#,
            r#"{}"#,
        ];

        let server = thread::spawn(move || {
            for resp in responses {
                let (mut stream, _) = listener.accept().expect("accept");
                let mut cmd = String::new();
                stream.read_to_string(&mut cmd).expect("read");
                stream.write_all(resp.as_bytes()).expect("write");
            }
        });

        let client = HyprlandClient::with_sockets(cmd_sock, event_sock);
        assert_eq!(
            client.active_window().unwrap().display_game_name,
            "ELDEN RING™"
        );
        assert_eq!(client.active_window().unwrap().display_game_name, "730");
        assert_eq!(
            client.active_window().unwrap().display_game_name,
            "Hollow Knight"
        );
        assert_eq!(
            client.active_window().unwrap().display_game_name,
            "Cyberpunk2077"
        );
        assert_eq!(
            client.active_window().unwrap().display_game_name,
            "PrismLauncher"
        );
        assert_eq!(client.active_window().unwrap().display_game_name, "Desktop");

        server.join().expect("server thread");
    }

    #[test]
    fn hyprland_client_reports_command_error_on_non_ok_reply() {
        let dir = tempfile::tempdir().expect("tempdir");
        let cmd_sock = dir.path().join(".socket.sock");
        let event_sock = dir.path().join(".socket2.sock");
        let listener = UnixListener::bind(&cmd_sock).expect("bind mock socket");

        let server = thread::spawn(move || {
            let (mut stream, _) = listener.accept().expect("accept");
            let mut cmd = String::new();
            stream.read_to_string(&mut cmd).expect("read");
            stream
                .write_all(b"Invalid dispatcher\n")
                .expect("write reply");
        });

        let client = HyprlandClient::with_sockets(cmd_sock, event_sock);
        let kb = parse_keybind("Alt+F10").expect("keybind");
        let err = client
            .register_exec_bind(&kb, "trophy-cli save")
            .expect_err("non-ok reply should fail");
        assert!(
            matches!(err, HyprlandError::CommandFailed(ref msg) if msg == "Invalid dispatcher")
        );

        server.join().expect("server thread");
    }

    #[test]
    fn from_env_returns_unavailable_when_signature_unset() {
        let _guard = ENV_LOCK.lock().expect("env lock");
        let prev = std::env::var_os("HYPRLAND_INSTANCE_SIGNATURE");
        std::env::remove_var("HYPRLAND_INSTANCE_SIGNATURE");

        let result = HyprlandClient::from_env();
        if let Some(val) = prev {
            std::env::set_var("HYPRLAND_INSTANCE_SIGNATURE", val);
        }

        assert!(matches!(result, Err(HyprlandError::Unavailable(_))));
    }

    #[test]
    fn active_window_handles_non_ascii_classes_without_panicking() {
        assert_eq!(derive_display_game_name("steam_appé", ""), "steam_appé");
        assert_eq!(derive_display_game_name("steam_app™", ""), "steam_app™");
        assert_eq!(
            derive_display_game_name("steam_app日本語", ""),
            "steam_app日本語"
        );
        assert_eq!(derive_display_game_name("my_game™.exe", ""), "my_game™");
        assert_eq!(derive_display_game_name("my_game™", ""), "my_game™");
        assert_eq!(strip_executable_suffix("™ab"), "™ab");
        assert_eq!(strip_executable_suffix("é"), "é");
    }
}
