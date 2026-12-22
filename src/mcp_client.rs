use std::collections::HashMap;
use std::io;
use std::process::Stdio;
use std::sync::Arc;

use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin, ChildStdout};
use tokio::sync::{Mutex, oneshot};
use tokio::task::JoinHandle;

/// A tool discovered from an MCP server.
#[derive(Clone, Debug)]
pub struct McpTool {
    pub name: String,
    pub description: String,
    pub input_schema: Value,
}

/// A running MCP server connection.
pub struct McpClient {
    stdin: Mutex<ChildStdin>,
    /// Requests sent and not yet answered, filled by the task that reads the server's output.
    pending: Arc<std::sync::Mutex<Pending>>,
    reader: JoinHandle<()>,
    _child: Child,
    next_id: Mutex<u64>,
    pub tools: Vec<McpTool>,
}

/// The requests waiting for a reply, by id.
#[derive(Default)]
struct Pending {
    waiting: HashMap<u64, oneshot::Sender<io::Result<Value>>>,
    /// The server's output ended, so no reply will come.
    closed: bool,
}

/// Forgets a request's id when its caller stops waiting, so a late reply is discarded.
struct Waiting<'a> {
    pending: &'a std::sync::Mutex<Pending>,
    id: u64,
}

impl Drop for Waiting<'_> {
    fn drop(&mut self) {
        if let Ok(mut pending) = self.pending.lock() {
            pending.waiting.remove(&self.id);
        }
    }
}

impl Drop for McpClient {
    fn drop(&mut self) {
        self.reader.abort();
    }
}

fn server_closed() -> io::Error {
    io::Error::new(io::ErrorKind::UnexpectedEof, "MCP server closed")
}

/// Read the server's output and hand each reply to the request with its `id`.
///
/// Requests and notifications from the server, and replies to ids no caller waits for,
/// are skipped. An error reply with a null `id`, which a server sends when it could not
/// read a request, cannot name its request, so it ends every request then waiting.
/// A line that is not JSON also ends every waiting request, with an error. When the
/// output ends, every waiting and later request fails.
async fn read_replies(stdout: ChildStdout, pending: Arc<std::sync::Mutex<Pending>>) {
    let mut stdout = BufReader::new(stdout);
    let mut line = String::new();
    loop {
        line.clear();
        match stdout.read_line(&mut line).await {
            Ok(0) | Err(_) => break,
            Ok(_) => {}
        }
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let Ok(mut pending) = pending.lock() else {
            break;
        };
        let msg: Value = match serde_json::from_str(trimmed) {
            Ok(msg) => msg,
            Err(e) => {
                for (_, waiter) in pending.waiting.drain() {
                    let _ = waiter.send(Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        e.to_string(),
                    )));
                }
                continue;
            }
        };
        if msg.get("method").is_some() {
            continue;
        }
        match msg.get("id") {
            Some(Value::Null) if msg.get("error").is_some() => {
                for (_, waiter) in pending.waiting.drain() {
                    let _ = waiter.send(Ok(msg.clone()));
                }
            }
            Some(id) => {
                if let Some(waiter) = id.as_u64().and_then(|id| pending.waiting.remove(&id)) {
                    let _ = waiter.send(Ok(msg));
                }
            }
            None => {}
        }
    }
    if let Ok(mut pending) = pending.lock() {
        pending.closed = true;
        for (_, waiter) in pending.waiting.drain() {
            let _ = waiter.send(Err(server_closed()));
        }
    }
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

        let pending = Arc::new(std::sync::Mutex::new(Pending::default()));
        let reader = tokio::spawn(read_replies(stdout, pending.clone()));
        let mut client = Self {
            stdin: Mutex::new(stdin),
            pending,
            reader,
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

    /// Send a request and wait for its reply. No lock is held while waiting, so other
    /// requests to the same server go out and get their replies meanwhile.
    async fn request(&self, method: &str, params: Value) -> io::Result<Value> {
        let id = {
            let mut next = self.next_id.lock().await;
            let id = *next;
            *next += 1;
            id
        };
        let (reply, replied) = oneshot::channel();
        {
            let mut pending = self.pending.lock().map_err(|_| server_closed())?;
            if pending.closed {
                return Err(server_closed());
            }
            pending.waiting.insert(id, reply);
        }
        let _waiting = Waiting {
            pending: &self.pending,
            id,
        };
        self.send(&json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": method,
            "params": params,
        }))
        .await?;

        let resp = replied.await.map_err(|_| server_closed())??;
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

/// Start all MCP clients from config entries. Each server gets only the variables in
/// [`BASE_ENV`]; a config file's `env` lists apply when the [`crate::Shell`] starts them.
pub async fn start_clients(entries: &[McpConfigEntry]) -> io::Result<Vec<NamedMcpClient>> {
    let servers: Vec<_> = entries
        .iter()
        .map(|entry| McpServer {
            entry: entry.clone(),
            env: Vec::new(),
        })
        .collect();
    start_servers(&servers).await
}

