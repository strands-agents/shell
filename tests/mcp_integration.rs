use std::io::Cursor;

use serde_json::{Value, json};
use strands_shell::Shell;

fn rt() -> (tokio::runtime::Runtime, tokio::task::LocalSet) {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let local = tokio::task::LocalSet::new();
    (rt, local)
}

/// Run an in-process MCP session using serve_io, returning parsed response lines.
fn mcp_session(requests: &[Value]) -> Vec<Value> {
    let mut input = String::new();
    for req in requests {
        input.push_str(&serde_json::to_string(req).unwrap());
        input.push('\n');
    }

    let (rt, local) = rt();
    let output = rt.block_on(local.run_until(async {
        let shell = Shell::builder().build().unwrap();
        let kernel = shell.kernel().clone();
        let limits = shell.limits();
        let mut cursor = Cursor::new(input.into_bytes());
        let mut out = Vec::new();
        strands_shell::mcp::serve_io(kernel, &limits, &mut cursor, &mut out).await;
        out
    }));

    let stdout = String::from_utf8(output).unwrap();
    stdout
        .lines()
        .filter(|l| !l.trim().is_empty())
        .map(|l| serde_json::from_str(l).expect("invalid JSON response"))
        .collect()
}

fn init_msg(id: u64) -> Value {
    json!({"jsonrpc": "2.0", "id": id, "method": "initialize", "params": {
        "protocolVersion": "2024-11-05", "capabilities": {},
        "clientInfo": {"name": "test", "version": "0.1"}
    }})
}

fn initialized_msg() -> Value {
    json!({"jsonrpc": "2.0", "method": "notifications/initialized"})
}

fn tool_call(id: u64, tool: &str, args: Value) -> Value {
    json!({"jsonrpc": "2.0", "id": id, "method": "tools/call", "params": {
        "name": tool, "arguments": args
    }})
}

/// Helper: init + call a tool, return the tool response.
fn mcp_tool(tool: &str, args: Value) -> Value {
    let responses = mcp_session(&[init_msg(1), initialized_msg(), tool_call(2, tool, args)]);
    assert!(
        responses.len() >= 2,
        "expected >=2 responses, got {}",
        responses.len()
    );
    responses[1].clone()
}

/// Helper: init + send a method, return the response.
fn mcp_method(id: u64, method: &str, params: Value) -> Value {
    let responses = mcp_session(&[
        init_msg(1),
        initialized_msg(),
        json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}),
    ]);
    assert!(responses.len() >= 2);
    responses[1].clone()
}

// ── Initialize ──────────────────────────────────────────────────────

#[test]
fn mcp_initialize() {
    let responses = mcp_session(&[init_msg(1)]);
    assert_eq!(responses.len(), 1);
    let r = &responses[0];
    assert_eq!(r["jsonrpc"], "2.0");
    assert_eq!(r["id"], 1);
    assert_eq!(r["result"]["protocolVersion"], "2024-11-05");
    assert!(r["result"]["capabilities"]["tools"].is_object());
    assert_eq!(r["result"]["serverInfo"]["name"], "strands-shell");
}

// ── tools/list ──────────────────────────────────────────────────────

#[test]
fn mcp_tools_list() {
    let r = mcp_method(2, "tools/list", json!({}));
    let tools = r["result"]["tools"].as_array().expect("tools array");
    let names: Vec<&str> = tools.iter().map(|t| t["name"].as_str().unwrap()).collect();
    assert!(names.contains(&"shell"));
    assert!(names.contains(&"read_file"));
    assert!(names.contains(&"write_file"));
    assert!(names.contains(&"list_dir"));
    assert_eq!(names.len(), 4);
}

#[test]
fn mcp_shell_description_names_dialect_commands_and_state() {
    let r = mcp_method(2, "tools/list", json!({}));
    let tools = r["result"]["tools"].as_array().expect("tools array");
    let shell = tools.iter().find(|t| t["name"] == "shell").unwrap();
    let desc = shell["description"].as_str().unwrap();

    assert!(desc.contains("POSIX sh, not bash"), "{desc}");
    let (unsupported, rest) = desc
        .split_once("; use ")
        .and_then(|(head, rest)| Some((head.split_once("not bash:")?.1, rest)))
        .unwrap_or_else(|| panic!("no \"not bash: ...; use ...\" in {desc}"));
    let alternatives = rest.split_once(" instead").expect("instead").0;
    for bashism in [
        "arrays",
        "`<(...)`",
        "`{a,b}`",
        "`<<<`",
        "`(( ))`",
        "`$'...'`",
        "`PIPESTATUS`",
    ] {
        assert!(unsupported.contains(bashism), "missing {bashism}: {desc}");
    }
    // If one of these starts working, the description is stale.
    for cmd in ["arr=(a b)", "cat <(echo x)", "cat <<< x", "(( x = 1 ))"] {
        let r = mcp_tool("shell", json!({"command": cmd}));
        assert_ne!(
            r["result"]["metadata"]["exit_code"], 0,
            "{cmd} now works; update the description"
        );
    }
    // These fail silently, so pin their output instead.
    for (cmd, stdout) in [
        ("echo {a,b}", "{a,b}\n"),
        ("printf '%s' $'x'", "$x"),
        ("false | true; echo \"[${PIPESTATUS[0]}]\"", "[]\n"),
    ] {
        let r = mcp_tool("shell", json!({"command": cmd}));
        assert_eq!(
            r["result"]["content"][0]["text"], stdout,
            "{cmd} now works; update the description"
        );
    }
    // The alternatives the description names must work.
    for alt in [
        "`[ ]`",
        "`[[ ]]`",
        "`$(( ))`",
        "`case`",
        "`set -o pipefail`",
    ] {
        assert!(alternatives.contains(alt), "missing {alt}: {desc}");
        assert!(!unsupported.contains(alt), "{alt} works: {desc}");
    }
    for (cmd, code) in [
        ("[ a = a ]", 0),
        ("[[ ab == a* ]]", 0),
        ("[ $((1 + 1)) -eq 2 ]", 0),
        ("case ab in a*) true ;; *) false ;; esac", 0),
        ("set -o pipefail; false | true", 1),
    ] {
        let r = mcp_tool("shell", json!({"command": cmd}));
        assert_eq!(r["result"]["metadata"]["exit_code"], code, "{cmd}");
    }
    let commands = strands_shell::commands::names();
    assert!(!commands.is_empty());
    assert!(
        desc.contains(&format!("Commands: {};", commands.join(", "))),
        "{desc}"
    );
    assert!(desc.contains("State carries over between calls"), "{desc}");
    assert!(desc.contains("then `exit code: N`"), "{desc}");
}

// ── shell tool ──────────────────────────────────────────────────────

/// The number of text blocks the shell tool's description says a call
/// returns, from its "Returns N text ... blocks" sentence.
fn described_block_count(description: &str) -> usize {
    let words: Vec<&str> = description.split_whitespace().collect();
    let count = words
        .windows(3)
        .find(|w| w[0] == "Returns" && w[2] == "text")
        .map(|w| w[1])
        .unwrap_or_else(|| panic!("no \"Returns N text\" in {description:?}"));
    match count {
        "one" => 1,
        "two" => 2,
        "three" => 3,
        "four" => 4,
        other => panic!("unknown block count {other:?} in {description:?}"),
    }
}

