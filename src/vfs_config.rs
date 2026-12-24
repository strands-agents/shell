use std::io;
use std::path::Path;
use std::time::Duration;

use serde::Deserialize;

#[cfg(not(target_arch = "wasm32"))]
use crate::mcp_client::McpConfigEntry;
use crate::vfs::{self, LASH_GID, LASH_UID, ROOT_GID, ROOT_UID, Vfs};

/// The user-facing resource caps expressed in the TOML `[limits]` table.
///
/// This is a *config* type, deliberately separate from
/// [`crate::os::ProcessLimits`] (the runtime process-state type that is
/// re-armed on every MCP `tools/call`). It carries caps from two different
/// subsystems — process-level (`max_depth`, `max_output`, `max_fds`,
/// `max_bg_jobs`, `max_pipeline`, `max_input`, `timeout`) and VFS-level
/// (`max_file_size`, `max_inodes`) — and [`crate::shell::ShellBuilder::config_file`]
/// routes each field to where it belongs. Keeping them together here matches
/// how users think about "limits" without conflating the two runtime concepts.
///
/// Every field is optional: an omitted key leaves the builder's default in
/// place rather than resetting it. Unknown keys are rejected so typos like
/// `timeout_seconds` fail loudly instead of being silently ignored.
#[derive(Deserialize, Default)]
#[serde(default, deny_unknown_fields)]
pub struct LimitsConfig {
    // Process-level caps.
    pub max_depth: Option<u32>,
    pub max_output: Option<usize>,
    pub max_fds: Option<usize>,
    pub max_bg_jobs: Option<usize>,
    pub max_pipeline: Option<usize>,
    pub max_input: Option<usize>,
    /// Per-command wall-clock timeout, in whole seconds. Omit for no timeout;
    /// a value of `0` is rejected at build time (it would expire every command
    /// immediately — there is no "unlimited" sentinel).
    #[serde(deserialize_with = "deserialize_opt_timeout")]
    pub timeout: Option<Duration>,
    // VFS-level caps.
    pub max_file_size: Option<usize>,
    pub max_inodes: Option<usize>,
}

fn deserialize_opt_timeout<'de, D: serde::Deserializer<'de>>(
    d: D,
) -> Result<Option<Duration>, D::Error> {
    let secs: Option<u64> = Option::deserialize(d)?;
    Ok(secs.map(Duration::from_secs))
}

/// Configuration for initializing a VFS.
///
/// Example TOML:
/// ```toml
/// umask = "022"
///
/// [[bind]]
/// mode = "copy"
/// source = "/home/user/project"
/// destination = "/home/lash/project"
///
/// [[mcp]]
/// name = "my-server"
/// command = "/path/to/mcp-server"
/// args = ["--flag", "value"]
/// ```
// `parse_config` reads a file through `VfsConfigFile`, which repeats these fields and
// their serde attributes: change both together. The test
// `parse_config_and_a_plain_deserialize_read_every_field_alike` compares the two.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct VfsConfig {
    #[serde(default = "default_umask", deserialize_with = "deserialize_octal")]
    pub umask: u32,
    #[serde(default)]
    pub bind: Vec<BindEntry>,
    #[serde(default)]
    pub cred: Vec<CredEntry>,
    /// The `[[mcp]]` servers, without their `env` lists: servers started from these
    /// entries with [`crate::mcp_client::start_clients`] get only the variables in
    /// [`crate::mcp_client::BASE_ENV`]. [`ShellBuilder::config_file`](crate::ShellBuilder::config_file)
    /// passes each server the variables its `env` list names.
    #[cfg(not(target_arch = "wasm32"))]
    #[serde(default)]
    pub mcp: Vec<McpConfigEntry>,
    #[serde(default)]
    pub limits: Option<LimitsConfig>,
    /// SSRF allowlist — URL prefixes `curl` may reach. Mirrors the builder's
    /// `allow_url` / the bindings' `allowed_urls`.
    #[serde(default)]
    pub allowed_urls: Vec<String>,
    /// The `[network]` table: what `curl` may reach.
    #[serde(default)]
    pub network: Option<NetworkConfig>,
    /// Environment variables seeded into the shell. A TOML `[env]` table.
    /// Ordered (BTreeMap) so config application is deterministic.
    #[serde(default)]
    pub env: std::collections::BTreeMap<String, String>,
}

