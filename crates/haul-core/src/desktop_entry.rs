//! Desktop files the way Gear Lever reads and writes them.
//!
//! Gear Lever reads an AppImage's desktop file with pyxdg (name, icon,
//! version, Exec) and writes the integrated copy with desktop-entry-lib,
//! which re-serialises the whole file in a fixed key order. [`XdgEntry`]
//! and [`DesktopFile`] reproduce those two libraries (pyxdg 0.28,
//! desktop-entry-lib 5.0, the versions Gear Lever ships), and the `shlex_*`
//! functions Python's `shlex`, so Haul writes the same files Gear Lever
//! does.
//!
//! Where those libraries or Gear Lever misbehave, Haul does the sensible
//! thing instead:
//! * `Key = Value` (spaces around `=`, allowed by the spec) is read; the
//!   library dropped such keys, so Gear Lever lost e.g. the Name.
//! * `Actions=` naming a missing `[Desktop Action]` section, or an action
//!   without `Exec`, is tolerated (Gear Lever crashed).
//! * Lines without `=` are skipped instead of failing the whole file.
//! * Environment variables are only taken from before the program in Exec;
//!   Gear Lever treated any later `name=value` argument as one.

use std::collections::HashMap;

// ------------------------------------------------------------------ shlex

/// Python's `shlex.split` (POSIX mode). None when quoting is unbalanced.
pub fn shlex_split(s: &str) -> Option<Vec<String>> {
    #[derive(PartialEq, Clone, Copy)]
    enum St {
        Space,
        Word,
        Single,
        Double,
        Escape,
    }
    let mut out = Vec::new();
    let mut tok = String::new();
    let mut quoted = false;
    let mut st = St::Space;
    let mut escaped_from = St::Word;
    let ws = |c: char| matches!(c, ' ' | '\t' | '\r' | '\n');
    for c in s.chars() {
        match st {
            St::Space => {
                if ws(c) {
                    continue;
                }
                match c {
                    '\\' => {
                        escaped_from = St::Word;
                        st = St::Escape;
                    }
                    '\'' => st = St::Single,
                    '"' => st = St::Double,
                    _ => {
                        tok.push(c);
                        st = St::Word;
                    }
                }
            }
            St::Word => {
                if ws(c) {
                    out.push(std::mem::take(&mut tok));
                    quoted = false;
                    st = St::Space;
                    continue;
                }
                match c {
                    '\'' => st = St::Single,
                    '"' => st = St::Double,
                    '\\' => {
                        escaped_from = St::Word;
                        st = St::Escape;
                    }
                    _ => tok.push(c),
                }
            }
            St::Single => {
                quoted = true;
                if c == '\'' {
                    st = St::Word;
                } else {
                    tok.push(c);
                }
            }
            St::Double => {
                quoted = true;
                match c {
                    '"' => st = St::Word,
                    '\\' => {
                        escaped_from = St::Double;
                        st = St::Escape;
                    }
                    _ => tok.push(c),
                }
            }
            St::Escape => {
                // Inside double quotes only \" and \\ are escapes.
                if escaped_from == St::Double && c != '\\' && c != '"' {
                    tok.push('\\');
                }
                tok.push(c);
                st = escaped_from;
            }
        }
    }
    match st {
        St::Single | St::Double | St::Escape => None,
        St::Word => {
            out.push(tok);
            Some(out)
        }
        St::Space => {
            if quoted || !tok.is_empty() {
                out.push(tok);
            }
            Some(out)
        }
    }
}

/// Python's `shlex.quote`.
pub fn shlex_quote(s: &str) -> String {
    if s.is_empty() {
        return "''".into();
    }
    let safe = s.chars().all(|c| c.is_ascii_alphanumeric() || "_@%+=:,./-".contains(c));
    if safe { s.to_string() } else { format!("'{}'", s.replace('\'', "'\"'\"'")) }
}

/// Python's `shlex.join`.
pub fn shlex_join<S: AsRef<str>>(parts: &[S]) -> String {
    parts.iter().map(|p| shlex_quote(p.as_ref())).collect::<Vec<_>>().join(" ")
}

/// An Exec line split into environment, program and arguments (Gear
/// Lever's `extract_terminal_arguments`).
#[derive(Debug, Default, Clone, PartialEq)]
pub struct ExecParts {
    pub env_vars: Vec<String>,
    pub executable: String,
    pub arguments: Vec<String>,
}