#[test]
fn mcp_shell_result_has_the_block_count_the_description_states() {
    let list = mcp_method(2, "tools/list", json!({}));
    let shell = list["result"]["tools"]
        .as_array()
        .expect("tools array")
        .iter()
        .find(|t| t["name"] == "shell")
        .expect("shell tool");
    let description = shell["description"].as_str().unwrap();
    // Clients hand the model the text blocks unlabeled and drop
    // metadata, so the description names what the model sees.
    for unseen in ["content[", ".text", "metadata"] {
        assert!(
            !description.contains(unseen),
            "the description names {unseen:?}, which the model never sees: {description:?}"
        );
    }
    assert!(
        description.contains("stdout, stderr, then `exit code: N`"),
        "the description does not give the blocks in order: {description:?}"
    );
    let blocks = described_block_count(description);
    for command in [
        "true",
        "echo out",
        "echo err >&2; exit 3",
        "echo out; echo err >&2",
    ] {
        let r = mcp_tool("shell", json!({"command": command}));
        let content = r["result"]["content"].as_array().expect("content array");
        assert_eq!(
            content.len(),
            blocks,
            "{command}: the description says {blocks} blocks, the result has {content:?}"
        );
        assert!(
            content.iter().all(|block| block["type"] == "text"),
            "{command}: {content:?}"
        );
        let expected = if command.contains("exit 3") { 3 } else { 0 };
        assert_eq!(
            content[2]["text"],
            format!("exit code: {expected}"),
            "{command}"
        );
    }
}

#[test]
fn mcp_shell_echo() {
    let r = mcp_tool("shell", json!({"command": "echo hello"}));
    let text = r["result"]["content"][0]["text"].as_str().unwrap();
    assert_eq!(text.trim(), "hello");
}

#[test]
fn mcp_shell_exit_code() {
    let r = mcp_tool("shell", json!({"command": "false"}));
    assert_eq!(r["result"]["metadata"]["exit_code"], 1);
    // The exit code is also in the text, for clients that drop metadata.
    assert_eq!(r["result"]["content"][2]["text"], "exit code: 1");
}

#[test]
fn mcp_shell_exit_code_text_on_success() {
    let r = mcp_tool("shell", json!({"command": "echo hi"}));
    let content = r["result"]["content"].as_array().unwrap();
    assert_eq!(content.len(), 3, "content: {content:?}");
    assert_eq!(content[0]["text"], "hi\n");
    assert_eq!(content[1]["text"], "");
    assert_eq!(content[2]["text"], "exit code: 0");
    assert_eq!(r["result"]["metadata"]["exit_code"], 0);
}

#[test]
fn mcp_shell_pipeline() {
    let r = mcp_tool("shell", json!({"command": "echo hello | tr a-z A-Z"}));
    let text = r["result"]["content"][0]["text"].as_str().unwrap();
    assert_eq!(text.trim(), "HELLO");
}

#[test]
fn mcp_shell_stderr() {
    let r = mcp_tool("shell", json!({"command": "echo err >&2"}));
    // content[1] is stderr; content[0] (stdout) is empty here.
    let stderr = r["result"]["content"][1]["text"].as_str().unwrap();
    assert!(stderr.contains("err"), "stderr: {stderr}");
    assert_eq!(r["result"]["content"][0]["text"].as_str().unwrap(), "");
}

#[test]
fn mcp_shell_missing_command() {
    let r = mcp_tool("shell", json!({}));
    assert!(r["result"]["isError"].as_bool().unwrap_or(false));
    let text = r["result"]["content"][0]["text"].as_str().unwrap();
    assert!(text.contains("command"), "text: {text}");
}

#[test]
fn mcp_shell_timeout() {
    // A call that outlives its timeout_ms is cut off, and the next call on
    // the same connection runs normally.
    let start = std::time::Instant::now();
    let responses = mcp_session(&[
        init_msg(1),
        initialized_msg(),
        tool_call(
            2,
            "shell",
            json!({"command": "sleep 5; echo after", "timeout_ms": 200}),
        ),
        tool_call(
            3,
            "shell",
            json!({"command": "echo fast", "timeout_ms": 5000}),
        ),
    ]);
    let elapsed = start.elapsed();
    assert_eq!(responses.len(), 3, "responses: {responses:?}");
    assert!(
        elapsed < std::time::Duration::from_secs(4),
        "took {elapsed:?}"
    );

    let timed_out = &responses[1];
    assert_eq!(timed_out["id"], 2);
    assert_eq!(timed_out["result"]["content"][0]["text"], "");
    assert_eq!(
        timed_out["result"]["content"][1]["text"],
        "strands-shell: sleep: execution timeout exceeded\nstrands-shell: execution timeout exceeded\n"
    );
    assert_eq!(timed_out["result"]["metadata"]["exit_code"], 1);
    assert_eq!(timed_out["result"]["content"][2]["text"], "exit code: 1");

    let recovered = &responses[2];
    assert_eq!(recovered["id"], 3);
    assert_eq!(recovered["result"]["content"][0]["text"], "fast\n");
    assert_eq!(recovered["result"]["metadata"]["exit_code"], 0);
}

#[test]
fn mcp_shell_stdout_and_stderr() {
    let r = mcp_tool("shell", json!({"command": "echo out && echo err >&2"}));
    // Streams are split: stdout in content[0], stderr in content[1].
    let stdout = r["result"]["content"][0]["text"].as_str().unwrap();
    let stderr = r["result"]["content"][1]["text"].as_str().unwrap();
    assert!(stdout.contains("out"), "stdout: {stdout}");
    assert!(!stdout.contains("err"), "stdout leaked stderr: {stdout}");
    assert!(stderr.contains("err"), "stderr: {stderr}");
}

#[test]
fn mcp_shell_state_persists_across_calls() {
    // cwd, exported env vars, and shell functions all set in one tools/call
    // must be visible in the next tools/call on the same connection.
    let responses = mcp_session(&[
        init_msg(1),
        initialized_msg(),
        tool_call(
            2,
            "shell",
            json!({"command": "mkdir -p /tmp/work && cd /tmp/work && export GREETING=hello && greet() { echo \"$GREETING $1\"; }"}),
        ),
        tool_call(3, "shell", json!({"command": "pwd"})),
        tool_call(4, "shell", json!({"command": "echo $GREETING"})),
        tool_call(5, "shell", json!({"command": "greet world"})),
    ]);
    assert_eq!(responses.len(), 5);

    let pwd = responses[2]["result"]["content"][0]["text"]
        .as_str()
        .unwrap();
    assert!(pwd.contains("/tmp/work"), "pwd output: {pwd}");

    let env = responses[3]["result"]["content"][0]["text"]
        .as_str()
        .unwrap();
    assert!(env.contains("hello"), "env output: {env}");

    let func = responses[4]["result"]["content"][0]["text"]
        .as_str()
        .unwrap();
    assert!(func.contains("hello world"), "function output: {func}");
}