fn default_umask() -> u32 {
    0o022
}

impl Default for VfsConfig {
    fn default() -> Self {
        Self {
            umask: default_umask(),
            bind: Vec::new(),
            cred: Vec::new(),
            #[cfg(not(target_arch = "wasm32"))]
            mcp: Vec::new(),
            limits: None,
            allowed_urls: Vec::new(),
            network: None,
            env: std::collections::BTreeMap::new(),
        }
    }
}

fn deserialize_octal<'de, D: serde::Deserializer<'de>>(d: D) -> Result<u32, D::Error> {
    let s = String::deserialize(d)?;
    u32::from_str_radix(&s, 8).map_err(serde::de::Error::custom)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BindEntry {
    #[serde(default = "default_mode")]
    pub mode: BindMode,
    pub source: String,
    pub destination: String,
    #[serde(default)]
    pub readonly: bool,
}

fn default_mode() -> BindMode {
    BindMode::Copy
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum BindMode {
    Copy,
    Direct,
}

impl BindMode {
    /// The lowercase string the TOML / bindings use for this mode
    /// (`"copy"` or `"direct"`).
    pub fn as_str(self) -> &'static str {
        match self {
            BindMode::Copy => "copy",
            BindMode::Direct => "direct",
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CredEntry {
    pub url: String,
    #[serde(default)]
    pub methods: Vec<String>,
    pub kind: CredKind,
    pub api_key: Option<String>,
    pub api_key_env: Option<String>,
    /// Query parameter name (required for kind = "query")
    pub param: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum CredKind {
    Bearer,
    Query,
}

impl CredKind {
    /// The lowercase string the TOML / bindings use for this kind
    /// (`"bearer"` or `"query"`).
    pub fn as_str(self) -> &'static str {
        match self {
            CredKind::Bearer => "bearer",
            CredKind::Query => "query",
        }
    }
}

/// The TOML `[network]` table.
///
/// ```toml
/// [network]
/// access = "deny"
/// allowed_urls = ["https://api.example.com/"]
/// ```
///
/// `allowed_urls` here and the top-level `allowed_urls` both add to the same
/// list.
#[derive(Deserialize, Default)]
#[serde(deny_unknown_fields)]
pub struct NetworkConfig {
    /// Mirrors the builder's `default_url_access`. `None` when the table
    /// leaves it out, so the builder's value stands.
    #[serde(default)]
    pub access: Option<UrlAccess>,
    /// URL prefixes `curl` may reach whatever `access` says.
    #[serde(default)]
    pub allowed_urls: Vec<String>,
}

/// What `curl` may reach beyond the URLs listed in `allowed_urls`.
///
/// A URL that matches an `allowed_urls` entry is not subject to this
/// setting; it decides every other URL.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
#[non_exhaustive]
pub enum UrlAccess {
    /// Refuse every URL not in `allowed_urls`. With an empty list, the shell
    /// has no network access.
    Deny,
    /// Allow public addresses and refuse private, loopback, link-local and
    /// cloud metadata addresses (the SSRF guard).
    #[default]
    Public,
    /// Allow every `http://` and `https://` URL with no address checks. The
    /// embedder is responsible for network isolation.
    All,
}

impl UrlAccess {
    /// The lowercase string the TOML / bindings use for this setting
    /// (`"deny"`, `"public"` or `"all"`).
    pub fn as_str(self) -> &'static str {
        match self {
            UrlAccess::Deny => "deny",
            UrlAccess::Public => "public",
            UrlAccess::All => "all",
        }
    }
}

impl std::str::FromStr for UrlAccess {
    type Err = io::Error;

    fn from_str(s: &str) -> io::Result<Self> {
        match s {
            "deny" => Ok(UrlAccess::Deny),
            "public" => Ok(UrlAccess::Public),
            "all" => Ok(UrlAccess::All),
            other => Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("network access must be \"deny\", \"public\" or \"all\", not {other:?}"),
            )),
        }
    }
}

/// Parse a VFS config from a TOML string.
///
/// The [`McpConfigEntry`] values in [`VfsConfig::mcp`] cannot carry an `[[mcp]]` table's
/// `env` list, so this refuses a config in which any `[[mcp]]` table sets a non-empty
/// `env`, rather than return a server that would start without those variables. Load such
/// a file with [`ShellBuilder::config_file`](crate::ShellBuilder::config_file), which
/// passes each server the variables its `env` list names.
///
/// # Errors
///
/// Returns [`io::ErrorKind::InvalidInput`] for invalid TOML, an unknown key, an invalid
/// `env` name, or a non-empty `[[mcp]]` `env`.
pub fn parse_config(toml_str: &str) -> io::Result<VfsConfig> {
    let (config, mcp_env) = parse_config_keeping_mcp_env(toml_str)?;
    #[cfg(not(target_arch = "wasm32"))]
    refuse_mcp_env("parse_config", &config, &mcp_env)?;
    #[cfg(target_arch = "wasm32")]
    let _ = mcp_env;
    Ok(config)
}

/// Fail when an `[[mcp]]` table sets a non-empty `env`, which `caller` cannot pass to the
/// server. The error names the entry and the path that can.
#[cfg(not(target_arch = "wasm32"))]
fn refuse_mcp_env(caller: &str, config: &VfsConfig, mcp_env: &[Vec<String>]) -> io::Result<()> {
    for (entry, env) in config.mcp.iter().zip(mcp_env) {
        if !env.is_empty() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!(
                    "[[mcp]] {}: {caller} cannot pass env to the server; \
                     load the file with ShellBuilder::config_file",
                    entry.name
                ),
            ));
        }
    }
    Ok(())
}

