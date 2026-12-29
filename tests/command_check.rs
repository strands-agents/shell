//! A custom kernel that decides each command before it runs.
//!
//! `CheckingKernel` forwards every operation to the default kernel, records
//! each `check_command`, `command_finished`, and `command_dropped` call, and
//! refuses the programs it is given. `FallbackKernel` also has a command
//! fallback and records each `check_fallback` call.

use std::future::Future;
use std::io;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime};

use async_trait::async_trait;
use strands_shell::Shell;
use strands_shell::exec::execute_capture;
use strands_shell::mcp_client::{McpClient, NamedMcpClient};
use strands_shell::os::{
    CommandContext, CommandFallback, CommandRequest, DirEntry, Fd, FileStat, HttpRequest,
    HttpResponse, Kernel, OpenFlags, Process,
};

/// Implement `Kernel` for a type with an `inner` kernel: the given methods,
/// and every other required method forwarded to `inner`.
macro_rules! forwarding_kernel {
    ($kernel:ty { $($own:tt)* }) => {
        #[async_trait]
        impl Kernel for $kernel {
            $($own)*

            fn new_process(&self) -> Process {
                self.inner.new_process()
            }

            async fn open(
                &self,
                proc: &mut Process,
                path: &str,
                flags: OpenFlags,
            ) -> io::Result<Fd> {
                self.inner.open(proc, path, flags).await
            }

            async fn list_dir(&self, proc: &Process, path: &str) -> io::Result<Vec<DirEntry>> {
                self.inner.list_dir(proc, path).await
            }

            async fn change_dir(&self, proc: &mut Process, path: &str) -> io::Result<()> {
                self.inner.change_dir(proc, path).await
            }

            async fn stat(&self, proc: &Process, path: &str) -> FileStat {
                self.inner.stat(proc, path).await
            }

            async fn lstat(&self, proc: &Process, path: &str) -> FileStat {
                self.inner.lstat(proc, path).await
            }

            async fn access(&self, proc: &Process, path: &str, mode: i32) -> bool {
                self.inner.access(proc, path, mode).await
            }

            async fn canonicalize(&self, proc: &Process, path: &str) -> io::Result<PathBuf> {
                self.inner.canonicalize(proc, path).await
            }

            async fn is_executable(&self, proc: &Process, path: &str) -> bool {
                self.inner.is_executable(proc, path).await
            }

            async fn glob(&self, proc: &Process, pattern: &str) -> Vec<String> {
                self.inner.glob(proc, pattern).await
            }

            fn isatty(&self, fd: i32) -> bool {
                self.inner.isatty(fd)
            }

            async fn remove_file(&self, proc: &Process, path: &str) -> io::Result<()> {
                self.inner.remove_file(proc, path).await
            }

            async fn remove_dir(&self, proc: &Process, path: &str) -> io::Result<()> {
                self.inner.remove_dir(proc, path).await
            }

            async fn create_dir(&self, proc: &Process, path: &str) -> io::Result<()> {
                self.inner.create_dir(proc, path).await
            }

            async fn rename(&self, proc: &Process, from: &str, to: &str) -> io::Result<()> {
                self.inner.rename(proc, from, to).await
            }

            async fn symlink(&self, proc: &Process, target: &str, link: &str) -> io::Result<()> {
                self.inner.symlink(proc, target, link).await
            }

            async fn read_link(&self, proc: &Process, path: &str) -> io::Result<String> {
                self.inner.read_link(proc, path).await
            }

            async fn set_permissions(
                &self,
                proc: &Process,
                path: &str,
                mode: u32,
            ) -> io::Result<()> {
                self.inner.set_permissions(proc, path, mode).await
            }

            fn now(&self) -> SystemTime {
                self.inner.now()
            }

            fn check_url(&self, url: &str) -> io::Result<()> {
                self.inner.check_url(url)
            }

            fn resolve_credential(&self, url: &str, method: &str) -> Vec<(String, String)> {
                self.inner.resolve_credential(url, method)
            }

            async fn http_request(&self, req: HttpRequest) -> io::Result<HttpResponse> {
                self.inner.http_request(req).await
            }
        }
    };
}

#[derive(Clone, Debug, PartialEq)]
enum Event {
    Check(String, Vec<String>, PathBuf),
    Finished(String, Vec<String>, PathBuf, i32),
    Dropped(String, Vec<String>, PathBuf),
    CheckFallback(String, Vec<String>, PathBuf),
}

struct CheckingKernel {
    inner: Arc<dyn Kernel>,
    events: Arc<Mutex<Vec<Event>>>,
    denied: &'static [&'static str],
    fail_record: bool,
}

forwarding_kernel!(CheckingKernel {
    async fn check_command(&self, request: &CommandRequest) -> io::Result<()> {
        self.events.lock().unwrap().push(Event::Check(
            request.program().to_string(),
            request.args().to_vec(),
            request.cwd().to_path_buf(),
        ));
        if self.denied.contains(&request.program()) {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "denied by policy",
            ));
        }
        Ok(())
    }

    async fn command_finished(&self, request: &CommandRequest, status: i32) -> io::Result<()> {
        self.events.lock().unwrap().push(Event::Finished(
            request.program().to_string(),
            request.args().to_vec(),
            request.cwd().to_path_buf(),
            status,
        ));
        if self.fail_record {
            return Err(io::Error::other("store unavailable"));
        }
        Ok(())
    }

    fn command_dropped(&self, request: &CommandRequest) {
        self.events.lock().unwrap().push(Event::Dropped(
            request.program().to_string(),
            request.args().to_vec(),
            request.cwd().to_path_buf(),
        ));
    }
});

/// A kernel that checks and records commands like `CheckingKernel`, but
/// keeps the default `command_dropped`.
struct PlainKernel {
    inner: Arc<dyn Kernel>,
    events: Arc<Mutex<Vec<Event>>>,
}

forwarding_kernel!(PlainKernel {
    async fn check_command(&self, request: &CommandRequest) -> io::Result<()> {
        self.events.lock().unwrap().push(Event::Check(
            request.program().to_string(),
            request.args().to_vec(),
            request.cwd().to_path_buf(),
        ));
        if request.program() == "rm" {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "denied by policy",
            ));
        }
        Ok(())
    }

    async fn command_finished(&self, request: &CommandRequest, status: i32) -> io::Result<()> {
        self.events.lock().unwrap().push(Event::Finished(
            request.program().to_string(),
            request.args().to_vec(),
            request.cwd().to_path_buf(),
            status,
        ));
        Ok(())
    }
});

/// A kernel with a command fallback that records each program it runs,
/// and refuses the fallback programs it is given.
struct FallbackKernel {
    inner: Arc<dyn Kernel>,
    events: Arc<Mutex<Vec<Event>>>,
    ran: Arc<Mutex<Vec<String>>>,
    has_fallback: bool,
    denied: &'static [&'static str],
}

