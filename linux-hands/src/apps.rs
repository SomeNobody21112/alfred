//! Finding installed applications by the name a person says.
//!
//! Reads freedesktop `.desktop` entries from the XDG data directories, in
//! precedence order, so "open firefox", "open the browser" and "open files"
//! all resolve to something launchable with `gtk-launch`.

use std::collections::HashSet;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct App {
    /// Desktop file ID without the `.desktop` suffix (what `gtk-launch` takes).
    pub id: String,
    pub name: String,
    pub generic_name: Option<String>,
    pub keywords: Vec<String>,
    /// Basename of the program in `Exec=`, e.g. `code` or `firefox`.
    pub program: Option<String>,
}

/// Parse one desktop entry. Returns `None` for anything a person should not
/// be offered: non-applications, `NoDisplay`, `Hidden`, or entries with no name.
#[must_use]
pub fn parse_desktop(id: &str, text: &str) -> Option<App> {
    let mut in_main = false;
    let (mut name, mut generic, mut keywords, mut exec, mut kind) =
        (None, None, Vec::new(), None, None);
    for raw in text.lines() {
        let line = raw.trim();
        if line.starts_with('[') {
            in_main = line == "[Desktop Entry]";
            continue;
        }
        if !in_main || line.starts_with('#') {
            continue;
        }
        let Some((k, v)) = line.split_once('=') else {
            continue;
        };
        let (k, v) = (k.trim(), v.trim());
        match k {
            "Type" => kind = Some(v.to_owned()),
            "Name" => name = Some(v.to_owned()),
            "GenericName" => generic = Some(v.to_owned()),
            "Keywords" => {
                keywords = v
                    .split(';')
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_lowercase)
                    .collect()
            }
            "Exec" => exec = Some(v.to_owned()),
            "NoDisplay" | "Hidden" if v.eq_ignore_ascii_case("true") => return None,
            _ => {}
        }
    }
    if kind.as_deref() != Some("Application") {
        return None;
    }
    let program = exec.as_deref().and_then(exec_program);
    Some(App {
        id: id.to_owned(),
        name: name?,
        generic_name: generic,
        keywords,
        program,
    })
}

/// The program basename from an `Exec=` line, skipping `env VAR=x` wrappers.
fn exec_program(exec: &str) -> Option<String> {
    let mut words = exec.split_whitespace().map(|w| w.trim_matches('"'));
    let mut first = words.next()?;
    if Path::new(first).file_name().is_some_and(|f| f == "env") {
        first = words.find(|w| !w.contains('=') && !w.starts_with('-'))?;
    }
    Path::new(first)
        .file_name()
        .map(|f| f.to_string_lossy().into_owned())
}

/// Lowercase and turn punctuation into spaces, so "VS-Code" matches "vs code".
fn norm(s: &str) -> String {
    s.to_lowercase()
        .chars()
        .map(|c| if c.is_alphanumeric() { c } else { ' ' })
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

/// How well `query` names `app`; higher is better, `None` is no match.
#[must_use]
pub fn score(query: &str, app: &App) -> Option<u32> {
    let q = norm(query);
    if q.is_empty() {
        return None;
    }
    let name = norm(&app.name);
    let id_tail = norm(app.id.rsplit('.').next().unwrap_or(&app.id));
    let program = app.program.as_deref().map(norm);
    let generic = app.generic_name.as_deref().map(norm);
    let words = |s: &str| s.split(' ').any(|w| w == q);
    // Speech-to-text splits brand names ("vs code", "libre office"), so also
    // compare with the spaces taken out.
    let compact = |s: &str| s.replace(' ', "");
    let qc = compact(&q);
    let compact_hit = compact(&name) == qc
        || compact(&id_tail) == qc
        || app.keywords.iter().any(|k| compact(&norm(k)) == qc);
    let best = [
        (name == q).then_some(100),
        (id_tail == q || norm(&app.id) == q).then_some(95),
        (program.as_deref() == Some(q.as_str())).then_some(90),
        compact_hit.then_some(85),
        name.starts_with(&q).then_some(80),
        words(&name).then_some(75),
        (generic.as_deref() == Some(q.as_str())).then_some(70),
        generic
            .as_deref()
            .is_some_and(|g| g.contains(&q))
            .then_some(60),
        app.keywords.iter().any(|k| norm(k) == q).then_some(55),
        name.contains(&q).then_some(40),
        app.keywords
            .iter()
            .any(|k| norm(k).contains(&q))
            .then_some(30),
    ];
    best.into_iter().flatten().max()
}

/// The best match for `query`; ties go to the shorter (more specific) name.
#[must_use]
pub fn best_match<'a>(query: &str, apps: &'a [App]) -> Option<&'a App> {
    apps.iter()
        .filter_map(|a| score(query, a).map(|s| (s, a)))
        .max_by(|(sa, a), (sb, b)| sa.cmp(sb).then(b.name.len().cmp(&a.name.len())))
        .map(|(_, a)| a)
}