/// [`VfsConfig`] as written in a file: the same fields, with each `[[mcp]]` table's `env`
/// list kept. Converted by [`split_mcp_env`], whose exhaustive pattern and literal stop
/// the two structs from drifting apart.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct VfsConfigFile {
    #[serde(default = "default_umask", deserialize_with = "deserialize_octal")]
    umask: u32,
    #[serde(default)]
    bind: Vec<BindEntry>,
    #[serde(default)]
    cred: Vec<CredEntry>,
    #[cfg(not(target_arch = "wasm32"))]
    #[serde(default)]
    mcp: Vec<crate::mcp_client::McpConfigToml>,
    #[serde(default)]
    limits: Option<LimitsConfig>,
    #[serde(default)]
    allowed_urls: Vec<String>,
    #[serde(default)]
    network: Option<NetworkConfig>,
    #[serde(default)]
    env: std::collections::BTreeMap<String, String>,
}

/// The config, and the `env` list of each `[[mcp]]` entry in order, or an error for an
/// `env` that is not a list of strings.
fn split_mcp_env(file: VfsConfigFile) -> io::Result<(VfsConfig, Vec<Vec<String>>)> {
    let VfsConfigFile {
        umask,
        bind,
        cred,
        #[cfg(not(target_arch = "wasm32"))]
        mcp,
        limits,
        allowed_urls,
        network,
        env,
    } = file;
    #[cfg(not(target_arch = "wasm32"))]
    let (mcp, mcp_env): (Vec<_>, Vec<_>) = mcp
        .into_iter()
        .map(crate::mcp_client::McpConfigToml::into_entry_and_env)
        .collect::<Result<Vec<_>, _>>()
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidInput, e))?
        .into_iter()
        .unzip();
    #[cfg(target_arch = "wasm32")]
    let mcp_env = Vec::new();
    let config = VfsConfig {
        umask,
        bind,
        cred,
        #[cfg(not(target_arch = "wasm32"))]
        mcp,
        limits,
        allowed_urls,
        network,
        env,
    };
    Ok((config, mcp_env))
}