#[async_trait]
impl CommandFallback for FallbackKernel {
    async fn run(&self, ctx: &mut CommandContext) -> io::Result<Option<i32>> {
        self.ran.lock().unwrap().push(ctx.program().to_string());
        Ok(Some(0))
    }
}

forwarding_kernel!(FallbackKernel {
    fn command_fallback(&self) -> Option<&dyn CommandFallback> {
        self.has_fallback.then_some(self as &dyn CommandFallback)
    }

    async fn check_command(&self, request: &CommandRequest) -> io::Result<()> {
        self.events.lock().unwrap().push(Event::Check(
            request.program().to_string(),
            request.args().to_vec(),
            request.cwd().to_path_buf(),
        ));
        Ok(())
    }

    async fn check_fallback(&self, request: &CommandRequest) -> io::Result<()> {
        self.events.lock().unwrap().push(Event::CheckFallback(
            request.program().to_string(),
            request.args().to_vec(),
            request.cwd().to_path_buf(),
        ));
        if self.denied.contains(&request.program()) {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "denied by policy",
            ));
        }
        Ok(())
    }

    fn command_dropped(&self, request: &CommandRequest) {
        self.events.lock().unwrap().push(Event::Dropped(
            request.program().to_string(),
            request.args().to_vec(),
            request.cwd().to_path_buf(),
        ));
    }
});

/// A kernel with a command fallback that keeps the default `check_fallback`.
struct DefaultFallbackKernel {
    inner: Arc<dyn Kernel>,
    ran: Arc<Mutex<Vec<String>>>,
}

#[async_trait]
impl CommandFallback for DefaultFallbackKernel {
    async fn run(&self, ctx: &mut CommandContext) -> io::Result<Option<i32>> {
        self.ran.lock().unwrap().push(ctx.program().to_string());
        Ok(Some(0))
    }
}

forwarding_kernel!(DefaultFallbackKernel {
    fn command_fallback(&self) -> Option<&dyn CommandFallback> {
        Some(self)
    }
});

/// A kernel whose fallback serves `bash` only once Shell has asked about a command.
struct LateBashKernel {
    inner: Arc<dyn Kernel>,
    serves_bash: AtomicBool,
    ran: Arc<Mutex<Vec<String>>>,
}

#[async_trait]
impl CommandFallback for LateBashKernel {
    async fn run(&self, ctx: &mut CommandContext) -> io::Result<Option<i32>> {
        self.ran.lock().unwrap().push(ctx.program().to_string());
        Ok(Some(0))
    }

    fn serves(&self, name: &str) -> bool {
        name == "bash" && self.serves_bash.load(Ordering::Relaxed)
    }
}

forwarding_kernel!(LateBashKernel {
    fn command_fallback(&self) -> Option<&dyn CommandFallback> {
        Some(self)
    }

    async fn check_command(&self, _request: &CommandRequest) -> io::Result<()> {
        self.serves_bash.store(true, Ordering::Relaxed);
        Ok(())
    }
});

type FallbackShell = (Shell, Arc<Mutex<Vec<Event>>>, Arc<Mutex<Vec<String>>>);

fn fallback_shell(has_fallback: bool, denied: &'static [&'static str]) -> FallbackShell {
    let events = Arc::new(Mutex::new(Vec::new()));
    let ran = Arc::new(Mutex::new(Vec::new()));
    let inner = Shell::builder().build().unwrap().kernel().clone();
    let shell = Shell::with_kernel(Arc::new(FallbackKernel {
        inner,
        events: events.clone(),
        ran: ran.clone(),
        has_fallback,
        denied,
    }));
    (shell, events, ran)
}

fn checking_shell() -> (Shell, Arc<Mutex<Vec<Event>>>) {
    shell_with(&["rm"], false)
}

fn shell_with(
    denied: &'static [&'static str],
    fail_record: bool,
) -> (Shell, Arc<Mutex<Vec<Event>>>) {
    let events = Arc::new(Mutex::new(Vec::new()));
    let inner = Shell::builder().build().unwrap().kernel().clone();
    let shell = Shell::with_kernel(Arc::new(CheckingKernel {
        inner,
        events: events.clone(),
        denied,
        fail_record,
    }));
    (shell, events)
}

fn finished(events: &Mutex<Vec<Event>>) -> Vec<Event> {
    events
        .lock()
        .unwrap()
        .iter()
        .filter(|event| matches!(event, Event::Finished(..)))
        .cloned()
        .collect()
}

const STDERR_MISSING_DIR: &str =
    "strands-shell: /missing/dir/f: no such file or directory: /missing/dir\n";

fn block_on<F: Future>(future: F) -> F::Output {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    tokio::task::LocalSet::new().block_on(&rt, future)
}

fn strings(words: &[&str]) -> Vec<String> {
    words.iter().map(|word| word.to_string()).collect()
}

fn checked_programs(events: &Mutex<Vec<Event>>) -> Vec<String> {
    events
        .lock()
        .unwrap()
        .iter()
        .filter_map(|event| match event {
            Event::Check(program, ..) => Some(program.clone()),
            Event::Finished(..) | Event::Dropped(..) | Event::CheckFallback(..) => None,
        })
        .collect()
}

#[test]
fn an_allowed_command_runs_and_reports_its_status() {
    block_on(async {
        let (mut shell, events) = checking_shell();
        let out = shell.run("mkdir -p /tmp/work && cd /tmp/work").await;
        assert_eq!(out.status, 0, "{}", out.stderr);
        events.lock().unwrap().clear();

        let out = shell.run("X=hello; echo $X 'a b'; false").await;
        assert_eq!(out.stdout, "hello a b\n");
        assert_eq!(out.status, 1);
        let cwd = PathBuf::from("/tmp/work");
        assert_eq!(
            *events.lock().unwrap(),
            [
                Event::Check("echo".into(), strings(&["hello", "a b"]), cwd.clone()),
                Event::Finished("echo".into(), strings(&["hello", "a b"]), cwd.clone(), 0),
                Event::Check("false".into(), vec![], cwd.clone()),
                Event::Finished("false".into(), vec![], cwd, 1),
            ]
        );
    });
}

#[test]
fn a_denied_command_does_not_run_and_reports_the_denial() {
    block_on(async {
        let (mut shell, events) = checking_shell();
        shell.run("echo data > /tmp/keep").await;
        let out = shell.run("rm /tmp/keep").await;
        assert_eq!(out.status, 126);
        assert_eq!(out.stderr, "strands-shell: rm: denied by policy\n");
        assert!(
            !events
                .lock()
                .unwrap()
                .iter()
                .any(|event| matches!(event, Event::Finished(program, ..) if program == "rm"))
        );
        assert_eq!(shell.run("cat /tmp/keep").await.stdout, "data\n");
    });
}