pub fn exec_parts(command: &str) -> ExecParts {
    let tokens = shlex_split(command).unwrap_or_else(|| command.split_whitespace().map(String::from).collect());
    let mut r = ExecParts::default();
    for t in tokens {
        if !r.executable.is_empty() {
            r.arguments.push(t);
        } else if t == "env" {
            continue;
        } else if t.contains('=') && !t.starts_with('/') && !t.starts_with('-') {
            r.env_vars.push(t);
        } else if !t.starts_with('-') {
            r.executable = t;
        } else {
            r.arguments.push(t);
        }
    }
    r
}

// ------------------------------------------------------------------ pyxdg

/// The languages pyxdg matches `Key[lang]` against, from `$LANGUAGE`,
/// `$LC_ALL`, `$LC_MESSAGES` or `$LANG` (first set wins).
pub fn locale_langs() -> Vec<String> {
    let val = ["LANGUAGE", "LC_ALL", "LC_MESSAGES", "LANG"]
        .iter()
        .find_map(|v| std::env::var(v).ok().filter(|s| !s.is_empty()))
        .unwrap_or_default();
    let mut out: Vec<String> = Vec::new();
    for lang in val.split(':').filter(|l| !l.is_empty()) {
        for l in expand_lang(lang) {
            if !out.contains(&l) {
                out.push(l);
            }
        }
    }
    out
}

fn expand_lang(locale: &str) -> Vec<String> {
    let (rest, modifier) = match locale.find('@') {
        Some(i) => (&locale[..i], &locale[i..]),
        None => (locale, ""),
    };
    let rest = rest.split('.').next().unwrap_or(rest);
    let (language, territory) = match rest.find('_') {
        Some(i) => (&rest[..i], &rest[i..]),
        None => (rest, ""),
    };
    let mut v = Vec::new();
    if !territory.is_empty() && !modifier.is_empty() {
        v.push(format!("{language}{territory}{modifier}"));
    }
    if !territory.is_empty() {
        v.push(format!("{language}{territory}"));
    }
    if !modifier.is_empty() {
        v.push(format!("{language}{modifier}"));
    }
    v.push(language.to_string());
    v
}

/// A desktop file as pyxdg reads it: trimmed keys and values, the main
/// group being `[Desktop Entry]` (or `[KDE Desktop Entry]`).
#[derive(Debug, Default, Clone)]
pub struct XdgEntry {
    main: HashMap<String, String>,
}

impl XdgEntry {
    pub fn parse(text: &str) -> Option<XdgEntry> {
        let mut groups: HashMap<String, HashMap<String, String>> = HashMap::new();
        let mut current: Option<String> = None;
        for line in text.lines() {
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            if line.starts_with('[') {
                let g = line.trim_start_matches('[').trim_end_matches(']').to_string();
                groups.insert(g.clone(), HashMap::new());
                current = Some(g);
                continue;
            }
            let (Some(g), Some((k, v))) = (&current, line.split_once('=')) else { continue };
            groups.get_mut(g).unwrap().insert(k.trim().to_string(), v.trim().to_string());
        }
        let main = groups.remove("Desktop Entry").or_else(|| groups.remove("KDE Desktop Entry"))?;
        Some(XdgEntry { main })
    }

    /// `get(key)`: the value, or "" when missing.
    pub fn get(&self, key: &str) -> String {
        self.main.get(key).cloned().unwrap_or_default()
    }

    /// `get(key, locale=True)`: `Key[lang]` for the first matching
    /// language, when the untranslated key exists.
    pub fn get_localized(&self, key: &str) -> String {
        if !self.main.contains_key(key) {
            return String::new();
        }
        for lang in locale_langs() {
            if let Some(v) = self.main.get(&format!("{key}[{lang}]")) {
                return v.clone();
            }
        }
        self.get(key)
    }

    pub fn name(&self) -> String {
        self.get_localized("Name")
    }

    pub fn icon(&self) -> String {
        self.get_localized("Icon")
    }

    pub fn comment(&self) -> String {
        self.get_localized("Comment")
    }

    pub fn exec(&self) -> String {
        self.get("Exec")
    }

    pub fn try_exec(&self) -> String {
        self.get("TryExec")
    }

    pub fn terminal(&self) -> bool {
        matches!(self.get("Terminal").as_str(), "true" | "True")
    }

    pub fn categories(&self) -> Vec<String> {
        self.get("Categories").split(';').filter(|s| !s.is_empty()).map(String::from).collect()
    }
}

// ------------------------------------------------------ desktop-entry-lib

