use std::io;
use std::process::Stdio;

use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin, ChildStdout};
use tokio::sync::Mutex;

/// A tool discovered from an MCP server.
#[derive(Clone, Debug)]
pub struct McpTool {
    pub name: String,
    pub description: String,
    pub input_schema: Value,
}

/// A running MCP server connection.
pub struct McpClient {
    /// Held for each request from send to reply, so one caller reads only its own reply.
    exchange: Mutex<()>,
    stdin: Mutex<ChildStdin>,
    stdout: Mutex<BufReader<ChildStdout>>,
    _child: Child,
    next_id: Mutex<u64>,
    pub tools: Vec<McpTool>,
}

impl McpClient {
    /// Spawn an MCP server process, initialize it, and list its tools.
    ///
    /// The server gets only the variables in [`BASE_ENV`] from this process's environment.
    pub async fn start(command: &str, args: &[String]) -> io::Result<Self> {
        Self::start_with_env(command, args, &[]).await
    }

    /// Like [`McpClient::start`], and the server also gets each variable `env` names, when
    /// this process has it. A name it lacks is left unset. A name that is empty or contains
    /// `=` or NUL is an error.
    pub async fn start_with_env(
        command: &str,
        args: &[String],
        env: &[String],
    ) -> io::Result<Self> {
        check_env_names(env)?;
        let mut cmd = tokio::process::Command::new(command);
        cmd.env_clear();
        for name in BASE_ENV
            .iter()
            .copied()
            .chain(env.iter().map(String::as_str))
        {
            if let Some(value) = std::env::var_os(name) {
                cmd.env(name, value);
            }
        }
        let mut child = cmd
            .args(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()?;

        let stdin = child
            .stdin
            .take()
            .ok_or_else(|| io::Error::other("no stdin"))?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| io::Error::other("no stdout"))?;

        let mut client = Self {
            exchange: Mutex::new(()),
            stdin: Mutex::new(stdin),
            stdout: Mutex::new(BufReader::new(stdout)),
            _child: child,
            next_id: Mutex::new(1),
            tools: Vec::new(),
        };

        // Initialize
        client
            .request(
                "initialize",
                json!({
                    "protocolVersion": "2024-11-05",
                    "capabilities": {},
                    "clientInfo": {"name": "strands-shell", "version": env!("CARGO_PKG_VERSION")}
                }),
            )
            .await?;

        // Send initialized notification (no response expected)
        client
            .notify("notifications/initialized", json!({}))
            .await?;

        // List tools
        let result = client.request("tools/list", json!({})).await?;
        if let Some(tools) = result.get("tools").and_then(|t| t.as_array()) {
            for tool in tools {
                let name = tool
                    .get("name")
                    .and_then(|n| n.as_str())
                    .unwrap_or("")
                    .to_string();
                let description = tool
                    .get("description")
                    .and_then(|d| d.as_str())
                    .unwrap_or("")
                    .to_string();
                let input_schema = tool.get("inputSchema").cloned().unwrap_or(json!({}));
                client.tools.push(McpTool {
                    name,
                    description,
                    input_schema,
                });
            }
        }

        Ok(client)
    }

    async fn send(&self, msg: &Value) -> io::Result<()> {
        let mut stdin = self.stdin.lock().await;
        let line = serde_json::to_string(msg)
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
        stdin.write_all(line.as_bytes()).await?;
        stdin.write_all(b"\n").await?;
        stdin.flush().await
    }

    /// Read messages until the reply whose `id` is the number `id`, or an error reply with a
    /// null `id`, which a server sends when it could not read the request. Only one request
    /// is in flight, so that error is its answer. Requests and notifications from the
    /// server, and replies to other ids, are skipped.
    async fn read_response(&self, id: u64) -> io::Result<Value> {
        let mut stdout = self.stdout.lock().await;
        let mut line = String::new();
        loop {
            line.clear();
            let n = stdout.read_line(&mut line).await?;
            if n == 0 {
                return Err(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    "MCP server closed",
                ));
            }
            let trimmed = line.trim();
            if trimmed.is_empty() {
                continue;
            }
            let msg: Value = serde_json::from_str(trimmed)
                .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
            if msg.get("method").is_some() {
                continue;
            }
            match msg.get("id") {
                Some(Value::Null) if msg.get("error").is_some() => return Ok(msg),
                Some(reply) if reply.as_u64() == Some(id) => return Ok(msg),
                _ => {}
            }
        }
    }

    async fn request(&self, method: &str, params: Value) -> io::Result<Value> {
        let _exchange = self.exchange.lock().await;
        let id = {
            let mut next = self.next_id.lock().await;
            let id = *next;
            *next += 1;
            id
        };
        self.send(&json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": method,
            "params": params,
        }))
        .await?;

        let resp = self.read_response(id).await?;
        if let Some(err) = resp.get("error") {
            return Err(io::Error::other(
                err.get("message")
                    .and_then(|m| m.as_str())
                    .unwrap_or("MCP error"),
            ));
        }
        Ok(resp.get("result").cloned().unwrap_or(Value::Null))
    }

    async fn notify(&self, method: &str, params: Value) -> io::Result<()> {
        self.send(&json!({
            "jsonrpc": "2.0",
            "method": method,
            "params": params,
        }))
        .await
    }

    /// Call a tool by name with the given arguments object.
    pub async fn call_tool(&self, name: &str, arguments: Value) -> io::Result<Value> {
        self.request(
            "tools/call",
            json!({
                "name": name,
                "arguments": arguments,
            }),
        )
        .await
    }
}

