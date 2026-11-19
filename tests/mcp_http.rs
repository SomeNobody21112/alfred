//! End-to-end: the real HTTP server, driven by raw JSON-RPC the way Fono's MCP
//! client drives it (initialize, session header, tools/list, tools/call), with a
//! fake runner so no desktop is needed. Runs in CI.

use std::sync::Arc;

use linux_hands::{Fake, Hands, Output, Runner, serve_http};
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;

struct Server {
    url: String,
    fake: Arc<Fake>,
    data_dir: std::path::PathBuf,
    stop: CancellationToken,
}

impl Drop for Server {
    fn drop(&mut self) {
        self.stop.cancel();
        let _ = std::fs::remove_dir_all(&self.data_dir);
    }
}

async fn start() -> Server {
    let fake = Arc::new(Fake::default());
    let n = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let data_dir = std::env::temp_dir().join(format!("linux-hands-it-{}-{n}", std::process::id()));
    let home = std::env::temp_dir();
    let hands = Hands::new(
        Runner::Fake(fake.clone()),
        data_dir.clone(),
        home,
        Some("Chennai".into()),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/mcp", listener.local_addr().unwrap());
    let stop = CancellationToken::new();
    tokio::spawn(serve_http(listener, hands, stop.clone()));
    Server {
        url,
        fake,
        data_dir,
        stop,
    }
}

/// The reply to a POST, whether the server answered with JSON or a short SSE stream.
fn rpc_reply(content_type: &str, body: &str) -> Value {
    if content_type.starts_with("text/event-stream") {
        body.lines()
            .filter_map(|l| l.strip_prefix("data:"))
            .filter_map(|d| serde_json::from_str::<Value>(d.trim()).ok())
            .find(|v| v.get("id").is_some())
            .unwrap_or_else(|| panic!("no JSON-RPC reply in stream: {body}"))
    } else {
        serde_json::from_str(body).unwrap_or_else(|e| panic!("bad JSON ({e}): {body}"))
    }
}

struct Session {
    http: reqwest::Client,
    url: String,
    id: String,
    next: u64,
}

impl Session {
    async fn open(url: &str) -> Self {
        let http = reqwest::Client::new();
        let init = json!({"jsonrpc":"2.0","id":0,"method":"initialize","params":{
            "protocolVersion":"2025-03-26","capabilities":{},"clientInfo":{"name":"fono-like-test","version":"1"}}});
        let resp = http
            .post(url)
            .header("Accept", "application/json, text/event-stream")
            .json(&init)
            .send()
            .await
            .unwrap();
        assert!(
            resp.status().is_success(),
            "initialize failed: {}",
            resp.status()
        );
        let id = resp
            .headers()
            .get("mcp-session-id")
            .expect("server must issue a session id")
            .to_str()
            .unwrap()
            .to_owned();
        let ct = resp
            .headers()
            .get("content-type")
            .unwrap()
            .to_str()
            .unwrap()
            .to_owned();
        let reply = rpc_reply(&ct, &resp.text().await.unwrap());
        assert_eq!(reply["result"]["serverInfo"]["name"], "linux-hands");
        let resp = http
            .post(url)
            .header("Accept", "application/json, text/event-stream")
            .header("Mcp-Session-Id", &id)
            .json(&json!({"jsonrpc":"2.0","method":"notifications/initialized"}))
            .send()
            .await
            .unwrap();
        assert!(
            resp.status().is_success(),
            "initialized notification failed: {}",
            resp.status()
        );
        Self {
            http,
            url: url.to_owned(),
            id,
            next: 1,
        }
    }

    async fn call(&mut self, method: &str, params: Value) -> Value {
        self.next += 1;
        let resp = self
            .http
            .post(&self.url)
            .header("Accept", "application/json, text/event-stream")
            .header("Mcp-Session-Id", &self.id)
            .json(&json!({"jsonrpc":"2.0","id":self.next,"method":method,"params":params}))
            .send()
            .await
            .unwrap();
        assert!(
            resp.status().is_success(),
            "{method} failed: {}",
            resp.status()
        );
        let ct = resp
            .headers()
            .get("content-type")
            .unwrap()
            .to_str()
            .unwrap()
            .to_owned();
        rpc_reply(&ct, &resp.text().await.unwrap())
    }

    /// Call a tool; returns (text, is_error).
    async fn tool(&mut self, name: &str, args: Value) -> (String, bool) {
        let r = self
            .call("tools/call", json!({"name": name, "arguments": args}))
            .await;
        assert!(r.get("error").is_none(), "protocol error from {name}: {r}");
        let text = r["result"]["content"][0]["text"]
            .as_str()
            .unwrap_or_default()
            .to_owned();
        (text, r["result"]["isError"].as_bool().unwrap_or(false))
    }
}

#[tokio::test]
async fn lists_every_tool_with_a_schema() {
    let s = start().await;
    let mut c = Session::open(&s.url).await;
    let r = c.call("tools/list", json!({})).await;
    let tools = r["result"]["tools"].as_array().unwrap();
    let mut names: Vec<&str> = tools.iter().map(|t| t["name"].as_str().unwrap()).collect();
    names.sort_unstable();
    assert_eq!(
        names,
        [
            "bluetooth",
            "brightness",
            "clipboard",
            "find_files",
            "lookup",
            "media",
            "notes",
            "open",
            "open_app",
            "power",
            "read_screen",
            "run_command",
            "screenshot",
            "switch_workspace",
            "system_status",
            "timer",
            "volume",
            "weather",
            "web_search",
            "wifi",
            "window"
        ]
    );
    for t in tools {
        assert!(
            t["description"].as_str().is_some_and(|d| d.len() > 20),
            "{} needs a real description",
            t["name"]
        );
        assert_eq!(t["inputSchema"]["type"], "object", "{}", t["name"]);
    }
    let volume = tools.iter().find(|t| t["name"] == "volume").unwrap();
    let actions = &volume["inputSchema"]["$defs"]["LevelOp"]["enum"];
    assert!(
        actions
            .as_array()
            .is_some_and(|a| a.contains(&json!("mute"))),
        "enum values must reach the model: {volume}"
    );
    let power = tools.iter().find(|t| t["name"] == "power").unwrap();
    assert_eq!(power["annotations"]["destructiveHint"], true);
}

#[tokio::test]
async fn volume_change_is_read_back() {
    let s = start().await;
    s.fake
        .respond("wpctl get-volume", Output::ok("Volume: 0.30\n"));
    let mut c = Session::open(&s.url).await;
    // A small model sending the number as a string with a percent sign still works.
    let (text, err) = c
        .tool("volume", json!({"action":"set","percent":"30%"}))
        .await;
    assert!(!err, "{text}");
    assert_eq!(text, "Volume is at 30%.");
    assert_eq!(
        s.fake.calls(),
        vec![
            "wpctl set-volume -l 1.0 @DEFAULT_AUDIO_SINK@ 30%",
            "wpctl get-volume @DEFAULT_AUDIO_SINK@"
        ]
    );
}

#[tokio::test]
async fn window_close_targets_the_right_address() {
    let s = start().await;
    s.fake.respond(
        "hyprctl clients -j",
        Output::ok(r#"[{"address":"0xabc","class":"brave-browser","title":"YouTube","workspace":{"id":2,"name":"2"},"focusHistoryID":0}]"#),
    );
    s.fake.respond("hyprctl dispatch", Output::ok("ok"));
    let mut c = Session::open(&s.url).await;
    let (text, err) = c
        .tool("window", json!({"action":"close","app":"brave"}))
        .await;
    assert!(!err, "{text}");
    assert_eq!(text, "Closed brave-browser.");
    assert_eq!(
        s.fake.calls().last().unwrap(),
        "hyprctl dispatch hl.dsp.window.close({ window = 'address:0xabc' })"
    );
    let (text, err) = c
        .tool("window", json!({"action":"close","app":"spotify"}))
        .await;
    assert!(err);
    assert!(text.contains("No open window matches"), "{text}");
}

#[tokio::test]
async fn destructive_actions_wait_for_a_click() {
    let s = start().await;
    let mut c = Session::open(&s.url).await;
    // Nobody clicks (notify-send prints nothing): nothing runs.
    let (text, err) = c.tool("power", json!({"action":"shutdown"})).await;
    assert!(err && text.starts_with("Not done"), "{text}");
    assert!(
        !s.fake.calls().iter().any(|l| l.contains("poweroff")),
        "{:?}",
        s.fake.calls()
    );
    // Deny.
    s.fake.respond("notify-send", Output::ok("deny\n"));
    let (text, err) = c
        .tool("run_command", json!({"command":"rm -rf ~/Downloads"}))
        .await;
    assert!(err && text.contains("Deny"), "{text}");
    assert!(
        !s.fake.calls().iter().any(|l| l.starts_with("sh ")),
        "{:?}",
        s.fake.calls()
    );
    // Allow.
    s.fake.respond("notify-send", Output::ok("allow\n"));
    s.fake.respond("sh -c", Output::ok("hello\n"));
    let (text, err) = c.tool("run_command", json!({"command":"echo hello"})).await;
    assert!(!err, "{text}");
    assert_eq!(text, "Done.\nhello");
    let prompt = s
        .fake
        .calls()
        .iter()
        .rev()
        .find(|l| l.starts_with("notify-send"))
        .cloned()
        .unwrap();
    assert!(
        prompt.contains("Run: echo hello"),
        "the user must see the exact command: {prompt}"
    );
    // Allowed shutdown runs, after a delay so the reply can be spoken.
    let (text, err) = c.tool("power", json!({"action":"shutdown"})).await;
    assert!(!err && text == "Shutting down in 3 seconds.", "{text}");
    assert_eq!(
        s.fake.calls().last().unwrap(),
        "sh -c sleep 3; exec systemctl poweroff"
    );
    // Lock needs no prompt.
    s.fake.respond("notify-send", Output::ok(""));
    let (text, err) = c.tool("power", json!({"action":"lock"})).await;
    assert!(!err && text == "Locked.", "{text}");
}

#[tokio::test]
async fn timers_are_scheduled_with_systemd_and_listed() {
    let s = start().await;
    let mut c = Session::open(&s.url).await;
    let (text, err) = c
        .tool(
            "timer",
            json!({"action":"set","duration":"10 minutes","label":"tea"}),
        )
        .await;
    assert!(!err, "{text}");
    assert!(
        text.starts_with("tea timer set for 10 minutes; it goes off at "),
        "{text}"
    );
    let call = s.fake.calls().last().unwrap().clone();
    assert!(
        call.starts_with("systemd-run --user --unit=linux-hands-timer-"),
        "{call}"
    );
    assert!(
        call.contains(" --description=tea ")
            && call.contains(" --on-active=600s -- ")
            && call.ends_with(" ring tea"),
        "{call}"
    );
    let (text, err) = c
        .tool("timer", json!({"action":"set","duration":"soon"}))
        .await;
    assert!(err, "{text}");
    let (text, err) = c
        .tool(
            "timer",
            json!({"action":"set","at":"tomorrow 9am","label":"call Amma"}),
        )
        .await;
    assert!(
        !err && text.starts_with("Reminder \"call Amma\" set for 09:00 "),
        "{text}"
    );
    assert!(
        s.fake.calls().last().unwrap().contains(" --on-calendar="),
        "{:?}",
        s.fake.calls().last()
    );

    let next_us = (chrono::Local::now().timestamp_micros() + 300_000_000).to_string();
    s.fake.respond(
        "systemctl --user list-timers",
        Output::ok(&format!(r#"[{{"next":{next_us},"unit":"linux-hands-timer-1.timer"}},{{"next":1,"unit":"other.timer"}}]"#)),
    );
    s.fake.respond("systemctl --user show", Output::ok("tea\n"));
    let (text, _) = c.tool("timer", json!({"action":"list"})).await;
    assert!(
        text.starts_with("tea in 4 minutes") || text.starts_with("tea in 5 minutes"),
        "{text}"
    );
    let (text, err) = c
        .tool("timer", json!({"action":"cancel","which":"tea"}))
        .await;
    assert!(!err && text == "Cancelled: tea.", "{text}");
    assert_eq!(
        s.fake.calls().last().unwrap(),
        "systemctl --user stop linux-hands-timer-1.timer"
    );
}

#[tokio::test]
async fn notes_round_trip() {
    let s = start().await;
    let mut c = Session::open(&s.url).await;
    let (text, _) = c.tool("notes", json!({"action":"recall"})).await;
    assert!(text.contains("not asked me to remember"), "{text}");
    c.tool(
        "notes",
        json!({"action":"remember","text":"wifi password is on the fridge"}),
    )
    .await;
    c.tool(
        "notes",
        json!({"action":"remember","text":"bike lock code\n4321"}),
    )
    .await;
    let (text, _) = c
        .tool("notes", json!({"action":"recall","text":"fridge"}))
        .await;
    assert!(
        text.ends_with("— wifi password is on the fridge") && !text.contains("bike"),
        "{text}"
    );
    let (text, _) = c.tool("notes", json!({"action":"recall"})).await;
    assert!(
        text.contains("bike lock code 4321"),
        "newlines are flattened: {text}"
    );
}

#[tokio::test]
async fn bad_arguments_are_explained_not_crashed() {
    let s = start().await;
    let mut c = Session::open(&s.url).await;
    let r = c
        .call(
            "tools/call",
            json!({"name":"volume","arguments":{"action":"explode"}}),
        )
        .await;
    // Either a protocol error or a tool error is fine, as long as it says what is wrong.
    let msg = r.to_string();
    assert!(
        msg.contains("explode") || msg.contains("unknown variant"),
        "{msg}"
    );
    let (text, err) = c.tool("switch_workspace", json!({"number": 0})).await;
    assert!(err && text.contains("1 to 99"), "{text}");
    let (text, err) = c.tool("open", json!({"target":"file:///etc/passwd"})).await;
    assert!(err && text.contains("Only http"), "{text}");
    let (text, err) = c
        .tool("lookup", json!({"topic":"x","language":"evil.example/"}))
        .await;
    assert!(
        err && text.contains("not a Wikipedia language code"),
        "{text}"
    );
}

#[tokio::test]
async fn browser_origins_and_foreign_hosts_are_refused() {
    let s = start().await;
    let http = reqwest::Client::new();
    let init = json!({"jsonrpc":"2.0","id":0,"method":"initialize","params":{"protocolVersion":"2025-03-26","capabilities":{},"clientInfo":{"name":"t","version":"1"}}});
    let from_web_page = http
        .post(&s.url)
        .header("Accept", "application/json, text/event-stream")
        .header("Origin", "https://evil.example")
        .json(&init)
        .send()
        .await
        .unwrap();
    assert_eq!(
        from_web_page.status(),
        403,
        "a web page must not reach the desktop"
    );
    let rebinding = http
        .post(&s.url)
        .header("Accept", "application/json, text/event-stream")
        .header("Host", "evil.example")
        .json(&init)
        .send()
        .await
        .unwrap();
    assert!(
        rebinding.status().is_client_error(),
        "DNS-rebinding Host must be refused: {}",
        rebinding.status()
    );
}