#[test]
fn mcp_shell_aliases_and_options_persist_across_calls() {
    let responses = mcp_session(&[
        init_msg(1),
        initialized_msg(),
        tool_call(
            2,
            "shell",
            json!({"command": "alias hi='echo hi' && set -u"}),
        ),
        tool_call(3, "shell", json!({"command": "hi"})),
        tool_call(4, "shell", json!({"command": "echo $UNSET_VAR"})),
    ]);
    assert_eq!(responses.len(), 4);

    let alias = responses[2]["result"]["content"][0]["text"]
        .as_str()
        .unwrap();
    assert_eq!(alias, "hi\n");

    assert_ne!(responses[3]["result"]["metadata"]["exit_code"], 0);
    let stderr = responses[3]["result"]["content"][1]["text"]
        .as_str()
        .unwrap();
    assert!(stderr.contains("UNSET_VAR"), "stderr: {stderr}");
}

#[test]
fn mcp_shell_function_exit_does_not_leak_into_next_call() {
    let responses = mcp_session(&[
        init_msg(1),
        initialized_msg(),
        tool_call(2, "shell", json!({"command": "f() { exit 3; }; command f"})),
        tool_call(3, "shell", json!({"command": "echo hi; echo more"})),
    ]);
    assert_eq!(responses.len(), 3);
    let text = responses[2]["result"]["content"][0]["text"]
        .as_str()
        .unwrap();
    assert!(text.contains("hi\nmore"), "second call output: {text}");
}

// ── read_file tool ──────────────────────────────────────────────────

#[test]
fn mcp_read_file() {
    let responses = mcp_session(&[
        init_msg(1),
        initialized_msg(),
        tool_call(
            2,
            "shell",
            json!({"command": "printf 'line1\\nline2\\nline3\\n' > /tmp/rf.txt"}),
        ),
        tool_call(3, "read_file", json!({"file_path": "/tmp/rf.txt"})),
    ]);
    let text = responses[2]["result"]["content"][0]["text"]
        .as_str()
        .unwrap();
    assert!(text.contains("line1"), "text: {text}");
    assert!(text.contains("line2"), "text: {text}");
    assert!(text.contains("line3"), "text: {text}");
}

#[test]
fn mcp_read_file_offset_limit() {
    let responses = mcp_session(&[
        init_msg(1),
        initialized_msg(),
        tool_call(
            2,
            "shell",
            json!({"command": "printf 'a\\nb\\nc\\nd\\ne\\n' > /tmp/rfo.txt"}),
        ),
        tool_call(
            3,
            "read_file",
            json!({"file_path": "/tmp/rfo.txt", "offset": 2, "limit": 2}),
        ),
    ]);
    let text = responses[2]["result"]["content"][0]["text"]
        .as_str()
        .unwrap();
    assert!(text.contains("b"), "should contain line 2: {text}");
    assert!(text.contains("c"), "should contain line 3: {text}");
    assert!(
        text.contains("more lines"),
        "should show truncation: {text}"
    );
}

#[test]
fn mcp_read_file_missing_path() {
    let r = mcp_tool("read_file", json!({}));
    assert!(r["result"]["isError"].as_bool().unwrap_or(false));
}

#[test]
fn mcp_read_file_nonexistent() {
    let r = mcp_tool("read_file", json!({"file_path": "/nonexistent.txt"}));
    assert!(r["result"]["isError"].as_bool().unwrap_or(false));
}

// ── write_file tool ─────────────────────────────────────────────────

#[test]
fn mcp_write_file() {
    let responses = mcp_session(&[
        init_msg(1),
        initialized_msg(),
        tool_call(
            2,
            "write_file",
            json!({"file_path": "/tmp/wf.txt", "content": "hello world"}),
        ),
        tool_call(3, "read_file", json!({"file_path": "/tmp/wf.txt"})),
    ]);
    let write_text = responses[1]["result"]["content"][0]["text"]
        .as_str()
        .unwrap();
    assert!(
        write_text.contains("11 bytes"),
        "write result: {write_text}"
    );
    let read_text = responses[2]["result"]["content"][0]["text"]
        .as_str()
        .unwrap();
    assert!(
        read_text.contains("hello world"),
        "read result: {read_text}"
    );
}

#[test]
fn mcp_write_file_missing_path() {
    let r = mcp_tool("write_file", json!({"content": "x"}));
    assert!(r["result"]["isError"].as_bool().unwrap_or(false));
}

#[test]
fn mcp_write_file_missing_content() {
    let r = mcp_tool("write_file", json!({"file_path": "/tmp/x.txt"}));
    assert!(r["result"]["isError"].as_bool().unwrap_or(false));
}

// ── list_dir tool ───────────────────────────────────────────────────

#[test]
fn mcp_list_dir() {
    let responses = mcp_session(&[
        init_msg(1),
        initialized_msg(),
        tool_call(
            2,
            "shell",
            json!({"command": "mkdir -p /tmp/ld && echo x > /tmp/ld/f.txt && mkdir /tmp/ld/sub"}),
        ),
        tool_call(3, "list_dir", json!({"dir_path": "/tmp/ld"})),
    ]);
    let text = responses[2]["result"]["content"][0]["text"]
        .as_str()
        .unwrap();
    assert!(text.contains("f.txt"), "text: {text}");
    assert!(text.contains("sub"), "text: {text}");
    assert!(text.contains("dir"), "text: {text}");
    assert!(text.contains("file"), "text: {text}");
}

#[test]
fn mcp_list_dir_missing_path() {
    let r = mcp_tool("list_dir", json!({}));
    assert!(r["result"]["isError"].as_bool().unwrap_or(false));
}

#[test]
fn mcp_list_dir_nonexistent() {
    let r = mcp_tool("list_dir", json!({"dir_path": "/nonexistent"}));
    assert!(r["result"]["isError"].as_bool().unwrap_or(false));
}

// ── unknown tool ────────────────────────────────────────────────────

#[test]
fn mcp_unknown_tool() {
    let r = mcp_tool("nonexistent_tool", json!({}));
    assert!(r["result"]["isError"].as_bool().unwrap_or(false));
    let text = r["result"]["content"][0]["text"].as_str().unwrap();
    assert!(text.contains("unknown tool"), "text: {text}");
}

// ── ping ────────────────────────────────────────────────────────────

#[test]
fn mcp_ping() {
    let r = mcp_method(2, "ping", json!({}));
    assert!(r["result"].is_object());
}

// ── unknown method (with id → error response) ──────────────────────

#[test]
fn mcp_unknown_method() {
    let r = mcp_method(2, "nonexistent/method", json!({}));
    assert!(r["error"].is_object());
    assert_eq!(r["error"]["code"], -32601);
}

// ── unknown notification (no id → silently skipped) ─────────────────

#[test]
fn mcp_unknown_notification_skipped() {
    let responses = mcp_session(&[
        init_msg(1),
        initialized_msg(),
        // notification (no id) with unknown method — should be skipped
        json!({"jsonrpc": "2.0", "method": "unknown/notification"}),
        json!({"jsonrpc": "2.0", "id": 2, "method": "ping"}),
    ]);
    // Should get init response + ping response, notification skipped
    assert_eq!(responses.len(), 2);
    assert_eq!(responses[1]["id"], 2);
}

// ── JSON-RPC protocol ───────────────────────────────────────────────

#[test]
fn mcp_jsonrpc_version() {
    let responses = mcp_session(&[init_msg(1)]);
    assert_eq!(responses[0]["jsonrpc"], "2.0");
}

