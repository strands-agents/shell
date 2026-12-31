<div align="center">
  <div>
    <a href="https://strandsagents.com">
      <picture>
        <source media="(prefers-color-scheme: dark)" srcset="https://strandsagents.com/latest/assets/wordmark-github-dark.svg">
        <img src="https://strandsagents.com/latest/assets/wordmark-github-light.svg" alt="Strands" width="320">
      </picture>
    </a>
  </div>

  <h1>
    Strands Shell
  </h1>

  <h2>
    Give your agent a shell without giving it the keys to your machine.
  </h2>

  <div align="center">
    <a href="https://pypi.org/project/strands-shell/"><img alt="Python" src="https://img.shields.io/badge/Python-3.10%2B-blue?logo=python"/></a>
    <a href="https://www.npmjs.com/package/@strands-agents/shell"><img alt="Node" src="https://img.shields.io/badge/Node-18%2B-green?logo=nodedotjs"/></a>
    <a href="#license"><img alt="License" src="https://img.shields.io/badge/License-Apache_2.0-blue"/></a>
    <a href="https://discord.gg/strands"><img alt="Strands Discord" src="https://img.shields.io/badge/Discord-Strands-5865F2?logo=discord&logoColor=white"/></a>
  </div>

  <p>
    <a href="https://strandsagents.com/docs/user-guide/shell/">Documentation</a>
    ◆ <a href="#mcp-server">MCP Server</a>
    ◆ <a href="#python">Python</a>
    ◆ <a href="#nodejs">Node.js</a>
  </p>
</div>

---

Agents run shell commands in tight loops: Install deps, run tests, grep for errors, iterate. Those loops need speed and isolation. 

Strands Shell is a Bourne-compatible shell that runs in-process. `grep`, `sed`, `jq`, `curl`, `find`, 50+ commands and it does this without fork, exec, syscalls, or cold starts. You choose which host files to expose and which URLs receive credentials. The default native kernel permits public destinations and restricts access to private networks.

| | Docker | Cloud sandbox | Strands Shell |
|---|---|---|---|
| **Cold start** | ~200ms | ~1s (network) | <1ms |
| **Isolation** | Container namespace | MicroVM | In-process VFS |
| **Network** | iptables / sidecar | Platform policy | URL checks and address filtering |
| **Secrets** | Env vars (agent can read them) | Platform-specific | Kernel injects credentials into matching requests |
| **Setup** | Docker daemon | API key + network | `pip install strands-shell` |
| **Platforms** | Linux | Cloud-only | macOS, Linux, WASM |

## Quick Start

### MCP (works with any agent framework)

Drop this into your MCP client config:

```json
{
  "mcpServers": {
    "shell": {
      "command": "uvx",
      "args": ["strands-shell", "--mcp"]
    }
  }
}
```

That's it and your agent gets `shell`, `read_file`, `write_file`, `list_dir`. All mediated through the Kernel.

### Python

```bash
pip install strands-shell
```

```python
import strands_shell

shell = strands_shell.Shell(
    binds=[strands_shell.Bind("/my/project", "/workspace", mode="copy")],
    credentials=[strands_shell.Cred("https://api.example.com/", env_var="API_TOKEN")],
    network=strands_shell.Network(access="deny", allowed_urls=["https://api.example.com/"]),
)

out = shell.run("grep -rn TODO /workspace")
print(out.stdout)
```

### Node.js

```bash
npm install @strands-agents/shell
```

```javascript
import { Shell } from '@strands-agents/shell'

const shell = await Shell.create({
  binds: [{ source: '/my/project', destination: '/workspace', mode: 'copy' }],
})
const out = await shell.run('grep -rn TODO /workspace')
console.log(out.stdout)
```

### Rust

```bash
cargo add strands-shell
```

```rust
use strands_shell::Shell;

let mut shell = Shell::builder()
    .bind("/my/project", "/workspace")
    .build()?;

let out = shell.run("grep -rn TODO /workspace").await;
println!("{}", out.stdout);
```