#[test]
fn a_denied_stage_stops_the_whole_pipeline() {
    block_on(async {
        let (mut shell, events) = checking_shell();
        let out = shell.run("touch /tmp/first | rm /tmp/other").await;
        assert_eq!(out.status, 126);
        assert_eq!(checked_programs(&events), ["touch", "rm"]);
        assert_eq!(shell.run("test -e /tmp/first").await.status, 1);
    });
}

#[test]
fn nested_commands_are_checked() {
    block_on(async {
        for script in [
            "eval 'rm /tmp/x'",
            "f() { rm /tmp/x; }; f",
            "echo /tmp/x | xargs rm",
            "touch /tmp/x; find /tmp/x -exec rm {} \\;",
            "x=$(rm /tmp/x)",
            "echo 'rm /tmp/x' > /tmp/s; . /tmp/s",
            "echo 'rm /tmp/x' > /tmp/s; sh /tmp/s",
            "sh -c 'rm /tmp/x'",
            "sh -c '\"$0\" /tmp/x' rm",
            "lua -e 'os.execute(\"rm /tmp/x\")'",
            "trap 'rm /tmp/x' EXIT",
        ] {
            let (mut shell, events) = checking_shell();
            shell.run(script).await;
            let checks = events.lock().unwrap().clone();
            assert!(
                checks.contains(&Event::Check(
                    "rm".into(),
                    strings(&["/tmp/x"]),
                    PathBuf::from("/home/lash")
                )),
                "{script}: {checks:?}"
            );
        }
    });
}

#[test]
fn each_command_of_a_bash_script_is_checked_however_it_starts() {
    block_on(async {
        for (script, start) in [
            ("bash /tmp/s", "bash"),
            ("bash < /tmp/s", "bash"),
            ("/tmp/s", "bash"),
            ("sed 1d /tmp/s > /tmp/t; chmod +x /tmp/t; /tmp/t", "sh"),
        ] {
            let (mut shell, events) = checking_shell();
            shell
                .write_file("/tmp/s", b"#!/bin/bash\necho a | cat; rm /tmp/s; echo b\n")
                .await
                .unwrap();
            shell.run("chmod +x /tmp/s").await;
            events.lock().unwrap().clear();
            let out = shell.run(script).await;
            assert_eq!(out.stdout, "a\nb\n", "{script}");
            assert_eq!(out.stderr, "strands-shell: rm: denied by policy\n");
            let checked = checked_programs(&events);
            assert!(
                checked.ends_with(&strings(&[start, "echo", "cat", "rm", "echo"])),
                "{script}: {checked:?}"
            );
            assert!(shell.read_file("/tmp/s").await.is_ok(), "{script}");
        }
    });
}

#[test]
fn a_bash_checked_as_shells_own_does_not_go_to_the_fallback() {
    block_on(async {
        let ran = Arc::new(Mutex::new(Vec::new()));
        let mut shell = Shell::with_kernel(Arc::new(LateBashKernel {
            inner: Shell::builder().build().unwrap().kernel().clone(),
            serves_bash: AtomicBool::new(false),
            ran: ran.clone(),
        }));
        let out = shell.run("bash -c 'echo own'").await;
        assert_eq!(out.stdout, "own\n", "{}", out.stderr);
        assert!(ran.lock().unwrap().is_empty());
    });
}

#[test]
fn a_bash_that_the_kernel_refuses_runs_no_script() {
    block_on(async {
        let (mut shell, _) = shell_with(&["bash"], false);
        shell
            .write_file("/tmp/s", b"#!/usr/bin/env bash\necho no\n")
            .await
            .unwrap();
        for script in ["bash /tmp/s", "bash < /tmp/s", "chmod +x /tmp/s; /tmp/s"] {
            let out = shell.run(script).await;
            assert_eq!(out.status, 126, "{script}");
            assert_eq!(out.stdout, "", "{script}");
            assert_eq!(out.stderr, "strands-shell: bash: denied by policy\n");
        }
    });
}

#[test]
fn unknown_commands_without_a_fallback_are_not_checked() {
    block_on(async {
        let (mut shell, events) = checking_shell();
        let out = shell.run("missing arg").await;
        assert_eq!(out.status, 127);
        assert!(events.lock().unwrap().is_empty());
    });
}

#[test]
fn builtin_is_unwrapped_before_the_check() {
    block_on(async {
        for script in [
            "builtin echo hi",
            "builtin builtin echo hi",
            "true | builtin echo hi",
            "builtin echo hi | cat",
            "X=builtin; $X echo hi",
            "\"builtin\" echo hi",
            "eval 'true | builtin echo hi'",
            "command builtin echo hi",
        ] {
            let (mut shell, events) = shell_with(&["echo"], false);
            let out = shell.run(script).await;
            assert_eq!(out.status, 126, "{script}");
            assert_eq!(out.stdout, "", "{script}");
            assert_eq!(
                checked_programs(&events).last().map(String::as_str),
                Some("echo"),
                "{script}"
            );
            assert!(finished(&events).is_empty(), "{script}: {events:?}");
        }
    });
}

#[test]
fn builtin_find_in_a_later_stage_is_checked_as_find() {
    block_on(async {
        let (mut shell, events) = shell_with(&["find"], false);
        shell.run("mkdir -p /tmp/d; touch /tmp/d/f").await;
        events.lock().unwrap().clear();
        let out = shell
            .run("true | builtin find /tmp/d -name f -exec rm {} ';'")
            .await;
        assert_eq!(out.status, 126);
        assert_eq!(checked_programs(&events), ["true", "find"]);
        assert!(finished(&events).is_empty(), "{events:?}");
        assert_eq!(shell.run("test -e /tmp/d/f").await.status, 0);
    });
}

#[test]
fn an_allowed_builtin_reports_the_name_that_was_checked() {
    block_on(async {
        let (mut shell, events) = shell_with(&["echo"], false);
        let out = shell.run("builtin builtin printf ok").await;
        assert_eq!(out.stdout, "ok");
        let cwd = PathBuf::from("/home/lash");
        assert_eq!(
            *events.lock().unwrap(),
            [
                Event::Check("printf".into(), strings(&["ok"]), cwd.clone()),
                Event::Finished("printf".into(), strings(&["ok"]), cwd, 0),
            ]
        );
    });
}

#[test]
fn builtin_with_no_builtin_name_is_checked_as_builtin() {
    block_on(async {
        let (mut shell, events) = shell_with(&["cat"], false);
        let out = shell.run("builtin cat /dev/null").await;
        assert_eq!(out.status, 1);
        assert_eq!(checked_programs(&events), ["builtin"]);
    });
}

