# Security Policy

## Supported Versions

Strands Shell is pre-1.0 and under active development. Security fixes are
applied to the latest released version.


## What Is a Security Issue

Strands Shell is an in-process mediation layer for AI agents, not a hardened
sandbox. A bypass of any control that the Kernel boundary is meant to enforce is
treated as a security issue, including:

- Reading or writing files beyond explicitly bound paths (filesystem
  mediation bypass)
- Bypassing the URL checks for `curl` or `http_request`, or the address checks
  on hostnames Shell resolves, to reach private networks or metadata services
- Exposing injected HTTP credentials outside the documented trust boundary,
  including sending them to a URL outside their configured prefix or forwarding
  them on a redirect (see [Trusted HTTP proxies](#trusted-http-proxies))
- Escaping Kernel mediation to make direct syscalls, `fork`/`exec`, or
  otherwise reach the host environment
- Crafted input that causes the shell engine to panic, consume unbounded
  memory, or hang indefinitely (e.g. unbounded recursion in the parser, Lua
  memory exhaustion without limits)
- Injected credentials appearing in command output, error messages,
  environment variable dumps, or the Lua scripting context accessible to the
  agent
- Using symlinks, `..` components, or race conditions in bind mounts to
  escape the declared filesystem boundary
- Discrepancies between how the SSRF guard parses a URL and how the HTTP
  client interprets it (e.g. userinfo injection, encoding tricks, scheme
  confusion)
- One MCP client session accessing state (VFS, environment, credentials)
  belonging to another session on the same server process


## Security Architecture

The security boundary is the **Kernel trait** (`src/os.rs`). All filesystem,
network, and credential operations flow through this interface. The default
`VfsKernel` implementation enforces:

1. **Filesystem isolation** — in-memory VFS with explicit bind mounts; no path
   can escape declared mounts
2. **Network access** — Shell checks the requested URL against the `network`
   setting's `allowed_urls` and `access`. `"deny"` refuses every URL that
   `allowed_urls` does not list. `"all"` turns off the address checks below, which then belong to the
   embedder. Under the default, `"public"`, and under `"deny"`, its native
   resolver (`SafeResolver`) also filters the addresses returned for the hostname
   Shell connects to, whether it belongs to the destination or a proxy.
   The filter blocks RFC1918, link-local, loopback, IMDS,
   `0.0.0.0/8`, two cloud metadata addresses outside `169.254.0.0/16`, and
   the IPv4 address inside IPv4-mapped, IPv4-compatible, IPv4-translated, NAT64
   (`64:ff9b::/96`; all of `64:ff9b:1::/48`), 6to4, and Teredo IPv6 addresses.
   A NAT64 network that uses its own prefix is not covered
3. **Credential injection** — Shell matches the configured URL prefix at path
   boundaries and injects the credential only on the original request. On
   that request and its redirect chain, `curl` requests a complete, uncompressed
   response. It withholds partial or encoded bodies it cannot inspect. A `HEAD`
   or `304 Not Modified` response can still return metadata about an encoded
   representation when it has no body.
   Before following a redirect or returning headers or body bytes to the agent,
   `curl` filters the injected value in its literal, URL-encoded, form-encoded,
   and JSON-escaped spellings. Shell recognizes those escapes even when a
   response mixes text with JSON. This is a best-effort defense against
   accidental reflection. Grant credentials only to services you trust with the
   original value. A service that receives a key can transform it in other ways.
4. **No syscalls** — pure userspace shell; no `fork`, `exec`, or raw syscall paths

Custom Kernel implementations (for embedding in other runtimes) carry their own
security properties. Reports about the `VfsKernel` implementation are in scope;
reports about third-party Kernel implementations should go to those maintainers.

### Trusted HTTP proxies

The default native kernel trusts the proxy you configure in the host process
environment. Keep these settings under operator control. `HTTP_PROXY` and
`HTTPS_PROXY` select proxies for HTTP and HTTPS destinations. `ALL_PROXY`
provides a fallback. `NO_PROXY` lists destinations to reach directly. Each
variable also has a lowercase form. Uppercase takes precedence. To use direct
connections for all destinations, unset both forms of `HTTP_PROXY`, `HTTPS_PROXY`,
and `ALL_PROXY`.
When `REQUEST_METHOD` is set, the native client ignores environment proxies.

Shell checks the requested URL on either route. By default, it rejects a proxy
hostname that resolves only to blocked addresses. If the proxy resolves the
destination, configure the proxy to enforce your destination address restrictions.

A proxy can read injected credentials on plain HTTP requests or when it
terminates TLS for inspection. A proxy that only tunnels a verified HTTPS
connection cannot read the headers. The default native client uses bundled
Mozilla roots, so it rejects an inspection certificate trusted only by the host
operating system. Shell's `curl -k` (`--insecure`) disables
certificate verification, so Shell cannot authenticate the destination. The
agent can read response bodies. Trust the destination and any proxy that can
read credentials to keep them out of responses.

## Out of Scope

The following are explicitly **not** part of the security boundary and will not
be treated as security issues:

- Resource exhaustion via CPU/memory within configured limits (limits are
  best-effort, use OS-level cgroups for hard guarantees)
- Speculative execution and side-channel attacks (same-process architecture,
  use VM isolation for this threat model)
- Multi-tenancy within a single OS process (documented non-goal, one Shell
  instance per session is the contract)
- Agent reading files it was explicitly granted access to via binds (working
  as designed, the bind is the grant)
- Lua scripts consuming memory up to configured limits (limits are advisory,
  Lua sandbox is not a security boundary)

See the [Security Model](README.md#security-model) in the README for the full
threat model and guidance on running Strands Shell inside VM- or container-level
isolation when stronger guarantees are required.


## Reporting Security Issues

Amazon Web Services (AWS) is dedicated to the responsible disclosure of security vulnerabilities.

We kindly ask that you **do not** open a public GitHub issue to report security concerns.

Instead, please submit the issue to the AWS Vulnerability Disclosure Program via [HackerOne](https://hackerone.com/aws_vdp) or send your report via [email](mailto:aws-security@amazon.com).

For more details, visit the [AWS Vulnerability Reporting Page](http://aws.amazon.com/security/vulnerability-reporting/).

Thank you in advance for collaborating with us to help protect our customers.
