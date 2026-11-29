use std::sync::Arc;

use anyhow::{Context, Result, bail};
use linux_hands::{
    DEFAULT_ADDR, Fake, Runner, doctor, hands_from_env, ring, serve_http, serve_stdio,
};
use tokio::signal::unix::{SignalKind, signal};
use tokio_util::sync::CancellationToken;
use tracing_subscriber::EnvFilter;

const HELP: &str = "\
linux-hands — MCP tools for controlling a Linux (Hyprland) desktop by voice

USAGE:
    linux-hands [serve] [--addr HOST:PORT]   Serve MCP over HTTP at http://HOST:PORT/mcp
                                             (default 127.0.0.1:7341, or $LINUX_HANDS_ADDR)
    linux-hands stdio                        Serve MCP over stdin/stdout
    linux-hands doctor                       Check which desktop programs are available
    linux-hands ring LABEL                   What a timer runs when it goes off
    linux-hands --version | --help

ENVIRONMENT:
    LINUX_HANDS_HOME_CITY   City used when the weather is asked for without a place
    LINUX_HANDS_DRY_RUN=1   Log commands instead of running them
    RUST_LOG                Log filter (default: info), logs go to stderr
";

#[tokio::main]
async fn main() -> Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let words: Vec<&str> = args.iter().map(String::as_str).collect();
    match words.as_slice() {
        ["--help" | "-h" | "help"] => {
            print!("{HELP}");
            Ok(())
        }
        ["--version" | "-V"] => {
            println!("linux-hands {}", env!("CARGO_PKG_VERSION"));
            Ok(())
        }
        ["doctor"] => {
            print!("{}", doctor());
            Ok(())
        }
        ["ring", "--phone", how, label @ ..] => {
            let label = label.join(" ");
            let label = if label.trim().is_empty() {
                "Timer"
            } else {
                label.trim()
            };
            let op = linux_hands::phone::PhoneOp::parse(how)
                .ok_or_else(|| anyhow::anyhow!("--phone takes whatsapp or call, not {how}"))?;
            // Phone first: the local ring waits on speech, and sir may be away from the laptop.
            if let Err(e) = linux_hands::phone::send(op, &format!("Reminder: {label}.")).await {
                eprintln!("phone: {e:#}");
            }
            ring(label).await;
            Ok(())
        }
        ["ring", label @ ..] => {
            let label = label.join(" ");
            ring(if label.trim().is_empty() {
                "Timer"
            } else {
                label.trim()
            })
            .await;
            Ok(())
        }
        ["stdio"] => {
            init_logs();
            serve_stdio(hands_from_env(runner())).await
        }
        [] | ["serve"] => {
            serve(std::env::var("LINUX_HANDS_ADDR").unwrap_or_else(|_| DEFAULT_ADDR.to_owned()))
                .await
        }
        ["serve", "--addr", addr] | ["--addr", addr] => serve((*addr).to_owned()).await,
        _ => bail!("unknown arguments: {}\n\n{HELP}", words.join(" ")),
    }
}

fn init_logs() {
    // stdout belongs to the MCP protocol in stdio mode, so logs always go to stderr.
    tracing_subscriber::fmt()
        // rmcp logs three lines per request at info; keep the journal readable.
        .with_env_filter(
            EnvFilter::try_from_default_env().unwrap_or_else(|_| "info,rmcp=warn".into()),
        )
        .with_ansi(std::io::IsTerminal::is_terminal(&std::io::stderr()))
        .with_writer(std::io::stderr)
        .init();
}

fn runner() -> Runner {
    if std::env::var("LINUX_HANDS_DRY_RUN").is_ok_and(|v| v == "1") {
        tracing::warn!("dry run: commands are logged, not run");
        Runner::Fake(Arc::new(Fake::default()))
    } else {
        Runner::Real
    }
}

async fn serve(addr: String) -> Result<()> {
    init_logs();
    let listener = tokio::net::TcpListener::bind(&addr)
        .await
        .with_context(|| format!("could not listen on {addr}"))?;
    let local = listener.local_addr()?;
    if !local.ip().is_loopback() {
        tracing::warn!(
            "listening on {local}, which is reachable from other machines; anyone who can reach it can control this desktop"
        );
    }
    tracing::info!(
        "linux-hands {} serving MCP at http://{local}/mcp",
        env!("CARGO_PKG_VERSION")
    );
    let shutdown = CancellationToken::new();
    let stop = shutdown.clone();
    // Ctrl-C from a terminal, SIGTERM from systemd: both stop cleanly.
    let mut term = signal(SignalKind::terminate()).context("installing the SIGTERM handler")?;
    tokio::spawn(async move {
        tokio::select! {
            _ = tokio::signal::ctrl_c() => {}
            _ = term.recv() => {}
        }
        stop.cancel();
    });
    serve_http(listener, hands_from_env(runner()), shutdown).await
}