/// One `[[mcp]]` server, with the variable names its `env` list gives.
#[derive(Clone)]
pub(crate) struct McpServer {
    pub(crate) entry: McpConfigEntry,
    pub(crate) env: Vec<String>,
}

/// Start each server with the variables its `env` list names.
pub(crate) async fn start_servers(servers: &[McpServer]) -> io::Result<Vec<NamedMcpClient>> {
    let mut clients = Vec::new();
    for McpServer { entry, env } in servers {
        let client = McpClient::start_with_env(&entry.command, &entry.args, env).await?;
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
///
/// The entry's `env` list is read from the config file separately (see
/// [`crate::vfs_config::parse_config`]), so this struct keeps its fields:
///
/// ```
/// let entry = strands_shell::mcp_client::McpConfigEntry {
///     name: "tools".to_string(),
///     command: "/path/to/server".to_string(),
///     args: vec!["--stdio".to_string()],
/// };
/// # let _ = entry;
/// ```
#[derive(Clone, serde::Deserialize)]
#[serde(from = "McpConfigToml")]
pub struct McpConfigEntry {
    pub name: String,
    pub command: String,
    pub args: Vec<String>,
}

/// An `[[mcp]]` table as written in TOML.
#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct McpConfigToml {
    name: String,
    command: String,
    #[serde(default)]
    args: Vec<String>,
    /// Read again by [`mcp_env_lists`].
    #[serde(default, rename = "env")]
    _env: Vec<String>,
}

impl From<McpConfigToml> for McpConfigEntry {
    fn from(toml: McpConfigToml) -> Self {
        Self {
            name: toml.name,
            command: toml.command,
            args: toml.args,
        }
    }
}

/// The `env` list of each `[[mcp]]` table in `toml_str`, in order. Names of variables in
/// this process's environment to pass to that server, on top of [`BASE_ENV`].
pub(crate) fn mcp_env_lists(toml_str: &str) -> io::Result<Vec<Vec<String>>> {
    #[derive(serde::Deserialize)]
    struct File {
        #[serde(default)]
        mcp: Vec<Table>,
    }
    #[derive(serde::Deserialize)]
    struct Table {
        #[serde(default)]
        env: Vec<String>,
    }
    let file: File = toml::from_str(toml_str)
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidInput, e.to_string()))?;
    Ok(file.mcp.into_iter().map(|table| table.env).collect())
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

    #[tokio::test]
    async fn concurrent_calls_whose_replies_depend_on_each_other_both_end() {
        let call_reply = |id: &str, text: &str| {
            format!(
                r#"echo "{{\"jsonrpc\":\"2.0\",\"id\":{id},\"result\":{{\"content\":[{{\"type\":\"text\",\"text\":\"{text}\"}}]}}}}""#
            )
        };
        // The server answers the first call only after the second call arrives.
        let body = format!(
            "read l; {}; read l; read l; {}; {}; read l",
            list_reply("2", "t"),
            call_reply("4", "second"),
            call_reply("3", "first"),
        );
        let client = start_fake(&body, &[]).await.unwrap();
        let both = tokio::time::timeout(std::time::Duration::from_secs(5), async {
            tokio::join!(
                client.call_tool("t", json!({"n": 1})),
                client.call_tool("t", json!({"n": 2}))
            )
        })
        .await
        .expect("both calls ended");
        assert_eq!(both.0.unwrap()["content"][0]["text"], "first");
        assert_eq!(both.1.unwrap()["content"][0]["text"], "second");
    }

    #[tokio::test]
    async fn a_dropped_call_does_not_hold_up_the_next() {
        let call_reply = |id: &str, text: &str| {
            format!(
                r#"echo "{{\"jsonrpc\":\"2.0\",\"id\":{id},\"result\":{{\"content\":[{{\"type\":\"text\",\"text\":\"{text}\"}}]}}}}""#
            )
        };
        // The first call is never answered; its reply would come after the second's.
        let body = format!(
            "read l; {}; read l; read l; {}; {}; read l",
            list_reply("2", "t"),
            call_reply("4", "second"),
            call_reply("3", "late"),
        );
        let client = start_fake(&body, &[]).await.unwrap();
        let first = tokio::time::timeout(
            std::time::Duration::from_millis(50),
            client.call_tool("t", json!({"n": 1})),
        )
        .await;
        assert!(first.is_err(), "the first call is still waiting");
        let second = tokio::time::timeout(
            std::time::Duration::from_secs(5),
            client.call_tool("t", json!({"n": 2})),
        )
        .await
        .expect("the second call ended")
        .unwrap();
        assert_eq!(second["content"][0]["text"], "second");
        assert!(client.pending.lock().unwrap().waiting.is_empty());
    }
}