/// An ordered key/value list with Python dict semantics (assigning an
/// existing key keeps its position).
#[derive(Debug, Default, Clone, PartialEq)]
pub struct OrderedMap(pub Vec<(String, String)>);

impl OrderedMap {
    pub fn get(&self, k: &str) -> Option<&str> {
        self.0.iter().find(|(key, _)| key == k).map(|(_, v)| v.as_str())
    }

    pub fn set(&mut self, k: &str, v: &str) {
        match self.0.iter_mut().find(|(key, _)| key == k) {
            Some(e) => e.1 = v.to_string(),
            None => self.0.push((k.to_string(), v.to_string())),
        }
    }
}

/// A translatable string key (`Name`, `Name[de]`, ...).
#[derive(Debug, Default, Clone, PartialEq)]
pub struct TKey {
    pub default: String,
    pub translations: OrderedMap,
}

impl TKey {
    fn load(section: &OrderedMap, search: &str) -> TKey {
        let mut t = TKey::default();
        for (k, v) in &section.0 {
            if !k.starts_with(search) {
                continue;
            }
            if k == search {
                t.default = v.clone();
            } else if let Some(lang) = bracket_lang(k) {
                t.translations.set(lang, v);
            }
        }
        t
    }

    fn text(&self, key: &str) -> String {
        if self.default.is_empty() {
            return String::new();
        }
        let mut s = format!("{key}={}\n", self.default);
        for (l, v) in &self.translations.0 {
            s.push_str(&format!("{key}[{l}]={v}\n"));
        }
        s
    }
}

/// `(?<=\[).+(?=\]$)`: the text between the first `[` and a final `]`.
fn bracket_lang(key: &str) -> Option<&str> {
    let body = key.strip_suffix(']')?;
    let open = body.find('[')?;
    let lang = &body[open + 1..];
    (!lang.is_empty()).then_some(lang)
}

/// A translatable list key (`Keywords`).
#[derive(Debug, Default, Clone, PartialEq)]
pub struct TListKey {
    pub default: Vec<String>,
    pub translations: Vec<(String, Vec<String>)>,
}

impl TListKey {
    fn load(section: &OrderedMap, search: &str) -> TListKey {
        let mut t = TListKey::default();
        for (k, v) in &section.0 {
            if !k.starts_with(search) {
                continue;
            }
            if k == search {
                t.default = split_list(v);
            } else if let Some(lang) = bracket_lang(k) {
                match t.translations.iter_mut().find(|(l, _)| l == lang) {
                    Some(e) => e.1 = split_list(v),
                    None => t.translations.push((lang.to_string(), split_list(v))),
                }
            }
        }
        t
    }

    fn text(&self, key: &str) -> String {
        if self.default.is_empty() {
            return String::new();
        }
        let mut s = format!("{key}={};\n", self.default.join(";"));
        for (l, v) in &self.translations {
            s.push_str(&format!("{key}[{l}]={};\n", v.join(";")));
        }
        s
    }
}

fn split_list(v: &str) -> Vec<String> {
    v.strip_suffix(';').unwrap_or(v).split(';').map(String::from).collect()
}

fn to_bool(v: Option<&str>) -> Option<bool> {
    match v?.to_lowercase().as_str() {
        "true" => Some(true),
        "false" => Some(false),
        _ => None,
    }
}

fn bool_text(b: bool) -> &'static str {
    if b { "true" } else { "false" }
}

#[derive(Debug, Default, Clone, PartialEq)]
pub struct DesktopAction {
    pub name: TKey,
    pub icon: Option<String>,
    pub exec: Option<String>,
}

/// A desktop entry as desktop-entry-lib models and writes it.
#[derive(Debug, Default, Clone, PartialEq)]
pub struct DesktopFile {
    pub type_: String,
    pub version: Option<String>,
    pub name: TKey,
    pub generic_name: TKey,
    pub no_display: Option<bool>,
    pub comment: TKey,
    pub icon: Option<String>,
    pub hidden: Option<bool>,
    pub only_show_in: Vec<String>,
    pub not_show_in: Vec<String>,
    pub dbus_activatable: Option<bool>,
    pub try_exec: Option<String>,
    pub exec: Option<String>,
    pub path: Option<String>,
    pub terminal: Option<bool>,
    pub mime_type: Vec<String>,
    pub categories: Vec<String>,
    pub implements: Vec<String>,
    pub keywords: TListKey,
    pub startup_notify: Option<bool>,
    pub startup_wm_class: Option<String>,
    pub url: Option<String>,
    pub prefers_non_default_gpu: Option<bool>,
    pub single_main_window: Option<bool>,
    pub actions: Vec<(String, DesktopAction)>,
    /// `X-` keys of the main section, in file order.
    pub custom: OrderedMap,
}

