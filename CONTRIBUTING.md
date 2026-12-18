# Contributing Guidelines

Thank you for your interest in contributing to our project. Whether it's a bug report, new feature, correction, or additional
documentation, we greatly value feedback and contributions from our community.

Please read through this document before submitting any issues or pull requests to ensure we have all the necessary
information to effectively respond to your bug report or contribution.


## Reporting Bugs/Feature Requests

We welcome you to use the [Bug Reports](../../issues/new?template=bug_report.yml) form to report bugs or [Feature Requests](../../issues/new?template=feature_request.yml) to suggest features.

For a list of known bugs and feature requests:
- Check [Bug Reports](../../issues?q=is%3Aissue%20state%3Aopen%20label%3Abug) for currently tracked issues
- See [Feature Requests](../../issues?q=is%3Aissue%20state%3Aopen%20label%3Aenhancement) for requested enhancements

When filing an issue, please check for already tracked items.

Please try to include as much information as you can. Details like these are incredibly useful:

* A reproducible test case or series of steps
* The binding you are using (Python, Node.js, Rust, or WASM) and its version
* The version of our code being used (commit ID)
* Any modifications you've made relevant to the bug
* Anything unusual about your environment or deployment


## Finding contributions to work on
Looking at the existing issues is a great way to find something to contribute to. We label issues that are well-defined and ready for community contributions with the "ready for contribution" label.

Check our [Ready for Contribution](../../issues?q=is%3Aissue%20state%3Aopen%20label%3A%22ready%20for%20contribution%22) issues for items you can work on.

Before starting work on any issue:
1. Check if someone is already assigned or working on it
2. Comment on the issue to express your interest and ask any clarifying questions
3. Wait for maintainer confirmation before beginning significant work


## Development Tenets
Our team follows these core principles when designing and implementing features. These tenets help us make consistent decisions, resolve trade-offs, and maintain the quality and coherence of Strands Shell. When contributing, please consider how your changes align with these principles:

1. **Simple at any scale:** We believe that simple things should be simple. The same clean abstractions that power a weekend prototype should scale effortlessly to production workloads. We reject the notion that enterprise-grade means enterprise-complicated - Strands remains approachable whether it's your first agent or your millionth.
2. **Extensible by design:** We allow for as much configuration as possible, from the `Kernel` trait to filesystem binds, credential injection, and MCP integration. We meet customers where they are with flexible extension points that are simple to integrate with.
3. **Composability:** Primitives are building blocks with each other. Each feature of Strands Shell is developed with all other features in mind, they are consistent and complement one another.
4. **The obvious path is the happy path:** Through intuitive naming, helpful error messages, and thoughtful API design, we guide developers toward correct patterns and away from common pitfalls.
5. **We are accessible to humans and agents:** Strands Shell is designed for both humans and AI to understand equally well. We don't take shortcuts on curated DX for humans and we go the extra mile to make sure coding assistants can help you use those interfaces the right way.
6. **Embrace common standards:** We respect what came before, and do not want to reinvent something that is already widely adopted or done better. Strands Shell is Bourne-compatible and speaks established protocols like MCP.

When proposing solutions or reviewing code, we reference these principles to guide our decisions. If two approaches seem equally valid, we choose the one that best aligns with our tenets.

### Adding or changing a command