/// Parse a VFS config from a TOML string, keeping each `[[mcp]]` entry's `env` list, in
/// order, for a caller that passes the lists to the servers. Each name is checked.
pub(crate) fn parse_config_keeping_mcp_env(
    toml_str: &str,
) -> io::Result<(VfsConfig, Vec<Vec<String>>)> {
    let file: VfsConfigFile = toml::from_str(toml_str)
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidInput, e.to_string()))?;
    let (config, mcp_env) = split_mcp_env(file)?;
    #[cfg(not(target_arch = "wasm32"))]
    for (entry, env) in config.mcp.iter().zip(&mcp_env) {
        crate::mcp_client::check_env_names(env)
            .map_err(|e| io::Error::new(e.kind(), format!("[[mcp]] {}: {e}", entry.name)))?;
    }
    Ok((config, mcp_env))
}

/// A resolved credential ready for use at runtime.
#[derive(Clone)]
pub struct ResolvedCred {
    pub url: String,
    pub methods: Vec<String>,
    pub kind: CredKind,
    pub api_key: String,
    /// Query parameter name (for kind = Query)
    pub param: Option<String>,
}

/// Why a `[[cred]]` `methods` entry of `TRACE` or `TRACK` never applies.
const TRACE_NOTE: &str = "Shell never sends a credential with TRACE or TRACK";

/// Resolve credentials from config, reading env vars as needed.
pub fn resolve_creds(creds: &[CredEntry]) -> io::Result<Vec<ResolvedCred>> {
    let mut ignored_methods = Vec::new();
    let resolved = creds
        .iter()
        .enumerate()
        .map(|(index, c)| {
            let api_key = if let Some(ref key) = c.api_key {
                key.clone()
            } else if let Some(ref env_var) = c.api_key_env {
                std::env::var(env_var).map_err(|_| {
                    io::Error::new(
                        io::ErrorKind::NotFound,
                        format!("cred: environment variable {env_var} not set"),
                    )
                })?
            } else {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "cred: must specify api_key or api_key_env",
                ));
            };
            let echoed = c
                .methods
                .iter()
                .filter(|m| crate::http_credentials::echoes_request(m))
                .count();
            if echoed > 0 && echoed == c.methods.len() {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    format!("cred {}: {TRACE_NOTE}", cred_label(index, &c.url)),
                ));
            }
            if echoed > 0 {
                ignored_methods.push(cred_label(index, &c.url));
            }
            // Validate that Query credentials have a param
            if matches!(c.kind, CredKind::Query) && c.param.is_none() {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "cred: kind=query requires param field",
                ));
            }
            Ok(ResolvedCred {
                url: c.url.clone(),
                methods: c
                    .methods
                    .iter()
                    .filter(|m| !crate::http_credentials::echoes_request(m))
                    .map(|m| m.to_uppercase())
                    .collect(),
                kind: c.kind,
                api_key,
                param: c.param.clone(),
            })
        })
        .collect::<io::Result<Vec<_>>>()?;
    for label in ignored_methods {
        if first_trace_warning(&label) {
            eprintln!(
                "strands-shell: cred {label}: ignoring TRACE and TRACK in methods: {TRACE_NOTE}"
            );
        }
    }
    Ok(resolved)
}

/// How a message names a `[[cred]]` entry: the scheme, host, port and path of its URL.
/// A URL's user name, password, query and fragment are left out of messages. An entry
/// whose URL does not parse is named by its position among the Shell's credentials, counted
/// from 1: those added with `.credential(...)` and those from a config file, in the order added.
fn cred_label(index: usize, url: &str) -> String {
    match url::Url::parse(url) {
        Ok(parsed) if parsed.has_host() => {
            let host = parsed.host_str().unwrap_or_default();
            let port = parsed.port().map(|p| format!(":{p}")).unwrap_or_default();
            format!("{}://{host}{port}{}", parsed.scheme(), parsed.path())
        }
        _ => format!("#{}", index + 1),
    }
}

