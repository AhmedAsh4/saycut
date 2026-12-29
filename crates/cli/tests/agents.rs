//! The real program, driven by a real MCP client and by its command line.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

#[path = "../../media/tests/common/mod.rs"]
mod common;

use common::*;
use rmcp::model::{
    CallToolRequest, CallToolRequestParams, CallToolResult, ClientCapabilities, ClientConfig,
    ClientRequest, ContentBlock, ProgressNotificationParam,
};
use rmcp::service::{NotificationContext, PeerRequestOptions, RequestContext, RunningService};
use rmcp::transport::TokioChildProcess;
use rmcp::{ClientHandler, ErrorData, RoleClient, ServiceExt};
use serde_json::{Value, json};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const SAYCUT: &str = env!("CARGO_BIN_EXE_saycut");

#[derive(Clone, Default)]
struct Client {
    progress: Arc<Mutex<Vec<f64>>>,
    roots: Option<String>,
}

#[allow(deprecated)]
impl ClientHandler for Client {
    fn get_info(&self) -> ClientConfig {
        let mut capabilities = ClientCapabilities::default();
        capabilities.roots = self.roots.is_some().then(Default::default);
        let mut config = ClientConfig::default();
        config.capabilities = capabilities;
        config
    }

    async fn list_roots(
        &self,
        _: RequestContext<RoleClient>,
    ) -> Result<rmcp::model::ListRootsResult, ErrorData> {
        let roots = self.roots.iter().map(rmcp::model::Root::new).collect();
        Ok(rmcp::model::ListRootsResult::new(roots))
    }

    async fn on_progress(
        &self,
        news: ProgressNotificationParam,
        _: NotificationContext<RoleClient>,
    ) {
        self.progress.lock().unwrap().push(news.progress);
    }
}

type Session = RunningService<RoleClient, Client>;

async fn connect(allow: Option<&Path>, client: Client) -> Session {
    let mut command = tokio::process::Command::new(SAYCUT);
    command.arg("mcp").env_remove("CLAUDE_PROJECT_DIR");
    if let Some(folder) = allow {
        command.arg("--allow").arg(folder);
    }
    client
        .serve(TokioChildProcess::new(command).unwrap())
        .await
        .unwrap()
}

async fn call(session: &Session, tool: &'static str, arguments: Value) -> CallToolResult {
    let mut params = CallToolRequestParams::new(tool);
    params.arguments = arguments.as_object().cloned();
    session.call_tool(params).await.unwrap()
}

fn words(result: &CallToolResult) -> String {
    match &result.content[0] {
        ContentBlock::Text(text) => text.text.clone(),
        other => panic!("{other:?}"),
    }
}

async fn good(session: &Session, tool: &'static str, arguments: Value) -> Value {
    let result = call(session, tool, arguments).await;
    assert_ne!(result.is_error, Some(true), "{}", words(&result));
    serde_json::from_str(&words(&result)).unwrap()
}

async fn bad(session: &Session, tool: &'static str, arguments: Value) -> String {
    let result = call(session, tool, arguments).await;
    assert_eq!(result.is_error, Some(true), "{}", words(&result));
    let why = words(&result);
    assert!(!why.contains('\n'), "{why}");
    why
}

/// A folder with its own copy of a test video, so nothing else is in it.
fn place(name: &str) -> (Folder, PathBuf) {
    let folder = Folder::new();
    let to = folder.0.join(name);
    fs::copy(video(name), &to).unwrap();
    (folder, to)
}

fn names(folder: &Folder) -> Vec<String> {
    let mut names: Vec<String> = fs::read_dir(&folder.0)
        .unwrap()
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .collect();
    names.sort();
    names
}

fn command_line(folder: &Folder, args: &[&str]) -> (i32, Value, String) {
    let out = Command::new(SAYCUT)
        .args(args)
        .current_dir(&folder.0)
        .output()
        .unwrap();
    let text = String::from_utf8(out.stdout).unwrap();
    assert_eq!(text.lines().count(), 1, "one line of JSON: {text}");
    let complaints = String::from_utf8(out.stderr).unwrap();
    (
        out.status.code().unwrap(),
        serde_json::from_str(&text).unwrap(),
        complaints,
    )
}

