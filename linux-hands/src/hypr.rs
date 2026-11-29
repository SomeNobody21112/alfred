//! Hyprland window and workspace control through `hyprctl`.
//!
//! Hyprland 0.56+ with a Lua config takes Lua expressions over `hyprctl
//! dispatch` (`hl.dsp.focus({ window = 'address:0x…' })`). Two rules follow:
//!
//! * Nothing a model or a person said is ever spliced into that Lua. Only a
//!   window address read back from `hyprctl clients -j` (checked to be hex) and
//!   integers go in, so a window title cannot become code.
//! * Success is the reply `ok`. A missing window prints a *warning* and still
//!   exits 0, so the exit status alone would report a failure as done.

use std::time::Duration;

use anyhow::{Result, anyhow, bail};
use serde::Deserialize;

use crate::runner::Runner;

const TIMEOUT: Duration = Duration::from_secs(5);

#[derive(Debug, Clone, Deserialize, PartialEq, Eq)]
pub struct Workspace {
    /// Hyprland 0.57 gives special (hidden) workspaces no id; 0 here, as real ones start at 1.
    #[serde(default)]
    pub id: i64,
    #[serde(default)]
    pub name: String,
}

#[derive(Debug, Clone, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct Client {
    pub address: String,
    #[serde(default)]
    pub class: String,
    #[serde(default)]
    pub title: String,
    pub workspace: Workspace,
    #[serde(default, rename = "focusHistoryID")]
    pub focus_history_id: i64,
    #[serde(default)]
    pub mapped: Option<bool>,
}

impl Client {
    /// The class without a reverse-DNS prefix: `com.microsoft.VSCode` → `VSCode`.
    #[must_use]
    pub fn short_class(&self) -> &str {
        self.class.rsplit('.').next().unwrap_or(&self.class)
    }

    #[must_use]
    pub fn describe(&self) -> String {
        format!(
            "{} — {} (workspace {})",
            self.short_class(),
            self.title,
            self.workspace.name
        )
    }
}

/// A Hyprland window address is `0x` followed by hex digits; anything else is refused
/// before it can reach a Lua expression.
#[must_use]
pub fn valid_address(a: &str) -> bool {
    a.strip_prefix("0x")
        .is_some_and(|h| !h.is_empty() && h.len() <= 16 && h.chars().all(|c| c.is_ascii_hexdigit()))
}

/// Parse `hyprctl clients -j`, keeping only real mapped windows on real workspaces.
pub fn parse_clients(json: &str) -> Result<Vec<Client>> {
    let mut clients: Vec<Client> =
        serde_json::from_str(json).map_err(|e| anyhow!("unexpected hyprctl output: {e}"))?;
    clients
        .retain(|c| c.mapped != Some(false) && c.workspace.id != -1 && valid_address(&c.address));
    clients.sort_by_key(|c| c.focus_history_id);
    Ok(clients)
}

fn norm(s: &str) -> String {
    s.to_lowercase()
        .chars()
        .filter(|c| c.is_alphanumeric())
        .collect()
}

/// Whether a window class belongs to an app named `app` (its name and/or desktop
/// id): any 4+ letter word of it inside the class. "Spotify (adblock)
/// spotify-adblock" owns class "Spotify"; a browser does not.
#[must_use]
pub fn class_is(class: &str, app: &str) -> bool {
    let class = class.to_lowercase();
    app.to_lowercase()
        .split(|c: char| !c.is_alphanumeric())
        .any(|w| w.len() >= 4 && class.contains(w))
}

/// The window a spoken name refers to: class first (exact, then contained),
/// then title. Among equals, the most recently focused wins.
#[must_use]
pub fn find<'a>(query: &str, clients: &'a [Client]) -> Option<&'a Client> {
    let q = norm(query);
    if q.is_empty() {
        return None;
    }
    let rank = |c: &Client| {
        let (class, short, title) = (norm(&c.class), norm(c.short_class()), norm(&c.title));
        if short == q || class == q {
            Some(0)
        } else if class.contains(&q) {
            Some(1)
        } else if title.contains(&q) {
            Some(2)
        } else {
            None
        }
    };
    // `clients` is sorted by focus history, so min_by_key keeps the most recent on ties.
    clients
        .iter()
        .filter_map(|c| rank(c).map(|r| (r, c)))
        .min_by_key(|(r, _)| *r)
        .map(|(_, c)| c)
}

/// What people say for an app vs. its window class: "my browser" is Brave, and
/// speech-to-text hears "Brave" as "break".
#[must_use]
pub fn spoken_alias(name: &str) -> &str {
    match norm(name).as_str() {
        "browser" | "mybrowser" | "webbrowser" | "thebrowser" | "break" | "brave"
        | "bravebrowser" => "brave",
        "terminal" | "theterminal" => "kitty",
        "music" | "mymusic" => "spotify",
        "vscode" | "code" | "visualstudiocode" => "code",
        _ => name,
    }
}

