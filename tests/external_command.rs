//! A command registered with `#[command]` from outside strands-shell, under a
//! name an identifier cannot hold.

use strands_shell::Shell;
use strands_shell::prelude::*;

#[command("ext-hello")]
async fn cmd_ext_hello(_os: &dyn Kernel, args: &[String]) -> CommandResult {
    let mut out = io::stdout()?;
    wprintln!(out, "hello {}", args.join(" "))?;
    Ok(0)
}

#[test]
fn registers_a_hyphenated_command_from_another_crate() {
    assert!(strands_shell::commands::lookup("ext-hello").is_some());
    assert!(strands_shell::commands::names().contains(&"ext-hello"));
}

#[test]
fn runs_a_command_registered_from_another_crate() {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let local = tokio::task::LocalSet::new();
    rt.block_on(local.run_until(async {
        let mut shell = Shell::builder().build().unwrap();
        let out = shell.run("ext-hello from a test | tr a-z A-Z").await;
        assert_eq!(
            (out.status, out.stdout.as_str()),
            (0, "HELLO FROM A TEST\n"),
            "{}",
            out.stderr
        );
    }));
}