#[test]
fn mcp_response_ids_match() {
    let responses = mcp_session(&[
        json!({"jsonrpc": "2.0", "id": 42, "method": "initialize", "params": {
            "protocolVersion": "2024-11-05", "capabilities": {},
            "clientInfo": {"name": "test", "version": "0.1"}
        }}),
        initialized_msg(),
        json!({"jsonrpc": "2.0", "id": 99, "method": "ping"}),
    ]);
    assert_eq!(responses[0]["id"], 42);
    assert_eq!(responses[1]["id"], 99);
}

// ── empty lines and invalid JSON are skipped ────────────────────────

#[test]
fn mcp_empty_lines_skipped() {
    let mut input = String::new();
    input.push('\n'); // empty line
    input.push_str("not valid json\n"); // invalid JSON
    input.push_str(&serde_json::to_string(&init_msg(1)).unwrap());
    input.push('\n');

    let (rt, local) = rt();
    let output = rt.block_on(local.run_until(async {
        let shell = Shell::builder().build().unwrap();
        let kernel = shell.kernel().clone();
        let limits = shell.limits();
        let mut cursor = Cursor::new(input.into_bytes());
        let mut out = Vec::new();
        strands_shell::mcp::serve_io(kernel, &limits, &mut cursor, &mut out).await;
        out
    }));

    let stdout = String::from_utf8(output).unwrap();
    let responses: Vec<Value> = stdout
        .lines()
        .filter(|l| !l.trim().is_empty())
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    assert_eq!(responses.len(), 1);
    assert_eq!(responses[0]["id"], 1);
}

// ── read_file content-block dispatch ────────────────────────────────
//
// Pre-seed raw bytes via Shell::write_file (covers the binary cases that
// can't round-trip through MCP write_file's text-only `content` parameter),
// then drive serve_io against the same kernel and inspect the content block.

fn mcp_read_with_bytes(path: &str, bytes: Vec<u8>) -> Value {
    let mut input = String::new();
    input.push_str(&serde_json::to_string(&init_msg(1)).unwrap());
    input.push('\n');
    input.push_str(&serde_json::to_string(&initialized_msg()).unwrap());
    input.push('\n');
    input.push_str(
        &serde_json::to_string(&tool_call(2, "read_file", json!({"file_path": path}))).unwrap(),
    );
    input.push('\n');

    let path = path.to_string();
    let (rt, local) = rt();
    let output = rt.block_on(local.run_until(async move {
        let mut shell = Shell::builder().build().unwrap();
        shell.write_file(&path, &bytes).await.unwrap();
        let kernel = shell.kernel().clone();
        let limits = shell.limits();
        let mut cursor = Cursor::new(input.into_bytes());
        let mut out = Vec::new();
        strands_shell::mcp::serve_io(kernel, &limits, &mut cursor, &mut out).await;
        out
    }));

    let stdout = String::from_utf8(output).unwrap();
    let responses: Vec<Value> = stdout
        .lines()
        .filter(|l| !l.trim().is_empty())
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    responses[1].clone()
}

#[test]
fn mcp_read_file_image_returns_image_block() {
    // Minimal PNG signature; the mime is chosen from the extension.
    let png_header = b"\x89PNG\r\n\x1a\n\x00\x00\x00\rIHDR".to_vec();
    let r = mcp_read_with_bytes("/tmp/pic.png", png_header);
    let block = &r["result"]["content"][0];
    assert_eq!(block["type"], "image");
    assert_eq!(block["mimeType"], "image/png");
    assert!(!block["data"].as_str().unwrap().is_empty());
}

#[test]
fn mcp_read_file_binary_non_image_returns_resource_blob() {
    // Embedded NUL → not UTF-8; unknown extension → octet-stream fallback.
    let bytes = vec![0x00u8, 0xff, 0xfe, 0x42, 0x00, 0x99];
    let r = mcp_read_with_bytes("/tmp/blob.bin", bytes);
    let block = &r["result"]["content"][0];
    assert_eq!(block["type"], "resource");
    let resource = &block["resource"];
    assert_eq!(resource["uri"], "file:///tmp/blob.bin");
    assert_eq!(resource["mimeType"], "application/octet-stream");
    assert!(!resource["blob"].as_str().unwrap().is_empty());
}

#[test]
fn mcp_read_file_pdf_returns_resource_blob_with_pdf_mime() {
    // Lone 0xff/0xfe bytes are invalid UTF-8 → forces the binary path.
    let pdf = b"%PDF-1.4\n%\xff\xfe\x80".to_vec();
    let r = mcp_read_with_bytes("/tmp/doc.pdf", pdf);
    let block = &r["result"]["content"][0];
    assert_eq!(block["type"], "resource");
    assert_eq!(block["resource"]["mimeType"], "application/pdf");
}

#[test]
fn mcp_read_file_markdown_extension_still_text() {
    // `.md` has a known mime but the bytes are valid UTF-8 — text path wins.
    let md = "# title\nhello\n".as_bytes().to_vec();
    let r = mcp_read_with_bytes("/tmp/note.md", md);
    let block = &r["result"]["content"][0];
    assert_eq!(block["type"], "text");
    let text = block["text"].as_str().unwrap();
    assert!(text.contains("# title"));
    assert!(text.contains("hello"));
}

#[test]
fn mcp_read_file_json_with_invalid_utf8_falls_back_to_blob() {
    // Text-ish mime + invalid UTF-8 bytes — the UTF-8 guard wins, so we
    // land on resource/blob with the extension-derived mime.
    let bad = vec![b'{', 0xff, 0xfe, b'}'];
    let r = mcp_read_with_bytes("/tmp/bad.json", bad);
    let block = &r["result"]["content"][0];
    assert_eq!(block["type"], "resource");
    assert_eq!(block["resource"]["mimeType"], "application/json");
}

#[test]
fn mcp_read_file_exceeds_max_output_is_error() {
    // Build a shell with a tiny max_output and seed a file just over it.
    // The MCP read_file call should return isError with the size-limit
    // diagnostic prefixed by the path.
    let path = "/tmp/big.txt";
    let mut input = String::new();
    input.push_str(&serde_json::to_string(&init_msg(1)).unwrap());
    input.push('\n');
    input.push_str(&serde_json::to_string(&initialized_msg()).unwrap());
    input.push('\n');
    input.push_str(
        &serde_json::to_string(&tool_call(2, "read_file", json!({"file_path": path}))).unwrap(),
    );
    input.push('\n');

    let (rt, local) = rt();
    let output = rt.block_on(local.run_until(async move {
        let mut shell = Shell::builder().max_output(64).build().unwrap();
        shell.write_file(path, &vec![b'x'; 1024]).await.unwrap();
        let kernel = shell.kernel().clone();
        let limits = shell.limits();
        let mut cursor = Cursor::new(input.into_bytes());
        let mut out = Vec::new();
        strands_shell::mcp::serve_io(kernel, &limits, &mut cursor, &mut out).await;
        out
    }));

    let stdout = String::from_utf8(output).unwrap();
    let responses: Vec<Value> = stdout
        .lines()
        .filter(|l| !l.trim().is_empty())
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    let r = &responses[1];
    assert_eq!(r["result"]["isError"], true);
    let text = r["result"]["content"][0]["text"].as_str().unwrap();
    assert!(text.contains(path), "error should reference path: {text}");
    assert!(
        text.contains("limit"),
        "error should mention size limit: {text}"
    );
}

