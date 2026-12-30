//! A direct bind grants one host object. Renaming or replacing that object, a directory below it,
//! or an entry an open writer named, from outside the shell, must not move an access outside it.
#![cfg(unix)]

use std::os::unix::fs::{PermissionsExt as _, symlink};
use std::path::{Path, PathBuf};
use std::time::Duration;

use strands_shell::{Output, Shell};

fn rt() -> (tokio::runtime::Runtime, tokio::task::LocalSet) {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    (rt, tokio::task::LocalSet::new())
}

/// `base/ws` is bound at `/t`. `base/outside` and `base/shared.txt` are outside the bind.
struct Layout {
    base: PathBuf,
}

impl Layout {
    fn new(tag: &str) -> Self {
        let base =
            std::env::temp_dir().join(format!("lsh_bind_replace_{tag}_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(base.join("ws")).unwrap();
        std::fs::create_dir_all(base.join("outside")).unwrap();
        std::fs::write(base.join("outside/secret"), "OUTSIDE").unwrap();
        std::fs::write(base.join("shared.txt"), "OUTSIDE").unwrap();
        Self { base }
    }

    fn path(&self, relative: &str) -> PathBuf {
        self.base.join(relative)
    }

    fn shell(&self) -> Shell {
        Shell::builder()
            .bind_direct(self.path("ws").to_str().unwrap(), "/t")
            .build()
            .unwrap()
    }
}

impl Drop for Layout {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.base);
    }
}

/// How long a writer from `hold_open` has been open, its redirect resolved, when the test swaps.
const SWAP_AFTER: Duration = Duration::from_millis(300);

/// Write `PWNED` to `path` through a redirect that stays open for a second.
fn hold_open(mut shell: Shell, path: &str) -> tokio::task::JoinHandle<Output> {
    let cmd = format!("{{ echo PWNED; sleep 1; }} > {path}");
    tokio::task::spawn_local(async move { shell.run(&cmd).await })
}

fn show(out: &Output) -> String {
    format!(
        "status {}, stdout {:?}, stderr {:?}",
        out.status, out.stdout, out.stderr
    )
}

fn read(path: &Path) -> String {
    std::fs::read_to_string(path).unwrap_or_else(|e| format!("<{e}>"))
}

#[test]
fn a_bind_source_replaced_by_a_symlink_after_build_keeps_the_granted_directory() {
    let layout = Layout::new("source");
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        let mut shell = layout.shell();
        std::fs::rename(layout.path("ws"), layout.path("ws.orig")).unwrap();
        symlink(layout.path("outside"), layout.path("ws")).unwrap();

        let out = shell.run("cat /t/secret").await;
        assert_ne!(
            out.stdout,
            "OUTSIDE",
            "read reached outside the bind: {}",
            show(&out)
        );

        let out = shell
            .run("echo PWNED > /t/secret; echo PWNED > /t/new")
            .await;
        assert_eq!(out.status, 0, "{}", show(&out));
        assert_eq!(read(&layout.path("outside/secret")), "OUTSIDE");
        assert!(
            !layout.path("outside/new").exists(),
            "write created a file outside the bind"
        );
        assert_eq!(read(&layout.path("ws.orig/secret")), "PWNED\n");
        assert_eq!(read(&layout.path("ws.orig/new")), "PWNED\n");
    }));
}

#[test]
fn a_directory_replaced_while_a_writer_is_open_does_not_move_the_write() {
    let layout = Layout::new("child");
    std::fs::create_dir(layout.path("ws/a")).unwrap();
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        let writer = hold_open(layout.shell(), "/t/a/secret");
        tokio::time::sleep(SWAP_AFTER).await;
        std::fs::rename(layout.path("ws/a"), layout.path("ws/a.old")).unwrap();
        symlink(layout.path("outside"), layout.path("ws/a")).unwrap();
        let out = writer.await.unwrap();
        assert_eq!(out.status, 0, "{}", show(&out));

        assert_eq!(read(&layout.path("outside/secret")), "OUTSIDE");
        assert_eq!(read(&layout.path("ws/a.old/secret")), "PWNED\n");
    }));
}