/// Whether this process has not yet warned about `TRACE` or `TRACK` in the
/// methods of the `[[cred]]` that messages name `label`. An embedder that builds a
/// Shell per request sees the warning once per entry instead of on every build.
/// Entries with the same name share one warning. That includes two entries whose
/// URLs do not parse and that sit at the same position in different configs.
fn first_trace_warning(label: &str) -> bool {
    static WARNED: std::sync::Mutex<std::collections::BTreeSet<String>> =
        std::sync::Mutex::new(std::collections::BTreeSet::new());
    record_trace_warning(
        &mut WARNED
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner),
        label,
    )
}

/// How many entry names the process remembers having warned about.
const WARNED_LIMIT: usize = 1024;

/// Whether `label` is not in `warned` yet. It is added while `warned` holds fewer
/// than [`WARNED_LIMIT`] names, so the set stays small in a process that keeps
/// loading new entries. A name that no longer fits is warned about on every load.
fn record_trace_warning(warned: &mut std::collections::BTreeSet<String>, label: &str) -> bool {
    if warned.contains(label) {
        return false;
    }
    if warned.len() < WARNED_LIMIT {
        warned.insert(label.to_string());
    }
    true
}

/// Build a VFS from a config.
pub fn build_vfs(config: &VfsConfig) -> io::Result<Vfs> {
    let mut vfs = Vfs::new();
    vfs.umask = config.umask;

    // Create standard directory structure
    vfs.mkdir("/home", 0o755, ROOT_UID, ROOT_GID)?;
    vfs.mkdir("/home/lash", 0o755, LASH_UID, LASH_GID)?;
    vfs.mkdir("/tmp", 0o1777, ROOT_UID, ROOT_GID)?;
    // Override /tmp mode since mkdir applies umask
    if let Ok(ino) = vfs.resolve("/tmp", true) {
        vfs.get_mut(ino)?.mode = 0o041777;
    }
    vfs.mkdir("/usr", 0o755, ROOT_UID, ROOT_GID)?;
    vfs.mkdir("/usr/bin", 0o755, ROOT_UID, ROOT_GID)?;
    vfs.mkdir("/bin", 0o755, ROOT_UID, ROOT_GID)?;
    vfs::create_dev_nodes(&mut vfs)?;
    vfs::create_bin_links(&mut vfs)?;

    // Process bind entries
    for bind in &config.bind {
        let src = Path::new(&bind.source);
        if !src.exists() {
            return Err(io::Error::new(
                io::ErrorKind::NotFound,
                format!("bind source not found: {}", bind.source),
            ));
        }
        // Ensure parent directories exist
        let dest_parent = {
            let d = vfs::normalize(&bind.destination);
            match d.rfind('/') {
                Some(0) | None => "/".to_string(),
                Some(i) => d[..i].to_string(),
            }
        };
        vfs.mkdir_p(&dest_parent, 0o755, LASH_UID, LASH_GID)?;

        match bind.mode {
            BindMode::Copy => {
                vfs::copy_from_host(&mut vfs, src, &bind.destination, LASH_UID, LASH_GID)?;
            }
            BindMode::Direct => {
                let meta = std::fs::symlink_metadata(src)?;
                let data = if meta.is_dir() {
                    vfs::InodeData::HostDir(bind.source.clone(), bind.readonly)
                } else {
                    vfs::InodeData::HostFile(bind.source.clone(), bind.readonly)
                };
                vfs.mknod(&bind.destination, data, 0o100644, LASH_UID, LASH_GID)?;
            }
        }
    }

    Ok(vfs)
}