#[test]
fn each_pipeline_stage_reports_its_own_status() {
    block_on(async {
        let (mut shell, events) = checking_shell();
        let out = shell.run("true | false | echo x").await;
        assert_eq!(out.status, 0);
        let cwd = PathBuf::from("/home/lash");
        assert_eq!(
            finished(&events),
            [
                Event::Finished("true".into(), vec![], cwd.clone(), 0),
                Event::Finished("false".into(), vec![], cwd.clone(), 1),
                Event::Finished("echo".into(), strings(&["x"]), cwd, 0),
            ]
        );
    });
}

#[test]
fn functions_and_scripts_report_their_status() {
    block_on(async {
        let cwd = PathBuf::from("/home/lash");
        let (mut shell, events) = checking_shell();
        shell.run("f() { return 3; }; f a").await;
        assert!(
            finished(&events).contains(&Event::Finished(
                "f".into(),
                strings(&["a"]),
                cwd.clone(),
                3
            )),
            "{events:?}"
        );

        let (mut shell, events) = checking_shell();
        shell.run("echo 'exit 4' > /tmp/s; sh /tmp/s").await;
        assert!(
            finished(&events).contains(&Event::Finished("sh".into(), strings(&["/tmp/s"]), cwd, 4)),
            "{events:?}"
        );
    });
}

fn check(program: &str, args: &[&str]) -> Event {
    Event::Check(program.into(), strings(args), PathBuf::from("/home/lash"))
}

fn dropped(program: &str, args: &[&str]) -> Event {
    Event::Dropped(program.into(), strings(args), PathBuf::from("/home/lash"))
}

#[test]
fn an_allowed_command_whose_redirect_fails_is_reported_as_dropped() {
    block_on(async {
        let (mut shell, events) = checking_shell();
        let out = shell.run("echo hi > /missing/dir/f").await;
        assert_eq!(out.status, 1);
        assert_eq!(
            *events.lock().unwrap(),
            [check("echo", &["hi"]), dropped("echo", &["hi"])]
        );

        let (mut shell, events) = checking_shell();
        let out = shell
            .run("f() { touch /tmp/ran; }; f > /missing/dir/f; test -e /tmp/ran")
            .await;
        assert_eq!(out.status, 1);
        assert_eq!(
            *events.lock().unwrap(),
            [
                check("f", &[]),
                dropped("f", &[]),
                check("test", &["-e", "/tmp/ran"]),
                Event::Finished(
                    "test".into(),
                    strings(&["-e", "/tmp/ran"]),
                    PathBuf::from("/home/lash"),
                    1,
                ),
            ]
        );

        let (mut shell, events) = checking_shell();
        let out = shell.run("true > /missing/dir/f | echo b").await;
        assert_eq!(out.status, 1);
        assert_eq!(
            *events.lock().unwrap(),
            [
                check("true", &[]),
                check("echo", &["b"]),
                dropped("true", &[]),
                dropped("echo", &["b"]),
            ]
        );
    });
}

#[test]
fn allowed_stages_before_a_refused_stage_are_reported_as_dropped() {
    block_on(async {
        let (mut shell, events) = checking_shell();
        let out = shell.run("echo a | true | rm x").await;
        assert_eq!(out.status, 126);
        assert_eq!(
            *events.lock().unwrap(),
            [
                check("echo", &["a"]),
                check("true", &[]),
                check("rm", &["x"]),
                dropped("echo", &["a"]),
                dropped("true", &[]),
            ]
        );
    });
}

#[test]
fn a_cancelled_pipeline_reports_its_unfinished_stages_as_dropped() {
    block_on(async {
        let (mut shell, events) = checking_shell();
        let run = shell.run("sleep 5 | cat");
        assert!(
            tokio::time::timeout(Duration::from_millis(100), run)
                .await
                .is_err()
        );
        assert_eq!(
            *events.lock().unwrap(),
            [
                check("sleep", &["5"]),
                check("cat", &[]),
                dropped("sleep", &["5"]),
                dropped("cat", &[]),
            ]
        );
    });
}

#[test]
fn a_command_that_finished_is_not_reported_as_dropped() {
    block_on(async {
        let (mut shell, events) = checking_shell();
        shell
            .run("echo a | false; f() { return 2; }; f; builtin printf x")
            .await;
        assert!(
            !events
                .lock()
                .unwrap()
                .iter()
                .any(|event| matches!(event, Event::Dropped(..))),
            "{events:?}"
        );
    });
}

#[test]
fn a_sleep_cut_short_by_the_deadline_reports_a_failure() {
    block_on(async {
        let (mut shell, events) = checking_shell();
        shell.proc.deadline = Some(tokio::time::Instant::now() + Duration::from_millis(50));
        let out = shell.run("sleep 5").await;
        assert_eq!(
            finished(&events),
            [Event::Finished(
                "sleep".into(),
                strings(&["5"]),
                PathBuf::from("/home/lash"),
                1
            )]
        );
        assert_eq!(out.status, 1);
        assert_eq!(
            out.stderr,
            "strands-shell: sleep: execution timeout exceeded\n"
        );
    });
}

#[test]
fn a_captured_timeout_does_not_admit_the_fallback_command() {
    block_on(async {
        let (mut shell, events) = checking_shell();
        shell.proc.deadline = Some(tokio::time::Instant::now() + Duration::from_millis(200));
        let out = shell.run("x=$(sleep 5 || echo after)").await;
        assert_eq!(out.status, 1);
        assert!(finished(&events).contains(&Event::Finished(
            "sleep".into(),
            strings(&["5"]),
            PathBuf::from("/home/lash"),
            1
        )));
        assert!(
            !events
                .lock()
                .unwrap()
                .iter()
                .any(|event| matches!(event, Event::Check(program, ..) if program == "echo")),
            "{events:?}"
        );
    });
}

#[test]
fn a_substitution_cut_short_by_the_deadline_does_not_admit_its_command() {
    block_on(async {
        let (mut shell, events) = checking_shell();
        shell.proc.deadline = Some(tokio::time::Instant::now() + Duration::from_millis(200));
        let out = shell.run("echo \"$(sleep 5; echo sub)\"").await;
        assert_eq!(out.status, 1);
        assert!(
            !events
                .lock()
                .unwrap()
                .iter()
                .any(|event| matches!(event, Event::Check(program, ..) if program == "echo")),
            "{events:?}"
        );
    });
}

#[test]
fn a_kernel_without_command_dropped_sees_no_change() {
    block_on(async {
        for (script, status, stderr, expected) in [
            (
                "echo hi > /missing/dir/f",
                1,
                STDERR_MISSING_DIR,
                vec![check("echo", &["hi"])],
            ),
            (
                "true > /missing/dir/f | echo b",
                1,
                STDERR_MISSING_DIR,
                vec![check("true", &[]), check("echo", &["b"])],
            ),
            (
                "echo a | rm x",
                126,
                "strands-shell: rm: denied by policy\n",
                vec![check("echo", &["a"]), check("rm", &["x"])],
            ),
        ] {
            let events = Arc::new(Mutex::new(Vec::new()));
            let inner = Shell::builder().build().unwrap().kernel().clone();
            let mut shell = Shell::with_kernel(Arc::new(PlainKernel {
                inner,
                events: events.clone(),
            }));
            let out = shell.run(script).await;
            assert_eq!(out.status, status, "{script}");
            assert_eq!(out.stdout, "", "{script}");
            assert_eq!(out.stderr, stderr, "{script}");
            assert_eq!(*events.lock().unwrap(), expected, "{script}");
        }
    });
}