#[test]
fn a_relative_symlink_moved_to_point_outside_does_not_move_an_open_write() {
    let layout = Layout::new("relative");
    std::fs::create_dir_all(layout.path("ws/a/b")).unwrap();
    std::fs::create_dir(layout.path("ws/d")).unwrap();
    std::fs::create_dir(layout.path("d")).unwrap();
    symlink("../../d", layout.path("ws/a/b/link")).unwrap();
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        let writer = hold_open(layout.shell(), "/t/a/b/link/new");
        tokio::time::sleep(SWAP_AFTER).await;
        // Only links inside the bind: a -> . makes a/b name ws/b, where b/link -> ../../d names
        // base/d, outside the bind.
        std::fs::rename(layout.path("ws/a/b"), layout.path("ws/b")).unwrap();
        std::fs::remove_dir(layout.path("ws/a")).unwrap();
        symlink(".", layout.path("ws/a")).unwrap();
        let out = writer.await.unwrap();
        assert_eq!(out.status, 0, "{}", show(&out));

        assert!(
            !layout.path("d/new").exists(),
            "write landed outside the bind"
        );
        assert_eq!(read(&layout.path("ws/d/new")), "PWNED\n");
    }));
}

#[test]
fn a_relative_symlink_that_climbs_out_of_the_bind_is_refused() {
    let layout = Layout::new("climb");
    std::fs::create_dir(layout.path("ws/b")).unwrap();
    symlink("../../shared.txt", layout.path("ws/b/link")).unwrap();
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        let mut shell = layout.shell();
        let out = shell.run("cat /t/b/link").await;
        assert_ne!(out.stdout, "OUTSIDE", "{}", show(&out));
        let out = shell.run("echo PWNED > /t/b/link").await;
        assert_ne!(out.status, 0, "{}", show(&out));
        assert_eq!(read(&layout.path("shared.txt")), "OUTSIDE");
    }));
}

#[test]
fn a_directory_replaced_by_a_symlink_is_not_followed_by_later_effects() {
    let layout = Layout::new("later");
    std::fs::create_dir(layout.path("ws/c")).unwrap();
    std::fs::write(layout.path("ws/c/secret"), "INSIDE").unwrap();
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        let mut shell = layout.shell();
        std::fs::rename(layout.path("ws/c"), layout.path("ws/c.old")).unwrap();
        symlink(layout.path("outside"), layout.path("ws/c")).unwrap();
        for cmd in [
            "cat /t/c/secret",
            "echo PWNED > /t/c/secret",
            "echo PWNED >> /t/c/secret",
            "rm /t/c/secret",
            "mkdir /t/c/new",
            "chmod 777 /t/c/secret",
            "touch /t/c/secret",
            "mv /t/c/secret /t/moved",
            "ls /t/c",
        ] {
            let out = shell.run(cmd).await;
            assert!(
                !out.stdout.contains("OUTSIDE") && !out.stdout.contains("secret"),
                "{cmd}: {}",
                show(&out)
            );
        }
        assert_eq!(read(&layout.path("outside/secret")), "OUTSIDE");
        assert!(!layout.path("outside/new").exists());
        assert!(!layout.path("ws/moved").exists());
        let mode = std::fs::metadata(layout.path("outside/secret"))
            .unwrap()
            .permissions()
            .mode();
        assert_ne!(mode & 0o777, 0o777, "chmod reached outside the bind");
    }));
}

#[test]
fn symlinks_inside_the_bind_still_work() {
    let layout = Layout::new("inside");
    std::fs::create_dir_all(layout.path("ws/dir/sub")).unwrap();
    std::fs::write(layout.path("ws/dir/sub/f"), "F").unwrap();
    symlink("dir/sub", layout.path("ws/rel")).unwrap();
    symlink(layout.path("ws/dir"), layout.path("ws/abs")).unwrap();
    symlink("../sub/f", layout.path("ws/dir/sub/up")).unwrap();
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        let mut shell = layout.shell();
        let out = shell
            .run("cat /t/rel/f /t/abs/sub/f /t/dir/sub/up; echo G > /t/rel/g; cat /t/abs/sub/g; ls /t/rel | sort | tr '\\n' ' '")
            .await;
        assert_eq!(out.status, 0, "{}", show(&out));
        assert_eq!(out.stdout, "FFFG\nf g up ");
        assert_eq!(read(&layout.path("ws/dir/sub/g")), "G\n");
    }));
}