/// Load a VFS config from a TOML file and build the VFS.
///
/// The returned [`McpConfigEntry`] values cannot carry an `[[mcp]]` table's `env` list,
/// so this refuses a file in which any `[[mcp]]` table sets a non-empty `env`, rather
/// than return a server that would start without those variables. Load such a file with
/// [`ShellBuilder::config_file`](crate::ShellBuilder::config_file), which passes each
/// server the variables its `env` list names.
///
/// # Errors
///
/// Returns [`io::ErrorKind::InvalidInput`] for a non-empty `[[mcp]]` `env`, naming
/// `load_config`, as well as the errors of [`parse_config`], [`resolve_creds`] and
/// [`build_vfs`].
#[cfg(not(target_arch = "wasm32"))]
pub fn load_config(path: &Path) -> io::Result<(Vfs, Vec<ResolvedCred>, Vec<McpConfigEntry>)> {
    let content = std::fs::read_to_string(path)?;
    let (config, mcp_env) = parse_config_keeping_mcp_env(&content)?;
    refuse_mcp_env("load_config", &config, &mcp_env)?;
    let creds = resolve_creds(&config.cred)?;
    let mcp = config.mcp.clone();
    let vfs = build_vfs(&config)?;
    Ok((vfs, creds, mcp))
}

#[cfg(test)]
mod tests {
    /// Pins that TRACE and TRACK leave a credential's methods at load, so the
    /// kernel's own TRACE check is not the only thing keeping them out.
    #[test]
    fn trace_and_track_are_removed_from_credential_methods() {
        let entry = super::CredEntry {
            url: "https://trace-methods.example/".into(),
            methods: vec![
                "get".into(),
                " Trace ".into(),
                "TRACK".into(),
                "post".into(),
            ],
            kind: super::CredKind::Bearer,
            api_key: Some("catalog-fixture".into()),
            api_key_env: None,
            param: None,
        };
        let resolved = super::resolve_creds(&[entry]).unwrap();
        assert_eq!(resolved.len(), 1);
        assert_eq!(resolved[0].methods, ["GET", "POST"]);
    }

    #[test]
    fn a_message_names_a_cred_without_its_user_password_or_query() {
        assert_eq!(
            super::cred_label(0, "https://user:pw@api.example.com:8443/v1/?key=abc#frag"),
            "https://api.example.com:8443/v1/"
        );
        assert_eq!(
            super::cred_label(0, "https://api.example.com"),
            "https://api.example.com/"
        );
        assert_eq!(super::cred_label(2, "user:pw@no scheme?key=abc"), "#3");
        assert_eq!(super::cred_label(0, "mailto:someone?key=abc"), "#1");
    }

    #[test]
    fn a_trace_only_cred_is_refused_without_its_user_password_or_query() {
        let entry = super::CredEntry {
            url: "https://user:pw@trace-only.example/v1/?key=abc".into(),
            methods: vec!["TRACE".into()],
            kind: super::CredKind::Bearer,
            api_key: Some("catalog-fixture".into()),
            api_key_env: None,
            param: None,
        };
        let Err(error) = super::resolve_creds(&[entry]) else {
            panic!("a TRACE-only cred resolved");
        };
        assert_eq!(
            error.to_string(),
            "cred https://trace-only.example/v1/: Shell never sends a credential with TRACE or TRACK"
        );
    }

    #[test]
    fn trace_warning_is_printed_once_per_entry_name() {
        let url = "https://trace-warning.example/";
        assert!(super::first_trace_warning(url));
        assert!(!super::first_trace_warning(url));
        assert!(super::first_trace_warning(
            "https://trace-warning.example/v2/"
        ));
    }

    #[test]
    fn trace_warning_names_are_remembered_up_to_a_limit() {
        let mut warned = std::collections::BTreeSet::new();
        for n in 0..super::WARNED_LIMIT {
            assert!(super::record_trace_warning(
                &mut warned,
                &format!("https://{n}.example/")
            ));
        }
        // A name past the limit is not remembered, so it is reported each time.
        assert!(super::record_trace_warning(
            &mut warned,
            "https://later.example/"
        ));
        assert!(super::record_trace_warning(
            &mut warned,
            "https://later.example/"
        ));
        assert_eq!(warned.len(), super::WARNED_LIMIT);
        // The names that fit are still reported once.
        assert!(!super::record_trace_warning(
            &mut warned,
            "https://0.example/"
        ));
    }
}