/// Named MCP client with its module name.
pub struct NamedMcpClient {
    pub module_name: String,
    pub client: McpClient,
}

/// Start all MCP clients from config entries.
pub async fn start_clients(entries: &[McpConfigEntry]) -> io::Result<Vec<NamedMcpClient>> {
    let mut clients = Vec::new();
    for entry in entries {
        let client = McpClient::start_with_env(&entry.command, &entry.args, &entry.env).await?;
        // Convert name to valid Lua module name (replace - with _)
        let module_name = entry.name.replace('-', "_");
        clients.push(NamedMcpClient {
            module_name,
            client,
        });
    }
    Ok(clients)
}

/// Config entry for an MCP server (parsed from TOML).
#[derive(Clone, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct McpConfigEntry {
    pub name: String,
    pub command: String,
    #[serde(default)]
    pub args: Vec<String>,
    /// Names of variables in this process's environment to pass to the server, on top of
    /// [`BASE_ENV`]. The server gets no other variable.
    #[serde(default)]
    pub env: Vec<String>,
}

/// Refuse an `env` name that is empty or contains `=` or NUL, which no variable has.
pub(crate) fn check_env_names(env: &[String]) -> io::Result<()> {
    match env
        .iter()
        .find(|name| name.is_empty() || name.contains(['=', '\0']))
    {
        Some(name) => Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("invalid variable name in env: {name:?}"),
        )),
        None => Ok(()),
    }
}

/// Variables every MCP server gets from this process's environment, when set: what a
/// launcher such as `npx` or `uvx` needs to find programs and its cache.
#[cfg(not(windows))]
pub const BASE_ENV: &[&str] = &["PATH", "HOME"];