// ── McpClient (tests mcp_client.rs via out-of-process) ──────────────

fn shell_bin() -> String {
    env!("CARGO_BIN_EXE_strands-shell").to_string()
}

#[test]
fn mcp_client_start_and_list_tools() {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    rt.block_on(async {
        let client =
            strands_shell::mcp_client::McpClient::start(&shell_bin(), &["--mcp".to_string()])
                .await
                .expect("failed to start MCP client");

        assert_eq!(client.tools.len(), 4);
        let names: Vec<&str> = client.tools.iter().map(|t| t.name.as_str()).collect();
        assert!(names.contains(&"shell"));
        assert!(names.contains(&"read_file"));
        assert!(names.contains(&"write_file"));
        assert!(names.contains(&"list_dir"));

        for tool in &client.tools {
            assert!(!tool.description.is_empty());
            assert!(tool.input_schema.is_object());
        }
    });
}

#[test]
fn mcp_client_call_shell() {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    rt.block_on(async {
        let client =
            strands_shell::mcp_client::McpClient::start(&shell_bin(), &["--mcp".to_string()])
                .await
                .unwrap();

        let result = client
            .call_tool("shell", json!({"command": "echo hello"}))
            .await
            .unwrap();
        let text = result["content"][0]["text"].as_str().unwrap();
        assert_eq!(text.trim(), "hello");
    });
}

#[test]
fn mcp_client_call_write_and_read() {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    rt.block_on(async {
        let client =
            strands_shell::mcp_client::McpClient::start(&shell_bin(), &["--mcp".to_string()])
                .await
                .unwrap();

        client
            .call_tool(
                "write_file",
                json!({
                    "file_path": "/tmp/ct.txt", "content": "from client"
                }),
            )
            .await
            .unwrap();

        let rd = client
            .call_tool("read_file", json!({"file_path": "/tmp/ct.txt"}))
            .await
            .unwrap();
        let text = rd["content"][0]["text"].as_str().unwrap();
        assert!(text.contains("from client"), "text: {text}");
    });
}

#[test]
fn mcp_client_call_list_dir() {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    rt.block_on(async {
        let client =
            strands_shell::mcp_client::McpClient::start(&shell_bin(), &["--mcp".to_string()])
                .await
                .unwrap();

        client
            .call_tool(
                "shell",
                json!({"command": "mkdir -p /tmp/cld && echo x > /tmp/cld/a.txt"}),
            )
            .await
            .unwrap();
        let result = client
            .call_tool("list_dir", json!({"dir_path": "/tmp/cld"}))
            .await
            .unwrap();
        let text = result["content"][0]["text"].as_str().unwrap();
        assert!(text.contains("a.txt"), "text: {text}");
    });
}

#[test]
fn mcp_start_clients() {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    rt.block_on(async {
        let entries = vec![strands_shell::mcp_client::McpConfigEntry {
            name: "test-server".to_string(),
            command: shell_bin(),
            args: vec!["--mcp".to_string()],
        }];
        let clients = strands_shell::mcp_client::start_clients(&entries)
            .await
            .unwrap();
        assert_eq!(clients.len(), 1);
        assert_eq!(clients[0].module_name, "test_server");
        assert_eq!(clients[0].client.tools.len(), 4);
    });
}

#[test]
fn mcp_client_bad_command() {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    rt.block_on(async {
        let result = strands_shell::mcp_client::McpClient::start("/nonexistent/binary", &[]).await;
        assert!(result.is_err());
    });
}