When you change a command’s behavior, check the reference for the affected option or operation in the [command specifications table](docs/command-compatibility.md#command-specifications-and-compliance). For a new command, add a row with its reference. Test the changed behavior and update **Deviations** in the command’s Notes cell if the change introduces or resolves a difference.

## Review a public interface change

### Product decisions

The [Shell development tenets](#development-tenets) govern what Shell offers and guarantees. If a proposal changes either, explain who needs the change and which product tenet supports it. That decision takes precedence over interface preferences. For example, use *Composability* to weigh adding a built-in command against combining existing commands in a pipeline.

If API review uncovers an unresolved product choice that the interface depends on, raise it with maintainers before settling the interface. An independent product idea can go in a follow-up.

### API design tenets

If only the interface changes, apply the API tenets directly. One example is choosing how a script passes an option that a command already supports.

When a PR changes a public command, configuration key, or library call, show what a caller would write. Name the API design tenet below that explains why you chose that interface. When suggesting a different design, identify the tenet and explain what improves for the caller.

- **Start with the caller's task.** Show the command, library call, or `shell.toml` setting in a typical workflow. What can the caller do with existing commands, and where does that approach fall short? If the proposal covers only part of the workflow, explain how the caller handles the rest.
- **Reuse familiar concepts.** If two interfaces offer the same option, use the naming conventions of each interface and give the option the same meaning in both.
- **Make defaults predictable.** Explain why the default fits the caller's workflow and where they can override it. When both `shell.toml` and a constructor accept an option, show what the caller gets with neither set, with a file setting alone, and with an explicit override. Omitting the argument should preserve the file setting.
- **Account for existing callers.** Show what an existing caller gets before and after the change. If the caller must update a command or configuration, explain why and show the replacement.
- **Make failures actionable.** Tell the caller which argument failed and how to correct it. Verify when the caller receives the error, such as when creating a shell or running a command, and how each affected language reports it.

## Development Environment

Strands Shell is a Rust core that compiles to several targets: a native binary, a Python extension module (via [PyO3](https://pyo3.rs/)/[maturin](https://www.maturin.rs/)), Node.js bindings (via [napi-rs](https://napi.rs/)), and a `wasm32-wasip2` WebAssembly module. All bindings build from the same crate, so the Rust toolchain is required for every workflow.

| Area | Tooling | Builds from |
|------|---------|-------------|
| Shell core / Rust crate | `cargo` | `Cargo.toml` |
| Python bindings | `maturin` + `pytest` | `pyproject.toml` (`python` feature) |
| Node.js bindings | `npm` + `@napi-rs/cli` | `package.json` (`node` feature) |
| WASM module | `scripts/build-wasm.sh` | `wasm` feature |
| WASM reactor + Go/Java suites | `scripts/build-wasm.sh --reactor`, `go test`, `mvn test` | `wasm-api` feature |

### Prerequisites

- **Rust** 1.85+ (stable; required by Rust edition 2024). Install via [rustup](https://rustup.rs/). `cargo fmt` and `cargo clippy` require the `rustfmt` and `clippy` components (included with the default profile).
- **Python** 3.10+ (only for the Python bindings).
- **Node.js** 18+ (only for the Node.js bindings).
- **wasi-sdk** 32+ (only for the WASM targets).
- **Go** 1.25+ and **Java** 17+ with Maven (only for the WASM reactor test suites).

### One command to check everything

To run the full CI gate locally before opening a PR — formatting, clippy, the
Rust test suite, docs, and (when their toolchains are set up) the Python and
Node binding tests — use:

```bash
cargo xtask check              # everything; mirrors .github/workflows/ci.yml
cargo xtask check --rust-only  # skip the Python/Node binding checks
```

A green `cargo xtask check` locally means a green PR. The Python/Node steps are
skipped with a note if their setup isn't present, so the command works even if
you only build the Rust core. The individual commands are below if you'd rather
run them piecemeal.

### Rust (shell core)

The crate is the source of truth for all bindings. From the repository root:

```bash
cargo build                        # build the library and binaries
cargo test --workspace --all-targets  # run unit and integration tests
cargo fmt                          # format
cargo clippy --workspace --all-targets # lint
cargo doc --workspace --no-deps --open # build and view the API reference
```

Integration tests live in `tests/` (`shell_integration.rs`, `curl_integration.rs`, `lua_integration.rs`, `mcp_integration.rs`, `vfs_unit.rs`).

### Python bindings

The Python bindings are built with `maturin`, which compiles the crate with the `python` feature and installs it into your active environment.

```bash
# Create and activate a virtual environment (recommended)
python -m venv .venv
source .venv/bin/activate  # On Windows: .venv\Scripts\activate

# Install build and test dependencies
pip install maturin pytest

# Build the extension module and install it into the virtualenv in editable mode
maturin develop --features python

# Run the Python test suite
pytest tests/python -v
```

The Python sources live under `python/strands_shell/`; the compiled module is `strands_shell._native`.

### Node.js bindings

The Node.js bindings use `@napi-rs/cli` to compile the crate with the `node` feature into a native addon.

```bash
npm install            # install dependencies
npm run build          # release build of the native addon
npm run build:debug    # faster debug build for local development
npm test               # run the Node.js test suite (tests/js/*.mjs)
npm run typecheck      # tsc --noEmit over the public .d.ts (tests/ts/)
```

The shipped TypeScript declarations (`index.d.ts`, `native.d.ts`) are
hand-authored; `npm run typecheck` type-checks them against a usage test in
`tests/ts/` so they can't silently drift from the JS implementation.

### WASM module

The WASM target compiles to `wasm32-wasip2` and needs wasi-sdk 32 or newer:

```bash
./scripts/build-wasm.sh --release

# Run a command through the built module with wasmtime
echo 'echo hello from wasm' | wasmtime -W exceptions=y -S http strands-shell-wasm.wasm
```

The WASM build is a reduced surface: it reads commands from stdin and writes to
stdout/stderr, with no PyO3/Node bindings, no built-in MCP server, and no
`--config` flag (the reactor below takes the same TOML through `shell_new`).
`curl` requires the WASI host to grant outbound HTTP (the
`-S http` flag above). It is a build target, not a published release artifact.

#### Reactor module (`wasm-api`, experimental)

The same crate also builds as a `wasm32-wasip1` *reactor*: a core module that
stays alive and exposes a small C ABI (`src/wasm_api.rs`) so any WASI preview1
host can embed the shell and keep state across `run()` calls, like the Python
and Node bindings do. The ABI is experimental and may change; SDKs call
`shell_abi_version()` first and stop if it is not the version they were written
for.

```bash
./scripts/build-wasm.sh --reactor --release   # target/wasm32-wasip1/release/strands_shell.wasm

# Integration suites (both expect the module above; override with STRANDS_SHELL_WASM
# for Go or -Dstrands.shell.wasm=... for Maven)
(cd tests/go && go test ./...)                # wazero
(cd tests/java && mvn test)                   # Endive, compiled to bytecode at build time
```

Exports: `_initialize` (call once after instantiation), `shell_abi_version() -> 1`, `shell_buf_alloc` /
`shell_buf_free` for argument and result buffers, `shell_new(toml_ptr, toml_len) -> handle` (same TOML schema as
`--config`; `0` on error), `shell_run(handle, ptr, len) -> ptr<<32|len` of a
buffer holding `i32 status`, `u32 stdout_len`, `u32 stderr_len` (little-endian)
followed by the stdout and stderr bytes, `shell_last_error() -> ptr<<32|len`,
and `shell_free(handle)`. The host must support the exception-handling proposal
(Lua's `setjmp`/`longjmp` compiles to it). `curl` reports network access as
unavailable on this target because WASI preview1 has no HTTP interface.

### Code Formatting and Style Guidelines

If you touched Rust, please run formatting and lint before submitting a pull
request (these aren't enforced in CI yet, but keeping diffs clean helps
reviewers):

```bash
# Rust
cargo fmt --all -- --check
cargo clippy --workspace --all-targets

# Python
pytest tests/python

# Node.js
npm test
```

If you're using an IDE, consider configuring it to run `rustfmt` and `clippy` automatically.

## Using AI Tools

We love AI. We build with coding agents every day, and you're welcome to use them too — they're a great way to move fast and explore a codebase.

That said, **you are the author of your pull request, not your agent.** Before you open a PR, make sure you understand the code well enough to explain why it works, defend the design choices, and maintain it if asked. If you couldn't walk a reviewer through it line by line, it's not ready yet.

A few things that help us help you:

- **Keep changes small and incremental.** A focused PR that does one thing is far easier for us to understand, guide, and merge than a large one that touches many areas. When in doubt, split it up.
- **Open an issue first for anything significant**, so we can align on the approach before you (or your agent) invest the time.
- **Review every line your agent generates.** Delete what you don't need, simplify what's over-engineered, and make sure tests actually exercise the behavior — not just pass.

Pull requests opened by bots and agents need one approval from a maintainer, like any other pull request. The "Approvers for Bots" check reports that on the pull request.

High-quality PRs get reviewed faster and are far more likely to be accepted. Taking the time to understand and trim your changes is the single best thing you can do to get them merged.

## Contributing via Pull Requests
Contributions via pull requests are much appreciated. Before sending us a pull request, please ensure that:

1. You are working against the latest source on the default branch.
2. You check existing open, and recently merged, pull requests to make sure someone else hasn't addressed the problem already.
3. You open an issue to discuss any significant work - we would hate for your time to be wasted.

To send us a pull request, please:

1. Create a branch.
2. Modify the source; please focus on the specific change you are contributing. If you also reformat all the code, it will be hard for us to focus on your change.
3. Format your code with `cargo fmt` (and run `cargo clippy`).
4. Ensure local tests pass for the bindings you touched: `cargo test --workspace --all-targets`, `pytest tests/python`, and/or `npm test`.
5. Commit to your branch using clear commit messages following the [Conventional Commits](https://www.conventionalcommits.org) specification.
6. Open a pull request using the [pull request template](.github/PULL_REQUEST_TEMPLATE.md).
7. Pay attention to any automated CI failures reported in the pull request, and stay involved in the conversation.


### Automated Strands pull request reviews

When automatic reviews are configured, the Strands reviewer runs in GitHub Actions and reviews pull requests targeting `main`, including drafts. Drafts require maintainer approval before a review starts. To request a review of the current commit manually, post `/strands review` as a standalone comment on the pull request. The workflow checks the commenter’s repository permissions and requests approval when required.

To opt out of automatic review for your pull requests, ask a maintainer to add your GitHub login to the repository’s `STRANDLY_AUTO_REVIEW_EXCLUDED_AUTHORS` Actions variable. The variable takes a JSON array of logins, such as `["octocat"]`. Manual review requests still work for excluded authors.

Strandly explains the risk of a pull request in its review summary using the [repository risk criteria](.github/strands/pr-risk.md). The workflow applies `risk:low`, `risk:medium`, or `risk:high` from the assessment for the current commit. The publisher checks the review workflow’s log for the posted summary and the commit it reviewed. A missing or unverified rating leaves the commit unlabeled.

### Human review queue

The `Review queue` workflow lists pull requests that need human review. A pull request is ready when Strandly approves its current commit, required checks pass, GitHub finds no merge conflicts, and no human reviewer has an active change request or an unresolved discussion explicitly marked as blocking. Ordinary review comments can remain open. The ready and waiting lists omit pull requests that already have the required human approval. The snapshot also records who approved each pull request during the report day, which starts at 5 a.m. Pacific. The report can credit those reviewers if the pull request appeared before they approved it. Shell also requires a passing `CI Gate` check.

Changes to the queue workflow run a read-only preview. To preview locally with an authenticated GitHub CLI, run `python3 scripts/collect_review_queue.py /tmp/shell-review-queue.json`. This prints the ready pull request numbers and writes the snapshot to the specified file.

## Ask Strandly-Box to work on a pull request

After an administrator enables Strandly-Box writes for a repository, members of the Box maintainers team can request changes there. The Factory service verifies team membership when the request arrives and again before publication. GitHub shows the team's `strandly-box` account as the author of new pull requests and comments.

In Slack, use a linked maintainer account and select the **Strandly-Box** mention in the team's configured channel. For example, send `@Strandly-Box shell pr fix the broken link in the contributor guide`. The agent replies to that thread with the pull request link when the scheduled review queue processes the request.

To publish an answer on a pull request, ask a question in Slack. For example, `@Strandly-Box shell ask #123 which tests cover this change?` posts Strandly-Box’s answer on pull request #123. To post your own words on a Box pull request, use `@Strandly-Box box comment #123 TEXT`.

On GitHub, start the body of a new issue or a new conversation comment with `@Strandly-Box`. On an issue, describe the change to open a pull request. On a pull request, ask a question to get a public answer. Every publication credits the verified requester and Strandly-Box.

A Box maintainer can use `edit` to replace the public title and description of any open pull request in this repository, including one opened by another contributor. For example, `@Strandly-Box edit explain which test covers the fix` asks the agent to revise the description. Use `update` to change code on a branch that Strandly-Box created.

Strandly-Box opens a draft pull request and returns it to draft before pushing further changes. GitHub starts checks when the draft opens and when the branch changes. Inspect the changes and mark the draft ready for review. The `2 Approvers for Bots` check passes after one maintainer approves. Check its result before merging. The current `main` rules require one approving review and `CI Gate`. They do not require the additional bot check.

## Code of Conduct
This project has adopted the [Amazon Open Source Code of Conduct](https://aws.github.io/code-of-conduct).
For more information see the [Code of Conduct FAQ](https://aws.github.io/code-of-conduct-faq) or contact
opensource-codeofconduct@amazon.com with any additional questions or comments.


## Security issue notifications
If you discover a potential security issue in this project we ask that you notify AWS/Amazon Security via our [vulnerability reporting page](http://aws.amazon.com/security/vulnerability-reporting/). Please do **not** create a public github issue. Bypasses of filesystem mediation, SSRF protection, or credential injection are treated as security issues.


## Licensing

See the [LICENSE](./LICENSE) file for our project's licensing. We will ask you to confirm the licensing of your contribution.
