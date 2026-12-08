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
  on direct native connections, to reach private networks or metadata services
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
2. **Network access** — Shell checks the requested URL. On direct native
   connections, `SafeResolver` also filters the IP addresses that Shell resolves.
   By default, Shell blocks RFC1918, link-local, loopback, IMDS,
   `0.0.0.0/8`, two cloud metadata addresses outside `169.254.0.0/16`, and
   the IPv4 address inside IPv4-mapped, IPv4-compatible, IPv4-translated, NAT64
   (`64:ff9b::/96`; all of `64:ff9b:1::/48`), 6to4, and Teredo IPv6 addresses.
   A NAT64 network that uses its own prefix is not covered
3. **Credential injection** — per-URL prefix matching with path-boundary checks;
   credentials injected only on original request, stripped on redirects
4. **No syscalls** — pure userspace shell; no `fork`, `exec`, or raw syscall paths

Custom Kernel implementations (for embedding in other runtimes) carry their own
security properties. Reports about the `VfsKernel` implementation are in scope;
reports about third-party Kernel implementations should go to those maintainers.

### Trusted HTTP proxies

The default native kernel reads proxy settings from the host process environment.
`HTTP_PROXY` and `HTTPS_PROXY` select proxies for HTTP and HTTPS destinations, respectively.
`ALL_PROXY` supplies a fallback and `NO_PROXY` selects destinations for direct access.
Shell checks the requested URL on both routes. If the proxy resolves the destination,
configure it to enforce your address restrictions. The proxy can read credentials
in plain HTTP requests. With end-to-end HTTPS, the headers stay encrypted through the proxy.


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