#[tokio::test]
async fn inspect_says_what_a_file_is() {
    let (folder, _) = place("turned.mp4");
    let session = connect(Some(&folder.0), Client::default()).await;
    let facts = good(&session, "inspect", json!({"path": "turned.mp4"})).await;
    println!("{facts}");
    let size = (facts["width"].as_u64(), facts["height"].as_u64());
    assert_eq!(size, (Some(180), Some(320)));
    assert_eq!(facts["rotation"], 270);
    assert_eq!(facts["video_codec"], "h264");
    assert_eq!(facts["sound"]["channels"], 2);
    assert_eq!(facts["keyframes"], json!([0.0, 1.0, 2.0, 3.0]));
    session.cancel().await.unwrap();
}

#[tokio::test]
async fn edits_come_back_with_what_really_happened() {
    let (folder, input) = place("مقطع 🎬.mp4");
    let before = fs::read(&input).unwrap();
    let session = connect(Some(&folder.0), Client::default()).await;
    let name = "مقطع 🎬.mp4";
    let cut = json!([{"action": "trim", "mode": "remove_start", "time": "1s"}]);

    let plan = good(
        &session,
        "edit",
        json!({"path": name, "edits": cut, "dry_run": true}),
    )
    .await;
    assert_eq!(plan["export"], "copied");
    assert_eq!(plan["duration"], 3.0);
    assert!(plan.get("output").is_none());
    assert_eq!(names(&folder), [name], "a dry run saves nothing");

    // Both times are about the input: the second cut doesn't move because of the first.
    let two = json!([
        {"action": "cut", "from": "0", "to": "1s"},
        {"action": "cut", "from": "2s", "to": "3s"},
        {"action": "turn", "how": "left"},
    ]);
    let done = good(&session, "edit", json!({"path": name, "edits": two})).await;
    println!("{done}");
    let saved = PathBuf::from(done["output"].as_str().unwrap());
    assert_eq!(saved.file_name().unwrap(), "مقطع 🎬-saycut.mp4");
    assert_eq!(done["applied"], two);
    assert_eq!(done["export"], "encoded");
    assert_eq!(
        (&done["width"], &done["height"]),
        (&json!(180), &json!(320))
    );
    let seen = look_at(&saved);
    assert_eq!(seen.corners(0), "gyrb");
    assert!((picture_length(&saved) - 2.0).abs() < 0.04);

    let again = good(
        &session,
        "edit",
        json!({"path": name, "edits": cut, "output": "."}),
    )
    .await;
    let second = PathBuf::from(again["output"].as_str().unwrap());
    assert_eq!(second.file_name().unwrap(), "مقطع 🎬-saycut-2.mp4");
    assert_eq!(fs::read(&input).unwrap(), before, "the input never changes");
    session.cancel().await.unwrap();
}

#[tokio::test]
async fn the_command_line_and_the_server_agree() {
    let (folder, _) = place("phone.mp4");
    let session = connect(Some(&folder.0), Client::default()).await;
    for request in ["cut the first second", "make it vertical and mute it"] {
        let arguments = json!({"path": "phone.mp4", "request": request, "output": "agent.mp4"});
        let mut agent = good(&session, "edit", arguments).await;
        let args = ["phone.mp4", request, "-o", "typed.mp4", "--json"];
        let (code, mut typed, _) = command_line(&folder, &args);
        assert_eq!(code, 0);
        let files = [&agent, &typed].map(|r| look_at(Path::new(r["output"].as_str().unwrap())));
        assert!(
            files[0].frames == files[1].frames,
            "{request}: the pictures differ"
        );
        for report in [&mut agent, &mut typed] {
            report.as_object_mut().unwrap().remove("output");
        }
        assert_eq!(agent, typed, "{request}");
    }
    session.cancel().await.unwrap();
}