/// XDG application directories, highest precedence first.
#[must_use]
pub fn application_dirs() -> Vec<PathBuf> {
    let home = std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_default();
    let data_home =
        std::env::var_os("XDG_DATA_HOME").map_or_else(|| home.join(".local/share"), PathBuf::from);
    let data_dirs = std::env::var("XDG_DATA_DIRS")
        .ok()
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "/usr/local/share:/usr/share".into());
    std::iter::once(data_home)
        .chain(
            data_dirs
                .split(':')
                .filter(|s| !s.is_empty())
                .map(PathBuf::from),
        )
        .map(|d| d.join("applications"))
        .collect()
}

/// Every launchable app. An ID found in an earlier directory hides later ones,
/// which is how a user's own `~/.local/share/applications` override works.
#[must_use]
pub fn installed(dirs: &[PathBuf]) -> Vec<App> {
    let mut seen = HashSet::new();
    let mut apps = Vec::new();
    for dir in dirs {
        let mut files = Vec::new();
        collect(dir, dir, &mut files);
        for (id, path) in files {
            if !seen.insert(id.clone()) {
                continue;
            }
            if let Ok(text) = std::fs::read_to_string(&path)
                && let Some(app) = parse_desktop(&id, &text)
            {
                apps.push(app);
            }
        }
    }
    apps
}