/// The focused workspace's id.
pub async fn active_workspace(r: &Runner) -> Result<i64> {
    let out = r
        .run("hyprctl", &["activeworkspace", "-j"], TIMEOUT)
        .await?;
    if !out.success {
        bail!("hyprctl failed: {}", out.reason());
    }
    let v: serde_json::Value =
        serde_json::from_str(&out.stdout).map_err(|e| anyhow!("unexpected hyprctl output: {e}"))?;
    v["id"]
        .as_i64()
        .ok_or_else(|| anyhow!("hyprctl gave no workspace id"))
}

pub async fn clients(r: &Runner) -> Result<Vec<Client>> {
    let out = r.run("hyprctl", &["clients", "-j"], TIMEOUT).await?;
    if !out.success {
        bail!("hyprctl failed: {}", out.reason());
    }
    parse_clients(&out.stdout)
}

/// Run one Lua dispatcher expression and insist on Hyprland's `ok`.
pub async fn dispatch(r: &Runner, expr: &str) -> Result<()> {
    let out = r.run("hyprctl", &["dispatch", expr], TIMEOUT).await?;
    let reply = out.stdout.trim();
    if out.success && reply == "ok" {
        Ok(())
    } else {
        Err(anyhow!(
            "Hyprland refused: {}",
            if reply.is_empty() {
                out.reason()
            } else {
                reply.to_owned()
            }
        ))
    }
}

/// Where "in the background" windows go; Hyprland keeps it off screen.
pub const HIDDEN_WORKSPACE: &str = "special:background";

/// The window actions a person can ask for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WindowAction {
    Focus,
    Close,
    Fullscreen,
    Float,
    MoveTo(u32),
    /// Onto a hidden (special) workspace: the app keeps running, out of sight.
    Hide,
}

/// Build the Lua for an action on a window. The address must be valid.
pub fn window_expr(action: WindowAction, address: &str) -> Result<String> {
    if !valid_address(address) {
        bail!("refusing malformed window address");
    }
    let w = format!("window = 'address:{address}'");
    Ok(match action {
        WindowAction::Focus => format!("hl.dsp.focus({{ {w} }})"),
        WindowAction::Close => format!("hl.dsp.window.close({{ {w} }})"),
        WindowAction::Fullscreen => {
            format!("hl.dsp.window.fullscreen({{ {w}, mode = 'fullscreen', action = 'toggle' }})")
        }
        WindowAction::Float => format!("hl.dsp.window.float({{ {w}, action = 'toggle' }})"),
        WindowAction::MoveTo(ws) => {
            format!("hl.dsp.window.move({{ {w}, workspace = '{ws}', follow = false }})")
        }
        WindowAction::Hide => {
            format!(
                "hl.dsp.window.move({{ {w}, workspace = '{HIDDEN_WORKSPACE}', follow = false }})"
            )
        }
    })
}

#[must_use]
pub fn workspace_expr(n: u32) -> String {
    format!("hl.dsp.focus({{ workspace = '{n}' }})")
}

pub const LOGOUT_EXPR: &str = "hl.dsp.exit()";

#[cfg(test)]
mod tests {
    use super::*;