The shell runs pipeline stages with `tokio::task::spawn_local`, so call it inside a
`tokio::task::LocalSet`. See the [crate docs](https://docs.rs/strands-shell) for the full API.

## How It Works

```mermaid
flowchart TB
    agent["Your agent code\n(Strands, LangGraph, Pydantic AI, etc)"]
    agent -->|"MCP / Python / Node.js"| shell

    subgraph shell ["Strands Shell"]
        direction TB
        subgraph kernel ["Kernel (mediation boundary)"]
            vfs["VFS: isolated filesystem"]
            net["Network: SSRF guard + allowlist"]
            creds["Credentials: injected per-URL"]
            limits["Limits: timeout, output, fds"]
        end
        engine["Shell engine: parser, 26 builtins, 54 commands, Lua 5.4"]
    end
```

Written in Rust, with native bindings for Python (PyO3) and Node.js (napi-rs). State persists across `run()` calls (env vars, working directory, functions). The filesystem is shared.

## Configuration

```python
shell = strands_shell.Shell(
    binds=[
        strands_shell.Bind("/host/project", "/workspace", mode="copy"),
        strands_shell.Bind("/tmp/output", "/output", mode="direct"),
    ],
    credentials=[
        strands_shell.Cred("https://api.example.com/", env_var="API_TOKEN"),
    ],
    network=strands_shell.Network(
        access="deny",
        allowed_urls=["https://api.example.com/", "https://pypi.org/"],
    ),
    timeout=30.0,
    env={"PROJECT": "demo"},
    limits=strands_shell.Limits(
        max_output=1 << 20,
        max_file_size=10 << 20,
    ),
)
```

> ⚠️ **`mode: "direct"` mounts are live.** The agent can read and modify host files in real time. Use only for designated output directories. Never direct-bind directories containing secrets, credentials, or configuration you don't want the agent to modify.
>
> A direct bind grants the host directory or file it named when the shell was built. Changes inside it show up live, but the bind keeps that object even if its path is later renamed or replaced on the host. If the source is removed and made again, the bind does not see the new one until you build a new shell. On Linux, every access through it fails with "bind source was removed on the host"; on other systems it shows the removed, empty directory. A symbolic link under the bind is followed only while it stays inside it: a link whose `..` climbs above the bind root is refused even if it comes back in, and an absolute link must spell the bind source as configured or by its canonical path. `rmdir` and `mv` of the bind point itself fail with `EBUSY`, and `mv` of a symbolic link renames the link, not its target.

### Network access

`network` sets what `curl` may reach. Its `allowed_urls` are URL prefixes granted whatever `access` says, and `access` decides every other URL:

| `access` | URLs not in `allowed_urls` |
|---|---|
| `"deny"` | Refused. With no `allowed_urls`, the shell has no network access. |
| `"public"` (default) | Public addresses only. Private addresses, RFC 6598 shared addresses (`100.64.0.0/10`), loopback, link-local and cloud metadata addresses are refused. |
| `"all"` | Every `http://` and `https://` URL, with no address checks. Use it only when something outside the shell limits what it can reach. It takes no `allowed_urls`. |

```python
# Only api.example.com, nothing else.
shell = strands_shell.Shell(
    network=strands_shell.Network(access="deny", allowed_urls=["https://api.example.com/"]),
)
```

```javascript
const shell = await Shell.create({
  network: { access: 'deny', allowedUrls: ['https://api.example.com/'] },
})
```

Leaving `access` out keeps the level a [config file](#toml) sets, or `"public"` without one, so adding URLs in code never widens access. The top-level `allowed_urls` / `allowedUrls` option is shorthand for a `network` with only that list, and can't be combined with `network`. Under `"deny"` and `"public"`, an `allowed_urls` entry whose host is a name (other than `localhost`) still has the addresses it resolves to checked, so a name that resolves to a private address is refused. Grant an internal endpoint by its IP address, for example `http://10.0.0.5:8080/`.

### Inspecting configuration

A constructed shell exposes a read-only snapshot of how it was configured. This
is useful when you embed Strands Shell as a sandbox in a larger framework and
need to build tool descriptions, surface the network allowlist, or report the
active resource caps from a shell object you were handed.

```python
shell = strands_shell.Shell(
    network=strands_shell.Network(access="deny", allowed_urls=["https://api.example.com/"]),
    credentials=[strands_shell.Cred("https://api.example.com/", env_var="API_TOKEN")],
    timeout=30.0,
)

cfg = shell.config           # a frozen ShellConfig snapshot
cfg.network                  # Network(access='deny', allowed_urls=('https://api.example.com/',))
cfg.network.access           # 'deny'
cfg.timeout                  # 30.0
cfg.credentials[0].url       # 'https://api.example.com/'
cfg.credentials[0].env_var   # 'API_TOKEN'  (the secret value is never exposed)
```

```javascript
const shell = await Shell.create({
  network: { access: 'deny', allowedUrls: ['https://api.example.com/'] },
  credentials: [{ url: 'https://api.example.com/', envVar: 'API_TOKEN' }],
  timeout: 30,
})

const cfg = await shell.config()   // a deep-frozen snapshot object
cfg.network                        // { access: 'deny', allowedUrls: ['https://api.example.com/'] }
cfg.network.access                 // 'deny'
cfg.timeout                        // 30
cfg.credentials[0].envVar          // 'API_TOKEN'  (the secret value is never exposed)
```

The snapshot reports binds, credentials, network access, environment
variables, umask, timeout, and resource limits. Credential **secrets are never
included** — each entry reports its URL pattern, kind, and source (a literal
token was supplied, or the name of the environment variable it is read from),
so you can reason about credentials without the agent or your tooling ever
seeing the secret itself.

### TOML

You can load all of this from a config file instead, passed as `config_file=` in Python, `configFile` in Node, or `--config` on the CLI. Settings in code add to the file's rather than replacing them: binds, credentials, env and `allowed_urls` from both apply, and a value such as `[network] access` or `umask` is overridden only when code sets it. So a file's `allowed_urls` still apply under `access = "deny"` set in code.

```toml
[network]
access = "deny"
allowed_urls = ["https://api.openai.com/v1/"]

[[bind]]
mode = "copy"
source = "/host/project"
destination = "/workspace"

[[cred]]
url = "https://api.openai.com/v1/"
methods = ["POST"]
kind = "bearer"
api_key_env = "OPENAI_API_KEY"

[[mcp]]
name = "my-tools"
command = "/path/to/mcp-server"
args = ["--stdio"]
env = ["MY_TOOLS_TOKEN"]
```

`methods` limits a `[[cred]]` entry to the listed HTTP methods. Shell never sends a credential with `TRACE` or `TRACK`, whose reply repeats the request. If `methods` lists them next to other methods, Shell ignores them and prints a warning when it loads the config, once per process for each entry. The warning names the entry by the scheme, host, port and path of its URL, so a path that holds a key is printed. Entries with the same name share one warning, and an entry whose URL does not parse is named by its position, such as `#2`, so another such entry at that position gets no second warning. Shell remembers 1024 names; an entry past that is warned about on every load. If it lists nothing else, the config is refused. Shell checks a `TRACE` or `TRACK` reply for the credentials the URL has for `GET`, `HEAD`, `POST`, `PUT`, `PATCH`, `DELETE` and `OPTIONS`. It does not check the reply for a credential that `methods` limits to another method.

Put a bearer token or a query key in a `[[cred]]` entry rather than in a header given to `curl -H`. Shell attaches a `[[cred]]` credential only to the first request and never on a redirect. With `-L`, `Authorization`, `Cookie` and `Proxy-Authorization` given with `-H` stay on the first origin unless you pass `--location-trusted`, and other headers given with `-H`, such as `X-Api-Key`, follow redirects as in curl. `[[cred]]` has no kind for a custom header, so a request that needs a key in a header such as `X-Api-Key` should not use `-L` when it can be redirected to another origin (another host, port or scheme).

For `[[cred]]` entries with `kind = "query"`, set `param` to the parameter name.
Supply the original key in `api_key` or in the environment variable named by
`api_key_env`. Shell URL-encodes the name and value when it builds the request.
For example, supply `demo/key` for a key containing a slash. If you previously
encoded that slash as `%2F` in your configuration, change it back to `/`.

## MCP Server

The built-in [MCP](https://modelcontextprotocol.io/) server exposes the shell over JSON-RPC on stdio, working with anything that speaks MCP.

```sh
uvx strands-shell --mcp                          # bare in-memory sandbox
uvx strands-shell --config sandbox.toml --mcp    # with mounts + credentials
```

If you declare `[[mcp]]` servers in your TOML config, they show up as Lua modules inside the shell. Call `require("my_tools")` and you get a table of the server's tools. Each server starts with only `PATH` and `HOME` from your process's environment (on Windows, `PATH`, `PATHEXT`, `SYSTEMROOT`, `WINDIR`, `COMSPEC`, `TEMP`, `TMP`, `USERPROFILE`, `APPDATA` and `LOCALAPPDATA`, but not `HOME`), plus the variables its `env` list names. A Windows server that reads another variable, such as `SystemDrive`, `ProgramData`, `ProgramFiles`, `USERNAME`, `HOMEDRIVE`, `HOMEPATH` or `PROCESSOR_ARCHITECTURE`, needs it listed in `env`. A name that is empty or contains `=` or NUL is an error, and a name your process does not have set is skipped without one. `--config`, `config_file=`, `configFile` and Rust's `ShellBuilder::config_file` read `env`; Rust's `parse_config` and `load_config` refuse a config whose `[[mcp]]` table sets a non-empty `env`, because the entries they return cannot carry it. Each tool call from Lua goes to the Kernel's `check_command` first, as a command named after the server's Lua module (`my_tools`), with the tool name and the arguments as JSON for its arguments. A rule for a shell command of the same name therefore also decides that server's tool calls, unless the rule looks at `CommandRequest::is_tool_call()`, which is true for a tool call and false for a command. A Kernel that allows only the commands on a list refuses every tool call of a server until the module name is on that list. The call's result goes to `command_finished`, or to `command_dropped` if the Lua script abandons the call. If the Kernel's `command_finished` returns an error, the Lua call fails with that error although the server has run the tool. A server that sends a line longer than 64 MiB has its connection ended, and its later tool calls fail.

**Upgrade note.** A server no longer inherits your process's environment. If a server reads a variable that is not in the list above, such as `AWS_PROFILE`, `AWS_REGION`, `GITHUB_TOKEN`, `HTTPS_PROXY` or `SSL_CERT_FILE`, add its name to that server's `env` list:

```toml
[[mcp]]
name = "my-tools"
command = "/path/to/mcp-server"
env = ["AWS_PROFILE", "AWS_REGION"]
```

A server that starts without a variable it has a default for runs with that default and reports nothing, so check the `env` list of each server when you upgrade. A server that fails to start is reported on stderr in a line that names its entry, its Lua module is missing, and the other servers start all the same. When the server closed before it finished starting, the line also says which variables a server starts with:

```
strands-shell: mcp: [[mcp]] my-tools: the server closed before it finished starting; a server starts with only PATH, HOME and the variables its env list names; if it needs another variable from this process's environment, add its name to env in its [[mcp]] table
```

A tool call to a server that has closed since it started fails with `my_tools.<tool>: MCP server closed;` followed by the same text. The other servers go on answering.

**Windows.** When a shell is dropped, each server's input is closed and, one second later, only the process Shell started is stopped. A server started through a launcher runs as a child of that process: `npx`, for example, starts through `cmd`. Such a server keeps running after the shell is dropped if it does not exit when its input ends, and while it runs, dropping the tokio runtime that started it waits for it. In Python each `Shell` owns its runtime, so dropping the `Shell` itself can wait. In Node the `Shell` runs on a worker thread of its own: JavaScript does not wait when the `Shell` is collected, but that worker thread waits and stays alive with the server. A server that exits at end-of-input is not affected. On Unix the launcher and the server are stopped together.

When a `Shell` is dropped (in Python or Node, when the object is freed), the input of each server it started is closed, so a server that shuts down at end-of-input can finish its work. The drop does not wait. A server still running one second later gets `SIGTERM`, and one second after that `SIGKILL`; on Windows there is no `SIGTERM` step and the server is killed after one second. If your process exits within those seconds, a server that does not exit at end-of-input is left running. On Unix each server runs in its own process group: both signals go to the whole group, so a server started through a launcher such as `npx` or `uvx` stops too, and a Ctrl-C typed at the terminal does not reach the servers. A process that ends through `std::process::exit` or a signal, as the `strands-shell` CLI does, sends its servers no signal: they read end-of-input when the process is gone.

## Security Model

> **Strands Shell is a mediation layer, not a security sandbox.** Its Kernel checks file and network operations in the same process as your application. Memory-safety exploits in the shell engine, timing side channels, and attackers who control the host process are outside this boundary. For multi-tenant or adversarial workloads, run each Shell instance inside a container or microVM.

**What the default Kernel controls**

- Files: only bound paths exist, everything else is hidden.
- Network: The native kernel checks the requested URL against the `network` setting. By default it blocks private addresses, including when it resolves a destination or proxy hostname. `"deny"` blocks everything not listed, and `"all"` turns the address checks off. Configure a [trusted HTTP proxy](SECURITY.md#trusted-http-proxies) to check the destination addresses it resolves.
- Secrets: The kernel adds credentials to matching requests without putting them in the agent's environment. It never re-injects them on redirects, even back to the same host.
- Syscalls: there are none; no `fork`, no `exec` because the shell is pure userspace.

If you bypass any of these, report it. See [SECURITY.md](SECURITY.md).

**Limits (best-effort):** timeouts, output caps, fd limits, inode limits. These catch runaway agents but won't stop someone actively trying to break out. OS-level isolation for that.

**Multi-tenant:** a Shell instance is single-owner. If you're serving multiple agents, create one Shell per session. Construction is cheap (no containers, no VMs, just an in-memory VFS), so spinning up per-request is the intended pattern.

### Secure Defaults

Grant only the access your agent needs.

- **Prefer `mode: "copy"` over `mode: "direct"` for source code.** Copy-on-create isolates the agent from your live files. Use `direct` only for output directories where the agent needs to persist results.
- **Scope binds narrowly.** Bind `/my/project/src` rather than `/my/project` or `/`. The agent doesn't need your `.git/`, `.env`, or `node_modules/`.
- **Limit internal access.** Use `network`'s `allowed_urls` to grant access to specific internal endpoints, by IP address.
- **Turn off what you don't need.** If the agent needs no network, or only a few APIs, set `network` to `access="deny"` and list those APIs in its `allowed_urls`. This also limits where the agent can send data.
- **Rely on adjustable timeouts.** Commands run under an adjustable per-command timeout, defaulting to 30 seconds, which bounds runaway commands out of the box. Set `timeout` to raise or lower it for your agent loop.
- **Use limits.** Set `max_output` to prevent agents from filling memory with unbounded command output (1MB is a good default).

## Commands

Strands Shell supports builtins, commands, and Bourne-compatible shell features such as pipes, loops, functions, and subshells.

The commands agents use constantly: `grep`, `find`, `cat`, `head`, `tail`, `jq` for reading and searching. `sed`, `sort`, `tr`, `cut` for transforming output. `cp`, `mv`, `rm`, `mkdir` for managing files. `curl` for HTTP (SSRF-guarded, credentials auto-injected). `lua` for scripting when shell gets awkward.

See [Command behaviors](docs/command-compatibility.md) for each command’s reference and known deviations.

The [full command reference](https://strandsagents.com/docs/user-guide/shell/commands/) has the inventory with implementation status, supported flags, and known gaps vs GNU coreutils.

## File Operations API

Read and write files without going through a shell command:

```python
shell.write_file("/workspace/note.txt", b"hello")
data = shell.read_file("/workspace/note.txt")
entries = shell.list_files("/workspace")
shell.remove_file("/workspace/note.txt")
```

## Contributing

See [CONTRIBUTING.md](CONTRIBUTING.md). Bug reports and design questions are just as useful as PRs.

## Community

[Discord](https://discord.com/invite/strands) if you want to talk about it.

## License

Apache-2.0

## Security

If you find a security issue, report it privately instead of opening a public issue. Bypasses of filesystem mediation, SSRF protection, or credential injection qualify. See [SECURITY.md](SECURITY.md).
