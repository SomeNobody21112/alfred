//! Browser tabs through the Alfred Browser extension (`browser/` in the repo).
//! Its native host listens on a Unix socket; one JSON line each way per call.

use std::path::PathBuf;
use std::time::Duration;

use anyhow::{Context, Result, anyhow, bail};
use serde::Deserialize;
use serde_json::Value;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::UnixStream;

const TIMEOUT: Duration = Duration::from_secs(16);

#[derive(Debug, Clone, Deserialize)]
pub struct Tab {
    pub id: i64,
    pub index: u32,
    pub window: i64,
    #[serde(default)]
    pub focused_window: bool,
    #[serde(default)]
    pub active: bool,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub url: String,
    #[serde(default)]
    pub audible: bool,
    #[serde(default)]
    pub cam: bool,
    #[serde(default)]
    pub mic: bool,
}

impl Tab {
    /// A speakable name: "Instagram • Messages", without the unread counter.
    #[must_use]
    pub fn name(&self) -> String {
        let t = self.title.trim();
        let t = match t.strip_prefix('(').and_then(|r| r.split_once(") ")) {
            Some((n, rest)) if n.chars().all(|c| c.is_ascii_digit()) => rest,
            _ => t,
        };
        let t = if t.is_empty() { self.url.as_str() } else { t };
        let short: String = t.chars().take(50).collect();
        if short.is_empty() { "a blank tab".into() } else { short }
    }
}

fn socket() -> PathBuf {
    std::env::var_os("XDG_RUNTIME_DIR")
        .filter(|d| !d.is_empty())
        .map_or_else(|| PathBuf::from("/tmp"), PathBuf::from)
        .join("alfred-browser.sock")
}

/// One request to the extension. Fails with its error message if it sent one.
pub async fn call(req: &Value) -> Result<Value> {
    let talk = async {
        let mut s = UnixStream::connect(socket()).await.map_err(|_| {
            anyhow!("The Alfred Browser extension is not connected: is Brave open with it loaded?")
        })?;
        s.write_all(format!("{req}\n").as_bytes()).await?;
        let mut line = String::new();
        BufReader::new(s).read_line(&mut line).await?;
        Ok::<_, anyhow::Error>(line)
    };
    let line = tokio::time::timeout(TIMEOUT, talk)
        .await
        .map_err(|_| anyhow!("The browser did not answer in time."))??;
    let v: Value = serde_json::from_str(&line).context("bad reply from the browser")?;
    if let Some(e) = v.get("error").and_then(Value::as_str) {
        bail!("The browser said: {e}");
    }
    Ok(v)
}

/// Instagram is off limits (sir's orders). The extension hides it, and private windows, too;
/// this also holds while an older copy of the extension is still loaded.
fn off_limits(url: &str) -> bool {
    let host = url.split_once("://").map_or("", |(_, rest)| rest.split(['/', '?', '#', ':']).next().unwrap_or(""));
    let host = host.to_ascii_lowercase();
    host == "instagram.com" || host.ends_with(".instagram.com")
}

/// Every tab Alfred may see. All actions pick their tab from this list.
pub async fn tabs() -> Result<Vec<Tab>> {
    let v = call(&serde_json::json!({"op": "tabs"})).await?;
    let mut tabs: Vec<Tab> = serde_json::from_value(v["tabs"].clone())?;
    tabs.retain(|t| !off_limits(&t.url));
    Ok(tabs)
}

/// Tabs of the focused window in strip order (all windows if none is focused).
fn strip(tabs: &[Tab]) -> Vec<&Tab> {
    let mut v: Vec<&Tab> = tabs.iter().filter(|t| t.focused_window).collect();
    if v.is_empty() {
        v = tabs.iter().collect();
    }
    v.sort_by_key(|t| (t.window, t.index));
    v
}

const ORDINALS: [&str; 10] = [
    "first", "second", "third", "fourth", "fifth", "sixth", "seventh", "eighth", "ninth", "tenth",
];

fn position(w: &str) -> Option<usize> {
    if let Some(i) = ORDINALS.iter().position(|o| *o == w) {
        return Some(i);
    }
    let digits = w.trim_end_matches(|c: char| c.is_ascii_alphabetic());
    digits.parse::<usize>().ok().filter(|n| *n > 0).map(|n| n - 1)
}