#[test]
fn exit_codes_are_the_documented_ones() {
    let (folder, _) = place("phone.mp4");
    fs::write(folder.0.join("notes.mp4"), "not a video").unwrap();
    for (args, code, key) in [
        (&["phone.mp4", "mute it", "--json"][..], 0, "output"),
        (&["notes.mp4", "mute it", "--json"], 1, "error"),
        (&["gone.mp4", "mute it", "--json"], 1, "error"),
        (&["phone.mp4", "--json"], 2, "error"),
        (&["phone.mp4", "add subtitles", "--json"], 3, "error"),
        (
            &["phone.mp4", "cut from 0:20 to 0:30", "--json"],
            3,
            "error",
        ),
        (
            &["phone.mp4", "mute it and add subtitles", "--json"],
            4,
            "not_done",
        ),
    ] {
        let (got, json, complaints) = command_line(&folder, args);
        println!("{args:?}: {got} {json}");
        assert_eq!(got, code, "{args:?} {json} {complaints}");
        assert!(json.get(key).is_some(), "{args:?} {json}");
    }
    assert_eq!(
        names(&folder),
        [
            "notes.mp4",
            "phone-saycut-2.mp4",
            "phone-saycut.mp4",
            "phone.mp4"
        ]
    );
}

#[tokio::test]
async fn look_shows_the_edited_frames() {
    let (folder, _) = place("hd.mp4");
    let session = connect(Some(&folder.0), Client::default()).await;
    let arguments = json!({
        "path": "hd.mp4",
        "times": ["0.5s", "1.2s", "1.9s"],
        "edits": [{"action": "cut", "from": "1s", "to": "1.5s"}, {"action": "turn", "how": "mirror"}],
    });
    let result = call(&session, "look", arguments).await;
    let texts: Vec<_> = result
        .content
        .iter()
        .filter_map(|c| match c {
            ContentBlock::Text(t) => Some(t.text.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(
        texts,
        [
            "0.5s, at 0.5s after the edits",
            "1.2s is cut out",
            "1.9s, at 1.4s after the edits"
        ]
    );
    let pictures = saved_pictures(&folder, &result);
    assert_eq!(pictures.len(), 2);
    for picture in &pictures {
        assert_eq!((picture.width, picture.height), (512, 288));
        assert_eq!(picture.corners(0), "gryb");
    }
    let plain = call(
        &session,
        "look",
        json!({"path": "hd.mp4", "times": ["0.5s", "1.9s"]}),
    )
    .await;
    let counts: Vec<usize> = saved_pictures(&folder, &plain)
        .iter()
        .map(|p| p.count(0))
        .collect();
    assert_eq!(counts, [15, 57], "the exact frames asked for");
    let spread = call(&session, "look", json!({"path": "hd.mp4", "count": 12})).await;
    assert_eq!(saved_pictures(&folder, &spread).len(), 12);
    session.cancel().await.unwrap();
}

fn saved_pictures(folder: &Folder, result: &CallToolResult) -> Vec<Seen> {
    use base64::Engine;
    let images = result.content.iter().filter_map(|c| match c {
        ContentBlock::Image(image) => Some(image),
        _ => None,
    });
    images
        .map(|image| {
            assert_eq!(image.mime_type, "image/jpeg");
            let bytes = base64::prelude::BASE64_STANDARD
                .decode(&image.data)
                .unwrap();
            let path = folder.0.join("picture.jpg");
            fs::write(&path, bytes).unwrap();
            look_at(&path)
        })
        .collect()
}

#[tokio::test]
async fn only_shared_folders_can_be_used() {
    let (folder, input) = place("phone.mp4");
    let private = Folder::new();
    let secret = private.0.join("secret.mp4");
    fs::copy(&input, &secret).unwrap();
    let session = connect(Some(&folder.0), Client::default()).await;
    let edits = json!([{"action": "volume", "percent": 0}]);
    for path in [
        secret.to_str().unwrap(),
        "../secret.mp4",
        r"\\localhost\c$\secret.mp4",
    ] {
        for (tool, arguments) in [
            ("inspect", json!({"path": path})),
            ("look", json!({"path": path})),
            ("edit", json!({"path": path, "edits": edits})),
            ("open_in_app", json!({"path": path, "edits": edits})),
        ] {
            let why = bad(&session, tool, arguments).await;
            assert!(why.starts_with("Can't use"), "{tool} {path}: {why}");
        }
    }
    let out = private.0.join("out.mp4");
    let arguments = json!({"path": "phone.mp4", "edits": edits, "output": out});
    let why = bad(&session, "edit", arguments).await;
    assert!(why.starts_with("Can't use"), "{why}");
    assert_eq!(names(&private), ["secret.mp4"]);
    assert_eq!(names(&folder), ["phone.mp4"]);
    session.cancel().await.unwrap();
}

#[tokio::test]
async fn folders_can_come_from_the_client_and_none_means_no() {
    let (folder, _) = place("phone.mp4");
    let alone = connect(None, Client::default()).await;
    let why = bad(&alone, "inspect", json!({"path": "phone.mp4"})).await;
    assert!(why.contains("--allow"), "{why}");
    alone.cancel().await.unwrap();

    let path = folder
        .0
        .to_str()
        .unwrap()
        .replace('\\', "/")
        .replace(' ', "%20");
    let client = Client {
        roots: Some(format!("file:///{path}")),
        ..Client::default()
    };
    let session = connect(None, client).await;
    let facts = good(&session, "inspect", json!({"path": "phone.mp4"})).await;
    assert_eq!(facts["duration"], 4.0);
    session.cancel().await.unwrap();
}

#[tokio::test]
async fn mistakes_come_back_as_one_clear_line() {
    let (folder, _) = place("phone.mp4");
    fs::copy(video("cut-short.mp4"), folder.0.join("broken.mp4")).unwrap();
    let session = connect(Some(&folder.0), Client::default()).await;
    let edit = |edits: Value| json!({"path": "phone.mp4", "edits": edits});
    for (tool, arguments, want) in [
        ("inspect", json!({}), "`path`"),
        ("inspect", json!({"path": "broken.mp4"}), "incomplete"),
        ("edit", json!({"path": "phone.mp4"}), "`edits` or `request`"),
        ("edit", edit(json!([])), "`edits` or `request`"),
        (
            "edit",
            edit(json!([{"action": "turn", "how": "left"}, {"action": "speed", "factor": 99}])),
            "Edit 2: `factor` is 99 but must be from 0.1 to 10.",
        ),
        (
            "edit",
            edit(json!([{"action": "keep", "from": "1s", "to": "9s"}])),
            "the video is 0:04 long",
        ),
        ("look", json!({"path": "phone.mp4", "count": 50}), "1 to 12"),
        // Before any window opens.
        (
            "open_in_app",
            edit(json!([{"action": "trim", "mode": "keep_end", "time": "9s"}])),
            "the video is 0:04 long",
        ),
        ("open_in_app", json!({"path": "broken.mp4"}), "incomplete"),
        (
            "edit",
            json!({"path": "phone.mp4", "request": "write me a poem"}),
            "Saycut can trim",
        ),
    ] {
        let why = bad(&session, tool, arguments).await;
        println!("{why}");
        assert!(why.contains(want), "{why}");
    }
    assert_eq!(names(&folder), ["broken.mp4", "phone.mp4"]);
    session.cancel().await.unwrap();
}

/// Starts an export that would take minutes, and waits until its file is there.
async fn long_export(
    session: &Session,
    folder: &Folder,
) -> rmcp::service::RequestHandle<RoleClient> {
    let mut params = CallToolRequestParams::new("edit");
    let arguments = json!({
        "path": "long.mp4",
        "edits": [{"action": "effect", "name": "black_and_white"}],
    });
    params.arguments = arguments.as_object().cloned();
    let request = ClientRequest::CallToolRequest(CallToolRequest::new(params));
    let handle = session
        .send_cancellable_request(request, PeerRequestOptions::no_options())
        .await
        .unwrap();
    wait_until("the export starts", || names(folder).len() == 2).await;
    handle
}

/// Generous, because Windows can take many seconds to scan a program that was only just built.
async fn wait_until(what: &str, ready: impl Fn() -> bool) {
    let started = Instant::now();
    while !ready() {
        assert!(started.elapsed() < Duration::from_secs(60), "{what}");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

#[tokio::test]
async fn cancelling_removes_the_unfinished_file() {
    let (folder, _) = place("long.mp4");
    let client = Client::default();
    let session = connect(Some(&folder.0), client.clone()).await;
    let handle = long_export(&session, &folder).await;
    wait_until("progress", || client.progress.lock().unwrap().len() > 1).await;
    let seen = client.progress.lock().unwrap().clone();
    assert!(seen.windows(2).all(|w| w[0] < w[1]), "{seen:?}");
    // Quick questions are still answered while it runs.
    good(&session, "inspect", json!({"path": "long.mp4"})).await;
    let started = Instant::now();
    handle.cancel(None).await.unwrap();
    wait_until("the file goes away", || names(&folder) == ["long.mp4"]).await;
    println!("gone after {:?}", started.elapsed());
    good(&session, "inspect", json!({"path": "long.mp4"})).await;
    session.cancel().await.unwrap();
}

#[tokio::test]
async fn hanging_up_removes_the_unfinished_file() {
    let (folder, _) = place("long.mp4");
    // Without rmcp, which would stop the program itself when it takes long to leave.
    let mut child = Command::new(SAYCUT)
        .args(["mcp", "--allow", folder.0.to_str().unwrap()])
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::null())
        .spawn()
        .unwrap();
    let mut stdin = child.stdin.take().unwrap();
    for message in [
        json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {
            "protocolVersion": "2025-06-18", "capabilities": {},
            "clientInfo": {"name": "test", "version": "1"}}}),
        json!({"jsonrpc": "2.0", "method": "notifications/initialized"}),
        json!({"jsonrpc": "2.0", "id": 2, "method": "tools/call", "params": {"name": "edit",
            "arguments": {"path": "long.mp4", "edits": [{"action": "effect", "name": "black_and_white"}]}}}),
    ] {
        use std::io::Write;
        writeln!(stdin, "{message}").unwrap();
    }
    wait_until("the export starts", || names(&folder).len() == 2).await;
    let started = Instant::now();
    drop(stdin);
    let status = child.wait().unwrap();
    println!("left after {:?} with {status}", started.elapsed());
    assert_eq!(names(&folder), ["long.mp4"]);
    assert!(status.success());
    // About a second. Left to itself, rmcp would first wait 5 for the export.
    assert!(started.elapsed() < Duration::from_secs(4));
}

/// The plan only has to be near enough to choose by.
#[tokio::test]
async fn estimates_are_near_the_real_size() {
    let (folder, _) = place("hd.mp4");
    let session = connect(Some(&folder.0), Client::default()).await;
    for edits in [
        json!([{"action": "trim", "mode": "keep_start", "time": "1s"}]),
        json!([{"action": "compress", "mb": 0.1}, {"action": "turn", "how": "left"}]),
        json!([{"action": "export", "format": "mp3"}]),
        json!([{"action": "speed", "factor": 4}]),
        json!([{"action": "speed", "factor": 0.25}]),
    ] {
        let ask = |dry: bool| json!({"path": "hd.mp4", "edits": edits, "dry_run": dry});
        let plan = good(&session, "edit", ask(true)).await;
        let done = good(&session, "edit", ask(false)).await;
        println!("{plan}\n{done}");
        for same in ["duration", "width", "height", "export", "applied"] {
            assert_eq!(plan[same], done[same], "{same}");
        }
        let (guess, real) = (&plan["estimated_size_mb"], &done["size_mb"]);
        let (guess, real) = (guess.as_f64().unwrap(), real.as_f64().unwrap());
        // The input is 15 KB, less than what encoders differ by, and sizes come in steps of 0.01.
        let near = (0.4..2.5).contains(&(guess / real)) || (guess - real).abs() < 0.035;
        assert!(near, "{guess} against {real}");
    }
    session.cancel().await.unwrap();
}