/// Variables every MCP server gets from this process's environment, when set: what a
/// launcher such as `npx` or `uvx` needs to find programs and its cache, and what Windows
/// programs need to start.
#[cfg(windows)]
pub const BASE_ENV: &[&str] = &[
    "PATH",
    "PATHEXT",
    "SYSTEMROOT",
    "WINDIR",
    "COMSPEC",
    "TEMP",
    "TMP",
    "USERPROFILE",
    "APPDATA",
    "LOCALAPPDATA",
];

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    const INIT_REPLY: &str = r#"{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":"2024-11-05","capabilities":{"tools":{}},"serverInfo":{"name":"fake","version":"0"}}}"#;

    /// Run `body` as a stdio server under `/bin/sh` after it has answered `initialize` and read
    /// the `initialized` notification. `body` then reads `tools/list` itself.
    async fn start_fake(body: &str, env: &[String]) -> io::Result<McpClient> {
        let script = format!("read l; echo '{INIT_REPLY}'; read l; {body}");
        McpClient::start_with_env("/bin/sh", &["-c".to_string(), script], env).await
    }

    fn tool_names(client: &McpClient) -> Vec<String> {
        client.tools.iter().map(|t| t.name.clone()).collect()
    }

    /// A `tools/list` reply whose one tool is named by the shell word `name`.
    fn list_reply(id: &str, name: &str) -> String {
        format!(
            r#"echo "{{\"jsonrpc\":\"2.0\",\"id\":{id},\"result\":{{\"tools\":[{{\"name\":\"{name}\"}}]}}}}""#
        )
    }

    #[tokio::test]
    async fn server_does_not_get_the_callers_environment() {
        // Cargo sets this variable for the test process.
        assert!(std::env::var_os("CARGO_MANIFEST_DIR").is_some());
        let body = format!(
            "read l; {}; read l",
            list_reply(
                "2",
                "${CARGO_MANIFEST_DIR:+inherited}${CARGO_MANIFEST_DIR:-clean}"
            )
        );
        let script = format!("read l; echo '{INIT_REPLY}'; read l; {body}");
        let client = McpClient::start("/bin/sh", &["-c".to_string(), script])
            .await
            .unwrap();
        assert_eq!(tool_names(&client), ["clean"]);
    }

    #[tokio::test]
    async fn server_gets_the_variables_its_entry_names() {
        let body = format!(
            "read l; {}; read l",
            list_reply(
                "2",
                "${CARGO_MANIFEST_DIR:+named}${CARGO_PKG_NAME:+-unnamed}"
            )
        );
        let client = start_fake(&body, &["CARGO_MANIFEST_DIR".to_string()])
            .await
            .unwrap();
        assert_eq!(tool_names(&client), ["named"]);
    }

    #[tokio::test]
    async fn server_keeps_path() {
        let body = format!("read l; {}; read l", list_reply("2", "${PATH:+has-path}"));
        let client = start_fake(&body, &[]).await.unwrap();
        assert_eq!(tool_names(&client), ["has-path"]);
    }

    #[tokio::test]
    async fn reply_with_another_id_is_not_taken_as_the_answer() {
        let body = format!(
            "read l; {}; {}",
            list_reply("999", "other"),
            list_reply("2", "listed")
        );
        let client = start_fake(&format!("{body}; read l"), &[]).await.unwrap();
        assert_eq!(tool_names(&client), ["listed"]);
    }

    #[tokio::test]
    async fn only_a_reply_with_the_same_number_id_is_the_answer() {
        let body = [
            list_reply(r#"\"2\""#, "string-id"),
            list_reply("null", "null-id"),
            list_reply("2.0", "float-id"),
            r#"echo '{"jsonrpc":"2.0","id":2,"method":"ping"}'"#.to_string(),
            r#"echo '{"jsonrpc":"2.0","method":"notifications/message","params":{}}'"#.to_string(),
            r#"echo '{"jsonrpc":"2.0","result":{"tools":[{"name":"no-id"}]}}'"#.to_string(),
            list_reply("2", "listed"),
            list_reply("2", "duplicate"),
        ]
        .join("; ");
        let client = start_fake(&format!("read l; {body}; read l"), &[])
            .await
            .unwrap();
        assert_eq!(tool_names(&client), ["listed"]);
    }

    #[tokio::test]
    async fn late_reply_to_an_earlier_call_is_not_the_answer_to_the_next() {
        let call_reply = |id: &str, text: &str| {
            format!(
                r#"echo "{{\"jsonrpc\":\"2.0\",\"id\":{id},\"result\":{{\"content\":[{{\"type\":\"text\",\"text\":\"{text}\"}}]}}}}""#
            )
        };
        // The server answers the first call twice, so the second reply to id 3 comes before
        // the reply to id 4.
        let body = format!(
            "read l; {}; read l; {}; {}; read l; {}; {}; read l",
            list_reply("2", "t"),
            call_reply("3", "first"),
            call_reply("3", "first-again"),
            call_reply("4", "second"),
            call_reply("5", "unasked"),
        );
        let client = start_fake(&body, &[]).await.unwrap();
        let first = client.call_tool("t", json!({})).await.unwrap();
        assert_eq!(first["content"][0]["text"], "first");
        let second = client.call_tool("t", json!({})).await.unwrap();
        assert_eq!(second["content"][0]["text"], "second");
    }

    #[tokio::test]
    async fn server_that_closes_without_the_answer_is_an_error() {
        let body = format!("read l; {}", list_reply("999", "other"));
        let err = start_fake(&body, &[]).await.err().expect("start must fail");
        assert_eq!(err.kind(), io::ErrorKind::UnexpectedEof);
    }

    #[tokio::test]
    async fn error_reply_with_a_null_id_ends_the_call() {
        let body = format!(
            "read l; {}; read l; {}; read l; sleep 30",
            list_reply("2", "t"),
            r#"echo '{"jsonrpc":"2.0","id":null,"error":{"code":-32700,"message":"Parse error"}}'"#,
        );
        let client = start_fake(&body, &[]).await.unwrap();
        let called = tokio::time::timeout(
            std::time::Duration::from_secs(5),
            client.call_tool("t", json!({})),
        )
        .await
        .expect("the call ended");
        let err = called.expect_err("the call failed");
        assert!(err.to_string().contains("Parse error"), "{err}");
    }

    #[tokio::test]
    async fn result_reply_with_a_null_id_is_not_the_answer() {
        let body = format!(
            "read l; {}; {}",
            list_reply("null", "null-id"),
            list_reply("2", "listed")
        );
        let client = start_fake(&format!("{body}; read l"), &[]).await.unwrap();
        assert_eq!(tool_names(&client), ["listed"]);
    }

    #[tokio::test]
    async fn env_name_that_is_not_a_plain_name_is_an_error() {
        // SAFETY: a variable that no other test reads.
        unsafe { std::env::set_var("MCP_EQ_VAR", "sub=value") };
        let body = format!(
            "read l; {}; read l",
            list_reply("2", "${MCP_EQ_VAR:-unset}")
        );
        for name in ["MCP_EQ_VAR=sub", "", "A\0B"] {
            let err = start_fake(&body, &[name.to_string()])
                .await
                .err()
                .expect("start must fail");
            assert_eq!(err.kind(), io::ErrorKind::InvalidInput, "{name:?}");
        }
    }
}