#[test]
fn writes_to_a_bound_device_or_fifo_succeed() {
    let layout = Layout::new("special");
    let fifo = layout.path("ws/fifo");
    let spelled = std::ffi::CString::new(fifo.to_str().unwrap()).unwrap();
    // SAFETY: spelled is a NUL-terminated path.
    assert_eq!(unsafe { libc::mkfifo(spelled.as_ptr(), 0o600) }, 0);
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        let mut shell = Shell::builder()
            .bind_direct("/dev/null", "/hn")
            .bind_direct(layout.path("ws").to_str().unwrap(), "/t")
            .build()
            .unwrap();
        for cmd in ["echo hi > /hn", "echo hi >> /hn"] {
            let out = shell.run(cmd).await;
            assert_eq!(out.status, 0, "{cmd}: {}", show(&out));
        }
        for cmd in ["echo hi > /t/fifo", "echo hi >> /t/fifo"] {
            let path = fifo.clone();
            let reader = std::thread::spawn(move || std::fs::read_to_string(path).unwrap());
            let out = shell.run(cmd).await;
            assert_eq!(out.status, 0, "{cmd}: {}", show(&out));
            assert_eq!(reader.join().unwrap(), "hi\n", "{cmd}");
        }
    }));
}

#[test]
fn a_bind_source_removed_and_made_again_is_not_seen_until_a_new_shell() {
    let layout = Layout::new("remade");
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        let mut shell = layout.shell();
        std::fs::remove_dir_all(layout.path("ws")).unwrap();
        std::fs::create_dir(layout.path("ws")).unwrap();
        std::fs::write(layout.path("ws/new"), "NEW").unwrap();
        for cmd in ["ls /t", "cat /t/new", "echo y > /t/z"] {
            let out = shell.run(cmd).await;
            assert!(!out.stdout.contains("new"), "{cmd}: {}", show(&out));
            if cmd != "ls /t" {
                assert_ne!(out.status, 0, "{cmd}: {}", show(&out));
            }
            // Only Linux can tell that the source was removed. `ls` only learns that `stat`
            // found nothing, so it reports the bind as missing instead.
            #[cfg(any(target_os = "linux", target_os = "android"))]
            if cmd == "ls /t" {
                assert_ne!(out.status, 0, "{cmd}: {}", show(&out));
            } else {
                assert!(
                    out.stderr.contains("bind source was removed on the host"),
                    "{cmd}: {}",
                    show(&out)
                );
            }
        }
        assert!(!layout.path("ws/z").exists());
        let out = layout.shell().run("cat /t/new").await;
        assert_eq!(out.stdout, "NEW", "{}", show(&out));
    }));
}

#[test]
fn a_link_that_leaves_the_bind_and_comes_back_is_refused() {
    let layout = Layout::new("reenter");
    std::fs::write(layout.path("ws/f"), "F").unwrap();
    symlink("../ws/f", layout.path("ws/reenter")).unwrap();
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        let mut shell = layout.shell();
        let out = shell.run("cat /t/reenter").await;
        assert_ne!(out.status, 0, "{}", show(&out));
        assert!(
            out.stderr.contains("path escaped bind mount"),
            "{}",
            show(&out)
        );
        let out = shell.run("cat /t/f").await;
        assert_eq!(out.stdout, "F", "{}", show(&out));
    }));
}

/// macOS refused one of two writers that create a file together, so `cmd > log 2> log` failed.
#[test]
fn two_writers_can_create_one_file_together() {
    let layout = Layout::new("create_together");
    let (rt, local) = rt();
    let out = rt.block_on(local.run_until(async {
        let mut shell = layout.shell();
        let script =
            "for i in $(seq 20); do { echo a; echo a >&2; } > /t/$i 2> /t/$i; cat /t/$i; done";
        shell.run(script).await
    }));
    assert_eq!((out.status, out.stderr.as_str()), (0, ""));
    assert_eq!(out.stdout, "a\n".repeat(20));
}