#[test]
fn a_failed_record_is_reported_and_changes_the_status() {
    block_on(async {
        let (mut shell, events) = shell_with(&[], true);
        let out = shell.run("echo hi").await;
        assert_eq!(out.stdout, "hi\n");
        assert_eq!(out.status, 125);
        assert_eq!(
            out.stderr,
            "strands-shell: echo: finished with status 0, but the kernel could not record it: store unavailable\n"
        );
        assert_eq!(finished(&events).len(), 1);
    });
}

fn check_fallback(program: &str, args: &[&str]) -> Event {
    Event::CheckFallback(program.into(), strings(args), PathBuf::from("/home/lash"))
}

#[test]
fn a_refused_fallback_stage_stops_every_stage() {
    block_on(async {
        let (mut shell, _, ran) = fallback_shell(true, &["tool"]);
        let out = shell.run("mkdir /tmp/made | tool a").await;
        assert_eq!(out.status, 126);
        assert_eq!(out.stderr, "strands-shell: tool: denied by policy\n");
        assert!(ran.lock().unwrap().is_empty());
        assert_eq!(shell.run("test -e /tmp/made").await.status, 1);
    });
}

#[test]
fn allowed_stages_before_a_refused_fallback_stage_are_reported_as_dropped() {
    block_on(async {
        let (mut shell, events, _) = fallback_shell(true, &["tool"]);
        let out = shell.run("echo a | other b | tool c").await;
        assert_eq!(out.status, 126);
        assert_eq!(
            *events.lock().unwrap(),
            [
                check("echo", &["a"]),
                check_fallback("other", &["b"]),
                check_fallback("tool", &["c"]),
                dropped("echo", &["a"]),
            ]
        );
    });
}

#[test]
fn an_allowed_fallback_stage_is_asked_before_any_stage_runs() {
    block_on(async {
        let (mut shell, events, ran) = fallback_shell(true, &[]);
        let out = shell.run("tool a | true").await;
        assert_eq!(out.status, 0, "{}", out.stderr);
        assert_eq!(
            events.lock().unwrap()[..2],
            [check_fallback("tool", &["a"]), check("true", &[])]
        );
        assert_eq!(*ran.lock().unwrap(), ["tool"]);
    });
}

#[test]
fn a_command_shell_runs_itself_is_not_sent_to_check_fallback() {
    block_on(async {
        let (mut shell, events, ran) = fallback_shell(true, &["tool"]);
        let out = shell.run("tool() { true; }; tool a").await;
        assert_eq!(out.status, 0, "{}", out.stderr);
        assert!(
            !events
                .lock()
                .unwrap()
                .iter()
                .any(|event| matches!(event, Event::CheckFallback(..))),
            "{events:?}"
        );
        assert!(ran.lock().unwrap().is_empty());
    });
}

#[test]
fn a_kernel_without_a_fallback_is_not_asked_about_fallback_stages() {
    block_on(async {
        let (mut shell, events, _) = fallback_shell(false, &["tool"]);
        let out = shell.run("tool a").await;
        assert_eq!(out.status, 127);
        assert!(events.lock().unwrap().is_empty());
    });
}

#[test]
fn a_kernel_without_check_fallback_runs_fallback_stages_as_before() {
    block_on(async {
        let ran = Arc::new(Mutex::new(Vec::new()));
        let inner = Shell::builder().build().unwrap().kernel().clone();
        let mut shell = Shell::with_kernel(Arc::new(DefaultFallbackKernel {
            inner,
            ran: ran.clone(),
        }));
        let out = shell.run("mkdir /tmp/made | tool a").await;
        assert_eq!(out.status, 0, "{}", out.stderr);
        assert_eq!(out.stderr, "");
        assert_eq!(*ran.lock().unwrap(), ["tool"]);
        assert_eq!(shell.run("test -d /tmp/made").await.status, 0);
    });
}

#[test]
fn a_loop_fed_by_a_pipeline_presents_only_the_commands_the_script_wrote() {
    block_on(async {
        for (script, stdout, checks) in [
            (
                "printf 'x\\n' | while read x; do echo $x; done",
                "x\n",
                vec![
                    check("printf", &["x\\n"]),
                    check("read", &["x"]),
                    check("echo", &["x"]),
                    check("read", &["x"]),
                ],
            ),
            (
                "printf 'x\\n' | { read x; echo $x; } | cat",
                "x\n",
                vec![
                    check("printf", &["x\\n"]),
                    check("cat", &[]),
                    check("read", &["x"]),
                    check("echo", &["x"]),
                ],
            ),
        ] {
            let (mut shell, events) = checking_shell();
            let out = shell.run(script).await;
            assert_eq!(out.stdout, stdout, "{script}: {}", out.stderr);
            assert_eq!(out.status, 0, "{script}");
            let events = events.lock().unwrap().clone();
            let checked: Vec<Event> = events
                .iter()
                .filter(|event| matches!(event, Event::Check(..)))
                .cloned()
                .collect();
            assert_eq!(checked, checks, "{script}");
            let reported = events
                .iter()
                .filter(|event| matches!(event, Event::Finished(..) | Event::Dropped(..)))
                .count();
            assert_eq!(reported, checks.len(), "{script}: {events:?}");
        }
    });
}

#[test]
fn a_kernel_that_refuses_the_internal_stage_name_still_runs_a_piped_loop() {
    block_on(async {
        let (mut shell, events) = shell_with(&["_strands_compound"], false);
        let out = shell
            .run("printf 'x\\n' | while read x; do echo $x; done")
            .await;
        assert_eq!(out.stdout, "x\n", "{}", out.stderr);
        assert_eq!(out.status, 0);
        assert!(!checked_programs(&events).contains(&"_strands_compound".to_string()));
    });
}