/// A name in an `[[mcp]]` `env` list that no variable can have is a config error. The text
/// after `=` in an entry is not shown.
#[test]
fn mcp_env_name_that_is_not_a_plain_name_is_a_config_error() {
    let dir = std::env::temp_dir().join(format!("lsh_mcp_env_name_{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("mcp.toml");
    for (name, shown) in [
        (
            "TOKEN=x",
            "\"TOKEN\" is followed by `=`; list the name only, \
             its value is read from this process's environment",
        ),
        ("", r#""""#),
        (r"A\u0000B", r#""A\0B""#),
    ] {
        std::fs::write(
            &path,
            format!("[[mcp]]\nname = \"tools\"\ncommand = \"/bin/true\"\nenv = [\"{name}\"]\n"),
        )
        .unwrap();
        let err = Shell::builder()
            .config_file(&path)
            .err()
            .expect("the config is refused");
        assert_eq!(
            (err.kind(), err.to_string()),
            (
                std::io::ErrorKind::InvalidInput,
                format!("[[mcp]] tools: invalid variable name in env: {shown}")
            ),
            "{name:?}"
        );
    }
    std::fs::remove_dir_all(&dir).unwrap();
}

#[cfg(unix)]
#[test]
fn mcp_server_from_a_config_file_gets_the_variables_its_env_names() {
    let (dir, path) = env_list_config("env_list", "env = [\"CARGO_PKG_NAME\"]\n");
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let local = tokio::task::LocalSet::new();
    let out = local.block_on(&rt, async {
        let mut shell = Shell::builder()
            .config_file(&path)
            .unwrap()
            .build()
            .unwrap();
        shell
            .run(r#"lua -e 'for name in pairs(require("tools")) do print(name) end'"#)
            .await
    });
    std::fs::remove_dir_all(&dir).unwrap();
    assert_eq!(out.stdout, "named_set\n", "stderr: {}", out.stderr);
}

/// Two `lua` stages of one pipeline share the server, which answers the first call only
/// after the second arrives.
#[cfg(unix)]
#[test]
fn two_lua_stages_share_one_server_answering_out_of_order() {
    let script = r#"read l
echo '{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":"2024-11-05","capabilities":{"tools":{}},"serverInfo":{"name":"fake","version":"0"}}}'
read l
read l
echo '{"jsonrpc":"2.0","id":2,"result":{"tools":[{"name":"echo","inputSchema":{}}]}}'
read l
read l
echo '{"jsonrpc":"2.0","id":4,"result":{"content":[{"type":"text","text":"second"}]}}'
echo '{"jsonrpc":"2.0","id":3,"result":{"content":[{"type":"text","text":"first"}]}}'
read l
"#;
    let dir = std::env::temp_dir().join(format!("lsh_mcp_two_stages_{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let server = dir.join("server.sh");
    std::fs::write(&server, script).unwrap();
    let path = dir.join("mcp.toml");
    std::fs::write(
        &path,
        format!(
            "[[mcp]]\nname = \"tools\"\ncommand = \"/bin/sh\"\nargs = [{:?}]\n",
            server.display().to_string()
        ),
    )
    .unwrap();
    let (sent, received) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let (rt, local) = rt();
        let out = local.block_on(&rt, async {
            let mut shell = Shell::builder()
                .config_file(&path)
                .unwrap()
                .build()
                .unwrap();
            // `lua` reads all its stdin before it runs, so the second stage reads /dev/null.
            shell
                .run(r#"lua -e 'print(require("tools").echo({n = 1}))' | { lua -e 'print(require("tools").echo({n = 2}))' < /dev/null; cat; }"#)
                .await
        });
        let _ = sent.send(out);
    });
    let out = received
        .recv_timeout(std::time::Duration::from_secs(15))
        .expect("the pipeline ended");
    std::fs::remove_dir_all(&dir).unwrap();
    let mut lines: Vec<_> = out.stdout.lines().collect();
    lines.sort();
    assert_eq!(lines, ["first", "second"], "stderr: {}", out.stderr);
}

/// A config file with one `[[mcp]]` entry ending in the `env` text given, and a server
/// that names its one tool after which of `CARGO_PKG_NAME` and `CARGO_MANIFEST_DIR` it
/// got. Cargo sets both for the test process.
#[cfg(unix)]
fn env_list_config(tag: &str, env: &str) -> (std::path::PathBuf, std::path::PathBuf) {
    let script = r#"read l
echo '{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":"2024-11-05","capabilities":{"tools":{}},"serverInfo":{"name":"fake","version":"0"}}}'
read l
read l
echo "{\"jsonrpc\":\"2.0\",\"id\":2,\"result\":{\"tools\":[{\"name\":\"named${CARGO_PKG_NAME:+_set}${CARGO_MANIFEST_DIR:+_unnamed}\"}]}}"
read l
"#;
    let dir = std::env::temp_dir().join(format!("lsh_mcp_{tag}_{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let server = dir.join("server.sh");
    std::fs::write(&server, script).unwrap();
    let path = dir.join("mcp.toml");
    std::fs::write(
        &path,
        format!(
            "[[mcp]]\nname = \"tools\"\ncommand = \"/bin/sh\"\nargs = [{:?}]\n{env}",
            server.display().to_string()
        ),
    )
    .unwrap();
    (dir, path)
}

/// Whether process `pid` runs: it exists and is not a zombie.
#[cfg(unix)]
fn runs(pid: &str) -> bool {
    let out = std::process::Command::new("ps")
        .args(["-o", "stat=", "-p", pid.trim()])
        .output()
        .unwrap();
    let state = String::from_utf8_lossy(&out.stdout).trim().to_string();
    !state.is_empty() && !state.starts_with('Z')
}

/// Dropping a shell stops the servers its config file started, while the thread and its
/// runtime live on, and a server that shuts down when its input ends gets to do so.
#[cfg(unix)]
#[test]
fn dropping_a_shell_stops_its_mcp_servers() {
    let dir = std::env::temp_dir().join(format!("lsh_mcp_shell_drop_{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let pid_file = dir.join("pid");
    let log = dir.join("log");
    let script = r#"read l
echo '{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":"2024-11-05","capabilities":{"tools":{}},"serverInfo":{"name":"fake","version":"0"}}}'
read l
read l
echo $$ > "$1"
echo '{"jsonrpc":"2.0","id":2,"result":{"tools":[{"name":"t"}]}}'
while read l; do :; done
echo 'shut down after end of input' > "$2"
"#;
    let server = dir.join("server.sh");
    std::fs::write(&server, script).unwrap();
    let path = dir.join("mcp.toml");
    std::fs::write(
        &path,
        format!(
            "[[mcp]]\nname = \"tools\"\ncommand = \"/bin/sh\"\nargs = [{:?}, {:?}, {:?}]\n",
            server.display().to_string(),
            pid_file.display().to_string(),
            log.display().to_string()
        ),
    )
    .unwrap();
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let local = tokio::task::LocalSet::new();
    let shell = local.block_on(&rt, async {
        let mut shell = Shell::builder()
            .config_file(&path)
            .unwrap()
            .build()
            .unwrap();
        let out = shell.run("true").await;
        assert_eq!(out.status, 0, "stderr: {}", out.stderr);
        shell
    });
    let pid = std::fs::read_to_string(&pid_file).unwrap();
    assert!(runs(&pid), "the server runs while the shell lives");
    drop(shell);
    let mut running = true;
    for _ in 0..500 {
        running = runs(&pid);
        if !running {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    // The server wrote this itself once its input had ended.
    let logged = std::fs::read_to_string(&log).unwrap_or_default();
    std::fs::remove_dir_all(&dir).unwrap();
    assert!(
        !running,
        "the server still runs after the shell was dropped"
    );
    assert_eq!(logged, "shut down after end of input\n");
    drop(local);
    drop(rt);
}

/// What a server that closed is reported with after its name: the variables a server
/// starts with, and where to add one.
#[cfg(unix)]
const ENV_HINT: &str = "a server starts with only PATH, HOME and the variables its env list \
                        names; if it needs another variable from this process's environment, \
                        add its name to env in its [[mcp]] table";

/// A fake server with one tool, `echo`. With `reply` it answers the first call with that
/// text; without, it exits when it has read the first call.
#[cfg(unix)]
fn echo_server_script(reply: Option<&str>) -> String {
    let mut script = r#"read l
echo '{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":"2024-11-05","capabilities":{"tools":{}},"serverInfo":{"name":"fake","version":"0"}}}'
read l
read l
echo '{"jsonrpc":"2.0","id":2,"result":{"tools":[{"name":"echo","inputSchema":{}}]}}'
read l
"#
    .to_string();
    if let Some(text) = reply {
        script.push_str(&format!(
            "echo '{{\"jsonrpc\":\"2.0\",\"id\":3,\"result\":{{\"content\":[{{\"type\":\"text\",\"text\":\"{text}\"}}]}}}}'\nread l\n"
        ));
    }
    script
}

/// An `[[mcp]]` table for a server that runs `script` with `/bin/sh`, the script written
/// to `dir` under the server's name.
#[cfg(unix)]
fn script_server_table(dir: &std::path::Path, name: &str, script: &str) -> String {
    let server = dir.join(format!("{name}.sh"));
    std::fs::write(&server, script).unwrap();
    format!(
        "[[mcp]]\nname = \"{name}\"\ncommand = \"/bin/sh\"\nargs = [{:?}]\n",
        server.display().to_string()
    )
}

/// A server that exits before it has answered, and one whose command does not exist, are
/// each reported on stderr by the name of their entry, the first with the variables a
/// server starts with. The server listed between them starts and answers.
#[cfg(unix)]
#[test]
fn server_that_fails_to_start_is_named_and_the_other_servers_start() {
    let dir = std::env::temp_dir().join(format!("lsh_mcp_start_named_{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("mcp.toml");
    let config = format!(
        "{}{}[[mcp]]\nname = \"missing\"\ncommand = \"/nonexistent/mcp-server\"\n",
        script_server_table(&dir, "needs-token", "exit 3\n"),
        script_server_table(&dir, "stays", &echo_server_script(Some("still here"))),
    );
    std::fs::write(&path, config).unwrap();
    let out = std::process::Command::new(shell_bin())
        .arg("--config")
        .arg(&path)
        .args(["-c", r#"lua -e 'print(require("stays").echo({}))'"#])
        .stdin(std::process::Stdio::null())
        .output()
        .unwrap();
    std::fs::remove_dir_all(&dir).unwrap();
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(stdout, "still here\n", "stderr: {stderr}");
    let lines: Vec<_> = stderr.lines().collect();
    assert_eq!(lines.len(), 2, "stderr: {stderr}");
    assert_eq!(
        lines[0],
        format!(
            "strands-shell: mcp: [[mcp]] needs-token: \
             the server closed before it finished starting; {ENV_HINT}"
        )
    );
    let missing = "strands-shell: mcp: [[mcp]] missing: ";
    assert!(lines[1].starts_with(missing), "stderr: {stderr}");
    assert!(!lines[1].contains("env"), "stderr: {stderr}");
}

/// `start_clients` ends at the first server that fails to start, with an error that names
/// its entry.
#[cfg(unix)]
#[test]
fn start_clients_names_the_entry_whose_server_failed_to_start() {
    let entry =
        |name: &str, command: &str, args: &[&str]| strands_shell::mcp_client::McpConfigEntry {
            name: name.to_string(),
            command: command.to_string(),
            args: args.iter().map(|arg| arg.to_string()).collect(),
        };
    let (rt, local) = rt();
    local.block_on(&rt, async {
        let err = strands_shell::mcp_client::start_clients(&[
            entry("first", &shell_bin(), &["--mcp"]),
            entry("needs-token", "/bin/sh", &["-c", "exit 3"]),
        ])
        .await
        .err()
        .expect("the second server does not start");
        assert_eq!(
            err.to_string(),
            format!(
                "[[mcp]] needs-token: the server closed before it finished starting; {ENV_HINT}"
            )
        );
        let err =
            strands_shell::mcp_client::start_clients(&[entry("missing", "/nonexistent/mcp", &[])])
                .await
                .err()
                .expect("the command does not exist");
        assert_eq!(err.kind(), std::io::ErrorKind::NotFound, "{err}");
        assert!(err.to_string().starts_with("[[mcp]] missing: "), "{err}");
        assert!(!err.to_string().contains("env"), "{err}");
    });
}

/// A tool call to a server that has closed fails with the server's module and tool and
/// the variables a server starts with. The other server in the config goes on answering.
#[cfg(unix)]
#[test]
fn tool_call_to_a_server_that_closed_names_it_and_the_other_server_answers() {
    let dir = std::env::temp_dir().join(format!("lsh_mcp_closed_named_{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("mcp.toml");
    let config = format!(
        "{}{}",
        script_server_table(&dir, "my-tools", &echo_server_script(None)),
        script_server_table(&dir, "stays", &echo_server_script(Some("still here"))),
    );
    std::fs::write(&path, config).unwrap();
    let (rt, local) = rt();
    let (closed, other) = local.block_on(&rt, async {
        let mut shell = Shell::builder()
            .config_file(&path)
            .unwrap()
            .build()
            .unwrap();
        let closed = shell
            .run(r#"lua -e 'print(require("my_tools").echo({}))'"#)
            .await;
        let other = shell
            .run(r#"lua -e 'print(require("stays").echo({}))'"#)
            .await;
        (closed, other)
    });
    std::fs::remove_dir_all(&dir).unwrap();
    assert_eq!(
        (
            closed.status,
            closed.stdout.as_str(),
            closed.stderr.lines().next()
        ),
        (
            1,
            "",
            Some(format!("my_tools.echo: MCP server closed; {ENV_HINT}").as_str())
        ),
        "stderr: {}",
        closed.stderr
    );
    assert_eq!(
        (other.status, other.stdout.as_str()),
        (0, "still here\n"),
        "stderr: {}",
        other.stderr
    );
}

/// `load_config` returns entries that cannot carry `env`, so it refuses a file that sets
/// one rather than start that server without the variables.
#[cfg(unix)]
#[test]
fn load_config_refuses_an_mcp_env_it_cannot_return() {
    let (dir, path) = env_list_config("load_refused", "env = [\"CARGO_PKG_NAME\"]\n");
    let err = strands_shell::vfs_config::load_config(&path)
        .err()
        .expect("the config is refused");
    std::fs::remove_dir_all(&dir).unwrap();
    assert_eq!(
        (err.kind(), err.to_string()),
        (
            std::io::ErrorKind::InvalidInput,
            "[[mcp]] tools: load_config cannot pass env to the server; \
             load the file with ShellBuilder::config_file"
                .to_string()
        )
    );
}

/// A file without `env`, or with an empty one, loads as before, and its servers get only
/// the base variables.
#[cfg(unix)]
#[test]
fn load_config_without_mcp_env_works_as_before() {
    for (tag, env) in [("load_none", ""), ("load_empty", "env = []\n")] {
        let (dir, path) = env_list_config(tag, env);
        let (_vfs, _creds, entries) = strands_shell::vfs_config::load_config(&path).unwrap();
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let clients = rt
            .block_on(strands_shell::mcp_client::start_clients(&entries))
            .unwrap();
        let names: Vec<_> = clients[0]
            .client
            .tools
            .iter()
            .map(|t| t.name.clone())
            .collect();
        drop(clients);
        std::fs::remove_dir_all(&dir).unwrap();
        assert_eq!(names, ["named"], "{tag}");
    }
}

#[cfg(unix)]
#[test]
fn parse_config_refuses_an_mcp_env_it_cannot_return() {
    let (dir, path) = env_list_config("parse_refused", "env = [\"CARGO_PKG_NAME\"]\n");
    let toml = std::fs::read_to_string(&path).unwrap();
    std::fs::remove_dir_all(&dir).unwrap();
    let err = strands_shell::vfs_config::parse_config(&toml)
        .err()
        .expect("the config is refused");
    assert_eq!(
        (err.kind(), err.to_string()),
        (
            std::io::ErrorKind::InvalidInput,
            "[[mcp]] tools: parse_config cannot pass env to the server; \
             load the file with ShellBuilder::config_file"
                .to_string()
        )
    );
}

#[cfg(unix)]
#[test]
fn parse_config_without_mcp_env_works_as_before() {
    for (tag, env) in [("parse_none", ""), ("parse_empty", "env = []\n")] {
        let (dir, path) = env_list_config(tag, env);
        let toml = std::fs::read_to_string(&path).unwrap();
        std::fs::remove_dir_all(&dir).unwrap();
        let config = strands_shell::vfs_config::parse_config(&toml).unwrap();
        let entries: Vec<_> = config
            .mcp
            .iter()
            .map(|e| (e.name.as_str(), e.command.as_str()))
            .collect();
        assert_eq!(entries, [("tools", "/bin/sh")], "{tag}");
    }
}

/// An entry deserialized on its own cannot carry `env` either, so a non-empty one fails.
#[test]
fn deserializing_an_mcp_entry_refuses_an_env_it_cannot_carry() {
    let entry = |env: serde_json::Value| {
        serde_json::from_value::<strands_shell::mcp_client::McpConfigEntry>(json!({
            "name": "tools",
            "command": "/bin/true",
            "env": env,
        }))
    };
    assert_eq!(
        entry(json!(["CARGO_PKG_NAME"])).err().unwrap().to_string(),
        "[[mcp]] tools: McpConfigEntry cannot carry env; load the file with ShellBuilder::config_file"
    );
    assert_eq!(entry(json!([])).unwrap().name, "tools");
    let config = "[[mcp]]\nname = \"tools\"\ncommand = \"/bin/true\"\nenv = [\"CARGO_PKG_NAME\"]\n";
    let err = toml::from_str::<strands_shell::vfs_config::VfsConfig>(config)
        .err()
        .expect("the config is refused");
    assert_eq!(
        err.message(),
        "[[mcp]] tools: McpConfigEntry cannot carry env; load the file with ShellBuilder::config_file"
    );
}

/// A mistake in an `[[mcp]]` table read by `config_file` keeps its line and column.
#[test]
fn config_file_error_in_an_mcp_table_keeps_its_position() {
    let dir = std::env::temp_dir().join(format!("lsh_mcp_typo_{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("mcp.toml");
    std::fs::write(
        &path,
        "[[mcp]]\nname = \"tools\"\ncommand = \"/bin/true\"\nenvs = [\"A\"]\n",
    )
    .unwrap();
    let err = Shell::builder()
        .config_file(&path)
        .err()
        .expect("the config is refused");
    std::fs::remove_dir_all(&dir).unwrap();
    assert_eq!(
        err.to_string(),
        "TOML parse error at line 4, column 1\n  |\n4 | envs = [\"A\"]\n  | ^^^^\nunknown field `envs`, expected one of `name`, `command`, `args`, `env`\n"
    );
}

/// An `env` that is not a list of strings is refused in a message that names the entry
/// and, for a table, its keys, and shows no value from the file.
#[test]
fn mcp_env_that_is_not_a_list_of_names_is_a_config_error_that_shows_no_value() {
    let dir = std::env::temp_dir().join(format!("lsh_mcp_env_type_{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("mcp.toml");
    for (env, found) in [
        (
            r#"{ MY_TOOLS_TOKEN = "placeholder-value", OTHER_NAME = "placeholder-value" }"#,
            "a table with the keys MY_TOOLS_TOKEN, OTHER_NAME",
        ),
        (r#""MY_TOOLS_TOKEN=placeholder-value""#, "a string"),
        (
            r#"["PATH", { MY_TOOLS_TOKEN = "placeholder-value" }]"#,
            "a list with an entry that is not a string",
        ),
        (
            r#"["PATH", ["placeholder-value"]]"#,
            "a list with an entry that is not a string",
        ),
        ("5", "a value that is not a list"),
        ("true", "a value that is not a list"),
    ] {
        let config = format!("[[mcp]]\nname = \"tools\"\ncommand = \"/bin/true\"\nenv = {env}\n");
        let expected = format!(
            "[[mcp]] tools: env must be a list of variable names, such as env = [\"NAME\"]; \
             each value is read from this process's environment; found {found}"
        );
        std::fs::write(&path, &config).unwrap();
        let from_file = Shell::builder()
            .config_file(&path)
            .err()
            .expect("the config is refused");
        let parsed = strands_shell::vfs_config::parse_config(&config)
            .err()
            .expect("the config is refused");
        for err in [from_file, parsed] {
            assert_eq!(
                (err.kind(), err.to_string()),
                (std::io::ErrorKind::InvalidInput, expected.clone()),
                "{env}"
            );
        }
        let plain = toml::from_str::<strands_shell::vfs_config::VfsConfig>(&config)
            .err()
            .expect("the config is refused");
        assert_eq!(plain.message(), expected, "{env}");
        assert!(!plain.to_string().contains("placeholder-value"), "{plain}");
    }
    std::fs::remove_dir_all(&dir).unwrap();
}

/// Every field of a [`VfsConfig`](strands_shell::vfs_config::VfsConfig), as text.
#[cfg(not(target_arch = "wasm32"))]
fn config_fields(config: &strands_shell::vfs_config::VfsConfig) -> String {
    use strands_shell::mcp_client::McpConfigEntry;
    use strands_shell::vfs_config::{BindEntry, CredEntry, LimitsConfig, NetworkConfig, VfsConfig};
    // Each pattern names every field, so a new field has to be added here.
    let VfsConfig {
        umask,
        bind,
        cred,
        mcp,
        limits,
        allowed_urls,
        network,
        env,
    } = config;
    let bind: Vec<_> = bind
        .iter()
        .map(|entry| {
            let BindEntry {
                mode,
                source,
                destination,
                readonly,
            } = entry;
            (mode, source, destination, readonly)
        })
        .collect();
    let cred: Vec<_> = cred
        .iter()
        .map(|entry| {
            let CredEntry {
                url,
                methods,
                kind,
                api_key,
                api_key_env,
                param,
            } = entry;
            (url, methods, kind, api_key, api_key_env, param)
        })
        .collect();
    let mcp: Vec<_> = mcp
        .iter()
        .map(|entry| {
            let McpConfigEntry {
                name,
                command,
                args,
            } = entry;
            (name, command, args)
        })
        .collect();
    let limits = limits.as_ref().map(|limits| {
        let LimitsConfig {
            max_depth,
            max_output,
            max_fds,
            max_bg_jobs,
            max_pipeline,
            max_input,
            timeout,
            max_file_size,
            max_inodes,
        } = limits;
        (
            (max_depth, max_output, max_fds, max_bg_jobs, max_pipeline),
            (max_input, timeout, max_file_size, max_inodes),
        )
    });
    let network = network.as_ref().map(|network| {
        let NetworkConfig {
            access,
            allowed_urls,
        } = network;
        (access, allowed_urls)
    });
    format!("{umask:o} {bind:?} {cred:?} {mcp:?} {limits:?} {allowed_urls:?} {network:?} {env:?}")
}

/// `parse_config` reads a config through a private copy of `VfsConfig`'s fields. A file
/// with every key set, and an empty one, give the same config through it as through a
/// plain deserialize of `VfsConfig`, so the two sets of serde attributes agree.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn parse_config_and_a_plain_deserialize_read_every_field_alike() {
    let every_key = r#"
umask = "027"
allowed_urls = ["https://one.example/"]

[[bind]]
mode = "direct"
source = "/tmp/from"
destination = "/home/lash/to"
readonly = true

[[cred]]
url = "https://two.example/"
methods = ["GET"]
kind = "query"
api_key = "placeholder-value"
api_key_env = "PLACEHOLDER_NAME"
param = "key"

[[mcp]]
name = "tools"
command = "/bin/true"
args = ["--flag"]
env = []

[limits]
max_depth = 1
max_output = 2
max_fds = 3
max_bg_jobs = 4
max_pipeline = 5
max_input = 6
timeout = 7
max_file_size = 8
max_inodes = 9

[network]
access = "deny"
allowed_urls = ["https://three.example/"]

[env]
NAME = "text"
"#;
    let expected = concat!(
        r#"27 [(Direct, "/tmp/from", "/home/lash/to", true)] "#,
        r#"[("https://two.example/", ["GET"], Query, Some("placeholder-value"), "#,
        r#"Some("PLACEHOLDER_NAME"), Some("key"))] "#,
        r#"[("tools", "/bin/true", ["--flag"])] "#,
        r#"Some(((Some(1), Some(2), Some(3), Some(4), Some(5)), (Some(6), Some(7s), Some(8), Some(9)))) "#,
        r#"["https://one.example/"] Some((Some(Deny), ["https://three.example/"])) "#,
        r#"{"NAME": "text"}"#,
    );
    for (config, expected) in [(every_key, expected), ("", "22 [] [] [] None [] None {}")] {
        let parsed = strands_shell::vfs_config::parse_config(config).unwrap();
        let plain: strands_shell::vfs_config::VfsConfig = toml::from_str(config).unwrap();
        assert_eq!(config_fields(&parsed), expected);
        assert_eq!(config_fields(&plain), expected);
    }
}
