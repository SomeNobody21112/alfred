//! End-to-end: the real HTTP server, driven by raw JSON-RPC the way Fono's MCP
//! client drives it (initialize, tools/list, tools/call), with a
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
    let home = data_dir.clone(); // own home per server: todo.json and ~/Projects stay private to the test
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
        // Stateless: no session to leak (Fono never DELETEs its sessions).
        assert!(
            resp.headers().get("mcp-session-id").is_none(),
            "server must not keep sessions"
        );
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
            next: 1,
        }
    }

    async fn call(&mut self, method: &str, params: Value) -> Value {
        self.next += 1;
        let resp = self
            .http
            .post(&self.url)
            .header("Accept", "application/json, text/event-stream")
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
            "browser",
            "clipboard",
            "find_files",
            "keyboard",
            "lookup",
            "media",
            "news",
            "notes",
            "open",
            "open_app",
            "phone_me",
            "power",
            "read_file",
            "read_screen",
            "recall_work",
            "run_command",
            "screenshot",
            "start_claude",
            "switch_workspace",
            "system_status",
            "think",
            "timer",
            "todo",
            "volume",
            "weather",
            "web_search",
            "whatsapp",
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
async fn background_play_hides_spotify_not_a_spotify_tab() {
    let s = start().await;
    // A Brave tab titled "Spotify" comes first; only the Spotify-class window may move.
    s.fake.respond(
        "hyprctl clients -j",
        Output::ok(r#"[{"address":"0xb1","class":"brave-browser","title":"Spotify - Web Player","workspace":{"id":2,"name":"2"},"focusHistoryID":0},
                      {"address":"0x5f","class":"Spotify","title":"Spotify Free","workspace":{"id":1,"name":"1"},"focusHistoryID":1}]"#),
    );
    s.fake.respond("hyprctl dispatch", Output::ok("ok"));
    let mut c = Session::open(&s.url).await;
    let (text, err) = c
        .tool(
            "media",
            json!({"action":"play","song":"Believer","background":true}),
        )
        .await;
    assert!(!err && text == "Starting Believer on Spotify.", "{text}");
    let want = "hyprctl dispatch hl.dsp.window.move({ window = 'address:0x5f', workspace = 'special:background', follow = false })";
    for _ in 0..50 {
        if s.fake.calls().iter().any(|c| c == want) {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    let calls = s.fake.calls();
    assert!(calls.iter().any(|c| c == want), "{calls:?}");
    assert!(
        !calls.iter().any(|c| c.contains("0xb1")),
        "the browser tab was touched: {calls:?}"
    );
    // Without background, nothing is hidden (once the first request's watcher, ~3 s, is done).
    tokio::time::sleep(std::time::Duration::from_millis(3500)).await;
    let before = s.fake.calls().len();
    let (_, err) = c
        .tool("media", json!({"action":"play","song":"Believer"}))
        .await;
    assert!(!err);
    tokio::time::sleep(std::time::Duration::from_millis(800)).await;
    assert!(
        !s.fake.calls()[before..]
            .iter()
            .any(|c| c.contains("special:background"))
    );
}

#[tokio::test]
async fn reopen_tab_presses_keys_only_in_brave() {
    let s = start().await;
    s.fake.respond(
        "hyprctl clients -j",
        Output::ok(r#"[{"address":"0xk1","class":"kitty","title":"zsh","workspace":{"id":1,"name":"1"},"focusHistoryID":0},
                      {"address":"0xb2","class":"brave-browser","title":"Docs","workspace":{"id":2,"name":"2"},"focusHistoryID":1}]"#),
    );
    s.fake.respond("hyprctl dispatch", Output::ok("ok"));
    // Focus didn't move: kitty still has it, where Ctrl+Shift+T opens a terminal tab.
    s.fake.respond(
        "hyprctl activewindow -j",
        Output::ok(r#"{"class":"kitty"}"#),
    );
    let mut c = Session::open(&s.url).await;
    let (text, err) = c.tool("browser", json!({"action":"reopen"})).await;
    assert!(err && text.contains("pressed nothing"), "{text}");
    assert!(
        !s.fake.calls().iter().any(|l| l.starts_with("wtype")),
        "{:?}",
        s.fake.calls()
    );
    s.fake.respond(
        "hyprctl activewindow -j",
        Output::ok(r#"{"class":"brave-browser"}"#),
    );
    s.fake.respond("wtype", Output::ok(""));
    let (text, err) = c.tool("browser", json!({"action":"reopen"})).await;
    assert!(!err && text == "Reopened the last closed tab.", "{text}");
    let calls = s.fake.calls();
    assert!(
        calls.contains(&"hyprctl dispatch hl.dsp.focus({ window = 'address:0xb2' })".to_owned()),
        "{calls:?}"
    );
    assert_eq!(
        calls.last().unwrap(),
        "wtype -M ctrl -M shift -k t -m shift -m ctrl"
    );
}

#[tokio::test]
async fn keyboard_types_but_never_into_a_terminal() {
    let s = start().await;
    s.fake.respond(
        "hyprctl activewindow -j",
        Output::ok(r#"{"class":"kitty"}"#),
    );
    let mut c = Session::open(&s.url).await;
    let (text, err) = c
        .tool("keyboard", json!({"text":"rm -rf ~","keys":"enter"}))
        .await;
    assert!(err && text.contains("terminals"), "{text}");
    assert!(
        !s.fake.calls().iter().any(|l| l.starts_with("wtype")),
        "{:?}",
        s.fake.calls()
    );
    s.fake
        .respond("hyprctl activewindow -j", Output::ok(r#"{"class":"code"}"#));
    s.fake.respond("wtype", Output::ok(""));
    // Text plus Enter asks first; Deny means nothing is typed.
    s.fake.respond("notify-send", Output::ok("deny\n"));
    let before = s.fake.calls().len();
    let (text, err) = c
        .tool("keyboard", json!({"text":"on my way","keys":"enter"}))
        .await;
    assert!(err && text.contains("Deny"), "{text}");
    assert!(
        !s.fake.calls()[before..]
            .iter()
            .any(|l| l.starts_with("wtype"))
    );
    let (text, err) = c
        .tool("keyboard", json!({"text":"hello\nworld","keys":"ctrl+s"}))
        .await;
    assert!(!err && text == "Typed it and pressed ctrl+s.", "{text}");
    let calls = s.fake.calls();
    let n = calls.len();
    assert_eq!(calls[n - 2], "wtype -- hello world");
    assert_eq!(calls[n - 1], "wtype -M ctrl -k s -m ctrl");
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
    let calls = s.fake.calls();
    let (call, arm) = (&calls[calls.len() - 2], &calls[calls.len() - 1]);
    assert!(
        call.starts_with("systemd-run --user --unit=linux-hands-timer-"),
        "{call}"
    );
    // Wall-clock, so it still rings on time after a suspend.
    let due = chrono::Local::now() + chrono::Duration::seconds(600);
    assert!(
        call.contains(" --description=tea ")
            && call.contains(&format!(" --on-calendar={}", due.format("%Y-%m-%d %H:%M")))
            && call.ends_with(" ring tea"),
        "{call}"
    );
    // And the hardware clock is set to wake a suspended laptop for it.
    let epoch: i64 = arm.rsplit(' ').next().unwrap().parse().unwrap();
    assert!(
        arm.starts_with("sh -c ") && (epoch - due.timestamp()).abs() <= 2,
        "{arm}"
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
    let calls = s.fake.calls();
    assert!(
        calls[calls.len() - 2].contains(" --on-calendar="),
        "{:?}",
        calls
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
async fn todo_add_list_done() {
    let s = start().await;
    let mut c = Session::open(&s.url).await;
    let (text, _) = c.tool("todo", json!({"action":"list"})).await;
    assert!(text.contains("empty"), "{text}");
    c.tool("todo", json!({"action":"add","text":"buy milk"}))
        .await;
    c.tool(
        "todo",
        json!({"action":"add","text":"email the HPE recruiter"}),
    )
    .await;
    c.tool("todo", json!({"action":"add","text":"fix wake word"}))
        .await;
    let (text, _) = c.tool("todo", json!({"action":"done","text":"2"})).await;
    assert!(text.contains("email the HPE recruiter"), "{text}");
    let (text, _) = c
        .tool("todo", json!({"action":"done","text":"wake word"}))
        .await;
    assert!(text.contains("fix wake word"), "{text}");
    let (text, err) = c.tool("todo", json!({"action":"done","text":"9"})).await;
    assert!(err && text.contains("Nothing open"), "{text}");
    let (text, _) = c.tool("todo", json!({"action":"list"})).await;
    assert_eq!(text, "1. buy milk");
    let (text, _) = c.tool("recall_work", json!({})).await;
    assert!(text.starts_with("To-do list:\n1. buy milk"), "{text}");
    // Same file and format as the Quickshell sidebar's To Do tab.
    let file = s.data_dir.join(".local/state/quickshell/user/todo.json");
    let saved: Value = serde_json::from_str(&std::fs::read_to_string(&file).unwrap()).unwrap();
    assert_eq!(
        saved,
        json!([{"content":"buy milk","done":false},
               {"content":"email the HPE recruiter","done":true},
               {"content":"fix wake word","done":true}])
    );
    // A list we can't parse is reported, never overwritten.
    std::fs::write(&file, "{oops").unwrap();
    let (text, err) = c.tool("todo", json!({"action":"add","text":"x"})).await;
    assert!(err && text.contains("not a valid to-do list"), "{text}");
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "{oops");
}

#[tokio::test]
async fn start_claude_opens_code_and_kitty() {
    let s = start().await;
    let mut c = Session::open(&s.url).await;
    let proj = s
        .data_dir
        .join("Projects")
        .join(format!("Hands-Proj-{}", std::process::id()));
    std::fs::create_dir_all(&proj).unwrap();
    let want = format!("hands proj {}", std::process::id());
    let (text, err) = c
        .tool(
            "start_claude",
            json!({"project": want, "task":"fix the tests"}),
        )
        .await;
    std::fs::remove_dir_all(&proj).unwrap();
    assert!(!err, "{text}");
    let calls = s.fake.calls();
    let d = proj.display();
    assert_eq!(calls[0], format!("code {d}"));
    assert!(
        calls[1].starts_with(&format!(
            "kitty --directory {d} --title Claude: Hands-Proj-"
        )) && calls[1].contains(" claude --settings ")
            && calls[1].ends_with("claude-hooks.json fix the tests"),
        "{}",
        calls[1]
    );
    let hooks = std::fs::read_to_string(s.data_dir.join("claude-hooks.json")).unwrap();
    assert!(
        hooks.contains("\"Stop\"") && hooks.contains("alfred-claude-hook"),
        "{hooks}"
    );
    let (text, _) = c.tool("recall_work", json!({})).await;
    assert!(
        text.contains("started Hands-Proj-") && text.contains("fix the tests"),
        "{text}"
    );
    let (text, err) = c
        .tool("start_claude", json!({"project":"no such thing zzq"}))
        .await;
    assert!(err && text.contains("can't find"), "{text}");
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

#[tokio::test]
async fn read_file_reads_lists_and_refuses_secrets() {
    let s = start().await;
    let mut c = Session::open(&s.url).await;
    let notes = s.data_dir.join("Documents");
    std::fs::create_dir_all(notes.join("sub")).unwrap();
    std::fs::write(notes.join("plan.txt"), "study DLCO chapter 3").unwrap();
    std::fs::write(notes.join(".env"), "GROQ_API_KEY=x").unwrap();
    std::fs::write(notes.join("blob.bin"), [0u8, 1, 2, 3]).unwrap();
    let (text, err) = c
        .tool("read_file", json!({"target":"~/Documents/plan.txt"}))
        .await;
    assert!(!err && text == "study DLCO chapter 3", "{text}");
    let (text, _) = c.tool("read_file", json!({"target":"~/Documents"})).await;
    assert!(
        text.contains("3 item(s)") && text.contains("sub/") && !text.contains(".env"),
        "{text}"
    );
    let (text, err) = c
        .tool("read_file", json!({"target":"~/Documents/.env"}))
        .await;
    assert!(err && text.contains("keys or passwords"), "{text}");
    let (text, err) = c
        .tool("read_file", json!({"target":"~/Documents/blob.bin"}))
        .await;
    assert!(err && text.contains("not a text file"), "{text}");
    let (text, err) = c.tool("read_file", json!({"target":"~/nope.txt"})).await;
    assert!(err && text.contains("does not exist"), "{text}");
}

#[tokio::test]
async fn media_seeks_and_plays_a_named_song() {
    let s = start().await;
    s.fake.respond(
        "playerctl -p playerctld metadata",
        Output::ok("Playing|Imagine Dragons|Believer\n"),
    );
    let mut c = Session::open(&s.url).await;
    let (text, err) = c
        .tool("media", json!({"action":"rewind","seconds":"10"}))
        .await;
    assert!(
        !err && text == "Playing: Believer by Imagine Dragons.",
        "{text}"
    );
    let (_, err) = c.tool("media", json!({"action":"forward"})).await;
    assert!(!err);
    let (text, err) = c
        .tool(
            "media",
            json!({"action":"play","song":"Loser by Tame Impala"}),
        )
        .await;
    assert!(
        !err && text == "Starting Loser by Tame Impala on Spotify.",
        "{text}"
    );
    let calls = s.fake.calls();
    assert_eq!(calls[0], "playerctl -p playerctld position 10-");
    assert_eq!(calls[2], "playerctl -p playerctld position 10+");
    assert_eq!(
        &calls[4..],
        [
            "playerctl --all-players pause",
            "env LD_PRELOAD=/usr/lib/spotify-adblock.so spotify --uri=spotify:search:alfred-play:song:Loser+by+Tame+Impala",
        ]
    );
    let (text, _) = c
        .tool(
            "media",
            json!({"action":"play","song":"gym","kind":"playlist","shuffle":true}),
        )
        .await;
    assert_eq!(text, "Shuffling the gym playlist on Spotify.");
    let (text, _) = c
        .tool("media", json!({"action":"play","kind":"liked_songs"}))
        .await;
    assert_eq!(text, "Starting your Liked Songs on Spotify.");
    let calls = s.fake.calls();
    let n = calls.len();
    assert!(
        calls[n - 3].ends_with("--uri=spotify:search:alfred-play:playlist.shuffle:gym"),
        "{}",
        calls[n - 3]
    );
    assert!(
        calls[n - 1].ends_with("--uri=spotify:search:alfred-play:liked:"),
        "{}",
        calls[n - 1]
    );
}