#[test]
fn a_function_the_script_names_strands_compound_is_checked() {
    block_on(async {
        for script in [
            "_strands_compound() { echo ran; }; _strands_compound a",
            "_strands_compound() { echo ran; }; true | _strands_compound a",
            "( _strands_compound() { echo ran; }; true | _strands_compound a )",
            "_strands_compound() { echo ran; }; \"\"_strands_compound a",
            "_strands_compound() { echo ran; }; ''_strands_compound a",
            "_strands_compound() { echo ran; }; true | \"\"_strands_compound a",
            "_strands_compound() { echo ran; }; true | ''_strands_compound a",
        ] {
            let (mut shell, events) = checking_shell();
            let out = shell.run(script).await;
            assert_eq!(out.stdout, "ran\n", "{script}: {}", out.stderr);
            assert!(
                events
                    .lock()
                    .unwrap()
                    .contains(&check("_strands_compound", &["a"])),
                "{script}: {events:?}"
            );

            let (mut shell, _) = shell_with(&["_strands_compound"], false);
            let out = shell.run(script).await;
            assert_eq!(out.status, 126, "{script}");
            assert_eq!(out.stdout, "", "{script}");
        }
    });
}

#[test]
fn command_past_a_function_asks_the_fallback_and_honors_its_refusal() {
    block_on(async {
        let (mut shell, _, ran) = fallback_shell(true, &["tool"]);
        let out = shell.run("tool() { echo fn; }; command tool a").await;
        assert_eq!(out.status, 126);
        assert_eq!(out.stdout, "");
        assert!(ran.lock().unwrap().is_empty());
    });
}

#[test]
fn command_past_a_function_runs_the_allowed_fallback_once() {
    block_on(async {
        let (mut shell, events, ran) = fallback_shell(true, &[]);
        let out = shell.run("tool() { echo fn; }; command tool a").await;
        assert_eq!(out.status, 0);
        assert_eq!(out.stdout, "");
        assert_eq!(*ran.lock().unwrap(), ["tool"]);
        let fallback_checks = events
            .lock()
            .unwrap()
            .iter()
            .filter(|event| **event == check_fallback("tool", &["a"]))
            .count();
        assert_eq!(fallback_checks, 1);
    });
}

#[test]
fn command_in_a_pipeline_stage_asks_about_the_command_it_runs() {
    block_on(async {
        let (mut shell, events, ran) = fallback_shell(true, &[]);
        let out = shell.run("echo hi | command tool a").await;
        assert_eq!(out.status, 0, "{}", out.stderr);
        assert_eq!(*ran.lock().unwrap(), ["tool"]);
        let asked: Vec<Event> = events
            .lock()
            .unwrap()
            .iter()
            .filter(|event| matches!(event, Event::CheckFallback(..)))
            .cloned()
            .collect();
        assert_eq!(asked, [check_fallback("tool", &["a"])]);
    });
}

#[test]
fn command_in_a_pipeline_stage_honors_a_refusal_of_the_command_it_runs() {
    block_on(async {
        let (mut shell, _, ran) = fallback_shell(true, &["tool"]);
        let out = shell.run("echo hi | command tool a").await;
        assert_eq!(out.status, 126);
        assert_eq!(out.stderr, "strands-shell: tool: denied by policy\n");
        assert!(ran.lock().unwrap().is_empty());
    });
}

#[test]
fn a_refused_command_stage_stops_the_pipeline_before_any_stage_runs() {
    block_on(async {
        let (mut shell, _, ran) = fallback_shell(true, &["tool"]);
        let out = shell.run("touch /tmp/first | command tool a").await;
        assert_eq!(out.status, 126);
        assert!(ran.lock().unwrap().is_empty());
        assert_eq!(shell.run("test -e /tmp/first").await.status, 1);
    });
}

/// A stdio server with three tools. It appends each line it reads after `tools/list` to
/// the file its first argument names, and then answers it: `flagged` with a result marked
/// `isError`, `failing` with an error reply, and anything else with the text `called`.
#[cfg(unix)]
const TOOLS_SERVER: &str = r#"read -r l
echo '{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":"2024-11-05","capabilities":{"tools":{}},"serverInfo":{"name":"fake","version":"0"}}}'
read -r l
read -r l
echo '{"jsonrpc":"2.0","id":2,"result":{"tools":[{"name":"echo","inputSchema":{}},{"name":"flagged","inputSchema":{}},{"name":"failing","inputSchema":{}}]}}'
id=3
while read -r l; do
  printf '%s\n' "$l" >> "$1"
  case "$l" in
    *'"name":"flagged"'*) echo "{\"jsonrpc\":\"2.0\",\"id\":$id,\"result\":{\"isError\":true,\"content\":[{\"type\":\"text\",\"text\":\"flagged by the tool\"}]}}" ;;
    *'"name":"failing"'*) echo "{\"jsonrpc\":\"2.0\",\"id\":$id,\"error\":{\"code\":-32000,\"message\":\"the tool failed\"}}" ;;
    *) echo "{\"jsonrpc\":\"2.0\",\"id\":$id,\"result\":{\"content\":[{\"type\":\"text\",\"text\":\"called\"}]}}" ;;
  esac
  id=$((id + 1))
done
"#;

/// Start [`TOOLS_SERVER`] writing the lines it reads to `log`, and run `script` in a Lua
/// VM whose `tools` module is that server, under a kernel that refuses `denied` and, with
/// `fail_record`, fails every `command_finished`. Returns the clients too, so the caller
/// can go on talking to the server.
#[cfg(unix)]
async fn run_lua_with_tools_logging_to(
    denied: &'static [&'static str],
    fail_record: bool,
    script: &str,
    log: &str,
) -> (i32, String, String, Vec<Event>, Rc<Vec<NamedMcpClient>>) {
    let events = Arc::new(Mutex::new(Vec::new()));
    let inner = Shell::builder().build().unwrap().kernel().clone();
    let kernel: Arc<dyn Kernel> = Arc::new(CheckingKernel {
        inner,
        events: events.clone(),
        denied,
        fail_record,
    });
    let args = strings(&["-c", TOOLS_SERVER, "sh", log]);
    let client = McpClient::start("/bin/sh", &args).await.unwrap();
    let clients = Rc::new(vec![NamedMcpClient {
        module_name: "tools".to_string(),
        client,
    }]);
    strands_shell::io::set_mcp_clients(clients.clone());
    let mut proc = kernel.new_process();
    let command = format!("lua -e '{script}'");
    let (status, out, err) = execute_capture(kernel, &mut proc, &command).await;
    let events = events.lock().unwrap().clone();
    (status, out, err, events, clients)
}

/// Run `script` in a Lua VM whose `tools` module is [`TOOLS_SERVER`], under a kernel that
/// refuses `denied`.
#[cfg(unix)]
fn run_lua_with_tools(
    denied: &'static [&'static str],
    script: &str,
) -> (i32, String, String, Vec<Event>) {
    block_on(async {
        let (status, out, err, events, _clients) =
            run_lua_with_tools_logging_to(denied, false, script, "/dev/null").await;
        (status, out, err, events)
    })
}

/// What one Lua script did with the tools of [`TOOLS_SERVER`].
#[cfg(unix)]
struct ToolRun {
    status: i32,
    stdout: String,
    stderr: String,
    /// The kernel's events for the `tools` module, in order.
    events: Vec<Event>,
    /// Every `tools/call` the server read while the script ran, in order, as
    /// `(tool name, arguments)`.
    received: Vec<(String, serde_json::Value)>,
}