fn parse_sections(text: &str) -> Vec<(String, OrderedMap)> {
    let mut sections: Vec<(String, OrderedMap)> = Vec::new();
    let mut current: Option<usize> = None;
    for line in text.lines() {
        let header = line.trim();
        if header.starts_with('[') && header.ends_with(']') {
            let name = header[1..header.len() - 1].to_string();
            // A repeated section starts over (Python dict assignment).
            match sections.iter().position(|(n, _)| *n == name) {
                Some(i) => {
                    sections[i].1 = OrderedMap::default();
                    current = Some(i);
                }
                None => {
                    sections.push((name, OrderedMap::default()));
                    current = Some(sections.len() - 1);
                }
            }
            continue;
        }
        let Some(i) = current else { continue };
        if line.trim_start().starts_with('#') {
            continue;
        }
        let Some((k, v)) = line.split_once('=') else { continue };
        let key = k.trim();
        // "Key = Value": the space after '=' belongs to the separator.
        let v = if k.ends_with(char::is_whitespace) { v.trim_start() } else { v };
        sections[i].1.set(key, v);
    }
    sections
}

impl DesktopFile {
    /// Parse; None without a `[Desktop Entry]` section.
    pub fn parse(text: &str) -> Option<DesktopFile> {
        let sections = parse_sections(text);
        let main = &sections.iter().find(|(n, _)| n == "Desktop Entry")?.1;
        let s = |k: &str| main.get(k).map(String::from);
        let list = |k: &str| main.get(k).map(split_list).unwrap_or_default();
        let mut d = DesktopFile {
            type_: s("Type").unwrap_or_else(|| "Application".into()),
            version: s("Version"),
            name: TKey::load(main, "Name"),
            generic_name: TKey::load(main, "GenericName"),
            no_display: to_bool(main.get("NoDisplay")),
            comment: TKey::load(main, "Comment"),
            icon: s("Icon"),
            hidden: to_bool(main.get("Hidden")),
            only_show_in: list("OnlyShowIn"),
            not_show_in: list("NotShowIn"),
            dbus_activatable: to_bool(main.get("DBusActivatable")),
            try_exec: s("TryExec"),
            exec: s("Exec"),
            path: s("Path"),
            terminal: to_bool(main.get("Terminal")),
            mime_type: list("MimeType"),
            categories: list("Categories"),
            implements: list("Implements"),
            keywords: TListKey::load(main, "Keywords"),
            startup_notify: to_bool(main.get("StartupNotify")),
            startup_wm_class: s("StartupWMClass"),
            url: s("URL"),
            prefers_non_default_gpu: to_bool(main.get("PrefersNonDefaultGPU")),
            single_main_window: to_bool(main.get("SingleMainWindow")),
            actions: Vec::new(),
            custom: OrderedMap::default(),
        };
        if let Some(ids) = main.get("Actions") {
            for id in split_list(ids) {
                let Some((_, sec)) = sections.iter().find(|(n, _)| *n == format!("Desktop Action {id}")) else {
                    continue;
                };
                let a = DesktopAction {
                    name: TKey::load(sec, "Name"),
                    icon: sec.get("Icon").map(String::from),
                    exec: sec.get("Exec").map(String::from),
                };
                match d.actions.iter_mut().find(|(i, _)| *i == id) {
                    Some(e) => e.1 = a,
                    None => d.actions.push((id, a)),
                }
            }
        }
        for (k, v) in &main.0 {
            if k.starts_with("X-") {
                d.custom.set(k, v);
            }
        }
        Some(d)
    }