/// Which tab sir means: "current", "first", "last", "3", "second last",
/// "instagram", "the tab using my camera", "the one playing music".
pub fn resolve<'a>(which: &str, tabs: &'a [Tab]) -> Result<&'a Tab> {
    let strip = strip(tabs);
    if strip.is_empty() {
        bail!("No tabs are open.");
    }
    let lower = which.trim().to_lowercase();
    let w = lower
        .trim_start_matches("the ")
        .trim_start_matches("tab ")
        .trim_start_matches("number ")
        .trim_end_matches(" one")
        .trim_end_matches(" tab")
        .trim();
    match w {
        "" | "current" | "this" | "active" | "open" => {
            return strip
                .iter()
                .find(|t| t.active)
                .copied()
                .ok_or_else(|| anyhow!("No tab is active."));
        }
        "last" | "rightmost" => return Ok(strip[strip.len() - 1]),
        "second last" | "second to last" | "last but one" if strip.len() > 1 => {
            return Ok(strip[strip.len() - 2]);
        }
        _ => {}
    }
    if let Some(i) = position(w) {
        return strip
            .get(i)
            .copied()
            .ok_or_else(|| anyhow!("There are only {} tabs.", strip.len()));
    }
    // Words from the title or address, focused window first.
    let squashed: String = w.chars().filter(|c| !c.is_whitespace()).collect();
    let others = tabs.iter().filter(|t| !t.focused_window);
    if let Some(t) = strip.iter().copied().chain(others).find(|t| {
        let hay = format!("{} {}", t.title, t.url).to_lowercase();
        hay.contains(w) || hay.replace(' ', "").contains(&squashed)
    }) {
        return Ok(t);
    }
    let by = |want: &str, pick: fn(&Tab) -> bool| -> Result<&'a Tab> {
        tabs.iter().find(|t| pick(t)).ok_or_else(|| {
            anyhow!("No tab is using the {want} that I can see. Tabs opened before the Alfred extension was loaded need a reload first.")
        })
    };
    if ["camera", "webcam", "video"].iter().any(|k| w.contains(k)) {
        return by("camera", |t| t.cam);
    }
    if ["microphone", "mic"].iter().any(|k| w.contains(k)) {
        return by("microphone", |t| t.mic);
    }
    if ["sound", "audio", "music", "playing", "noise", "loud"].iter().any(|k| w.contains(k)) {
        return tabs
            .iter()
            .find(|t| t.audible)
            .ok_or_else(|| anyhow!("No tab is playing sound."));
    }
    bail!(
        "No tab matches \"{which}\". Open tabs: {}.",
        strip.iter().map(|t| t.name()).collect::<Vec<_>>().join("; ")
    )
}

/// "4 tabs: 1 Instagram • Messages; 2 YouTube (playing); …"
#[must_use]
pub fn describe(tabs: &[Tab]) -> String {
    let strip = strip(tabs);
    if strip.is_empty() {
        return "No tabs are open.".into();
    }
    let items: Vec<String> = strip
        .iter()
        .enumerate()
        .map(|(i, t)| {
            let mut tags = Vec::new();
            if t.active {
                tags.push("on screen");
            }
            if t.cam {
                tags.push("camera");
            }
            if t.mic && !t.cam {
                tags.push("microphone");
            }
            if t.audible {
                tags.push("playing");
            }
            let tags = if tags.is_empty() { String::new() } else { format!(" ({})", tags.join(", ")) };
            format!("{} {}{tags}", i + 1, t.name())
        })
        .collect();
    let elsewhere = tabs.len() - strip.len();
    let more = if elsewhere > 0 { format!(" Plus {elsewhere} in other windows.") } else { String::new() };
    format!("{} tabs: {}.{more}", strip.len(), items.join("; "))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tab(id: i64, index: u32, title: &str) -> Tab {
        Tab {
            id,
            index,
            window: 1,
            focused_window: true,
            active: false,
            title: title.into(),
            url: format!("https://{}.com/", title.to_lowercase().replace(' ', "")),
            audible: false,
            cam: false,
            mic: false,
        }
    }

    fn sample() -> Vec<Tab> {
        let mut v = vec![
            tab(10, 2, "Google Meet"),
            tab(11, 0, "(3) Instagram • Messages"),
            tab(12, 1, "YouTube Music"),
            tab(13, 3, "Rust docs"),
        ];
        v[0].cam = true;
        v[0].mic = true;
        v[2].audible = true;
        v[3].active = true;
        let mut other = tab(20, 0, "Gmail");
        other.window = 2;
        other.focused_window = false;
        v.push(other);
        v
    }

    fn id(which: &str) -> i64 {
        resolve(which, &sample()).unwrap().id
    }

    #[test]
    fn positions_follow_the_tab_strip_of_the_focused_window() {
        assert_eq!(id("first"), 11);
        assert_eq!(id("the first tab"), 11);
        assert_eq!(id("2"), 12);
        assert_eq!(id("tab 2"), 12);
        assert_eq!(id("3rd"), 10);
        assert_eq!(id("last"), 13);
        assert_eq!(id("the last tab"), 13);
        assert_eq!(id("second last"), 10);
        assert_eq!(id("this tab"), 13);
        assert_eq!(id(""), 13);
        assert!(resolve("ninth", &sample()).is_err());
    }

    #[test]
    fn names_then_camera_mic_and_sound() {
        assert_eq!(id("instagram"), 11);
        assert_eq!(id("Insta gram"), 11);
        assert_eq!(id("gmail"), 20);
        assert_eq!(id("the tab that's using my camera"), 10);
        assert_eq!(id("the one using the mic"), 10);
        assert_eq!(id("the one playing sound"), 12);
        assert!(resolve("whatsapp", &sample()).unwrap_err().to_string().contains("Instagram"));
        let mut quiet = sample();
        quiet.iter_mut().for_each(|t| t.cam = false);
        assert!(resolve("the camera tab", &quiet).is_err());
    }

    #[test]
    fn describe_numbers_tabs_and_drops_unread_counts() {
        let d = describe(&sample());
        assert!(
            d.starts_with("4 tabs: 1 Instagram • Messages; 2 YouTube Music (playing); 3 Google Meet (camera); 4 Rust docs (on screen)."),
            "{d}"
        );
        assert!(d.ends_with("Plus 1 in other windows."), "{d}");
    }

    #[test]
    fn instagram_is_off_limits() {
        for u in ["https://www.instagram.com/direct/inbox/", "https://instagram.com", "HTTPS://Help.Instagram.com:443/x"] {
            assert!(off_limits(u), "{u}");
        }
        for u in ["https://web.whatsapp.com/", "https://notinstagram.com/", "https://instagram.com.evil.io/",
                  "https://www.google.com/search?q=instagram.com", ""] {
            assert!(!off_limits(u), "{u}");
        }
    }
}