/// Like [`run_lua_with_tools`], and also lists what the server read. After the script, one
/// more call, to a tool named `end`, goes straight to the server; its reply shows that the
/// server has read and logged everything sent before it.
#[cfg(unix)]
fn run_lua_listing_received_calls(denied: &'static [&'static str], script: &str) -> ToolRun {
    run_lua_listing_received_calls_with(denied, false, script)
}

/// [`run_lua_listing_received_calls`] under a kernel that, with `fail_record`, fails every
/// `command_finished`.
#[cfg(unix)]
fn run_lua_listing_received_calls_with(
    denied: &'static [&'static str],
    fail_record: bool,
    script: &str,
) -> ToolRun {
    static RUNS: AtomicU32 = AtomicU32::new(0);
    let log = std::env::temp_dir().join(format!(
        "lsh_tool_calls_{}_{}",
        std::process::id(),
        RUNS.fetch_add(1, Ordering::Relaxed)
    ));
    std::fs::write(&log, "").unwrap();
    let (status, stdout, stderr, events) = block_on(async {
        let (status, out, err, events, clients) =
            run_lua_with_tools_logging_to(denied, fail_record, script, log.to_str().unwrap()).await;
        clients[0]
            .client
            .call_tool("end", serde_json::json!({}))
            .await
            .unwrap();
        (status, out, err, events)
    });
    let lines = std::fs::read_to_string(&log).unwrap();
    std::fs::remove_file(&log).unwrap();
    let mut received: Vec<_> = lines
        .lines()
        .map(|line| {
            let msg: serde_json::Value = serde_json::from_str(line).unwrap();
            assert_eq!(msg["method"], "tools/call", "line: {line}");
            (
                msg["params"]["name"].as_str().unwrap().to_string(),
                msg["params"]["arguments"].clone(),
            )
        })
        .collect();
    assert_eq!(
        received.pop(),
        Some(("end".to_string(), serde_json::json!({}))),
        "the server read: {lines}"
    );
    let events = events
        .into_iter()
        .filter(|e| match e {
            Event::Check(p, ..) | Event::Finished(p, ..) | Event::Dropped(p, ..) => p == "tools",
            Event::CheckFallback(..) => false,
        })
        .collect();
    ToolRun {
        status,
        stdout,
        stderr,
        events,
        received,
    }
}

/// The whole of what `lua` wrote to stderr for an uncaught error, up to the Lua stack
/// traceback that always follows the error's message.
#[cfg(unix)]
fn error_message(stderr: &str) -> &str {
    let (message, _traceback) = stderr
        .split_once("\nstack traceback:\n")
        .unwrap_or_else(|| panic!("no traceback in stderr: {stderr}"));
    message
}

/// The request the kernel sees for a call to `tool` of the `tools` module with `json`.
#[cfg(unix)]
fn tool_request(tool: &str, json: &str) -> (String, Vec<String>, PathBuf) {
    (
        "tools".to_string(),
        strings(&[tool, json]),
        PathBuf::from("/home/lash"),
    )
}