    // Trimmed from real `hyprctl clients -j` output on Hyprland 0.57.2.
    const CLIENTS: &str = r#"[
      {"address":"0x559f41296050","mapped":true,"class":"com.microsoft.VSCode","title":"Welcome - Visual Studio Code","initialClass":"com.microsoft.VSCode","pid":83368,"workspace":{"id":1,"name":"1"},"focusHistoryID":1,"floating":false,"fullscreen":0},
      {"address":"0x559f41a24b20","mapped":true,"class":"brave-browser","title":"YouTube - Brave","workspace":{"id":2,"name":"2"},"focusHistoryID":0},
      {"address":"0x559f41000001","mapped":true,"class":"kitty","title":"code ~/Projects","workspace":{"id":3,"name":"3"},"focusHistoryID":2},
      {"address":"0x559f41000002","mapped":false,"class":"ghost","title":"hidden","workspace":{"id":1,"name":"1"},"focusHistoryID":3},
      {"address":"0x559f41000003","mapped":true,"class":"scratch","title":"x","workspace":{"id":-1,"name":"special"},"focusHistoryID":4}
    ]"#;

    #[test]
    fn parses_and_orders_by_recent_focus() {
        let c = parse_clients(CLIENTS).unwrap();
        assert_eq!(
            c.len(),
            3,
            "unmapped and invalid-workspace windows are dropped"
        );
        assert_eq!(c[0].class, "brave-browser");
        assert_eq!(
            c[1].describe(),
            "VSCode — Welcome - Visual Studio Code (workspace 1)"
        );
        assert!(parse_clients("not json").is_err());
    }

    #[test]
    fn finds_windows_by_spoken_name() {
        let c = parse_clients(CLIENTS).unwrap();
        assert_eq!(find("vscode", &c).unwrap().class, "com.microsoft.VSCode");
        assert_eq!(find("brave", &c).unwrap().class, "brave-browser");
        assert_eq!(find("Kitty", &c).unwrap().class, "kitty");
        assert_eq!(
            find("youtube", &c).unwrap().class,
            "brave-browser",
            "falls back to the title"
        );
        assert_eq!(
            find("code", &c).unwrap().class,
            "com.microsoft.VSCode",
            "class beats a title mention"
        );
        assert!(find("spotify", &c).is_none());
        assert!(find("", &c).is_none());
    }

    #[test]
    fn lua_expressions_match_hyprland_057_syntax() {
        let a = "0x559f41296050";
        assert_eq!(
            window_expr(WindowAction::Focus, a).unwrap(),
            "hl.dsp.focus({ window = 'address:0x559f41296050' })"
        );
        assert_eq!(
            window_expr(WindowAction::Close, a).unwrap(),
            "hl.dsp.window.close({ window = 'address:0x559f41296050' })"
        );
        assert_eq!(
            window_expr(WindowAction::MoveTo(4), a).unwrap(),
            "hl.dsp.window.move({ window = 'address:0x559f41296050', workspace = '4', follow = false })"
        );
        assert_eq!(
            window_expr(WindowAction::Hide, a).unwrap(),
            "hl.dsp.window.move({ window = 'address:0x559f41296050', workspace = 'special:background', follow = false })"
        );
        assert_eq!(workspace_expr(2), "hl.dsp.focus({ workspace = '2' })");
    }

    #[test]
    fn spoken_aliases_map_to_window_classes() {
        assert_eq!(spoken_alias("my browser"), "brave");
        assert_eq!(spoken_alias("Break"), "brave");
        assert_eq!(spoken_alias("Spotify"), "Spotify");
        let c = parse_clients(CLIENTS).unwrap();
        assert!(find(spoken_alias("the browser"), &c).is_some_and(|w| w.class.contains("brave")));
    }

    #[test]
    fn class_is_matches_the_app_not_lookalikes() {
        assert!(class_is("Spotify", "spotify"));
        assert!(class_is("Spotify", "Spotify (adblock) spotify-adblock"));
        assert!(class_is("org.gnome.Nautilus", "Files org.gnome.Nautilus"));
        assert!(!class_is("brave-browser", "spotify"));
        assert!(!class_is("kitty", "vlc")); // words under 4 letters never match
        assert!(!class_is("", "spotify"));
    }

    #[test]
    fn injection_through_the_address_is_impossible() {
        assert!(valid_address("0xabc123"));
        assert!(!valid_address("0x"));
        assert!(!valid_address("abc"));
        assert!(!valid_address("0x1' }) os.execute('rm -rf ~') --"));
        assert!(window_expr(WindowAction::Close, "0x1'); hl.dsp.exit() --").is_err());
    }

    #[test]
    fn a_window_on_a_special_workspace_has_no_id_and_still_parses() {
        // Real Hyprland 0.57.2 output for Spotify that Alfred hid; one such window used to fail the whole list.
        let json = r#"[{"address":"0x557b7d29ae30","mapped":true,"workspace":{"address":"special:background","type":"special","name":"special:background"},"class":"Spotify","title":"Spotify Free","focusHistoryID":3},
                       {"address":"0x557b7d53c700","mapped":true,"workspace":{"id":1,"name":"1"},"class":"brave-browser","title":"x","focusHistoryID":0}]"#;
        let c = parse_clients(json).unwrap();
        assert_eq!(c.len(), 2);
        assert_eq!(c[0].class, "brave-browser");
        assert_eq!(
            (c[1].workspace.id, c[1].workspace.name.as_str()),
            (0, HIDDEN_WORKSPACE)
        );
    }

    #[tokio::test]
    async fn dispatch_treats_warnings_as_failure() {
        use crate::runner::{Fake, Output};
        use std::sync::Arc;
        let fake = Arc::new(Fake::default());
        let r = Runner::Fake(fake.clone());
        fake.respond("hyprctl dispatch", Output::ok("ok\n"));
        dispatch(&r, "hl.dsp.focus({ workspace = '1' })")
            .await
            .unwrap();
        fake.respond(
            "hyprctl dispatch",
            Output::ok("warning: =[C]:-1: hl.focus: window not found"),
        );
        let err = dispatch(&r, "hl.dsp.focus({ window = 'address:0x1' })")
            .await
            .unwrap_err();
        assert!(err.to_string().contains("window not found"), "{err}");
    }
}