    /// desktop-entry-lib's `get_text`.
    pub fn to_text(&self) -> String {
        let mut t = String::from("[Desktop Entry]\n");
        t.push_str(&format!("Type={}\n", self.type_));
        let opt = |t: &mut String, k: &str, v: &Option<String>| {
            if let Some(v) = v {
                t.push_str(&format!("{k}={v}\n"));
            }
        };
        let flag = |t: &mut String, k: &str, v: Option<bool>| {
            if let Some(v) = v {
                t.push_str(&format!("{k}={}\n", bool_text(v)));
            }
        };
        let list = |t: &mut String, k: &str, v: &[String]| {
            if !v.is_empty() {
                t.push_str(&format!("{k}={};\n", v.join(";")));
            }
        };
        opt(&mut t, "Version", &self.version);
        t.push_str(&self.name.text("Name"));
        t.push_str(&self.generic_name.text("GenericName"));
        flag(&mut t, "NoDisplay", self.no_display);
        t.push_str(&self.comment.text("Comment"));
        opt(&mut t, "Icon", &self.icon);
        flag(&mut t, "Hidden", self.hidden);
        list(&mut t, "OnlyShowIn", &self.only_show_in);
        list(&mut t, "NotShowIn", &self.not_show_in);
        flag(&mut t, "DBusActivatable", self.dbus_activatable);
        opt(&mut t, "TryExec", &self.try_exec);
        opt(&mut t, "Exec", &self.exec);
        opt(&mut t, "Path", &self.path);
        flag(&mut t, "Terminal", self.terminal);
        list(&mut t, "MimeType", &self.mime_type);
        list(&mut t, "Categories", &self.categories);
        list(&mut t, "Implements", &self.implements);
        t.push_str(&self.keywords.text("Keywords"));
        flag(&mut t, "StartupNotify", self.startup_notify);
        opt(&mut t, "StartupWMClass", &self.startup_wm_class);
        opt(&mut t, "URL", &self.url);
        flag(&mut t, "PrefersNonDefaultGPU", self.prefers_non_default_gpu);
        flag(&mut t, "SingleMainWindow", self.single_main_window);
        if !self.actions.is_empty() {
            let ids: Vec<&str> = self.actions.iter().map(|(i, _)| i.as_str()).collect();
            t.push_str(&format!("Actions={};\n", ids.join(";")));
        }
        for (k, v) in &self.custom.0 {
            t.push_str(&format!("{k}={v}\n"));
        }
        for (id, a) in &self.actions {
            t.push_str(&format!("\n[Desktop Action {id}]\n"));
            t.push_str(&a.name.text("Name"));
            if let Some(i) = &a.icon {
                t.push_str(&format!("Icon={i}\n"));
            }
            if let Some(e) = &a.exec {
                t.push_str(&format!("Exec={e}"));
            }
            t.push('\n');
        }
        t
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shlex() {
        assert_eq!(shlex_split("a 'b c' \"d \\\" e\" f\\ g").unwrap(), ["a", "b c", "d \" e", "f g"]);
        assert_eq!(shlex_split("\"a\\b\"").unwrap(), ["a\\b"]);
        assert_eq!(shlex_split("'' x").unwrap(), ["", "x"]);
        assert!(shlex_split("'open").is_none());
        assert_eq!(shlex_quote("%U"), "%U");
        assert_eq!(shlex_quote("a b"), "'a b'");
        assert_eq!(shlex_quote("it's"), "'it'\"'\"'s'");
    }

    #[test]
    fn exec_split() {
        let p = exec_parts("env A=1 B=2 /x/app.appimage --flag k=v %U");
        assert_eq!(p.env_vars, ["A=1", "B=2"]);
        assert_eq!(p.executable, "/x/app.appimage");
        assert_eq!(p.arguments, ["--flag", "k=v", "%U"]);
    }

    #[test]
    fn langs() {
        assert_eq!(expand_lang("de_DE.UTF-8@euro"), ["de_DE@euro", "de_DE", "de@euro", "de"]);
        assert_eq!(expand_lang("C.UTF-8"), ["C"]);
    }

    #[test]
    fn rewrite_matches_library() {
        let src = "[Desktop Entry]\nName=Foo\nName[de]=Fu\nExec=AppRun %U\nIcon=foo\nTerminal=False\nX-AppImage-Version=1.0\nCategories=Utility\nActions=new;gone;\n\n[Desktop Action new]\nName=New\nExec=AppRun --new\n";
        let d = DesktopFile::parse(src).unwrap();
        assert_eq!(
            d.to_text(),
            "[Desktop Entry]\nType=Application\nName=Foo\nName[de]=Fu\nIcon=foo\nExec=AppRun %U\nTerminal=false\nCategories=Utility;\nActions=new;\nX-AppImage-Version=1.0\n\n[Desktop Action new]\nName=New\nExec=AppRun --new\n"
        );
        let spaced = DesktopFile::parse("[Desktop Entry]\nName = Foo\n").unwrap();
        assert_eq!(spaced.name.default, "Foo");
    }
}