/// Desktop file IDs are the path below the applications dir with `/` → `-`.
fn collect(root: &Path, dir: &Path, out: &mut Vec<(String, PathBuf)>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for e in entries.flatten() {
        let p = e.path();
        if p.is_dir() {
            collect(root, &p, out);
        } else if p.extension().is_some_and(|x| x == "desktop")
            && let Ok(rel) = p.strip_prefix(root)
        {
            let id = rel
                .to_string_lossy()
                .trim_end_matches(".desktop")
                .replace('/', "-");
            out.push((id, p));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn app(id: &str, name: &str, generic: Option<&str>, kw: &[&str], program: &str) -> App {
        App {
            id: id.into(),
            name: name.into(),
            generic_name: generic.map(Into::into),
            keywords: kw.iter().map(|s| (*s).to_owned()).collect(),
            program: Some(program.into()),
        }
    }

    #[test]
    fn parses_a_real_style_entry_and_skips_hidden_ones() {
        let text = "[Desktop Entry]\nType=Application\nName=Visual Studio Code\nName[de]=Code\nGenericName=Text Editor\nExec=/usr/bin/code %F\nKeywords=vscode;editor;\n[Desktop Action new-window]\nName=New Window\nExec=code --new-window\n";
        let a = parse_desktop("code", text).unwrap();
        assert_eq!(
            a.name, "Visual Studio Code",
            "localized Name[de] and action Name must not win"
        );
        assert_eq!(a.program.as_deref(), Some("code"));
        assert_eq!(a.keywords, vec!["vscode", "editor"]);
        assert!(
            parse_desktop(
                "x",
                "[Desktop Entry]\nType=Application\nName=X\nNoDisplay=true\n"
            )
            .is_none()
        );
        assert!(parse_desktop("x", "[Desktop Entry]\nType=Link\nName=X\n").is_none());
        assert!(parse_desktop("x", "[Desktop Entry]\nType=Application\n").is_none());
    }

    #[test]
    fn exec_program_skips_env_wrappers() {
        assert_eq!(
            exec_program("env GDK_BACKEND=x11 /opt/app/bin/thing --flag").as_deref(),
            Some("thing")
        );
        assert_eq!(exec_program("\"/usr/bin/my app\"").as_deref(), Some("my"));
        assert_eq!(exec_program("").as_deref(), None);
    }

    #[test]
    fn spoken_names_resolve_sensibly() {
        let apps = vec![
            app(
                "org.mozilla.firefox",
                "Firefox",
                Some("Web Browser"),
                &["internet", "www"],
                "firefox",
            ),
            app(
                "brave-browser",
                "Brave Web Browser",
                Some("Web Browser"),
                &[],
                "brave",
            ),
            app(
                "code",
                "Visual Studio Code",
                Some("Text Editor"),
                &["vscode"],
                "code",
            ),
            app(
                "org.gnome.Nautilus",
                "Files",
                Some("File Manager"),
                &["folder", "explorer"],
                "nautilus",
            ),
            app(
                "kitty",
                "kitty",
                Some("Terminal emulator"),
                &["shell", "prompt"],
                "kitty",
            ),
            app(
                "org.kde.dolphin",
                "Dolphin",
                Some("File Manager"),
                &[],
                "dolphin",
            ),
        ];
        let pick = |q| best_match(q, &apps).map(|a| a.id.as_str());
        assert_eq!(pick("firefox"), Some("org.mozilla.firefox"));
        assert_eq!(pick("Brave"), Some("brave-browser"));
        assert_eq!(pick("vs code"), Some("code"));
        assert_eq!(pick("vscode"), Some("code"));
        assert_eq!(pick("code"), Some("code"));
        assert_eq!(pick("files"), Some("org.gnome.Nautilus"));
        assert_eq!(pick("terminal"), Some("kitty"));
        assert_eq!(pick("dolphin"), Some("org.kde.dolphin"));
        assert_eq!(pick("explorer"), Some("org.gnome.Nautilus"));
        assert_eq!(pick("spreadsheet"), None);
        assert_eq!(pick("  "), None);
    }

    #[test]
    fn earlier_directories_override_later_ones() {
        let base = std::env::temp_dir().join(format!("linux-hands-apps-{}", std::process::id()));
        let (user, system) = (base.join("user"), base.join("system"));
        std::fs::create_dir_all(user.join("sub")).unwrap();
        std::fs::create_dir_all(&system).unwrap();
        std::fs::write(
            user.join("foo.desktop"),
            "[Desktop Entry]\nType=Application\nName=Mine\nExec=foo\n",
        )
        .unwrap();
        std::fs::write(
            system.join("foo.desktop"),
            "[Desktop Entry]\nType=Application\nName=Theirs\nExec=foo\n",
        )
        .unwrap();
        std::fs::write(
            user.join("sub/bar.desktop"),
            "[Desktop Entry]\nType=Application\nName=Bar\nExec=bar\n",
        )
        .unwrap();
        let apps = installed(&[user, system]);
        std::fs::remove_dir_all(&base).unwrap();
        let names: Vec<_> = apps
            .iter()
            .map(|a| (a.id.as_str(), a.name.as_str()))
            .collect();
        assert!(names.contains(&("foo", "Mine")));
        assert!(!names.contains(&("foo", "Theirs")));
        assert!(names.contains(&("sub-bar", "Bar")), "{names:?}");
    }
}