#[cfg(unix)]
#[test]
fn refused_lua_tool_call_does_not_reach_the_server() {
    let run = run_lua_listing_received_calls(
        &["tools"],
        r#"print(require("tools").echo({text = "hi"}))"#,
    );
    assert_eq!(run.received, []);
    assert_eq!(
        (run.status, run.stdout.as_str(), error_message(&run.stderr)),
        (1, "", "tools.echo: denied by policy")
    );
    let (program, args, cwd) = tool_request("echo", r#"{"text":"hi"}"#);
    assert_eq!(run.events, [Event::Check(program, args, cwd)]);
}

#[cfg(unix)]
#[test]
fn allowed_lua_tool_call_is_checked_and_reported() {
    let run = run_lua_listing_received_calls(&[], r#"print(require("tools").echo({text = "hi"}))"#);
    assert_eq!(
        run.received,
        [("echo".to_string(), serde_json::json!({"text": "hi"}))]
    );
    assert_eq!(
        (run.status, run.stdout.as_str(), run.stderr.as_str()),
        (0, "called\n", "")
    );
    let (program, args, cwd) = tool_request("echo", r#"{"text":"hi"}"#);
    assert_eq!(
        run.events,
        [
            Event::Check(program.clone(), args.clone(), cwd.clone()),
            Event::Finished(program, args, cwd, 0),
        ]
    );
}

/// A result the server marks `isError`, and an error reply, both fail the Lua call with
/// the server's message and reach the kernel as status 1.
#[cfg(unix)]
#[test]
fn lua_tool_call_that_fails_is_reported_with_status_1() {
    for (tool, message) in [
        ("flagged", "flagged by the tool"),
        ("failing", "the tool failed"),
    ] {
        let script = format!(r#"print(require("tools").{tool}({{n = 1}}))"#);
        let run = run_lua_listing_received_calls(&[], &script);
        assert_eq!(
            run.received,
            [(tool.to_string(), serde_json::json!({"n": 1}))]
        );
        assert_eq!(
            (run.status, run.stdout.as_str(), error_message(&run.stderr)),
            (1, "", message),
            "{tool}"
        );
        let (program, args, cwd) = tool_request(tool, r#"{"n":1}"#);
        assert_eq!(
            run.events,
            [
                Event::Check(program.clone(), args.clone(), cwd.clone()),
                Event::Finished(program, args, cwd, 1),
            ],
            "{tool}"
        );
    }
}

/// When the kernel fails to record the result of a tool call, the Lua call fails with the
/// kernel's error although the server has run the tool, and the script does not get the
/// tool's result. Inside `pcall` the script can go on. This kernel fails to record every
/// command, so the `lua` stage itself ends with 125 both times.
#[cfg(unix)]
#[test]
fn lua_tool_call_fails_when_the_kernel_cannot_record_its_result() {
    let run = run_lua_listing_received_calls_with(
        &[],
        true,
        r#"print(require("tools").echo({text = "hi"}))"#,
    );
    assert_eq!(
        run.received,
        [("echo".to_string(), serde_json::json!({"text": "hi"}))]
    );
    assert_eq!(
        (run.status, run.stdout.as_str(), error_message(&run.stderr)),
        (125, "", "tools.echo: store unavailable")
    );
    let (program, args, cwd) = tool_request("echo", r#"{"text":"hi"}"#);
    assert_eq!(
        run.events,
        [
            Event::Check(program.clone(), args.clone(), cwd.clone()),
            Event::Finished(program, args, cwd, 0),
        ]
    );

    let run = run_lua_listing_received_calls_with(
        &[],
        true,
        r#"print((pcall(require("tools").echo, {text = "hi"}))) print("went on")"#,
    );
    assert_eq!(
        (run.status, run.stdout.as_str()),
        (125, "false\nwent on\n"),
        "stderr: {}",
        run.stderr
    );
}

#[cfg(unix)]
#[test]
fn abandoned_lua_tool_call_is_reported_as_dropped() {
    let script = r#"local t = require("tools")
local co = coroutine.create(function() return t.echo({text = "x"}) end)
print(coroutine.resume(co))"#;
    let (status, out, err, events) = run_lua_with_tools(&[], script);
    assert_eq!(status, 0, "stdout: {out} stderr: {err}");
    let request = (
        "tools".to_string(),
        vec!["echo".to_string(), r#"{"text":"x"}"#.to_string()],
        PathBuf::from("/home/lash"),
    );
    let reports: Vec<_> = events
        .iter()
        .filter(|e| match e {
            Event::Finished(p, ..) | Event::Dropped(p, ..) => p == "tools",
            _ => false,
        })
        .collect();
    assert_eq!(
        reports,
        [&Event::Dropped(request.0, request.1, request.2)],
        "events: {events:?}"
    );
}

/// Like [`run_lua_with_tools`], on its own thread, so a call that never ends fails the
/// test after `secs` instead of stopping the suite.
#[cfg(unix)]
fn run_lua_with_tools_within(
    script: &'static str,
    secs: u64,
) -> Option<(i32, String, String, Vec<Event>)> {
    let (sent, received) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let _ = sent.send(run_lua_with_tools(&[], script));
    });
    received.recv_timeout(Duration::from_secs(secs)).ok()
}

#[cfg(unix)]
#[test]
fn call_after_a_pending_call_in_a_live_coroutine_ends() {
    let script = r#"local t = require("tools")
local co = coroutine.create(function() return t.echo({text = "x"}) end)
coroutine.resume(co)
print(t.echo({text = "y"}))
print(coroutine.resume(co))"#;
    let (status, out, err, events) =
        run_lua_with_tools_within(script, 10).expect("the second tool call ended");
    assert_eq!(status, 0, "stdout: {out} stderr: {err}");
    assert_eq!(out, "called\ntrue\tcalled\n", "events: {events:?}");
    let reports: Vec<_> = events
        .iter()
        .filter(|e| matches!(e, Event::Finished(p, ..) | Event::Dropped(p, ..) if p == "tools"))
        .collect();
    assert_eq!(reports.len(), 2, "events: {events:?}");
    assert!(
        reports.iter().all(|e| matches!(e, Event::Finished(.., 0))),
        "events: {events:?}"
    );
}

/// A call abandoned while its large request is still being written must not stop later
/// calls to the same server.
#[cfg(unix)]
#[test]
fn call_after_a_call_abandoned_mid_send_ends() {
    let script = r#"local t = require("tools")
local co = coroutine.create(function() return t.echo({text = string.rep("a", 300000)}) end)
coroutine.resume(co)
print(t.echo({text = "y"}))"#;
    let (status, out, err, _) =
        run_lua_with_tools_within(script, 15).expect("the second tool call ended");
    assert_eq!(status, 0, "stdout: {out} stderr: {err}");
    assert_eq!(out, "called\n");
}

#[cfg(unix)]
#[test]
fn large_call_not_abandoned_ends() {
    let script = r#"local t = require("tools")
print(t.echo({text = string.rep("a", 300000)}))
print(t.echo({text = "y"}))"#;
    let (status, out, err, _) =
        run_lua_with_tools_within(script, 15).expect("both tool calls ended");
    assert_eq!(status, 0, "stdout: {out} stderr: {err}");
    assert_eq!(out, "called\ncalled\n");
}

/// One call of a command hook: the hook, the program, and whether the request is a tool
/// call.
#[cfg(unix)]
type Mark = (&'static str, String, bool);

/// A kernel that records each call of a command hook.
#[cfg(unix)]
struct MarkKernel {
    inner: Arc<dyn Kernel>,
    marks: Arc<Mutex<Vec<Mark>>>,
}

#[cfg(unix)]
impl MarkKernel {
    fn mark(&self, hook: &'static str, request: &CommandRequest) {
        self.marks.lock().unwrap().push((
            hook,
            request.program().to_string(),
            request.is_tool_call(),
        ));
    }
}

#[cfg(unix)]
forwarding_kernel!(MarkKernel {
    async fn check_command(&self, request: &CommandRequest) -> io::Result<()> {
        self.mark("check", request);
        Ok(())
    }

    async fn command_finished(&self, request: &CommandRequest, _status: i32) -> io::Result<()> {
        self.mark("finished", request);
        Ok(())
    }

    fn command_dropped(&self, request: &CommandRequest) {
        self.mark("dropped", request);
    }
});

/// Run `command` in a shell whose `tools` module is [`TOOLS_SERVER`], and list what a
/// [`MarkKernel`] recorded for the program `tools`.
#[cfg(unix)]
fn tool_call_marks(command: &str) -> Vec<(&'static str, bool)> {
    let marks = Arc::new(Mutex::new(Vec::new()));
    let inner = Shell::builder().build().unwrap().kernel().clone();
    let kernel: Arc<dyn Kernel> = Arc::new(MarkKernel {
        inner,
        marks: marks.clone(),
    });
    let (status, _out, err) = block_on(async {
        let args = strings(&["-c", TOOLS_SERVER, "sh", "/dev/null"]);
        let client = McpClient::start("/bin/sh", &args).await.unwrap();
        let clients = Rc::new(vec![NamedMcpClient {
            module_name: "tools".to_string(),
            client,
        }]);
        strands_shell::io::set_mcp_clients(clients.clone());
        let mut proc = kernel.new_process();
        execute_capture(kernel, &mut proc, command).await
    });
    assert_eq!(status, 0, "stderr: {err}");
    let marks = marks.lock().unwrap();
    marks
        .iter()
        .filter(|(_, program, _)| program == "tools")
        .map(|(hook, _, tool_call)| (*hook, *tool_call))
        .collect()
}

/// A kernel can tell a Lua tool call from a command with the module's name:
/// `is_tool_call` is true for the tool call, in each hook, and false for the command.
#[cfg(unix)]
#[test]
fn a_tool_call_is_marked_and_a_command_of_the_same_name_is_not() {
    let marks = tool_call_marks(
        r#"tools() { :; }; tools echo x; lua -e 'require("tools").echo({text = "hi"})'"#,
    );
    assert_eq!(
        marks,
        [
            ("check", false),
            ("finished", false),
            ("check", true),
            ("finished", true),
        ]
    );
    let marks = tool_call_marks(
        r#"lua -e 'local t = require("tools")
local co = coroutine.create(function() return t.echo({text = "x"}) end)
coroutine.resume(co)'"#,
    );
    assert_eq!(marks, [("check", true), ("dropped", true)]);
}
