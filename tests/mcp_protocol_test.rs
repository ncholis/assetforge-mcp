//! Spawns the real `assetforge-mcp serve` binary and speaks MCP to it over stdio.

use std::io::{BufRead, BufReader, Read, Write};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{Receiver, channel};
use std::thread;
use std::time::Duration;

use serde_json::{Value, json};

const TIMEOUT: Duration = Duration::from_secs(30);

/// Kills the server if an assertion fails before it exits on its own.
struct Server(Child);

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// Every stdout line must be a JSON-RPC 2.0 message.
fn parse_message(line: &str) -> Value {
    let msg: Value = serde_json::from_str(line)
        .unwrap_or_else(|e| panic!("non-JSON text on stdout ({e}): {line:?}"));
    assert_eq!(msg["jsonrpc"], "2.0", "not JSON-RPC: {line}");
    msg
}

fn response(lines: &Receiver<String>, id: u64) -> Value {
    let line = lines
        .recv_timeout(TIMEOUT)
        .expect("server did not answer in time");
    let msg = parse_message(&line);
    assert_eq!(msg["id"], id, "unexpected message: {line}");
    assert!(msg.get("error").is_none(), "protocol error: {line}");
    msg["result"].clone()
}

#[test]
fn stdio_handshake_lists_three_tools_with_schemas() {
    let mut server = Server(
        Command::new(env!("CARGO_BIN_EXE_assetforge-mcp"))
            .arg("serve")
            // Most verbose logging: proves logs never reach stdout.
            .env("RUST_LOG", "trace")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("spawn server"),
    );

    let stdout = BufReader::new(server.0.stdout.take().unwrap());
    let (tx, lines) = channel();
    thread::spawn(move || {
        for line in stdout.lines() {
            if tx.send(line.expect("stdout is not UTF-8")).is_err() {
                break;
            }
        }
    });
    // Drain stderr concurrently so a full pipe cannot block the server.
    let mut stderr = server.0.stderr.take().unwrap();
    let logs = thread::spawn(move || {
        let mut text = String::new();
        stderr.read_to_string(&mut text).ok();
        text
    });

    let mut stdin = server.0.stdin.take().unwrap();
    let mut send = |msg: Value| writeln!(stdin, "{msg}").expect("write to server");

    send(json!({
        "jsonrpc": "2.0", "id": 1, "method": "initialize",
        "params": {
            "protocolVersion": "2025-06-18",
            "capabilities": {},
            "clientInfo": { "name": "protocol-test", "version": "0" }
        }
    }));
    let init = response(&lines, 1);
    assert_eq!(init["serverInfo"]["name"], "assetforge-mcp");
    assert_eq!(init["serverInfo"]["version"], env!("CARGO_PKG_VERSION"));
    assert!(init["capabilities"]["tools"].is_object(), "{init}");

    send(json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }));
    send(json!({ "jsonrpc": "2.0", "id": 2, "method": "tools/list" }));
    let listed = response(&lines, 2);
    let tools = listed["tools"].as_array().expect("tools array");

    let expected: [(&str, &[&str]); 3] = [
        ("inspect_3d_asset", &["file_path"]),
        ("validate_3d_asset", &["file_path", "target"]),
        ("optimize_3d_asset", &["input_path", "output_path"]),
    ];
    assert_eq!(tools.len(), expected.len());
    for (name, required) in expected {
        let tool = tools
            .iter()
            .find(|t| t["name"] == name)
            .unwrap_or_else(|| panic!("tool {name} not listed"));
        assert!(!tool["description"].as_str().unwrap_or("").is_empty());

        let input = &tool["inputSchema"];
        assert_eq!(input["type"], "object", "{name}: {input}");
        for field in required {
            assert!(input["properties"][field].is_object(), "{name}.{field}");
            assert!(
                input["required"]
                    .as_array()
                    .is_some_and(|r| r.iter().any(|v| v == field)),
                "{name}: {field} not required"
            );
        }
        assert_eq!(tool["outputSchema"]["type"], "object", "{name}");
    }

    // EOF on stdin ends the session. Anything still buffered must also be JSON-RPC.
    drop(stdin);
    while let Ok(line) = lines.recv_timeout(TIMEOUT) {
        parse_message(&line);
    }
    let status = server.0.wait().expect("wait for server");
    assert!(status.success(), "server exited with {status}");
    assert!(!logs.join().unwrap().is_empty(), "expected logs on stderr");
}

/// The MCP Registry rejects a publish when these drift apart.
#[test]
fn registry_metadata_matches_crate() {
    let manifest: Value = serde_json::from_str(include_str!("../server.json")).unwrap();
    assert_eq!(manifest["version"], env!("CARGO_PKG_VERSION"));
    assert_eq!(
        manifest["packages"][0]["version"],
        env!("CARGO_PKG_VERSION")
    );
    assert_eq!(
        manifest["packages"][0]["identifier"],
        env!("CARGO_PKG_NAME")
    );
    assert!(manifest["description"].as_str().unwrap().len() <= 100);

    let bundle: Value = serde_json::from_str(include_str!("../mcpb/manifest.json")).unwrap();
    assert_eq!(bundle["version"], env!("CARGO_PKG_VERSION"));
    assert_eq!(bundle["name"], env!("CARGO_PKG_NAME"));

    // Ownership proof: crates.io strips HTML comments, so the marker must be visible text.
    let marker = format!("mcp-name: {}", manifest["name"].as_str().unwrap());
    assert!(include_str!("../README.md").contains(&marker));
}
