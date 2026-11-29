//! linux-hands: an MCP server that lets a voice assistant (Fono, Goose, Claude
//! Code, anything that speaks MCP) control a Linux desktop reliably.

pub mod apps;
pub mod browser;
pub mod hypr;
pub mod parse;
pub mod phone;
pub mod runner;
pub mod think;
pub mod tools;
pub mod web;

use std::path::PathBuf;
use std::time::Duration;

use anyhow::{Context, Result};
use rmcp::ServiceExt;
use rmcp::transport::streamable_http_server::{
    StreamableHttpServerConfig, StreamableHttpService, session::local::LocalSessionManager,
};
use tokio::net::TcpListener;
use tokio_util::sync::CancellationToken;

pub use runner::{Fake, Output, Runner};
pub use tools::Hands;

/// Default address: loopback only. Port 7341 is unassigned and easy to remember.
pub const DEFAULT_ADDR: &str = "127.0.0.1:7341";

fn home() -> PathBuf {
    std::env::var_os("HOME").map_or_else(|| PathBuf::from("/"), PathBuf::from)
}

/// The server as configured by the environment.
#[must_use]
pub fn hands_from_env(runner: Runner) -> Hands {
    let home = home();
    let data_home =
        std::env::var_os("XDG_DATA_HOME").map_or_else(|| home.join(".local/share"), PathBuf::from);
    let city = std::env::var("LINUX_HANDS_HOME_CITY")
        .ok()
        .map(|c| c.trim().to_owned())
        .filter(|c| !c.is_empty());
    Hands::new(runner, data_home.join("linux-hands"), home, city)
}

/// Serve MCP over streamable HTTP at `/mcp` on an already-bound listener.
///
/// Only loopback `Host` headers are accepted (rmcp's default, which stops DNS
/// rebinding), and any request carrying a browser `Origin` is refused, so a web
/// page open in the browser cannot drive the desktop through this port.
pub async fn serve_http(
    listener: TcpListener,
    hands: Hands,
    shutdown: CancellationToken,
) -> Result<()> {
    let config = StreamableHttpServerConfig::default()
        .with_cancellation_token(shutdown.child_token())
        // Fono opens a new session per call and never DELETEs it; rmcp stops
        // idle workers but keeps their map entries, so sessions would pile up.
        // Nothing here is per-session, so serve every request statelessly.
        .with_legacy_session_mode(false)
        .with_json_response(true)
        .enforce_origin_validation();
    let service = StreamableHttpService::new(
        move || Ok(hands.clone()),
        LocalSessionManager::default().into(),
        config,
    );
    let app = axum::Router::new().nest_service("/mcp", service);
    axum::serve(listener, app)
        .with_graceful_shutdown(async move { shutdown.cancelled().await })
        .await
        .context("HTTP server stopped")
}

/// Serve MCP over stdin/stdout, for clients that launch servers themselves.
pub async fn serve_stdio(hands: Hands) -> Result<()> {
    let running = hands
        .serve(rmcp::transport::stdio())
        .await
        .context("starting the stdio server")?;
    running.waiting().await.context("stdio server stopped")?;
    Ok(())
}

/// Is `prog` an executable somewhere on `PATH`?
#[must_use]
pub fn on_path(prog: &str) -> bool {
    use std::os::unix::fs::PermissionsExt;
    std::env::var_os("PATH").is_some_and(|p| {
        std::env::split_paths(&p).any(|d| {
            std::fs::metadata(d.join(prog))
                .is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
        })
    })
}

const ALARM_SOUND: &str = "/usr/share/sounds/freedesktop/stereo/alarm-clock-elapsed.oga";

/// What a timer runs when it goes off: a notification that stays until
/// dismissed, a sound, and — when Fono is installed — the label spoken aloud.
pub async fn ring(label: &str) {
    let r = Runner::Real;
    let title = format!("⏰ {label}");
    let notify_args = [
        "--app-name=Linux Hands",
        "--urgency=critical",
        "--icon=alarm-symbolic",
        &title,
        "Time's up.",
    ];
    let notify = r.run("notify-send", &notify_args, Duration::from_secs(5));
    let sound = async {
        if std::path::Path::new(ALARM_SOUND).exists() {
            let _ = r
                .run("pw-play", &[ALARM_SOUND], Duration::from_secs(10))
                .await;
        }
    };
    let speech = format!("Reminder: {label}.");
    let speak = async {
        if on_path("fono") {
            let _ = r
                .run_input(
                    "fono",
                    &["speak", "stream"],
                    Some(&speech),
                    Duration::from_secs(20),
                )
                .await;
        }
    };
    let (n, (), ()) = tokio::join!(notify, sound, speak);
    if let Err(e) = n {
        eprintln!("linux-hands ring: notification failed: {e:#}");
    }
}

/// Programs the tools rely on, and what breaks without each one.
pub const DEPENDENCIES: &[(&str, &str)] = &[
    ("hyprctl", "window and workspace control, logout"),
    ("gtk-launch", "open_app"),
    ("xdg-open", "open, web_search"),
    ("wpctl", "volume"),
    ("brightnessctl", "brightness"),
    ("playerctl", "media"),
    (
        "spotify",
        "media play <song> (spotify-adblock + Alfred's Spicetify extension)",
    ),
    ("nmcli", "wifi"),
    ("bluetoothctl", "bluetooth"),
    ("wl-copy", "clipboard write"),
    ("wl-paste", "clipboard read"),
    ("grim", "screenshot, read_screen"),
    ("tesseract", "read_screen"),
    ("plocate", "find_files (fast index)"),
    ("fd", "find_files (live fallback)"),
    ("notify-send", "Allow/Deny prompts, timer alerts"),
    ("systemd-run", "timer"),
    ("systemctl", "timer list/cancel, power"),
    ("loginctl", "power lock"),
    ("upower", "system_status battery"),
    ("pw-play", "timer sound"),
    ("fono", "timer announcements spoken aloud (optional)"),
];

/// A readiness report, one line per dependency.
#[must_use]
pub fn doctor() -> String {
    let mut out = String::new();
    let mut missing = 0;
    for (prog, used_for) in DEPENDENCIES {
        let ok = on_path(prog);
        missing += usize::from(!ok);
        out += &format!(
            "{} {prog:<14} {used_for}\n",
            if ok { "ok  " } else { "MISSING" }
        );
    }
    let hypr = std::env::var_os("HYPRLAND_INSTANCE_SIGNATURE").is_some();
    out += &format!(
        "{} Hyprland session {}\n",
        if hypr { "ok  " } else { "MISSING" },
        if hypr {
            "detected"
        } else {
            "not detected (window tools will fail)"
        }
    );
    out += &format!(
        "\n{} of {} programs found.\n",
        DEPENDENCIES.len() - missing,
        DEPENDENCIES.len()
    );
    out
}
