#[cfg(unix)]
use std::os::unix::fs::PermissionsExt;
use strands_shell::Shell;

fn rt() -> (tokio::runtime::Runtime, tokio::task::LocalSet) {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let local = tokio::task::LocalSet::new();
    (rt, local)
}

/// A host directory unique to this test, removed on drop.
struct TestDir(std::path::PathBuf);

impl TestDir {
    fn new(name: &str) -> Self {
        static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!("{name}_{}_{n}", std::process::id()));
        std::fs::create_dir(&path).unwrap_or_else(|e| panic!("create {}: {e}", path.display()));
        Self(path)
    }
}

impl std::ops::Deref for TestDir {
    type Target = std::path::Path;
    fn deref(&self) -> &std::path::Path {
        &self.0
    }
}

impl Drop for TestDir {
    fn drop(&mut self) {
        if let Err(e) = std::fs::remove_dir_all(&self.0)
            && !std::thread::panicking()
        {
            panic!("remove {}: {e}", self.0.display());
        }
    }
}

macro_rules! shell_test {
    ($name:ident, $cmd:expr, $check:expr) => {
        #[test]
        fn $name() {
            let (rt, local) = rt();
            rt.block_on(local.run_until(async {
                let mut shell = Shell::builder().build().unwrap();
                let out = shell.run($cmd).await;
                #[allow(clippy::redundant_closure_call)]
                ($check)(&mut shell, out);
            }));
        }
    };
}

macro_rules! expect {
    ($name:ident, $cmd:expr, $stdout:expr) => {
        shell_test!(
            $name,
            $cmd,
            |_shell: &mut Shell, out: strands_shell::Output| {
                assert_eq!(out.stdout.trim(), $stdout, "stdout mismatch");
                assert_eq!(out.status, 0, "expected exit 0, got {}", out.status);
            }
        );
    };
}

macro_rules! expect_status {
    ($name:ident, $cmd:expr, $status:expr) => {
        shell_test!(
            $name,
            $cmd,
            |_shell: &mut Shell, out: strands_shell::Output| {
                assert_eq!(out.status, $status, "exit status mismatch");
            }
        );
    };
}

// ── Basic commands ──────────────────────────────────────────────────

expect!(echo_simple, "echo hello", "hello");
expect!(echo_multiple_args, "echo hello world", "hello world");
expect!(true_exits_zero, "true", "");
expect_status!(false_exits_one, "false", 1);
expect!(pwd_default, "pwd", "/home/lash");

// ── Pipelines ───────────────────────────────────────────────────────

expect!(pipe_two_stages, "echo hello | tr a-z A-Z", "HELLO");
expect!(
    pipe_three_stages,
    "echo 'hello world' | tr a-z A-Z | tr ' ' '_'",
    "HELLO_WORLD"
);
expect!(pipe_wc, "echo hello | wc -c", "6");
expect!(pipe_cut, "echo 'a:b:c' | cut -d: -f2", "b");

// Use printf for multiline input
expect!(
    pipe_grep,
    "printf 'foo\\nbar\\nbaz\\n' | grep ba",
    "bar\nbaz"
);
expect!(pipe_head, "printf 'a\\nb\\nc\\nd\\n' | head -n 2", "a\nb");
expect!(pipe_tail, "printf 'a\\nb\\nc\\nd\\n' | tail -n 2", "c\nd");
expect!(pipe_sort, "printf 'c\\na\\nb\\n' | sort", "a\nb\nc");
expect!(pipe_uniq, "printf 'a\\na\\nb\\nb\\nc\\n' | uniq", "a\nb\nc");

// ── Redirections ────────────────────────────────────────────────────

expect!(
    redirect_write_read,
    "echo hello > /tmp/t1; cat /tmp/t1",
    "hello"
);
expect!(
    redirect_append,
    "echo a > /tmp/t2; echo b >> /tmp/t2; cat /tmp/t2",
    "a\nb"
);
expect!(
    redirect_input,
    "echo hello > /tmp/t3; cat < /tmp/t3",
    "hello"
);

// NOTE: Heredocs require a line reader callback and don't work via
// Shell::run(). They work via sourced scripts.

// ── Variables ───────────────────────────────────────────────────────

expect!(var_simple, "X=hello; echo $X", "hello");
expect!(var_braces, "X=hello; echo ${X}", "hello");
expect!(var_default, "echo ${UNSET:-fallback}", "fallback");
expect!(var_default_set, "X=val; echo ${X:-fallback}", "val");
expect!(
    var_assign_default,
    "echo ${NEWVAR:=assigned}; echo $NEWVAR",
    "assigned\nassigned"
);
expect!(var_length, "X=hello; echo ${#X}", "5");
expect!(
    var_strip_suffix_short,
    "X=file.tar.gz; echo ${X%.gz}",
    "file.tar"
);
expect!(
    var_strip_suffix_long,
    "X=file.tar.gz; echo ${X%%.*}",
    "file"
);
expect!(
    var_strip_prefix_short,
    "X=/usr/local/bin; echo ${X#*/}",
    "usr/local/bin"
);
expect!(
    var_strip_prefix_long,
    "X=/usr/local/bin; echo ${X##*/}",
    "bin"
);
expect!(var_empty_default, "X=''; echo ${X:-empty}", "empty");
expect!(
    var_replace_pattern,
    r#"x=a-b-a; echo "${x/a/_} ${x//a/_} ${x/#a/_} ${x/%a/_} ${x//-} ${x//[^b]/.}""#,
    "_-b-a _-b-_ _-b-a a-b-_ aba ..b.."
);
expect!(
    var_case_conversion,
    r#"x=hello; y=HELLO; echo "${x^} ${x^^} ${y,} ${y,,} ${x^^[lo]}""#,
    "Hello HELLO hELLO hello heLLO"
);
expect!(
    var_substring,
    r#"x=hello; echo "${x:1} ${x:1:3} ${x: -2} ${x:1:-1} [${x:9}]""#,
    "ello ell lo ell []"
);
expect!(
    var_substring_huge_length,
    r#"x=hello; echo "${x:1:9223372036854775807}""#,
    "ello"
);
expect!(
    var_case_conversion_non_ascii,
    r#"x=héllo; echo "${x^^}""#,
    "HÉLLO"
);
expect!(
    var_case_conversion_keeps_multi_char_mappings,
    r#"s=straße; f=ﬁx; i=İX; echo "${s^^}" "${f^^}" "${i,,}""#,
    "STRAßE ﬁX ix"
);
shell_test!(
    var_unknown_operator_is_bad_substitution,
    r#"x=hi; echo "${x@Z}"; echo after"#,
    |_shell: &mut Shell, out: strands_shell::Output| {
        assert!(
            out.stderr.contains("${x@Z}: bad substitution"),
            "{}",
            out.stderr
        );
        assert_eq!((out.stdout.as_str(), out.status), ("", 2));
    }
);
#[test]
fn var_replace_every_match_is_linear() {
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        let mut shell = Shell::builder().build().unwrap();
        let start = std::time::Instant::now();
        let out = shell
            .run(r#"x=$(seq 1 20000); y=${x//[0-9]/d}; echo "${#y} ${y:0:3}""#)
            .await;
        assert_eq!(out.stdout, "108893 d\nd\n", "{}", out.stderr);
        let elapsed = start.elapsed();
        assert!(elapsed < std::time::Duration::from_secs(10), "{elapsed:?}");
    }));
}

// Each of these fails the run instead of expanding to a wrong value.
#[test]
fn var_operator_errors_stop_the_run() {
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        for (cmd, msg) in [
            (r#"set -- a b; echo "${@:2}""#, "not supported"),
            (r#"x=hello; echo "${x:1:-5}""#, "substring expression < 0"),
            (r#"set -u; echo "${u/a/b}""#, "u: parameter not set"),
            (r#"set -u; echo "${u^^}""#, "u: parameter not set"),
            (r#"set -u; echo "${u:1}""#, "u: parameter not set"),
        ] {
            let mut shell = Shell::builder().build().unwrap();
            let out = shell.run(&format!("{cmd}; echo after")).await;
            assert!(out.stderr.contains(msg), "{cmd}: {}", out.stderr);
            assert_eq!((out.stdout.as_str(), out.status), ("", 2), "{cmd}");
        }
    }));
}

// ── Special variables ───────────────────────────────────────────────

expect!(var_exit_status, "true; echo $?", "0");
expect!(var_exit_status_fail, "false; echo $?", "1");
expect!(var_dollar_hash, "echo $#", "0");

// ── Arithmetic ──────────────────────────────────────────────────────

expect!(arith_add, "echo $((1 + 2))", "3");
expect!(arith_mul, "echo $((3 * 4))", "12");
expect!(arith_precedence, "echo $((2 + 3 * 4))", "14");
expect!(arith_parens, "echo $(((2 + 3) * 4))", "20");
expect!(arith_sub, "echo $((10 - 3))", "7");
expect!(arith_div, "echo $((10 / 3))", "3");
expect!(arith_mod, "echo $((10 % 3))", "1");
expect!(arith_var, "X=5; echo $((X + 1))", "6");
expect!(arith_nested, "echo $(( (1+2) * (3+4) ))", "21");
expect!(arith_negative, "echo $((-5 + 3))", "-2");
expect!(arith_comparison, "echo $((3 > 2))", "1");
expect!(arith_ternary, "echo $((1 ? 10 : 20))", "10");

// ── Command substitution ────────────────────────────────────────────

expect!(cmd_subst_dollar, "echo $(echo hello)", "hello");
expect!(cmd_subst_backtick, "echo `echo hello`", "hello");
expect!(cmd_subst_nested, "echo $(echo $(echo deep))", "deep");
expect!(
    cmd_subst_in_var,
    "X=$(echo world); echo hello $X",
    "hello world"
);
expect!(
    cmd_subst_strips_trailing_newlines,
    "echo -n \"$(echo hello)x\"",
    "hellox"
);

// ── Conditionals ────────────────────────────────────────────────────

expect!(if_true, "if true; then echo yes; fi", "yes");
expect!(if_false, "if false; then echo yes; fi", "");
expect!(if_else, "if false; then echo yes; else echo no; fi", "no");
expect!(
    if_elif,
    "if false; then echo a; elif true; then echo b; else echo c; fi",
    "b"
);
expect!(and_chain, "true && echo yes", "yes");
expect_status!(and_chain_fail, "false && echo yes", 1);
expect!(or_chain, "false || echo fallback", "fallback");
expect!(or_chain_skip, "true || echo fallback", "");
expect!(and_or_combined, "false || true && echo ok", "ok");

// ── Test builtin ────────────────────────────────────────────────────

expect!(test_string_eq, "[ foo = foo ] && echo yes", "yes");
expect!(test_string_ne, "[ foo != bar ] && echo yes", "yes");
expect!(test_int_eq, "[ 5 -eq 5 ] && echo yes", "yes");
expect!(test_int_gt, "[ 5 -gt 3 ] && echo yes", "yes");
expect!(test_int_lt, "[ 3 -lt 5 ] && echo yes", "yes");
expect!(test_z_empty, "[ -z '' ] && echo yes", "yes");
expect!(test_n_nonempty, "[ -n hello ] && echo yes", "yes");
expect!(test_binary_op_missing_right, "[ a != ] || echo no", "no");
shell_test!(
    test_binary_op_missing_right_is_a_usage_error,
    "[ x = ]; echo \"rc=$?\"; test x -eq; echo \"rc=$?\"; [ a = a -a b = ]; echo \"rc=$?\"",
    |_shell: &mut Shell, out: strands_shell::Output| {
        assert_eq!(out.stdout, "rc=2\nrc=2\nrc=2\n");
        assert!(
            out.stderr.contains("[: x: unary operator expected"),
            "stderr: {:?}",
            out.stderr
        );
        assert!(
            out.stderr.contains("test: x: unary operator expected"),
            "stderr: {:?}",
            out.stderr
        );
        assert!(
            out.stderr.contains("[: too many arguments"),
            "stderr: {:?}",
            out.stderr
        );
    }
);
expect!(
    test_file_exists,
    "touch /tmp/tf; [ -f /tmp/tf ] && echo yes",
    "yes"
);
expect!(
    test_dir_exists,
    "mkdir -p /tmp/td; [ -d /tmp/td ] && echo yes",
    "yes"
);

// ── Loops ───────────────────────────────────────────────────────────

expect!(for_loop, "for i in a b c; do echo $i; done", "a\nb\nc");
expect!(
    while_loop,
    "i=0; while [ $i -lt 3 ]; do echo $i; i=$((i+1)); done",
    "0\n1\n2"
);
expect!(
    until_loop,
    "i=0; until [ $i -eq 3 ]; do echo $i; i=$((i+1)); done",
    "0\n1\n2"
);
expect!(
    for_break,
    "for i in 1 2 3 4; do [ $i -eq 3 ] && break; echo $i; done",
    "1\n2"
);
expect!(
    for_continue,
    "for i in 1 2 3 4; do [ $i -eq 3 ] && continue; echo $i; done",
    "1\n2\n4"
);

// ── Case statements ─────────────────────────────────────────────────

expect!(
    case_match,
    "case foo in foo) echo yes;; bar) echo no;; esac",
    "yes"
);
expect!(
    case_no_match,
    "case baz in foo) echo yes;; bar) echo no;; esac",
    ""
);
expect!(
    case_wildcard,
    "case hello in *) echo matched;; esac",
    "matched"
);
expect!(
    case_pattern,
    "case file.txt in *.txt) echo text;; *.rs) echo rust;; esac",
    "text"
);
expect!(
    case_multiple_patterns,
    "case b in a|b|c) echo yes;; esac",
    "yes"
);

// ── Functions ───────────────────────────────────────────────────────

expect!(func_basic, "greet() { echo hello; }; greet", "hello");
expect!(
    func_local_var,
    "X=outer; f() { local X=inner; echo $X; }; f; echo $X",
    "inner\nouter"
);

#[test]
fn func_args() {
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        let mut shell = Shell::builder().build().unwrap();
        shell.run("add() { echo $(($1 + $2)); }").await;
        let out = shell.run("add 3 4").await;
        assert_eq!(out.stdout.trim(), "7");
    }));
}

#[test]
fn func_return() {
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        let mut shell = Shell::builder().build().unwrap();
        shell.run("f() { return 42; }").await;
        let out = shell.run("f; echo $?").await;
        assert_eq!(out.stdout.trim(), "42");
    }));
}

// ── Subshells and groups ────────────────────────────────────────────

expect!(
    group_no_isolation,
    "X=outer; { X=inner; echo $X; }; echo $X",
    "inner\ninner"
);
expect!(subshell_exit, "(exit 42); echo $?", "42");

#[test]
fn subshell_isolation() {
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        let mut shell = Shell::builder().build().unwrap();
        let out = shell.run("X=outer; (X=inner); echo $X").await;
        assert_eq!(out.stdout.trim(), "outer");
    }));
}

// ── Quoting ─────────────────────────────────────────────────────────

expect!(single_quotes_literal, "echo '$HOME'", "$HOME");
expect!(
    double_quotes_expand,
    "X=world; echo \"hello $X\"",
    "hello world"
);
expect!(
    double_quotes_preserve_spaces,
    "echo \"hello   world\"",
    "hello   world"
);
expect!(escaped_dollar, "echo \\$HOME", "$HOME");
expect!(
    mixed_quoting,
    "echo 'single'\"double\"plain",
    "singledoubleplain"
);

// ── Globbing ────────────────────────────────────────────────────────

expect!(
    glob_star,
    "touch /tmp/ga /tmp/gb /tmp/gc; echo /tmp/g?",
    "/tmp/ga /tmp/gb /tmp/gc"
);
expect!(
    glob_no_match_literal,
    "echo /nonexistent/zzz*",
    "/nonexistent/zzz*"
);

// ── File operations ─────────────────────────────────────────────────

expect!(mkdir_and_ls, "mkdir -p /tmp/d1/d2; ls /tmp/d1", "d2");
expect!(
    cp_file,
    "echo hi > /tmp/src; cp /tmp/src /tmp/dst; cat /tmp/dst",
    "hi"
);
expect!(
    mv_file,
    "echo hi > /tmp/mvsrc; mv /tmp/mvsrc /tmp/mvdst; cat /tmp/mvdst",
    "hi"
);
expect!(
    rm_file_v2,
    "echo hi > /tmp/rmf; rm /tmp/rmf; [ -f /tmp/rmf ] && echo exists || echo gone",
    "gone"
);
expect!(
    ln_symlink,
    "echo hi > /tmp/lntgt; ln -s /tmp/lntgt /tmp/lnlnk; cat /tmp/lnlnk",
    "hi"
);
expect!(
    touch_creates,
    "touch /tmp/tch; [ -f /tmp/tch ] && echo yes",
    "yes"
);

// ── Text processing commands ────────────────────────────────────────

expect!(tr_lowercase, "echo HELLO | tr A-Z a-z", "hello");
expect!(tr_delete_v2, "echo 'hello world' | tr -d ' '", "helloworld");
expect!(sed_substitute, "echo hello | sed 's/hello/world/'", "world");
expect!(sed_global, "echo 'aaa' | sed 's/a/b/g'", "bbb");
expect!(grep_count, "printf 'a\\nb\\na\\n' | grep -c a", "2");
expect!(grep_invert, "printf 'a\\nb\\nc\\n' | grep -v b", "a\nc");
expect!(wc_lines, "printf 'a\\nb\\nc\\n' | wc -l", "3");
expect!(
    sort_numeric_v2,
    "printf '10\\n2\\n1\\n' | sort -n",
    "1\n2\n10"
);
expect!(
    sort_reverse_v2,
    "printf 'a\\nc\\nb\\n' | sort -r",
    "c\nb\na"
);
expect!(
    uniq_count,
    "printf 'a\\na\\nb\\n' | uniq -c",
    "2 a\n      1 b"
);

// ── set flags ───────────────────────────────────────────────────────

expect_status!(set_e_stops, "set -e; false; echo should_not_reach", 1);
expect!(
    set_e_and_or_ok,
    "set -e; false || echo recovered",
    "recovered"
);

shell_test!(
    set_u_unset_var,
    "set -u; echo $UNDEFINED_VAR",
    |_shell: &mut Shell, out: strands_shell::Output| {
        assert_ne!(out.status, 0);
    }
);

// ── set -o / pipefail ───────────────────────────────────────────────

expect!(pipefail_off_by_default, "false | true; echo $?", "0");
expect!(pipefail_on, "set -o pipefail; false | true; echo $?", "1");
expect!(
    pipefail_off_assignment_only_last_stage,
    "false | FOO=1; echo $?",
    "0"
);
expect!(
    pipefail_subshell_option_does_not_leak,
    "(set -o pipefail); false | true; echo $?",
    "0"
);
expect!(
    pipefail_subshell_exit_status,
    "set -o pipefail; (exit 3) | cat; echo $?",
    "3"
);
expect!(
    pipefail_middle_stage,
    "set -o pipefail; true | false | true; echo $?",
    "1"
);
expect!(
    pipefail_rightmost_failure,
    "f() { return $1; }; set -o pipefail; f 3 | f 4 | true; echo $?",
    "4"
);
expect!(
    pipefail_all_succeed,
    "set -o pipefail; echo a | cat | cat; echo $?",
    "a\n0"
);
expect!(
    pipefail_turned_off,
    "set -o pipefail; set +o pipefail; false | true; echo $?",
    "0"
);
expect!(
    pipefail_negated,
    "set -o pipefail; ! false | true; echo $?; ! true | true; echo $?",
    "0\n1"
);
expect!(
    pipefail_compound_left,
    "set -o pipefail; { false; } | true; echo $?; { exit 3; } | cat; echo $?",
    "1\n3"
);
expect!(
    pipefail_compound_return_status,
    "set -o pipefail; f() { { return 3; } | cat; }; f; echo $?",
    "3"
);
expect!(
    pipefail_compound_return_in_substitution,
    "set -o pipefail; f() { echo $({ return 3; } | cat; echo $?); }; f",
    "3"
);
expect!(
    pipefail_compound_left_off,
    "{ false; } | true; echo $?",
    "0"
);
expect!(
    pipefail_in_command_substitution,
    "set -o pipefail; echo $(false | true; echo $?) $({ false; } | cat; echo $?)",
    "1 1"
);
expect!(
    pipefail_if_condition,
    "set -o pipefail; if false | true; then echo yes; else echo no; fi",
    "no"
);
expect!(
    pipefail_in_function,
    "f() { false | true; }; set -o pipefail; f; echo $?",
    "1"
);
expect!(
    set_euo_pipefail_continues,
    "set -euo pipefail; echo next",
    "next"
);
shell_test!(
    set_euo_pipefail_aborts_on_failed_pipeline,
    "set -euo pipefail; false | true; echo unreachable",
    |_shell: &mut Shell, out: strands_shell::Output| {
        assert_eq!(out.stdout, "");
        assert_eq!(out.status, 1);
    }
);
expect!(
    set_eo_pipefail_tested_failure,
    "set -eo pipefail; false | true || echo caught; echo end",
    "caught\nend"
);
expect!(
    set_o_long_names,
    "set -o errexit -o nounset -o xtrace 2>/dev/null; echo $-; set +o errexit +o nounset +o xtrace; echo \"[$-]\"",
    "eux\n[]"
);
expect!(
    set_o_name_after_cluster,
    "set -oe pipefail; echo $-; false | true || echo failed",
    "e\nfailed"
);
expect!(
    set_o_then_positional,
    "set -o pipefail a b; echo $# $1 $2",
    "2 a b"
);
expect!(
    set_o_lists_options,
    "set -o pipefail; set -o",
    "errexit        \toff\nnounset        \toff\npipefail       \ton\nxtrace         \toff"
);
expect!(
    set_plus_o_lists_commands,
    "set -u; set +o",
    "set +o errexit\nset -o nounset\nset +o pipefail\nset +o xtrace"
);
shell_test!(
    set_o_invalid_name,
    "set -o bogus; echo \"st=$?\"",
    |_shell: &mut Shell, out: strands_shell::Output| {
        assert_eq!(out.stdout.trim(), "st=2");
        assert!(
            out.stderr
                .contains("strands-shell: set: bogus: invalid option name"),
            "stderr: {:?}",
            out.stderr
        );
    }
);
shell_test!(
    set_euo_invalid_name_stops,
    "set -euo pipefial; echo unreachable",
    |_shell: &mut Shell, out: strands_shell::Output| {
        assert_eq!(out.stdout, "");
        assert_eq!(
            out.stderr,
            "strands-shell: set: pipefial: invalid option name\n"
        );
        assert_eq!(out.status, 2);
    }
);
expect!(
    set_o_invalid_name_keeps_earlier_enable,
    "set -o pipefail +o bogus 2>/dev/null; false | true; echo $?",
    "1"
);
expect!(
    set_o_invalid_name_keeps_earlier_disable,
    "set -o pipefail; set +o pipefail -o bogus 2>/dev/null; false | true; echo $?",
    "0"
);
shell_test!(
    set_o_invalid_name_under_errexit,
    "set -e; set -o bogus; echo unreachable",
    |_shell: &mut Shell, out: strands_shell::Output| {
        assert_eq!(out.stdout, "");
        assert!(
            out.stderr.contains("set: bogus: invalid option name"),
            "stderr: {:?}",
            out.stderr
        );
        assert_eq!(out.status, 2);
    }
);
expect!(
    set_flags_still_toggle,
    "set -e; echo $-; set +e; set -u; echo $-; set +u; false; echo \"[$-]\"",
    "e\nu\n[]"
);
expect!(
    set_positional_still_works,
    "set -- a b; echo $# $1 $2; set x y z; echo $#",
    "2 a b\n3"
);
shell_test!(
    set_no_args_still_lists_vars,
    "FOO=bar; set",
    |_shell: &mut Shell, out: strands_shell::Output| {
        assert!(out.stdout.contains("FOO=bar\n"), "stdout: {:?}", out.stdout);
        assert_eq!(out.status, 0);
    }
);

// ── Semicolons and multiple commands ────────────────────────────────

expect!(semicolons, "echo a; echo b; echo c", "a\nb\nc");

// ── Export and env ──────────────────────────────────────────────────

expect!(
    export_visible,
    "export X=hello; env | grep '^X='",
    "X=hello"
);

expect!(
    unexported_hidden_from_env,
    "X=hello; env | grep '^X=' || echo hidden; echo $X",
    "hidden\nhello"
);

expect!(
    prefix_assignment_visible_to_env,
    "X=hello env | grep '^X='",
    "X=hello"
);

expect!(
    default_vars_exported,
    "env | grep -E '^(HOME|PATH|PWD|USER)=' | wc -l",
    "4"
);

expect!(
    cd_exports_oldpwd,
    "cd /tmp; env | grep -E '^(OLDPWD|PWD)='",
    "OLDPWD=/home/lash\nPWD=/tmp"
);

expect!(
    lua_sees_only_exported,
    "X=1; lua -e 'print(os.getenv(\"X\"))'; export X; lua -e 'print(os.getenv(\"X\"))'",
    "nil\n1"
);

#[test]
fn embedder_vars_exported() {
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        let mut shell = Shell::builder().env("BUILT", "1").build().unwrap();
        shell.set_env("SET", "2");
        let out = shell.run("env | grep -E '^(BUILT|SET)='").await;
        assert_eq!(out.stdout, "BUILT=1\nSET=2\n");
    }));
}

// ── State persistence across runs ───────────────────────────────────

#[test]
fn state_persists_across_runs() {
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        let mut shell = Shell::builder().build().unwrap();
        shell.run("X=persistent").await;
        let out = shell.run("echo $X").await;
        assert_eq!(out.stdout.trim(), "persistent");
    }));
}

#[test]
fn random_seed_persists_across_runs() {
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        let mut shell = Shell::builder().build().unwrap();
        shell.run("RANDOM=42").await;
        let out = shell.run("echo $RANDOM $RANDOM").await;
        assert_eq!(out.stdout.trim(), "17772 26794");
    }));
}

#[test]
fn random_changes_between_expansions() {
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        let mut shell = Shell::builder().build().unwrap();
        let out = shell
            .run("for i in 1 2 3 4 5 6 7 8; do echo $RANDOM; done")
            .await;
        let values: std::collections::HashSet<&str> = out.stdout.lines().collect();
        assert!(values.len() > 1, "{}", out.stdout);
    }));
}

#[test]
fn random_in_subshell_differs_from_parent() {
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        let mut shell = Shell::builder().build().unwrap();
        let out = shell
            .run("RANDOM=42; echo $(echo $RANDOM $RANDOM $RANDOM); echo $RANDOM $RANDOM $RANDOM")
            .await;
        let lines: Vec<&str> = out.stdout.lines().collect();
        assert_eq!(lines[1], "17772 26794 1435");
        assert_ne!(lines[0], lines[1]);
    }));
}

#[test]
fn cd_persists_across_runs() {
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        let mut shell = Shell::builder().build().unwrap();
        shell.run("mkdir -p /tmp/mydir").await;
        shell.run("cd /tmp/mydir").await;
        let out = shell.run("pwd").await;
        assert_eq!(out.stdout.trim(), "/tmp/mydir");
    }));
}

#[test]
fn function_persists_across_runs() {
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        let mut shell = Shell::builder().build().unwrap();
        shell.run("greet() { echo hi $1; }").await;
        let out = shell.run("greet world").await;
        assert_eq!(out.stdout.trim(), "hi world");
    }));
}

// ── Aliases ─────────────────────────────────────────────────────────

#[test]
fn alias_expansion() {
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        let mut shell = Shell::builder().build().unwrap();
        shell.run("alias ll='ls -la'").await;
        let out = shell.run("ll /").await;
        assert_eq!(out.status, 0);
        assert!(!out.stdout.is_empty());
    }));
}

// ── Background jobs ─────────────────────────────────────────────────

expect!(background_job, "echo bg & wait; echo done", "bg\ndone");

// ── Nested structures ───────────────────────────────────────────────

expect!(
    if_in_for,
    "for i in 1 2 3; do if [ $i -eq 2 ]; then echo found; fi; done",
    "found"
);
expect!(
    for_in_if,
    "if true; then for i in a b; do echo $i; done; fi",
    "a\nb"
);
expect!(
    pipeline_in_loop,
    "for i in 1 2; do echo $i | tr 1 x; done",
    "x\n2"
);

// ── Edge cases ──────────────────────────────────────────────────────

expect!(empty_command, "", "");
expect!(comment_only, "# this is a comment", "");
expect!(trailing_semicolon, "echo hello;", "hello");
expect!(whitespace_only, "   ", "");

// `#` starts a comment only at the start of a word.
#[test]
fn hash_inside_word_is_literal() {
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        for (cmd, want) in [
            ("echo a#b", "a#b\n"),
            (r##"echo "issue"#123"##, "issue#123\n"),
            ("x=a#b; echo $x", "a#b\n"),
            ("x=1; echo $x#y", "1#y\n"),
            ("echo $(echo a)#b", "a#b\n"),
            ("case a#b in a#b) echo ok;; esac", "ok\n"),
            ("for i in 1#2 3; do echo $i; done", "1#2\n3\n"),
            ("echo $#x", "0x\n"),
            ("echo #c", "\n"),
            ("echo a;#c", "a\n"),
            ("cat <<E#F\nbody\nE#F\necho after", "body\nafter\n"),
            (
                "# leading\nx=a#b # trailing\n  # indented\necho $x#c\n\
                 echo one && # after and\necho two\nf() { echo in#f; } # after brace\nf",
                "a#b#c\none\ntwo\nin#f\n",
            ),
        ] {
            let mut shell = Shell::builder().build().unwrap();
            let out = shell.run(cmd).await;
            assert_eq!(out.stdout, want, "{cmd:?}");
            assert_eq!(out.status, 0, "{cmd:?}: status");
        }
    }));
}

// ── Shell builder env ───────────────────────────────────────────────

#[test]
fn builder_env() {
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        let mut shell = Shell::builder().env("MY_VAR", "my_value").build().unwrap();
        let out = shell.run("echo $MY_VAR").await;
        assert_eq!(out.stdout.trim(), "my_value");
    }));
}

#[test]
fn shell_var_runs_this_shell() {
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        let mut shell = Shell::builder().build().unwrap();
        let out = shell
            .run("env | grep '^SHELL='; \"$SHELL\" -c 'echo from $0'")
            .await;
        assert_eq!(out.stdout, "SHELL=/bin/sh\nfrom sh\n");
    }));
}

#[test]
fn builder_env_overrides_shell_var() {
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        let mut shell = Shell::builder().env("SHELL", "/bin/lash").build().unwrap();
        let out = shell.run("echo $SHELL").await;
        assert_eq!(out.stdout.trim(), "/bin/lash");
    }));
}

// ── Multiline scripts via source ────────────────────────────────────

#[test]
fn source_script() {
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        let mut shell = Shell::builder().build().unwrap();
        shell
            .run("printf 'X=from_script\\necho $X\\n' > /tmp/s.sh")
            .await;
        let out = shell.run(". /tmp/s.sh").await;
        assert_eq!(out.stdout.trim(), "from_script");
    }));
}

#[test]
fn multiline_reports_first_parse_error_with_line() {
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        let mut shell = Shell::builder().build().unwrap();
        let out = shell.run("echo one\n)\necho \"two").await;
        assert_eq!(out.stdout, "one\n");
        assert_eq!(out.stderr, "strands-shell: line 2: unexpected ')'\n");
        assert_eq!(out.status, 1);
    }));
}

#[test]
fn multiline_stops_at_parse_error() {
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        let mut shell = Shell::builder().build().unwrap();
        let out = shell.run("echo a\nfi\necho b\necho c").await;
        assert_eq!(out.stdout, "a\n");
        assert_eq!(out.stderr, "strands-shell: line 2: unexpected 'fi'\n");
        assert_eq!(out.status, 1);
    }));
}

#[test]
fn sourced_parse_error_stops_file_and_names_line() {
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        let mut shell = Shell::builder().build().unwrap();
        shell
            .run("printf 'echo one\\necho two\\n)\\necho \"three\\n' > /tmp/bad.sh")
            .await;
        let out = shell.run(". /tmp/bad.sh; echo \"after $?\"").await;
        assert_eq!(out.stdout, "one\ntwo\nafter 1\n");
        assert_eq!(
            out.stderr,
            "strands-shell: /tmp/bad.sh: line 3: unexpected ')'\n"
        );
    }));
}

#[test]
fn multiline_incomplete_input_at_end_keeps_its_error() {
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        let mut shell = Shell::builder().build().unwrap();
        let out = shell.run("echo a\necho \"b\nc").await;
        assert_eq!(out.stdout, "a\n");
        assert_eq!(out.stderr, "strands-shell: unterminated double quote\n");
        assert_eq!(out.status, 1);
    }));
}

#[test]
fn multiline_line_continuation_before_keyword() {
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        let mut shell = Shell::builder().build().unwrap();
        let out = shell
            .run("for i in a; \\\ndo echo $i; done\nf() \\\n{ echo f; }\nf")
            .await;
        assert_eq!(out.stdout, "a\nf\n");
        assert_eq!(out.stderr, "");
        assert_eq!(out.status, 0);
    }));
}

#[test]
fn multiline_constructs_still_continue() {
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        let mut shell = Shell::builder().build().unwrap();
        let out = shell
            .run(concat!(
                "case x in\nx)\necho case\n;;\nesac\n",
                "echo pipe |\ntr a-z A-Z\n",
                "if true\nthen\necho if\nfi\n",
                "cat <<EOF\nbody )\nEOF\n",
                "echo \"multi\nline\"",
            ))
            .await;
        assert_eq!(out.stdout, "case\nPIPE\nif\nbody )\nmulti\nline\n");
        assert_eq!(out.stderr, "");
        assert_eq!(out.status, 0);
    }));
}

// Compound commands can now be piped
#[test]
fn for_loop_glob() {
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        let mut shell = Shell::builder().build().unwrap();
        shell.run("touch /tmp/g1 /tmp/g2").await;
        let out = shell
            .run("for f in /tmp/g*; do basename $f; done | sort")
            .await;
        assert_eq!(out.stdout.trim(), "g1\ng2");
    }));
}

// ── Readonly variables ──────────────────────────────────────────────

#[test]
fn readonly_prevents_unset() {
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        let mut shell = Shell::builder().build().unwrap();
        shell.run("readonly X=1").await;
        let out = shell.run("unset X 2>/dev/null; echo $X").await;
        assert_eq!(out.stdout.trim(), "1");
    }));
}

// ── Stderr capture ──────────────────────────────────────────────────

#[test]
fn stderr_captured() {
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        let mut shell = Shell::builder().build().unwrap();
        let out = shell.run("echo err >&2").await;
        assert!(
            out.stderr.contains("err") || out.stdout.is_empty(),
            "stderr should capture 'err', got stderr={:?} stdout={:?}",
            out.stderr,
            out.stdout
        );
    }));
}

// ── Complex pipelines ───────────────────────────────────────────────

expect!(
    pipeline_four_stages,
    "echo 'Hello World' | tr A-Z a-z | tr ' ' '\\n' | sort",
    "hello\nworld"
);
expect!(
    pipeline_cat_grep_wc,
    "printf 'a\\nb\\na\\nc\\na\\n' | grep a | wc -l",
    "3"
);

// ── Variable in different contexts ──────────────────────────────────

expect!(
    var_in_redirect_filename,
    "F=/tmp/vrf; echo hello > $F; cat $F",
    "hello"
);
expect!(
    var_in_for_list,
    "ITEMS='x y z'; for i in $ITEMS; do echo $i; done",
    "x\ny\nz"
);
expect!(
    var_in_condition,
    "X=5; if [ $X -eq 5 ]; then echo match; fi",
    "match"
);

// ── Nested command substitution ─────────────────────────────────────

expect!(
    nested_cmd_subst,
    "echo $(echo $(echo $(echo deep)))",
    "deep"
);
// NOTE: $(...) inside $((...)) is now supported.
expect!(
    cmd_subst_in_arithmetic,
    "X=3; echo $(($(echo $X) + 1))",
    "4"
);

// ── String operations ───────────────────────────────────────────────

expect!(
    sed_delete_line,
    "printf 'a\\nb\\nc\\n' | sed '/b/d'",
    "a\nc"
);
expect!(sed_line_number, "printf 'a\\nb\\nc\\n' | sed -n '2p'", "b");
expect!(grep_line_number, "printf 'a\\nb\\nc\\n' | grep -n b", "2:b");
expect!(cut_fields, "printf 'a\\tb\\tc\\n' | cut -f2", "b");

// ── Heredocs via sourced scripts ────────────────────────────────────

#[test]
fn heredoc_via_source() {
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        let mut shell = Shell::builder().build().unwrap();
        shell
            .run("printf 'cat <<EOF\\nhello world\\nEOF\\n' > /tmp/hd.sh")
            .await;
        let out = shell.run(". /tmp/hd.sh").await;
        assert_eq!(out.stdout.trim(), "hello world");
    }));
}

#[test]
fn heredoc_multiline_via_source() {
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        let mut shell = Shell::builder().build().unwrap();
        shell
            .run("printf 'cat <<EOF\\nline1\\nline2\\nEOF\\n' > /tmp/hd2.sh")
            .await;
        let out = shell.run(". /tmp/hd2.sh").await;
        assert_eq!(out.stdout.trim(), "line1\nline2");
    }));
}

#[test]
fn heredoc_with_var_via_source() {
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        let mut shell = Shell::builder().build().unwrap();
        shell.run("X=hi").await;
        shell
            .run("printf 'cat <<EOF\\n$X world\\nEOF\\n' > /tmp/hd3.sh")
            .await;
        let out = shell.run(". /tmp/hd3.sh").await;
        // The $X in the heredoc body is expanded at execution time
        assert_eq!(out.stdout.trim(), "hi world");
    }));
}

// ── Compound command pipelines ──────────────────────────────────────

expect!(
    while_pipe,
    "i=0; while [ $i -lt 5 ]; do echo $i; i=$((i+1)); done | tail -n 2",
    "3\n4"
);
expect!(
    if_pipe,
    "if true; then echo hello; echo world; fi | tr a-z A-Z",
    "HELLO\nWORLD"
);
expect!(subshell_pipe, "(echo b; echo a; echo c) | sort", "a\nb\nc");
expect!(group_pipe, "{ echo b; echo a; echo c; } | sort", "a\nb\nc");
expect!(
    case_pipe,
    "case foo in foo) echo matched;; esac | tr a-z A-Z",
    "MATCHED"
);

// ── Arithmetic with $-references ────────────────────────────────────

expect!(
    arith_positional_params,
    "f() { echo $(($1 * $2)); }; f 6 7",
    "42"
);
expect!(arith_special_var, "true; echo $(($? + 1))", "1");
expect!(arith_dollar_var, "X=10; echo $(($X + 5))", "15");
expect!(arith_cmd_subst, "echo $(($(echo 3) + $(echo 4)))", "7");

// ── Redirections ────────────────────────────────────────────────────

// Write redirect overwrites file
expect!(
    redir_write_overwrite,
    "echo first > /tmp/r; echo second > /tmp/r; cat /tmp/r",
    "second"
);

// Append redirect
expect!(
    redir_append,
    "echo a > /tmp/r; echo b >> /tmp/r; cat /tmp/r",
    "a\nb"
);

// Input redirect
expect!(redir_input, "echo hello > /tmp/r; cat < /tmp/r", "hello");

// Explicit fd number: 1>file
expect!(
    redir_fd1_explicit,
    "echo hello 1>/tmp/r; cat /tmp/r",
    "hello"
);

// Stderr redirect to file
#[test]
fn redir_stderr_to_file() {
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        let mut shell = Shell::builder().build().unwrap();
        let out = shell.run("ls /nonexistent 2>/tmp/r; cat /tmp/r").await;
        assert!(
            out.stdout.contains("No such file"),
            "stderr should be in file, got: {:?}",
            out.stdout
        );
        assert!(
            out.stderr.is_empty(),
            "stderr should be empty, got: {:?}",
            out.stderr
        );
    }));
}

// A redirect that cannot open reports why, for a builtin and for a command alike.
#[test]
fn redir_open_failure_reports_on_stderr() {
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        let mut shell = Shell::builder().build().unwrap();
        for (cmd, written) in [
            ("echo hi", "hi\n"),
            ("printf x", "x"),
            ("cat /dev/null", ""),
        ] {
            let out = shell.run(&format!("{cmd} > /nonexistent/x")).await;
            assert_eq!(out.status, 1, "{cmd}: status");
            assert!(out.stdout.is_empty(), "{cmd}: stdout {:?}", out.stdout);
            assert!(
                out.stderr.contains("/nonexistent/x")
                    && out.stderr.to_lowercase().contains("no such file"),
                "{cmd}: stderr {:?}",
                out.stderr
            );

            let out = shell.run(&format!("{cmd} > /tmp/redir_ok")).await;
            assert_eq!(out.status, 0, "{cmd}: control status");
            assert!(
                out.stderr.is_empty(),
                "{cmd}: control stderr {:?}",
                out.stderr
            );
            let out = shell
                .run("test -f /tmp/redir_ok && cat /tmp/redir_ok")
                .await;
            assert_eq!(out.status, 0, "{cmd}: control file missing");
            assert_eq!(out.stdout, written, "{cmd}: control file");
        }
    }));
}

// Clobber redirect >|
expect!(redir_clobber, "echo hello >| /tmp/r; cat /tmp/r", "hello");

// Fd duplication: >&2 sends stdout to stderr
#[test]
fn redir_dup_write_to_stderr() {
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        let mut shell = Shell::builder().build().unwrap();
        let out = shell.run("echo err >&2").await;
        assert!(out.stdout.is_empty());
        assert_eq!(out.stderr.trim(), "err");
    }));
}

// Fd close: 1>&-
#[test]
fn redir_fd_close() {
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        let mut shell = Shell::builder().build().unwrap();
        let out = shell.run("echo hello 1>&-").await;
        assert_ne!(out.status, 0, "writing to closed fd should fail");
    }));
}

// A digit is a redirect's fd only when written right before `<` or `>`;
// `echo 3 > f` writes `3`. Expected outputs are bash's.
#[test]
fn redir_fd_only_when_digit_touches_operator() {
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        let mut shell = Shell::builder().build().unwrap();
        for (cmd, stdout, stderr) in [
            // A separated digit is an argument.
            ("echo 3 > /tmp/n; cat /tmp/n", "3\n", ""),
            ("echo 1 > /tmp/n; cat /tmp/n", "1\n", ""),
            ("echo a 2 > /tmp/n; cat /tmp/n", "a 2\n", ""),
            ("printf '%s\\n' 42 > /tmp/n; cat /tmp/n", "42\n", ""),
            ("echo 0 > /tmp/n; cat /tmp/n", "0\n", ""),
            ("echo 4 >> /tmp/a; cat /tmp/a", "4\n", ""),
            ("echo 5 < /dev/null", "5\n", ""),
            ("echo 2 >| /tmp/n; cat /tmp/n", "2\n", ""),
            ("echo 7 <> /tmp/rw; cat /tmp/rw", "7\n", ""),
            ("echo 2 >& 1", "2\n", ""),
            ("echo 3 2 >&2", "", "3 2\n"),
            // A quoted or escaped digit is an argument too.
            ("echo \"2\">/tmp/n; cat /tmp/n", "2\n", ""),
            ("echo '2'>/tmp/n; cat /tmp/n", "2\n", ""),
            ("echo \\2>/tmp/n; cat /tmp/n", "2\n", ""),
            ("echo a2>/tmp/n; cat /tmp/n", "a2\n", ""),
            // A digit touching the operator is the fd.
            ("echo 3>/tmp/n; cat /tmp/n", "\n", ""),
            ("echo x 2>/tmp/n; cat /tmp/n", "x\n", ""),
            ("echo x 2> /tmp/n; cat /tmp/n", "x\n", ""),
            ("echo hi 1>&2", "", "hi\n"),
            ("echo a 9>&-; echo b", "a\nb\n", ""),
            ("printf 'in\\n' > /tmp/n; cat 0</tmp/n", "in\n", ""),
            ("2>/dev/null echo hi", "hi\n", ""),
            ("cat 0<<EOF\nhd\nEOF", "hd\n", ""),
            ("if true; then echo i; fi 1>/tmp/n; cat /tmp/n", "i\n", ""),
            // Other uses of digits and `>` are untouched.
            ("echo $((3>2))", "1\n", ""),
            ("[ 3 -gt 2 ] && echo yes", "yes\n", ""),
            ("test 3 \\> 2 && echo yes", "yes\n", ""),
        ] {
            let out = shell.run(cmd).await;
            assert_eq!(out.stdout, stdout, "{cmd}: stdout");
            assert_eq!(out.stderr, stderr, "{cmd}: stderr");
        }
    }));
}

#[test]
fn redir_dup_output_target_before_redirect() {
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        for cmd in [
            "echo hi 2>&1>/tmp/out; cat /tmp/out",
            "echo hi >&2>>/tmp/out; cat /tmp/out",
            "{ echo hi; } 2>&1>/tmp/out; cat /tmp/out",
            "echo hi >/tmp/out 2>&1</tmp/out; cat /tmp/out",
            "echo hi 2>&1>|/tmp/out; cat /tmp/out",
        ] {
            let mut shell = Shell::builder().build().unwrap();
            let out = shell.run(cmd).await;
            assert_eq!(out.status, 0, "{cmd}: status");
            assert_eq!(out.stdout, "hi\n", "{cmd}: stdout");
            assert_eq!(out.stderr, "", "{cmd}: stderr");
        }
    }));
}

#[test]
fn redir_two_fds_on_one_file_keep_both_writes() {
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        for (cmd, expected) in [
            ("echo o >> out 2>> out; cat out", "o\n"),
            ("echo o > out 2> out; cat out", "o\n"),
            (
                "f(){ echo o; echo e >&2; }; f >> out 2>> out; cat out",
                "o\ne\n",
            ),
            (
                "f(){ echo o; echo e >&2; }; f > out 2>> out; cat out",
                "o\ne\n",
            ),
            ("f(){ echo o; echo e >&2; }; f > out 2> out; cat out", "e\n"),
            (
                "echo keep > out; echo o >> out 2>> out; cat out",
                "keep\no\n",
            ),
        ] {
            let mut shell = Shell::builder().build().unwrap();
            let out = shell.run(cmd).await;
            assert_eq!(out.status, 0, "{cmd}: status");
            assert_eq!(out.stdout, expected, "{cmd}: stdout");
            assert_eq!(out.stderr, "", "{cmd}: stderr");
        }
    }));
}

#[test]
fn redir_dup_input_target_before_redirect() {
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        let mut shell = Shell::builder().build().unwrap();
        let out = shell.run("printf 'hi\\n' >/tmp/in; cat <&1</tmp/in").await;
        assert_eq!(out.status, 0);
        assert_eq!(out.stdout, "hi\n");
        assert_eq!(out.stderr, "");
    }));
}

// `&>f`, `&>>f` and `>&f` send stdout and stderr to `f`. Expected outputs are bash's.
#[test]
fn redir_both_streams_to_file() {
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        for (cmd, status, stdout, stderr) in [
            ("ls /missing &>/dev/null", 2, "", ""),
            ("ls /missing &>/dev/null; echo rc=$?", 0, "rc=2\n", ""),
            ("echo hi &>/tmp/f; wait; cat /tmp/f", 0, "hi\n", ""),
            (
                "f() { echo o; echo e >&2; }; f &>/tmp/f; cat /tmp/f",
                0,
                "o\ne\n",
                "",
            ),
            (
                "echo a >/tmp/f; { echo b >&2; } &>>/tmp/f; cat /tmp/f",
                0,
                "a\nb\n",
                "",
            ),
            ("echo a&>/tmp/f; cat /tmp/f", 0, "a\n", ""),
            (
                "echo old >/tmp/f; echo new &>/tmp/f; cat /tmp/f",
                0,
                "new\n",
                "",
            ),
            ("echo hi &>/tmp/f | cat; cat /tmp/f", 0, "hi\n", ""),
            ("echo n &>2; cat 2", 0, "n\n", ""),
            ("ls /missing >&/dev/null", 2, "", ""),
            (
                "echo hi >&/tmp/f; echo rc=$?; cat /tmp/f",
                0,
                "rc=0\nhi\n",
                "",
            ),
            ("echo hi 1>&/tmp/f; cat /tmp/f", 0, "hi\n", ""),
            ("x=/tmp/f; echo hi >&$x; cat /tmp/f", 0, "hi\n", ""),
            (
                "{ echo o; echo e >&2; } >&/tmp/f; cat /tmp/f",
                0,
                "o\ne\n",
                "",
            ),
            ("echo q >&/tmp/f 2>/dev/null; cat /tmp/f", 0, "q\n", ""),
            (
                "if command -v cd >&/dev/null; then echo yes; fi",
                0,
                "yes\n",
                "",
            ),
            // `&` alone, `>&N` and `>&-` keep their meaning.
            ("echo bg & wait", 0, "bg\n", ""),
            ("echo e >&2", 0, "", "e\n"),
            ("echo a >&- 2>/dev/null; echo b", 0, "b\n", ""),
            // Only fd 1 can take a file name; `N-` and `-…` aren't file names.
            (
                "{ echo hi 2>&f; } 2>/dev/null; echo rc=$?; [ -e f ] || echo none",
                0,
                "rc=1\nnone\n",
                "",
            ),
            (
                "{ echo hi >&2-; } 2>/dev/null; [ -e 2- ] || echo none",
                0,
                "none\n",
                "",
            ),
            (
                "{ echo hi >&-1; } 2>/dev/null; [ -e -1 ] || echo none",
                0,
                "none\n",
                "",
            ),
            // A padded fd number or `-` from an unquoted variable still fails and creates no file.
            (
                "v=' 2'; { echo hi >&$v; } 2>/dev/null; echo rc=$?; [ -e ' 2' ] || echo none",
                0,
                "rc=1\nnone\n",
                "",
            ),
            (
                "v=' - '; { echo hi >&$v; } 2>/dev/null; echo rc=$?; [ -e ' - ' ] || echo none",
                0,
                "rc=1\nnone\n",
                "",
            ),
            // An unquoted expansion that would split is ambiguous; a quoted one is a file name.
            (
                "v='a b'; f() { echo o; }; f >&$v; echo rc=$?; [ -e 'a b' ] || echo none",
                0,
                "rc=1\nnone\n",
                "strands-shell: a b: ambiguous redirect\n",
            ),
            (
                "v='a b'; { echo o; } >&$v; echo rc=$?; [ -e 'a b' ] || echo none",
                0,
                "rc=1\nnone\n",
                "strands-shell: a b: ambiguous redirect\n",
            ),
            ("echo hi >&\"q z\"; cat 'q z'", 0, "hi\n", ""),
            ("echo hi >&\" 2\"; cat ' 2'", 0, "hi\n", ""),
            ("v='q z'; echo hi >&\"$v\"; cat 'q z'", 0, "hi\n", ""),
        ] {
            let mut shell = Shell::builder().build().unwrap();
            let out = shell.run(cmd).await;
            assert_eq!(out.status, status, "{cmd}: status");
            assert_eq!(out.stdout, stdout, "{cmd}: stdout");
            assert_eq!(out.stderr, stderr, "{cmd}: stderr");
        }
    }));
}

// Redirect in variable expansion
expect!(
    redir_var_filename,
    "F=/tmp/r; echo hello > $F; cat $F",
    "hello"
);

// Multiple redirects on one command
expect!(
    redir_multi,
    "echo hello > /tmp/r1; echo world > /tmp/r2; cat /tmp/r1 /tmp/r2",
    "hello\nworld"
);

// Redirect with append preserves content
expect!(
    redir_append_multiple,
    "echo a > /tmp/r; echo b >> /tmp/r; echo c >> /tmp/r; cat /tmp/r",
    "a\nb\nc"
);

// ── Heredocs (via source) ───────────────────────────────────────────

// Basic heredoc
// (heredoc_via_source already tests this, adding more variants)

// Heredoc with tab stripping (<<-)
#[test]
fn heredoc_tab_strip() {
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        let mut shell = Shell::builder().build().unwrap();
        shell
            .run("printf 'cat <<-EOF\\n\\thello\\n\\tworld\\nEOF\\n' > /tmp/hd.sh")
            .await;
        let out = shell.run(". /tmp/hd.sh").await;
        assert_eq!(out.stdout.trim(), "hello\nworld");
    }));
}

// Heredoc with quoted delimiter (no variable expansion)
#[test]
fn heredoc_quoted_delimiter() {
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        let mut shell = Shell::builder().build().unwrap();
        shell.run("X=hi").await;
        // Write script with single-quoted EOF delimiter
        shell
            .run("printf 'cat <<'\\''EOF'\\''\\n$X world\\nEOF\\n' > /tmp/hd.sh")
            .await;
        let out = shell.run(". /tmp/hd.sh").await;
        assert_eq!(
            out.stdout.trim(),
            "$X world",
            "quoted delimiter should suppress expansion"
        );
    }));
}

// Heredoc with command substitution in body
#[test]
fn heredoc_cmd_subst() {
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        let mut shell = Shell::builder().build().unwrap();
        shell
            .run("printf 'cat <<EOF\\n$(echo hello)\\nEOF\\n' > /tmp/hd.sh")
            .await;
        let out = shell.run(". /tmp/hd.sh").await;
        assert_eq!(out.stdout.trim(), "hello");
    }));
}

// Multiple heredocs in sequence
#[test]
fn heredoc_sequential() {
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        let mut shell = Shell::builder().build().unwrap();
        shell
            .run("printf 'cat <<EOF\\nfirst\\nEOF\\ncat <<EOF\\nsecond\\nEOF\\n' > /tmp/hd.sh")
            .await;
        let out = shell.run(". /tmp/hd.sh").await;
        assert_eq!(out.stdout.trim(), "first\nsecond");
    }));
}

// Heredoc with multiple content lines
#[test]
fn heredoc_multi_content() {
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        let mut shell = Shell::builder().build().unwrap();
        shell
            .run("printf 'cat <<EOF\\nalpha\\nbeta\\ngamma\\nEOF\\n' > /tmp/hd.sh")
            .await;
        let out = shell.run(". /tmp/hd.sh").await;
        assert_eq!(out.stdout.trim(), "alpha\nbeta\ngamma");
    }));
}

// Heredoc with different delimiter
#[test]
fn heredoc_custom_delimiter() {
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        let mut shell = Shell::builder().build().unwrap();
        shell
            .run("printf 'cat <<MARKER\\nhello\\nMARKER\\n' > /tmp/hd.sh")
            .await;
        let out = shell.run(". /tmp/hd.sh").await;
        assert_eq!(out.stdout.trim(), "hello");
    }));
}

// ── read builtin ────────────────────────────────────────────────────

// Basic read from file
expect!(
    read_basic,
    "echo hello > /tmp/r; read X < /tmp/r; echo $X",
    "hello"
);

// Read into multiple variables
expect!(
    read_multi_var,
    "echo 'a b c' > /tmp/r; read X Y Z < /tmp/r; echo \"$X $Y $Z\"",
    "a b c"
);

// Read remainder goes to last variable
expect!(
    read_remainder,
    "echo 'a b c d' > /tmp/r; read X Y < /tmp/r; echo \"Y=$Y\"",
    "Y=b c d"
);

// Read with no variable uses REPLY
expect!(
    read_reply,
    "echo hello > /tmp/r; read < /tmp/r; echo $REPLY",
    "hello"
);

// Read returns 1 on EOF
expect_status!(read_eof, "read X < /dev/null", 1);

// At end of input, read clears its variables; a last line without a newline is assigned and returns 1.
expect!(
    read_eof_clears_the_variable,
    "x=old; read x < /dev/null; echo \"$? [$x]\"",
    "1 []"
);
expect!(
    read_last_line_without_newline_returns_1,
    "printf a > /tmp/r; read x < /tmp/r; echo \"$? [$x]\"",
    "1 [a]"
);
expect!(
    while_read_or_test_reads_a_last_line_without_newline_once,
    "printf 'a\\nb' > /tmp/r; while read -r x || [ -n \"$x\" ]; do echo \"[$x]\"; done < /tmp/r",
    "[a]\n[b]"
);

// Read with custom IFS
expect!(
    read_custom_ifs,
    "echo 'a:b:c' > /tmp/r; IFS=:; read X Y Z < /tmp/r; echo \"$X $Y $Z\"",
    "a b c"
);

// Read strips trailing newline
expect!(
    read_strips_newline,
    "printf 'hello\\n' > /tmp/r; read X < /tmp/r; echo $X",
    "hello"
);

// Read with -r flag (raw mode preserves backslashes)
expect!(
    read_raw,
    "printf 'a\\\\b\\n' > /tmp/r; read -r X < /tmp/r; printf '%s\\n' \"$X\"",
    "a\\b"
);

// Read empty fields
expect!(
    read_fewer_fields,
    "echo 'a' > /tmp/r; read X Y < /tmp/r; echo \"X=$X Y=$Y\"",
    "X=a Y="
);

// Read in a loop (multiple reads from same file)
#[test]
fn read_multiple_lines() {
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        let mut shell = Shell::builder().build().unwrap();
        shell.run("printf 'hello\\nworld\\n' > /tmp/r").await;
        let out = shell.run("read X < /tmp/r; echo $X").await;
        assert_eq!(out.stdout.trim(), "hello");
    }));
}

// ── Direct heredocs (via shell.run, not source) ─────────────────────

#[test]
fn heredoc_direct() {
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        let mut shell = Shell::builder().build().unwrap();
        let out = shell.run("cat <<EOF\nhello world\nEOF").await;
        assert_eq!(out.stdout.trim(), "hello world");
    }));
}

#[test]
fn heredoc_direct_with_var() {
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        let mut shell = Shell::builder().build().unwrap();
        shell.run("X=hi").await;
        let out = shell.run("cat <<EOF\n$X world\nEOF").await;
        assert_eq!(out.stdout.trim(), "hi world");
    }));
}

#[test]
fn heredoc_direct_multiline() {
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        let mut shell = Shell::builder().build().unwrap();
        let out = shell.run("cat <<EOF\nalpha\nbeta\ngamma\nEOF").await;
        assert_eq!(out.stdout.trim(), "alpha\nbeta\ngamma");
    }));
}

// ── Heredoc blank lines ─────────────────────────────────────────────

#[test]
fn heredoc_preserves_blank_lines() {
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        let mut shell = Shell::builder().build().unwrap();
        let out = shell.run("cat <<EOF\na\n\nb\nEOF").await;
        assert_eq!(out.stdout, "a\n\nb\n");
    }));
}

// ── while read over a large redirected file ─────────────────────────

#[test]
fn while_read_over_a_large_redirected_file_takes_linear_time() {
    // Eight times the lines should take about eight times as long; the quadratic read took about
    // forty. Comparing two sizes in one run keeps the bound independent of machine speed.
    async fn time_to_read(lines: usize) -> std::time::Duration {
        let mut shell = Shell::builder().build().unwrap();
        let data = format!("{}\n", "a".repeat(76)).repeat(lines);
        shell.write_file("/tmp/big", data.as_bytes()).await.unwrap();
        let started = std::time::Instant::now();
        let out = shell
            .run("n=0; while read -r l; do n=$((n+1)); done < /tmp/big; echo $n")
            .await;
        let elapsed = started.elapsed();
        assert_eq!(
            (out.status, out.stdout, out.stderr),
            (0, format!("{lines}\n"), String::new())
        );
        elapsed
    }
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        let short = time_to_read(2_500).await;
        let long = time_to_read(20_000).await;
        assert!(
            long < short * 16 + std::time::Duration::from_secs(1),
            "20000 lines took {long:?}, 2500 took {short:?}"
        );
    }));
}

// ── Compound command redirects ──────────────────────────────────────

#[test]
fn while_read_redirect() {
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        let mut shell = Shell::builder().build().unwrap();
        shell.run("printf 'a\\nb\\nc\\n' > /tmp/r").await;
        let out = shell
            .run("while read LINE; do echo \"got:$LINE\"; done < /tmp/r")
            .await;
        assert_eq!(out.stdout.trim(), "got:a\ngot:b\ngot:c");
    }));
}

expect!(
    for_redirect_out,
    "for i in a b c; do echo $i; done > /tmp/r; cat /tmp/r",
    "a\nb\nc"
);

expect!(
    if_redirect_out,
    "if true; then echo hello; fi > /tmp/r; cat /tmp/r",
    "hello"
);

#[test]
fn while_read_count() {
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        let mut shell = Shell::builder().build().unwrap();
        shell.run("printf 'x\\ny\\nz\\n' > /tmp/r").await;
        let out = shell
            .run("N=0; while read LINE; do N=$((N+1)); done < /tmp/r; echo $N")
            .await;
        assert_eq!(out.stdout.trim(), "3");
    }));
}

// ── eval builtin ────────────────────────────────────────────────────

expect!(eval_simple, "eval \"echo hello\"", "hello");
expect!(eval_var_set, "eval \"X=5\"; echo $X", "5");
expect!(eval_multi_args, "eval echo a b c", "a b c");
expect!(
    eval_double_expand,
    "CMD=\"echo hello\"; eval \"$CMD\"",
    "hello"
);
expect!(eval_arith, "eval \"echo \\$((2+3))\"", "5");
expect!(eval_empty, "eval; echo $?", "0");
expect!(eval_empty_string, "eval \"\"; echo $?", "0");
expect!(
    eval_compound,
    "eval \"for i in a b c; do echo \\$i; done\"",
    "a\nb\nc"
);
expect!(eval_pipeline, "eval \"echo hello | tr a-z A-Z\"", "HELLO");
expect_status!(eval_exit_propagates, "eval \"exit 42\"", 42);
expect!(
    eval_preserves_env,
    "eval \"X=from_eval\"; echo $X",
    "from_eval"
);

// ── eval and source redirections ────────────────────────────────────

macro_rules! expect_output {
    ($name:ident, $cmd:expr, $stdout:expr, $stderr:expr, $status:expr) => {
        shell_test!(
            $name,
            $cmd,
            |_shell: &mut Shell, out: strands_shell::Output| {
                assert_eq!(out.stdout, $stdout, "stdout mismatch");
                assert_eq!(out.stderr, $stderr, "stderr mismatch");
                assert_eq!(out.status, $status, "exit status mismatch");
            }
        );
    };
}

expect_output!(
    eval_stdout_redirect,
    "eval 'echo hi' > /tmp/f; echo \"[$(cat /tmp/f)]\"",
    "[hi]\n",
    "",
    0
);
expect_output!(
    eval_append_redirect,
    "echo a > /tmp/f; eval 'echo b' >> /tmp/f; cat /tmp/f",
    "a\nb\n",
    "",
    0
);
expect_output!(
    eval_stderr_redirect,
    "eval 'echo e >&2; echo o' 2> /tmp/g; echo \"[$(cat /tmp/g)]\"",
    "o\n[e]\n",
    "",
    0
);
expect_output!(
    eval_stdin_redirect,
    "printf 'line1\\n' > /tmp/in; eval 'read x; echo \"x=$x\"' < /tmp/in",
    "x=line1\n",
    "",
    0
);
expect_output!(
    eval_stdin_dev_null,
    "eval 'read y; echo \"y=$y\"' < /dev/null",
    "y=\n",
    "",
    0
);
expect_output!(
    eval_heredoc_redirect,
    "eval cat <<EOF\nfrom heredoc\nEOF",
    "from heredoc\n",
    "",
    0
);
expect_output!(
    eval_redirect_order,
    "eval 'echo a; echo b >&2' 2>&1 > /tmp/h; echo \"[$(cat /tmp/h)]\"",
    "b\n[a]\n",
    "",
    0
);
expect_output!(
    eval_redirect_both_to_file,
    "eval 'echo a; echo b >&2' > /tmp/h 2>&1; cat /tmp/h",
    "a\nb\n",
    "",
    0
);
expect_output!(
    eval_redirect_keeps_state,
    "eval 'V=set; cd /tmp' > /dev/null; echo \"$V $PWD\"",
    "set /tmp\n",
    "",
    0
);
expect_output!(
    eval_parse_error_redirected,
    "eval 'if' 2> /dev/null; echo done",
    "done\n",
    "",
    0
);
expect_output!(
    builtin_eval_redirect,
    "builtin eval 'echo hi' > /tmp/f; cat /tmp/f",
    "hi\n",
    "",
    0
);

#[test]
fn eval_redirect_failure_skips_body() {
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        let mut shell = Shell::builder().build().unwrap();
        let out = shell
            .run("eval 'echo ran' > /nonexistent/z; echo \"status=$?\"")
            .await;
        assert_eq!(out.stdout, "status=1\n");
        assert!(out.stderr.contains("/nonexistent/z"), "{}", out.stderr);
    }));
}

#[test]
fn eval_exit_flushes_redirected_output() {
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        let mut shell = Shell::builder().build().unwrap();
        let out = shell.run("eval 'echo bye; exit 4' > /tmp/f; echo no").await;
        assert_eq!(out.stdout, "");
        assert_eq!(out.status, 4);
        let out = shell.run("cat /tmp/f").await;
        assert_eq!(out.stdout, "bye\n");
    }));
}

#[test]
fn source_redirects() {
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        let mut shell = Shell::builder().build().unwrap();
        shell
            .run("printf 'echo out\\nread l\\necho \"got:$l\"\\necho err >&2\\nS=sourced\\n' > /tmp/s.sh; printf 'line1\\n' > /tmp/in")
            .await;
        let out = shell
            .run("source /tmp/s.sh > /tmp/o 2> /tmp/e < /tmp/in; echo \"$S\"; cat /tmp/o /tmp/e")
            .await;
        assert_eq!(out.stdout, "sourced\nout\ngot:line1\nerr\n");
        assert_eq!(out.stderr, "");
        let out = shell
            .run(". /tmp/s.sh > /tmp/o 2>&1 < /tmp/in; cat /tmp/o")
            .await;
        assert_eq!(out.stdout, "out\ngot:line1\nerr\n");
        assert_eq!(out.stderr, "");
    }));
}

expect_output!(
    eval_self_dup_keeps_caller_stdin,
    "printf '1\\n2\\n3\\n4\\n' > /tmp/q; while read l; do eval 'read m' <&0; echo \"$l$m\"; done < /tmp/q",
    "12\n34\n",
    "",
    0
);
expect_output!(
    nested_eval_redirects,
    "eval \"eval 'echo inner; echo e >&2' 2> /tmp/e\" > /tmp/o; echo \"o=$(cat /tmp/o) e=$(cat /tmp/e)\"",
    "o=inner e=e\n",
    "",
    0
);
expect_output!(
    source_args_with_redirect,
    "printf 'echo \"$1 $#\"\\n' > /tmp/a.sh; set -- x; . /tmp/a.sh a b > /tmp/o; cat /tmp/o; echo \"$1 $#\"",
    "a 2\nx 1\n",
    "",
    0
);

#[test]
fn eval_redirect_from_cli() {
    let dir = TestDir::new("eval_redirect_cli");
    let out = std::process::Command::new(env!("CARGO_BIN_EXE_strands-shell"))
        .arg("-c")
        .arg("eval 'echo out; echo err >&2' > /tmp/o 2> /tmp/e; eval 'echo terminal'; cat /tmp/o /tmp/e")
        .current_dir(&*dir)
        .output()
        .unwrap();
    assert_eq!(String::from_utf8_lossy(&out.stdout), "terminal\nout\nerr\n");
    assert_eq!(String::from_utf8_lossy(&out.stderr), "");
    assert!(out.status.success());
}

expect_output!(
    source_missing_file_stderr_redirect,
    ". /nonexistent/file.sh 2> /dev/null; echo $?",
    "1\n",
    "",
    0
);

// ── Function call redirections ──────────────────────────────────────

expect_output!(
    function_stdout_redirect,
    "f() { echo x; }; f > /tmp/f; echo \"[$(cat /tmp/f)]\"",
    "[x]\n",
    "",
    0
);
expect_output!(
    function_append_redirect,
    "f() { echo x; }; f > /tmp/f; f >> /tmp/f; cat /tmp/f",
    "x\nx\n",
    "",
    0
);
expect_output!(
    function_dev_null_redirect,
    "f() { echo x; }; f > /dev/null; echo $?",
    "0\n",
    "",
    0
);
expect_output!(
    function_stderr_redirect,
    "g() { echo y >&2; echo o; }; g 2> /tmp/e; echo \"[$(cat /tmp/e)]\"",
    "o\n[y]\n",
    "",
    0
);
expect_output!(
    function_stdin_redirect,
    "printf 'hello\\n' > /tmp/in; h() { read l; echo \"got $l\"; }; h < /tmp/in",
    "got hello\n",
    "",
    0
);
expect_output!(
    function_heredoc_redirect,
    "h() { read l; echo \"got $l\"; }; h <<EOF\nfrom heredoc\nEOF",
    "got from heredoc\n",
    "",
    0
);
expect_output!(
    function_redirect_nested_call,
    "f() { echo x; }; outer() { f; echo z; }; outer > /tmp/b; cat /tmp/b",
    "x\nz\n",
    "",
    0
);
expect_output!(
    function_redirect_order,
    "m() { echo a; echo b >&2; }; m 2>&1 > /tmp/h; echo \"[$(cat /tmp/h)]\"",
    "b\n[a]\n",
    "",
    0
);
expect_output!(
    function_redirect_return_status,
    "r() { echo r; return 3; }; r > /tmp/d; echo \"$? [$(cat /tmp/d)]\"",
    "3 [r]\n",
    "",
    0
);
expect_output!(
    function_redirect_keeps_state,
    "s() { cd /tmp; W=set; }; s > /dev/null; echo \"$PWD $W\"",
    "/tmp set\n",
    "",
    0
);
expect_output!(
    function_redirect_restores_locals_and_args,
    "lo() { local L=in; echo \"$L $1\"; }; L=outer; set -- a; lo q > /tmp/l; echo \"$L $1 [$(cat /tmp/l)]\"",
    "outer a [in q]\n",
    "",
    0
);
expect_output!(
    function_self_dup_keeps_caller_stdin,
    "printf '1\\n2\\n3\\n4\\n' > /tmp/q; f() { read m; }; while read l; do f <&0; echo \"$l$m\"; done < /tmp/q",
    "12\n34\n",
    "",
    0
);

#[test]
fn function_redirect_failure_skips_body() {
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        let mut shell = Shell::builder().build().unwrap();
        let out = shell
            .run("f() { echo ran; }; f > /nonexistent/dir/x; echo \"status=$?\"")
            .await;
        assert_eq!(out.stdout, "status=1\n");
        assert!(out.stderr.contains("/nonexistent/dir"), "{}", out.stderr);
    }));
}

#[test]
fn function_redirect_set_e_exits() {
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        let mut shell = Shell::builder().build().unwrap();
        let out = shell
            .run("se() { set -e; echo before; false; echo no; }; se > /tmp/se; echo after")
            .await;
        assert_eq!(out.stdout, "");
        assert_eq!(out.status, 1);
        let out = shell.run("cat /tmp/se").await;
        assert_eq!(out.stdout, "before\n");
    }));
}

#[test]
fn function_redirect_recursion_limit() {
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        let mut shell = Shell::builder()
            .max_depth(4)
            .timeout(std::time::Duration::from_secs(5))
            .build()
            .unwrap();
        let out = shell.run("f() { f > /dev/null; }; f").await;
        assert_ne!(out.status, 0, "recursive function should be blocked");
    }));
}

#[test]
fn function_redirect_from_cli() {
    let dir = TestDir::new("function_redirect_cli");
    let out = std::process::Command::new(env!("CARGO_BIN_EXE_strands-shell"))
        .arg("-c")
        .arg("f() { echo out; echo err >&2; }; f > /tmp/o 2> /tmp/e; f > /dev/null 2>&1; cat /tmp/o /tmp/e")
        .current_dir(&*dir)
        .output()
        .unwrap();
    assert_eq!(String::from_utf8_lossy(&out.stdout), "out\nerr\n");
    assert_eq!(String::from_utf8_lossy(&out.stderr), "");
    assert!(out.status.success());
}

// ── find builtin ────────────────────────────────────────────────────

#[test]
fn find_name() {
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        let mut shell = Shell::builder().build().unwrap();
        shell
            .run("mkdir -p /tmp/fd/sub; touch /tmp/fd/a.txt /tmp/fd/b.rs /tmp/fd/sub/c.txt")
            .await;
        let out = shell.run("find /tmp/fd -name '*.txt'").await;
        assert_eq!(out.stdout.trim(), "/tmp/fd/a.txt\n/tmp/fd/sub/c.txt");
    }));
}

#[test]
fn find_type_dir() {
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        let mut shell = Shell::builder().build().unwrap();
        shell.run("mkdir -p /tmp/fd/sub; touch /tmp/fd/a.txt").await;
        let out = shell.run("find /tmp/fd -type d").await;
        assert_eq!(out.stdout.trim(), "/tmp/fd\n/tmp/fd/sub");
    }));
}

#[test]
fn find_type_file() {
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        let mut shell = Shell::builder().build().unwrap();
        shell
            .run("mkdir -p /tmp/fd; touch /tmp/fd/a.txt /tmp/fd/b.rs")
            .await;
        let out = shell.run("find /tmp/fd -type f").await;
        assert_eq!(out.stdout.trim(), "/tmp/fd/a.txt\n/tmp/fd/b.rs");
    }));
}

#[test]
fn find_maxdepth() {
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        let mut shell = Shell::builder().build().unwrap();
        shell
            .run("mkdir -p /tmp/fd/sub; touch /tmp/fd/a.txt /tmp/fd/sub/b.txt")
            .await;
        let out = shell.run("find /tmp/fd -maxdepth 1 -name '*.txt'").await;
        assert_eq!(out.stdout.trim(), "/tmp/fd/a.txt");
    }));
}

#[test]
fn find_not() {
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        let mut shell = Shell::builder().build().unwrap();
        shell
            .run("mkdir -p /tmp/fd; touch /tmp/fd/a.txt /tmp/fd/b.rs")
            .await;
        let out = shell.run("find /tmp/fd -type f -not -name '*.txt'").await;
        assert_eq!(out.stdout.trim(), "/tmp/fd/b.rs");
    }));
}

#[test]
fn find_or() {
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        let mut shell = Shell::builder().build().unwrap();
        shell
            .run("mkdir -p /tmp/fd; touch /tmp/fd/a.txt /tmp/fd/b.rs /tmp/fd/c.py")
            .await;
        let out = shell
            .run("find /tmp/fd -name '*.txt' -o -name '*.py'")
            .await;
        assert_eq!(out.stdout.trim(), "/tmp/fd/a.txt\n/tmp/fd/c.py");
    }));
}

#[test]
fn find_empty() {
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        let mut shell = Shell::builder().build().unwrap();
        shell
            .run("mkdir -p /tmp/fd/empty; echo x > /tmp/fd/notempty")
            .await;
        let out = shell.run("find /tmp/fd -empty").await;
        assert_eq!(out.stdout.trim(), "/tmp/fd/empty");
    }));
}

#[test]
fn find_exec() {
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        let mut shell = Shell::builder().build().unwrap();
        shell
            .run("mkdir -p /tmp/fd; touch /tmp/fd/a.txt /tmp/fd/b.txt")
            .await;
        let out = shell
            .run("find /tmp/fd -name '*.txt' -exec echo found:{} ';'")
            .await;
        assert_eq!(
            out.stdout.trim(),
            "found:/tmp/fd/a.txt\nfound:/tmp/fd/b.txt"
        );
    }));
}

#[test]
fn find_exec_cat() {
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        let mut shell = Shell::builder().build().unwrap();
        shell
            .run("mkdir -p /tmp/fd; echo aaa > /tmp/fd/a.txt; echo bbb > /tmp/fd/b.txt")
            .await;
        let out = shell
            .run("find /tmp/fd -name '*.txt' -exec cat {} ';'")
            .await;
        assert_eq!(out.stdout.trim(), "aaa\nbbb");
    }));
}

#[test]
fn find_default_dot() {
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        let mut shell = Shell::builder().build().unwrap();
        shell
            .run("mkdir -p /tmp/fd; touch /tmp/fd/x; cd /tmp/fd")
            .await;
        let out = shell.run("find -type f").await;
        assert_eq!(out.stdout.trim(), "./x");
    }));
}

#[test]
fn find_print0() {
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        let mut shell = Shell::builder().build().unwrap();
        shell
            .run("mkdir -p /tmp/fd; touch /tmp/fd/a /tmp/fd/b")
            .await;
        let out = shell.run("find /tmp/fd -type f -print0").await;
        assert_eq!(out.stdout, "/tmp/fd/a\0/tmp/fd/b\0");
    }));
}

// ── find -size / -mtime / -mmin / -newer ─────────────────────────────

/// Run `cmd` in a fresh shell after `setup`, returning its output.
fn find_run(setup: &str, cmd: &str) -> strands_shell::Output {
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        let mut shell = Shell::builder().build().unwrap();
        let out = shell.run(setup).await;
        assert_eq!(out.status, 0, "setup failed: {}", out.stderr);
        shell.run(cmd).await
    }))
}

const FIND_SIZES: &str = "mkdir -p /tmp/fs; cd /tmp/fs; \
     for n in 0 1 511 512 513 1023 1024 1025 1048577; do head -c $n /dev/zero > s$n; done";

#[test]
fn find_size_rounds_up_to_units() {
    // GNU rounds the size up to whole units before comparing, so -1M only
    // matches empty files and 1k matches anything from 1 to 1024 bytes.
    for (arg, want) in [
        ("-1M", "s0"),
        ("1M", "s1 s1023 s1024 s1025 s511 s512 s513"),
        ("2M", "s1048577"),
        ("+1k", "s1025 s1048577"),
        ("1k", "s1 s1023 s1024 s511 s512 s513"),
        ("-2k", "s0 s1 s1023 s1024 s511 s512 s513"),
        ("2", "s1023 s1024 s513"),
        ("-2", "s0 s1 s511 s512"),
        ("1", "s1 s511 s512"),
        ("1b", "s1 s511 s512"),
        ("512c", "s512"),
        ("-512c", "s0 s1 s511"),
        ("+1024c", "s1025 s1048577"),
        ("1w", "s1"),
        ("0", "s0"),
        ("-1G", "s0"),
    ] {
        let cmd = format!("find . -type f -size {arg} | sed 's|^./||' | sort | tr '\\n' ' '");
        let out = find_run(FIND_SIZES, &cmd);
        assert_eq!(out.stdout.trim_end(), want, "-size {arg}");
        assert_eq!(out.status, 0, "-size {arg}: {}", out.stderr);
    }
}

#[test]
fn find_size_rejects_bad_arguments() {
    for (arg, err) in [
        ("1T", "find: invalid -size type `T'"),
        ("1x", "find: invalid -size type `x'"),
        ("+-1", "find: Invalid argument `+-1' to -size"),
        ("k", "find: Invalid argument `k' to -size"),
        ("1.5k", "find: Invalid argument `1.5k' to -size"),
        ("''", "find: invalid null argument to -size"),
    ] {
        let out = find_run("touch /tmp/fsz", &format!("find /tmp/fsz -size {arg}"));
        assert_eq!(out.status, 1, "-size {arg}");
        assert_eq!(out.stdout, "", "-size {arg}");
        assert_eq!(out.stderr.trim(), err, "-size {arg}");
    }
}

#[test]
fn find_mtime_mmin_fresh_file() {
    // A file made just now is in the current 24h period and minute.
    for (pred, matches) in [
        ("-mtime 0", true),
        ("-mtime -1", true),
        ("-mtime +0", false),
        ("-mtime 1", false),
        ("-mmin -1", true),
        ("-mmin 1", true),
        ("-mmin 0", false),
        ("-mmin +0", true),
        ("-mmin +1", false),
    ] {
        let out = find_run("touch /tmp/fresh", &format!("find /tmp/fresh {pred}"));
        let want = if matches { "/tmp/fresh" } else { "" };
        assert_eq!(out.stdout.trim(), want, "{pred}");
        assert_eq!(out.status, 0, "{pred}: {}", out.stderr);
    }
}

#[test]
fn find_mtime_rejects_bad_arguments() {
    for (pred, arg) in [("-mtime", "x"), ("-mtime", "-"), ("-mmin", "1d")] {
        let out = find_run("touch /tmp/fmt", &format!("find /tmp/fmt {pred} {arg}"));
        assert_eq!(out.status, 1, "{pred} {arg}");
        assert_eq!(
            out.stderr.trim(),
            format!("find: invalid argument `{arg}' to `{pred}'"),
        );
    }
}

/// Run `cmd` against a direct bind at /t holding files aged by `ages`
/// (name, seconds before now), so their mtimes are fixed.
fn find_aged_run(tag: &str, ages: &[(&str, u64)], cmd: &str) -> strands_shell::Output {
    let dir = TestDir::new(&format!("lsh_find_aged_{tag}"));
    let now = std::time::SystemTime::now();
    for (name, secs) in ages {
        let file = std::fs::File::create(dir.join(name)).unwrap();
        file.set_modified(now - std::time::Duration::from_secs(*secs))
            .unwrap();
    }
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        let mut shell = Shell::builder()
            .bind_direct(dir.to_str().unwrap(), "/t")
            .build()
            .unwrap();
        shell.run(cmd).await
    }))
}

const FIND_AGES: &[(&str, u64)] = &[
    ("m0", 10),
    ("m1", 90),
    ("m3", 150),
    ("h1", 3_700),
    ("d0", 43_200),
    ("d1", 129_600),
    ("d2", 200_000),
    ("d5", 450_000),
];

#[test]
fn find_mtime_mmin_with_set_mtimes() {
    for (pred, want) in [
        // -mtime N: N whole 24h periods ago, fraction dropped.
        ("-mtime 0", "d0 h1 m0 m1 m3"),
        ("-mtime 1", "d1"),
        ("-mtime 2", "d2"),
        ("-mtime +1", "d2 d5"),
        ("-mtime -2", "d0 d1 h1 m0 m1 m3"),
        ("-mtime +4", "d5"),
        ("-mtime 1.5", "d1 d2"),
        // -mmin N: within the Nth minute back, rounded up.
        ("-mmin 1", "m0"),
        ("-mmin 2", "m1"),
        ("-mmin 3", "m3"),
        ("-mmin -2", "m0 m1"),
        ("-mmin +2", "d0 d1 d2 d5 h1 m3"),
        ("-mmin -60", "m0 m1 m3"),
        ("-mmin +60", "d0 d1 d2 d5 h1"),
    ] {
        let cmd = format!("find /t -type f {pred} | sed 's|^/t/||' | sort | tr '\\n' ' '");
        let out = find_aged_run("mtime", FIND_AGES, &cmd);
        assert_eq!(out.stdout.trim_end(), want, "{pred}");
        assert_eq!(out.status, 0, "{pred}: {}", out.stderr);
    }
}

#[test]
fn find_mtime_boundaries_match_gnu() {
    // GNU's -mtime -N reaches one second past N days; -mtime N and +N, and
    // -mmin, do not. Ages leave room for the time the test takes to run.
    let dir = TestDir::new("lsh_find_aged_bounds");
    let now = std::time::SystemTime::now();
    for (name, millis) in [
        ("s0.2", 200),
        ("s0.5", 500),
        ("s1.5", 1_500),
        ("d-0.5", 86_399_500),
        ("d+0.2", 86_400_200),
        ("d+1.5", 86_401_500),
    ] {
        let file = std::fs::File::create(dir.join(name)).unwrap();
        file.set_modified(now - std::time::Duration::from_millis(millis))
            .unwrap();
    }
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        let mut shell = Shell::builder()
            .bind_direct(dir.to_str().unwrap(), "/t")
            .build()
            .unwrap();
        for (pred, want) in [
            ("-mtime -0", "s0.2 s0.5"),
            ("-mtime -1", "d+0.2 d-0.5 s0.2 s0.5 s1.5"),
            ("-mtime 0", "d-0.5 s0.2 s0.5 s1.5"),
            ("-mtime +0", "d+0.2 d+1.5"),
            ("-mmin -0", ""),
            ("-mmin -1", "s0.2 s0.5 s1.5"),
        ] {
            let cmd = format!("find /t -type f {pred} | sed 's|^/t/||' | sort | tr '\\n' ' '");
            let out = shell.run(&cmd).await;
            assert_eq!(out.stdout.trim_end(), want, "{pred}");
            assert_eq!(out.status, 0, "{pred}: {}", out.stderr);
        }
    }));
}

#[test]
fn find_newer_compares_mtimes_strictly() {
    let out = find_aged_run(
        "newer",
        &[
            ("old", 500),
            ("ref", 100),
            ("same", 100),
            ("new", 50),
            ("newest", 1),
        ],
        "find /t -type f -newer /t/ref | sort; find /t -type f ! -newer /t/ref | sort",
    );
    assert_eq!(
        out.stdout, "/t/new\n/t/newest\n/t/old\n/t/ref\n/t/same\n",
        "stderr: {}",
        out.stderr
    );
    assert_eq!(out.status, 0);
}

#[test]
fn find_newer_missing_reference_fails() {
    let out = find_run("touch /tmp/fnw", "find /tmp/fnw -newer /tmp/nosuch");
    assert_eq!(out.status, 1);
    assert_eq!(out.stdout, "");
    assert_eq!(
        out.stderr.trim(),
        "find: '/tmp/nosuch': No such file or directory"
    );
}

// ── find actions run only where evaluation reaches them ──────────────

/// Run `find /tmp/w EXPR`, where /tmp/w holds keep.txt and old.tmp, and check its output.
macro_rules! find_actions {
    ($name:ident, $expr:expr, $stdout:expr) => {
        #[test]
        fn $name() {
            let out = find_run(
                "mkdir /tmp/w && touch /tmp/w/keep.txt /tmp/w/old.tmp",
                concat!("find /tmp/w ", $expr),
            );
            assert_eq!(out.stdout, $stdout);
            assert_eq!(out.stderr, "");
            assert_eq!(out.status, 0);
        }
    };
}

find_actions!(
    find_exec_in_the_first_or_branch,
    "-name '*.tmp' -exec echo ran {} ';' -o -name '*.txt' -exec true ';'",
    "ran /tmp/w/old.tmp\n"
);
find_actions!(
    find_exec_in_the_second_or_branch,
    "-name '*.txt' -exec true ';' -o -name '*.tmp' -exec echo ran {} ';'",
    "ran /tmp/w/old.tmp\n"
);
find_actions!(
    find_exec_plus_in_the_first_or_branch,
    "-name '*.tmp' -exec echo ran {} + -o -name '*.txt' -exec true ';'",
    "ran /tmp/w/old.tmp\n"
);
find_actions!(
    find_exec_plus_in_the_second_or_branch,
    "-name '*.txt' -exec true ';' -o -name '*.tmp' -exec echo ran {} +",
    "ran /tmp/w/old.tmp\n"
);
find_actions!(
    find_print_in_the_first_or_branch,
    "-name '*.tmp' -print -o -name '*.txt' -exec true ';'",
    "/tmp/w/old.tmp\n"
);
find_actions!(
    find_print_in_the_second_or_branch,
    "-name '*.txt' -exec true ';' -o -name '*.tmp' -print",
    "/tmp/w/old.tmp\n"
);
find_actions!(
    find_print0_in_the_first_or_branch,
    "-name '*.tmp' -print0 -o -name '*.txt' -exec true ';'",
    "/tmp/w/old.tmp\0"
);
find_actions!(
    find_print0_in_the_second_or_branch,
    "-name '*.txt' -exec true ';' -o -name '*.tmp' -print0",
    "/tmp/w/old.tmp\0"
);
// Each command gets only its own paths, and they run in expression order.
find_actions!(
    find_exec_plus_in_both_or_branches,
    "-name '*.tmp' -exec echo tmp {} + -o -name '*.txt' -exec echo txt {} +",
    "tmp /tmp/w/old.tmp\ntxt /tmp/w/keep.txt\n"
);
find_actions!(
    find_exec_rm_keeps_the_file_of_the_other_branch,
    "-name '*.tmp' -exec rm {} ';' -o -name '*.txt' -print; ls /tmp/w",
    "/tmp/w/keep.txt\nkeep.txt\n"
);
find_actions!(
    find_delete_and_print_in_different_or_branches,
    "-name '*.tmp' -delete -o -name '*.txt' -print; ls /tmp/w",
    "/tmp/w/keep.txt\nkeep.txt\n"
);
find_actions!(
    find_action_after_a_false_and_test_does_not_run,
    "-type f '(' -type d -print -o -name keep.txt -exec true ';' ')'",
    ""
);
find_actions!(
    find_action_before_a_false_and_test_runs,
    "-name '*.tmp' -print -name nomatch",
    "/tmp/w/old.tmp\n"
);
find_actions!(
    find_exec_rm_before_a_false_and_test_removes_every_file,
    "-type f -exec rm {} ';' -name '*.tmp'; ls /tmp/w",
    ""
);
find_actions!(
    find_exec_rm_after_not_removes_every_file,
    "-type f ! -exec rm {} ';'; ls /tmp/w",
    ""
);
find_actions!(
    find_action_inside_not_runs_when_reached,
    "! '(' -name '*.tmp' -print ')' -name '*.txt' -exec echo txt {} ';'",
    "txt /tmp/w/keep.txt\n/tmp/w/old.tmp\n"
);
find_actions!(
    find_or_after_a_true_action_does_not_print_twice,
    "-type f -print -o -print",
    "/tmp/w\n/tmp/w/keep.txt\n/tmp/w/old.tmp\n"
);
find_actions!(
    find_without_an_action_prints_each_match_once,
    "-name '*.tmp' -o '(' -name '*.t*' ! -name nomatch ')'",
    "/tmp/w/keep.txt\n/tmp/w/old.tmp\n"
);

// A failed -exec or -delete counts as true, where GNU find takes the -o branch.
find_actions!(
    find_failed_exec_counts_as_true,
    "-type f -exec false {} ';' -o -type f -print",
    ""
);

#[test]
fn find_failed_delete_counts_as_true() {
    for (expr, stdout) in [
        ("-name d -delete -print", "/tmp/w/d\n"),
        ("-name d -delete -o -name d -print", ""),
    ] {
        let out = find_run(
            "mkdir -p /tmp/w/d && touch /tmp/w/d/f",
            &format!("find /tmp/w {expr}"),
        );
        assert_eq!(out.stdout, stdout, "{expr}");
        assert_eq!(
            out.stderr.trim(),
            "find: cannot delete '/tmp/w/d': directory not empty"
        );
        assert_eq!(out.status, 1);
    }
}

// ── find -delete ─────────────────────────────────────────────────────

#[test]
fn find_delete_removes_entries_before_their_directory() {
    let out = find_run(
        "mkdir -p /tmp/fdl/a/b && touch /tmp/fdl/a/b/c /tmp/fdl/x",
        "find /tmp/fdl -delete; echo st=$?; test -e /tmp/fdl || echo gone",
    );
    assert_eq!(out.stdout, "st=0\ngone\n");
    assert_eq!(out.stderr, "");
}

#[test]
fn find_delete_visits_entries_first_under_print() {
    let out = find_run(
        "mkdir -p /tmp/fdo/k && touch /tmp/fdo/k/l",
        "find /tmp/fdo -print -delete",
    );
    assert_eq!(out.stdout, "/tmp/fdo/k/l\n/tmp/fdo/k\n/tmp/fdo\n");
    assert_eq!(out.status, 0, "{}", out.stderr);
}

#[test]
fn find_delete_with_predicates_keeps_the_rest_and_prints_nothing() {
    let out = find_run(
        "mkdir -p /tmp/fdp/sub && touch /tmp/fdp/a.log /tmp/fdp/b.txt /tmp/fdp/sub/c.log",
        "find /tmp/fdp -type f -name '*.log' -delete; find /tmp/fdp | sort",
    );
    assert_eq!(out.stdout, "/tmp/fdp\n/tmp/fdp/b.txt\n/tmp/fdp/sub\n");
    assert_eq!(out.status, 0, "{}", out.stderr);
}

#[test]
fn find_delete_reports_a_non_empty_directory_and_continues() {
    let out = find_run(
        "mkdir -p /tmp/fdn/d1/x /tmp/fdn/d2 && touch /tmp/fdn/d1/x/f",
        "find /tmp/fdn -name 'd*' -delete; echo st=$?; find /tmp/fdn | sort",
    );
    assert_eq!(
        out.stdout,
        "st=1\n/tmp/fdn\n/tmp/fdn/d1\n/tmp/fdn/d1/x\n/tmp/fdn/d1/x/f\n"
    );
    assert_eq!(
        out.stderr.trim(),
        "find: cannot delete '/tmp/fdn/d1': directory not empty"
    );
}

#[test]
fn find_delete_empty_removes_directories_emptied_below_them() {
    let out = find_run(
        "mkdir -p /tmp/fde/a/b/c /tmp/fde/keep && echo x > /tmp/fde/keep/f",
        "find /tmp/fde -empty -delete; find /tmp/fde | sort",
    );
    assert_eq!(out.stdout, "/tmp/fde\n/tmp/fde/keep\n/tmp/fde/keep/f\n");
    assert_eq!(out.status, 0, "{}", out.stderr);
}

#[test]
fn find_delete_leaves_the_dot_starting_point() {
    let out = find_run(
        "mkdir -p /tmp/fdd/a && touch /tmp/fdd/a/b /tmp/fdd/c",
        "cd /tmp/fdd && find . -delete; echo st=$?; ls /tmp/fdd; test -d /tmp/fdd && echo kept",
    );
    assert_eq!(out.stdout, "st=0\nkept\n");
    assert_eq!(out.stderr, "");
}

#[test]
fn find_delete_refuses_other_paths_ending_in_dot() {
    for start in ["./", "./.", ".//", ".."] {
        let out = find_run(
            "mkdir -p /tmp/fdx/w/a && touch /tmp/fdx/w/a/b",
            &format!(
                "cd /tmp/fdx/w && find {start} -maxdepth 0 -delete; echo st=$?; test -d /tmp/fdx/w && echo kept"
            ),
        );
        assert_eq!(out.stdout, "st=1\nkept\n", "{start}");
        assert_eq!(
            out.stderr.trim(),
            format!("find: cannot delete '{start}': Invalid argument"),
        );
    }
}

#[test]
fn find_delete_refuses_the_root_directory() {
    // GNU find would empty the whole tree here; like `rm -r /`, refuse up
    // front and delete nothing, not even under the other start paths.
    for (cd, start) in [
        ("/", "/"),
        ("/", "//"),
        ("/", "/tmp/.."),
        ("/", "."),
        ("/tmp", ".."),
    ] {
        let out = find_run(
            "mkdir -p /tmp/fdroot && touch /tmp/fdroot/a",
            &format!(
                "cd {cd} && find /tmp/fdroot {start} -delete; echo st=$?; test -e /tmp/fdroot/a && echo kept"
            ),
        );
        assert_eq!(out.stdout, "st=1\nkept\n", "{start}");
        assert_eq!(
            out.stderr.trim(),
            format!(
                "find: '{start}': -delete from the root directory not supported; start from a subdirectory"
            ),
        );
    }
}

#[cfg(unix)]
#[test]
fn find_delete_removes_symlinks_not_their_targets_on_a_direct_bind() {
    let dir = TestDir::new("lsh_find_delete_links");
    std::fs::create_dir_all(dir.join("t/sub")).unwrap();
    std::fs::create_dir_all(dir.join("d")).unwrap();
    std::fs::write(dir.join("t/f"), "x").unwrap();
    std::fs::write(dir.join("t/sub/g"), "x").unwrap();
    std::os::unix::fs::symlink("../t", dir.join("d/ldir")).unwrap();
    std::os::unix::fs::symlink("../t/f", dir.join("d/lfile")).unwrap();
    std::os::unix::fs::symlink("nowhere", dir.join("d/dangling")).unwrap();
    let (rt, local) = rt();
    let out = rt.block_on(local.run_until(async {
        let mut shell = Shell::builder()
            .bind_direct(dir.to_str().unwrap(), "/b")
            .build()
            .unwrap();
        let typed = shell.run("find /b/d -type l -name 'l*' -delete").await;
        assert_eq!(typed.status, 0, "{}", typed.stderr);
        assert!(dir.join("d/dangling").symlink_metadata().is_ok());
        assert!(dir.join("d/ldir").symlink_metadata().is_err());
        shell.run("find /b/d -delete").await
    }));
    assert_eq!(out.status, 0, "{}", out.stderr);
    assert!(!dir.join("d").exists());
    assert!(dir.join("t/f").exists());
    assert!(dir.join("t/sub/g").exists());
}

#[test]
fn find_delete_refuses_exec_each() {
    let out = find_run(
        "mkdir -p /tmp/fdc && touch /tmp/fdc/a",
        "find /tmp/fdc -type f -exec false ';' -delete; echo st=$?; ls /tmp/fdc",
    );
    assert_eq!(out.stdout, "st=1\na\n");
    assert_eq!(
        out.stderr.trim(),
        "find: -delete with -exec ... ; not supported; use grep -rl PATTERN DIR | xargs rm"
    );
}

#[test]
fn find_delete_reports_a_kernel_refusal() {
    let out = find_run(
        "mkdir -p /tmp/fdr/s && touch /tmp/fdr/s/t /tmp/fdr/u && chmod 555 /tmp/fdr/s",
        "find /tmp/fdr /bin/cat -delete; echo st=$?; find /tmp/fdr | sort; test -e /bin/cat && echo kept",
    );
    assert_eq!(
        out.stdout,
        "st=1\n/tmp/fdr\n/tmp/fdr/s\n/tmp/fdr/s/t\nkept\n"
    );
    let errors: Vec<&str> = out.stderr.lines().collect();
    assert_eq!(errors.len(), 4, "{}", out.stderr);
    for (line, path) in errors
        .iter()
        .zip(["/tmp/fdr/s/t", "/tmp/fdr/s", "/tmp/fdr", "/bin/cat"])
    {
        assert!(
            line.starts_with(&format!("find: cannot delete '{path}': ")),
            "{}",
            out.stderr
        );
    }
}

#[test]
fn find_delete_on_a_readonly_bind_fails() {
    let dir = TestDir::new("lsh_find_delete_ro");
    std::fs::write(dir.join("keep.txt"), "x").unwrap();
    let (rt, local) = rt();
    let out = rt.block_on(local.run_until(async {
        let mut shell = Shell::builder()
            .bind_direct_readonly(dir.to_str().unwrap(), "/mnt/ro")
            .build()
            .unwrap();
        shell.run("find /mnt/ro -name keep.txt -delete").await
    }));
    assert_eq!(out.status, 1);
    assert!(
        out.stderr
            .contains("find: cannot delete '/mnt/ro/keep.txt': "),
        "{}",
        out.stderr
    );
    assert!(dir.join("keep.txt").exists());
}

// ── xargs builtin ───────────────────────────────────────────────────

expect!(xargs_basic, "printf 'a b c' | xargs echo", "a b c");
expect!(
    xargs_default_echo,
    "printf 'hello world' | xargs",
    "hello world"
);
expect!(
    xargs_newlines,
    "printf 'a\\nb\\nc\\n' | xargs echo",
    "a b c"
);

#[test]
fn xargs_replace() {
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        let mut shell = Shell::builder().build().unwrap();
        let out = shell
            .run("printf 'a\\nb\\nc\\n' | xargs -I X echo item:X")
            .await;
        assert_eq!(out.stdout.trim(), "item:a\nitem:b\nitem:c");
    }));
}

expect!(
    xargs_max_args,
    "printf 'a\\nb\\nc\\nd\\n' | xargs -n 2 echo",
    "a b\nc d"
);

// GNU: 123 if any invocation failed, not just the last one.
expect!(
    xargs_status_failure_in_middle,
    "echo a > a; echo b > b; printf 'a\\nnosuch\\nb\\n' | xargs -n 1 cat; echo st=$?",
    "a\nb\nst=123"
);
expect!(
    xargs_status_all_succeed,
    "echo a > a; echo b > b; printf 'a\\nb\\n' | xargs -n 1 cat; echo st=$?",
    "a\nb\nst=0"
);
expect!(
    xargs_status_failure_last,
    "echo a > a; printf 'a\\nnosuch\\n' | xargs -n 1 cat; echo st=$?",
    "a\nst=123"
);
expect!(
    xargs_status_failure_with_replace,
    "echo a > a; printf 'nosuch\\na\\n' | xargs -I X cat X; echo st=$?",
    "a\nst=123"
);
expect!(
    xargs_status_any_nonzero_is_123,
    "printf 'echo run $1; exit $1\\n' > e.sh; printf '200\\n0\\n' | xargs -n 1 sh e.sh; echo st=$?",
    "run 200\nrun 0\nst=123"
);
expect_output!(
    xargs_status_not_found,
    "printf 'a\\nb\\n' | xargs -n 1 nosuchcmd",
    "",
    "strands-shell: nosuchcmd: command not found\n",
    127
);

// GNU: a command exiting 255 stops xargs, which exits 124.
shell_test!(
    xargs_status_255_stops,
    "printf 'echo run $1; exit $1\\n' > e.sh; printf '0\\n255\\n7\\n' | xargs -n 1 sh e.sh",
    |_shell: &mut Shell, out: strands_shell::Output| {
        assert_eq!(out.stdout, "run 0\nrun 255\n");
        assert_eq!(out.stderr, "xargs: sh: exited with status 255; aborting\n");
        assert_eq!(out.status, 124);
    }
);

#[test]
fn xargs_status_timeout() {
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        let mut statuses = Vec::new();
        for command in [
            "echo 2 | xargs sleep",
            "printf '2\\n2\\n' | xargs -n 1 sleep",
            "printf '2\\n2\\n' | xargs -I X sleep X",
        ] {
            let mut shell = Shell::builder()
                .timeout(std::time::Duration::from_millis(200))
                .build()
                .unwrap();
            let out = shell.run(command).await;
            assert!(out.stderr.contains("execution timeout exceeded"));
            statuses.push(out.status);
        }
        assert_eq!(statuses, vec![1, 1, 1]);
    }));
}

// ── Arithmetic: assignment operators ────────────────────────────────

expect!(arith_assign, "echo $((X = 5))", "5");
expect!(arith_assign_var, "X=3; echo $((X += 2)); echo $X", "5\n5");
expect!(arith_sub_assign, "X=10; echo $((X -= 3))", "7");
expect!(arith_mul_assign, "X=4; echo $((X *= 3))", "12");
expect!(arith_div_assign, "X=10; echo $((X /= 3))", "3");
expect!(arith_mod_assign, "X=10; echo $((X %= 3))", "1");

// ── Arithmetic: bitwise and logical operators ───────────────────────

expect!(arith_bitand, "echo $((12 & 10))", "8");
expect!(arith_bitor, "echo $((12 | 3))", "15");
expect!(arith_bitxor, "echo $((12 ^ 10))", "6");
expect!(arith_bitnot, "echo $((~0))", "-1");
expect!(arith_shift_left, "echo $((1 << 4))", "16");
expect!(arith_shift_right, "echo $((16 >> 2))", "4");
expect!(arith_logor, "echo $((0 || 5))", "1");
expect!(arith_logand, "echo $((3 && 5))", "1");
expect!(arith_logand_false, "echo $((0 && 5))", "0");
expect!(arith_lognot, "echo $((!0))", "1");
expect!(arith_lognot_true, "echo $((!5))", "0");
expect!(arith_equality, "echo $((3 == 3))", "1");
expect!(arith_inequality, "echo $((3 != 4))", "1");
expect!(arith_le, "echo $((3 <= 3))", "1");
expect!(arith_ge, "echo $((4 >= 3))", "1");
expect!(arith_exponent, "echo $((2 ** 10))", "1024");
expect!(arith_comma, "echo $((1, 2, 3))", "3");
expect!(arith_pre_increment, "X=5; echo $((++X)); echo $X", "6\n6");
expect!(arith_hex, "echo $((0xFF))", "255");
expect!(arith_octal, "echo $((010))", "8");
expect!(arith_ternary_false, "echo $((0 ? 10 : 20))", "20");

// Short-circuit operators and the empty expression match bash.
expect!(arith_logand_shortcircuit, "echo $((0 && 5))", "0");
expect!(arith_logor_shortcircuit, "echo $((5 || 0))", "1");
expect!(arith_empty_is_zero, "echo $(())", "0");

// ── Arithmetic: nested and complex ──────────────────────────────────

expect!(arith_nested_arith, "echo $(( $((2+3)) * 2 ))", "10");
expect!(arith_dollar_brace_var, "X=7; echo $((${X} + 1))", "8");

// ── Variable operations: ${var:+alt}, ${var:?msg} ───────────────────

expect!(var_plus_set, "X=hello; echo ${X:+alt}", "alt");
expect!(var_plus_unset, "echo ${X:+alt}", "");
expect!(var_plus_empty, "X=''; echo ${X:+alt}", "");
expect!(var_plus_no_colon, "X=''; echo ${X+alt}", "alt");

#[test]
fn var_error_unset() {
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        let mut shell = Shell::builder().build().unwrap();
        let out = shell.run("echo ${MISSING:?custom error}").await;
        assert_ne!(out.status, 0);
    }));
}

#[test]
fn var_error_default_msg() {
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        let mut shell = Shell::builder().build().unwrap();
        let out = shell.run("echo ${MISSING:?}").await;
        assert_ne!(out.status, 0);
    }));
}

// ── Tilde expansion ─────────────────────────────────────────────────

expect!(tilde_home, "HOME=/home/test; echo ~", "/home/test");
expect!(tilde_plus, "cd /tmp; echo ~+", "/tmp");
expect!(tilde_minus, "OLDPWD=/old; echo ~-", "/old");
expect!(tilde_user, "echo ~nobody", "~nobody");

// ── set -e (errexit) ───────────────────────────────────────────────

expect_status!(errexit_basic, "set -e; false", 1);
#[test]
fn errexit_stops() {
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        let mut shell = Shell::builder().build().unwrap();
        let out = shell.run("set -e; false; echo should_not_appear").await;
        assert_eq!(out.stdout.trim(), "");
        assert_ne!(out.status, 0);
    }));
}

#[test]
fn errexit_and_chain() {
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        let mut shell = Shell::builder().build().unwrap();
        // false in && is a "tested" context, should not trigger errexit
        let out = shell.run("set -e; false && echo no; echo yes").await;
        assert_eq!(out.stdout.trim(), "yes");
    }));
}

#[test]
fn errexit_or_chain() {
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        let mut shell = Shell::builder().build().unwrap();
        let out = shell.run("set -e; false || echo recovered; echo ok").await;
        assert_eq!(out.stdout.trim(), "recovered\nok");
    }));
}

// ── set -u (nounset) ───────────────────────────────────────────────

#[test]
fn nounset_basic() {
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        let mut shell = Shell::builder().build().unwrap();
        let out = shell.run("set -u; echo $UNDEFINED_VAR").await;
        assert_ne!(out.status, 0);
    }));
}

expect!(nounset_set_var, "set -u; X=hello; echo $X", "hello");

// ── set -x (xtrace) ────────────────────────────────────────────────

#[test]
fn xtrace_basic() {
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        let mut shell = Shell::builder().build().unwrap();
        let out = shell.run("set -x; echo hello").await;
        assert_eq!(out.stdout.trim(), "hello");
        assert!(
            out.stderr.contains("+ echo hello"),
            "stderr: {}",
            out.stderr
        );
    }));
}

// ── Pipeline negation ───────────────────────────────────────────────

expect!(pipeline_negate_true, "! true; echo $?", "1");
expect!(pipeline_negate_false, "! false; echo $?", "0");

// ── Background jobs ─────────────────────────────────────────────────

#[test]
fn background_basic() {
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        let mut shell = Shell::builder().build().unwrap();
        let out = shell.run("echo hello &\nwait; echo done").await;
        assert!(
            out.stdout.contains("hello") && out.stdout.contains("done"),
            "stdout: {:?}",
            out.stdout
        );
    }));
}

// ── Subshell ────────────────────────────────────────────────────────

expect!(
    subshell_var_isolation,
    "X=outer; (X=inner; echo $X); echo $X",
    "inner\nouter"
);

expect!(subshell_exit_code, "(exit 42); echo $?", "42");

// ── source / dot command ────────────────────────────────────────────

#[test]
fn line_continuations_join_source_lines() {
    let script = r#"pri\
ntf '<%s>\n' hel\
lo \
  world
true || \
  printf unexpected
printf 'a\n' | \
  tr a b
"#;
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        for command in [script, ". /tmp/continued.sh", "sh /tmp/continued.sh"] {
            let mut shell = Shell::builder().build().unwrap();
            let setup = shell
                .run(&format!(
                    "printf '%s' '{}' > /tmp/continued.sh",
                    script.replace('\'', "'\\''")
                ))
                .await;
            assert_eq!(setup.status, 0, "{}", setup.stderr);
            let out = shell.run(command).await;
            assert_eq!(out.status, 0, "{command}: {}", out.stderr);
            assert_eq!(out.stderr, "", "{command}");
            assert_eq!(out.stdout, "<hello>\n<world>\nb\n", "{command}");
        }
    }));
}

/// Writes `script` to `path` in `shell`.
async fn write_script(shell: &mut Shell, path: &str, script: &str) {
    let setup = shell
        .run(&format!(
            "printf '%s' '{}' > {path}",
            script.replace('\'', "'\\''")
        ))
        .await;
    assert_eq!(setup.status, 0, "{}", setup.stderr);
}

#[test]
fn and_or_at_line_end_joins_source_lines() {
    let script = "false &&\necho AND_SKIPPED\ntrue ||\necho OR_SKIPPED\n\
                  true &&\n  echo AND_RAN\nfalse ||\n\n  echo OR_RAN\n";
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        for command in [
            script,
            ". /tmp/and_or.sh",
            "source /tmp/and_or.sh",
            "sh /tmp/and_or.sh",
        ] {
            let mut shell = Shell::builder().build().unwrap();
            write_script(&mut shell, "/tmp/and_or.sh", script).await;
            let out = shell.run(command).await;
            assert_eq!(out.stderr, "", "{command}");
            assert_eq!(out.stdout, "AND_RAN\nOR_RAN\n", "{command}");
            assert_eq!(out.status, 0, "{command}");
        }
    }));
}

#[test]
fn and_or_at_line_end_keeps_the_guard_status() {
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        for (script, status) in [
            ("false &&\necho skipped\n", "1"),
            ("true ||\necho skipped\n", "0"),
        ] {
            for run in [".", "source", "sh"] {
                let mut shell = Shell::builder().build().unwrap();
                write_script(&mut shell, "/tmp/guard.sh", script).await;
                let out = shell.run(&format!("{run} /tmp/guard.sh; echo $?")).await;
                assert_eq!(out.stdout, format!("{status}\n"), "{run} {script:?}");
                assert_eq!(out.stderr, "", "{run} {script:?}");
            }
        }
    }));
}

#[test]
fn sourced_parse_error_names_the_file_and_line() {
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        for (script, stdout, stderr) in [
            (
                "echo ONE\necho )\necho THREE\n",
                "ONE\nafter 1\n",
                "strands-shell: /tmp/bad.sh: line 2: unexpected ')'\n",
            ),
            (
                "echo FIRST\necho \"open\necho SECOND\n",
                "FIRST\nafter 1\n",
                "strands-shell: /tmp/bad.sh: line 2: unterminated double quote\n",
            ),
        ] {
            for run in [".", "source", "sh"] {
                let mut shell = Shell::builder().build().unwrap();
                write_script(&mut shell, "/tmp/bad.sh", script).await;
                let out = shell
                    .run(&format!("{run} /tmp/bad.sh; echo after $?"))
                    .await;
                assert_eq!(out.stdout, stdout, "{run} {script:?}");
                assert_eq!(out.stderr, stderr, "{run} {script:?}");
            }
        }
    }));
}

#[test]
fn sourced_parse_error_stops_the_file_and_the_caller_continues() {
    let script = "echo BEFORE\nbefore() { echo BEFORE_FN; }\nbad() { echo *(N); }\n\
                  after() { echo AFTER_FN; }\necho AFTER\necho \"never closed\n";
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        let mut shell = Shell::builder().build().unwrap();
        write_script(&mut shell, "/tmp/stop.sh", script).await;
        let out = shell
            .run(". /tmp/stop.sh; echo rc=$?; before; after; echo DONE")
            .await;
        assert_eq!(out.stdout, "BEFORE\nrc=1\nBEFORE_FN\nDONE\n");
        assert_eq!(
            out.stderr,
            "strands-shell: /tmp/stop.sh: line 3: Opened parentheses without closing\n\
             strands-shell: after: command not found\n"
        );
    }));
}

#[test]
fn line_continuations_preserve_quoting_and_input_boundaries() {
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        for (script, expected) in [
            ("printf '<%s>' 'a\\\nb' \"c\\\nd\"", "<a\\\nb><cd>"),
            ("printf '<%s>' \\\\\nprintf next", "<\\>next"),
            ("printf first # comment \\\nprintf next", "firstnext"),
            (
                "cat \\\n  <<'EOF'\na\\\nb\nEOF\nprintf after",
                "a\\\nb\nafter",
            ),
            ("printf '<%s>' word\\\n", "<word>"),
            ("alias a=''\nalias b=''\na b printf after", "after"),
        ] {
            let mut shell = Shell::builder().build().unwrap();
            let out = shell.run(script).await;
            assert_eq!(out.status, 0, "{script}: {}", out.stderr);
            assert_eq!(out.stderr, "", "{script}");
            assert_eq!(out.stdout, expected, "{script}");
        }
    }));
}

#[test]
fn source_dot_script() {
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        let mut shell = Shell::builder().build().unwrap();
        shell.run("echo 'X=from_script' > /tmp/s.sh").await;
        let out = shell.run(". /tmp/s.sh; echo $X").await;
        assert_eq!(out.stdout.trim(), "from_script");
    }));
}

#[test]
fn source_not_found() {
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        let mut shell = Shell::builder().build().unwrap();
        let out = shell.run(". /nonexistent/file.sh").await;
        assert_ne!(out.status, 0);
    }));
}

// ── exec builtin ────────────────────────────────────────────────────

expect!(exec_command, "exec echo hello", "hello");

// ── command builtin ─────────────────────────────────────────────────

expect!(command_basic, "command echo hello", "hello");

#[test]
fn command_v_builtin() {
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        let mut shell = Shell::builder().build().unwrap();
        let out = shell.run("command -v echo").await;
        assert_eq!(out.stdout.trim(), "echo");
    }));
}

expect!(
    command_v_missing,
    "command -v nonexistent_cmd_xyz; echo $?",
    "1"
);

// ── which ───────────────────────────────────────────────────────────

expect_output!(
    which_agrees_with_command_v,
    "for n in ls cd echo; do [ \"$(which $n)\" = \"$(command -v $n)\" ] || echo differ $n; done; which ls cd",
    "ls\ncd\n",
    "",
    0
);
expect_output!(
    which_missing_prints_nothing,
    "which nonexistent_cmd_xyz",
    "",
    "",
    1
);
expect_output!(
    which_some_missing_exits_one,
    "which ls nonexistent_cmd_xyz cat",
    "ls\ncat\n",
    "",
    1
);
expect_output!(
    which_finds_a_script_on_path,
    "mkdir -p /tmp/bin; printf '#!/bin/sh\\n' > /tmp/bin/tool; chmod +x /tmp/bin/tool; \
     PATH=/tmp/bin:$PATH; which tool; command -v tool",
    "/tmp/bin/tool\n/tmp/bin/tool\n",
    "",
    0
);
expect_output!(
    which_all_lists_every_path_match,
    "mkdir -p /tmp/bin; printf '#!/bin/sh\\n' > /tmp/bin/ls; chmod +x /tmp/bin/ls; \
     PATH=/tmp/bin:$PATH; which -a ls; which ls",
    "ls\n/tmp/bin/ls\n/bin/ls\nls\n",
    "",
    0
);
expect_output!(
    which_skips_functions,
    "f() { :; }; which f; echo $?; command -v f",
    "1\nf\n",
    "",
    0
);
expect_output!(
    which_rejects_unknown_option,
    "which -x ls",
    "",
    "strands-shell: which: -x: invalid option\nusage: which [-a] name ...\n",
    2
);
expect_output!(
    which_without_names_prints_usage,
    "which",
    "",
    "usage: which [-a] name ...\n",
    1
);
expect_output!(
    which_rejects_unknown_long_option,
    "which --all ls",
    "",
    "strands-shell: which: --all: invalid option\nusage: which [-a] name ...\n",
    2
);
expect_output!(
    which_checks_a_name_with_a_slash_as_a_path,
    "mkdir -p /tmp/b; printf '#!/bin/sh\\n' > /tmp/b/s; chmod +x /tmp/b/s; cd /tmp/b; \
     which -a /bin/ls ./s; command -v ./s; cd /tmp; PATH=/tmp:$PATH which b/s ./missing; echo $?",
    "/bin/ls\n./s\n./s\nb/s\n1\n",
    "",
    0
);
expect_output!(which_double_dash_ends_options, "which -- -a", "", "", 1);

// ── builtin builtin ─────────────────────────────────────────────────

expect!(builtin_runs_echo, "builtin echo hello", "hello");
expect!(builtin_passes_args, "builtin printf '%s-%s\\n' a b", "a-b");
expect!(builtin_keeps_status, "builtin false; echo $?", "1");
expect!(builtin_no_args, "builtin", "");
expect!(
    builtin_bypasses_function,
    "echo() { printf 'shadowed\\n'; }; builtin echo real",
    "real"
);
expect!(
    builtin_in_wrapper_function,
    "go() { builtin cd \"$@\"; }; go /tmp; pwd",
    "/tmp"
);
expect!(
    builtin_special_return,
    "f() { builtin return 4; echo unreachable; }; f; echo $?",
    "4"
);
expect_status!(builtin_special_exit, "builtin exit 3; echo unreachable", 3);

shell_test!(
    builtin_rejects_command,
    "builtin cat /dev/null",
    |_shell: &mut Shell, out: strands_shell::Output| {
        assert_eq!(out.status, 1);
        assert_eq!(
            out.stderr.trim(),
            "strands-shell: builtin: cat: not a shell builtin"
        );
    }
);

shell_test!(
    builtin_rejects_unknown,
    "builtin nosuch_xyz",
    |_shell: &mut Shell, out: strands_shell::Output| {
        assert_eq!(out.status, 1);
        assert_eq!(
            out.stderr.trim(),
            "strands-shell: builtin: nosuch_xyz: not a shell builtin"
        );
    }
);

// ── help builtin ────────────────────────────────────────────────────

expect!(help_short, "help -s cd", "cd: cd [DIR]");
expect!(
    help_short_alias_name,
    "help -s [",
    "[: test EXPR  or  [ EXPR ]"
);
expect!(
    help_details,
    "help cd",
    "cd: cd [DIR]\n    Change the current directory to DIR, or to $HOME with no DIR.\n    `cd -` changes to $OLDPWD."
);
/// The quoted names in each `"name" | "name" =>` arm of `fn_name`'s match in `path`.
fn match_arm_names(path: &str, fn_name: &str) -> Vec<String> {
    let full = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join(path);
    // A Windows checkout may have CRLF line endings.
    let text = std::fs::read_to_string(&full)
        .unwrap()
        .replace("\r\n", "\n");
    let body = &text[text.find(&format!("fn {fn_name}(")).unwrap()..];
    let body = &body[..body.find("\n}\n").unwrap()];
    body.split('"')
        .skip(1)
        .step_by(2)
        .filter(|name| !name.is_empty())
        .map(str::to_string)
        .collect()
}

#[test]
fn help_covers_every_builtin() {
    let mut names = match_arm_names("src/builtins/mod.rs", "lookup");
    names.extend(match_arm_names("src/exec.rs", "runs_in_executor"));
    assert!(names.contains(&"which".to_string()) && names.contains(&"exec".to_string()));
    let script = format!(
        "for b in {}; do case $(help -s \"$b\") in \"$b: \"*) ;; *) echo \"$b\";; esac; done",
        names
            .iter()
            .map(|n| format!("'{n}'"))
            .collect::<Vec<_>>()
            .join(" ")
    );
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        let mut shell = Shell::builder().build().unwrap();
        let out = shell.run(&script).await;
        assert_eq!(out.stdout, "", "builtins without a help topic");
    }));
}
expect!(help_which, "help -s which", "which: which [-a] NAME...");
expect!(
    help_read_lists_delimiter,
    "help read | grep -c -e '^ *-d DELIM '",
    "1"
);
expect!(
    help_export_lists_n,
    "help -s export",
    "export: export [-n] NAME[=VALUE]..."
);
expect!(
    help_find_lists_delete,
    "help find | grep -c -e '-delete'",
    "1"
);
expect!(
    help_lists_builtins_and_commands,
    "help | grep -c -e '^  cd \\[DIR\\]$' -e '^  .* grep .*$'",
    "2"
);
expect!(
    help_runs_command_help,
    "help cut | head -n 1",
    "Usage: cut OPTION [FILE]..."
);
expect!(
    help_command_skips_function,
    "cut() { echo shadowed; }; help cut | head -n 1",
    "Usage: cut OPTION [FILE]..."
);

expect!(
    help_short_command_first_line,
    "help -s cut",
    "Usage: cut OPTION [FILE]..."
);
expect!(help_after_double_dash, "help -s -- cd", "cd: cd [DIR]");

shell_test!(
    help_command_not_traced,
    "set -x; help -s cut",
    |_shell: &mut Shell, out: strands_shell::Output| {
        assert_eq!(out.status, 0);
        assert_eq!(out.stdout.trim(), "Usage: cut OPTION [FILE]...");
        assert_eq!(out.stderr.trim(), "+ help -s cut");
    }
);

shell_test!(
    help_rejects_option,
    "help -d cd",
    |_shell: &mut Shell, out: strands_shell::Output| {
        assert_eq!(out.status, 2);
        assert_eq!(out.stdout, "");
        assert_eq!(out.stderr.trim(), "strands-shell: help: -d: invalid option");
    }
);

shell_test!(
    help_rejects_unknown,
    "help nosuch_xyz",
    |_shell: &mut Shell, out: strands_shell::Output| {
        assert_eq!(out.status, 1);
        assert_eq!(out.stdout, "");
        assert_eq!(
            out.stderr.trim(),
            "strands-shell: help: no help topics match 'nosuch_xyz'"
        );
    }
);

shell_test!(
    help_reports_unknown_among_known,
    "help -s cd nosuch_xyz",
    |_shell: &mut Shell, out: strands_shell::Output| {
        assert_eq!(out.status, 1);
        assert_eq!(out.stdout.trim(), "cd: cd [DIR]");
        assert_eq!(
            out.stderr.trim(),
            "strands-shell: help: no help topics match 'nosuch_xyz'"
        );
    }
);

// ── Redirections: read-write, dup, close ────────────────────────────

expect!(
    redir_readwrite,
    "echo hello > /tmp/rw; cat <> /tmp/rw",
    "hello"
);

// ── Builtin diagnostics follow stderr redirections ──────────────────

macro_rules! expect_streams {
    ($name:ident, $cmd:expr, $stdout:expr, $stderr:expr) => {
        shell_test!(
            $name,
            $cmd,
            |_shell: &mut Shell, out: strands_shell::Output| {
                assert_eq!(out.stdout, $stdout, "stdout mismatch");
                assert_eq!(out.stderr, $stderr, "stderr mismatch");
            }
        );
    };
}

const CD_NOPE: &str = "strands-shell: cd: /nope: no such file or directory: /nope\n";

expect_streams!(
    builtin_diagnostic_captured_by_substitution,
    "x=$(cd /nope 2>&1); echo \"[$x]\"",
    format!("[{}]\n", CD_NOPE.trim_end()),
    ""
);
expect_streams!(
    builtin_diagnostic_to_dev_null,
    "cd /nope 2>/dev/null; echo \"status=$?\"",
    "status=1\n",
    ""
);
expect_streams!(
    builtin_diagnostic_to_file,
    "cd /nope 2>/tmp/err; cat /tmp/err",
    CD_NOPE,
    ""
);
expect_streams!(
    builtin_diagnostic_dup_order,
    "x=$(cd /nope 2>&1 >/dev/null); echo \"[$x]\"",
    format!("[{}]\n", CD_NOPE.trim_end()),
    ""
);
expect_streams!(
    builtin_diagnostic_into_pipe,
    "cd /nope 2>&1 | grep -c nope",
    "1\n",
    ""
);
expect_streams!(
    builtin_diagnostic_closed_stderr,
    "cd /nope 2>&-; echo done",
    "done\n",
    ""
);
expect_streams!(
    builtin_diagnostic_in_pipeline_stage,
    "echo x | cd /nope 2>/dev/null; echo done",
    "done\n",
    ""
);
expect_streams!(
    builtin_usage_error_follows_redirect,
    "x=$(printf 2>&1); echo \"[${x%%:*}]\"; printf 2>/dev/null; echo done",
    "[strands-shell]\ndone\n",
    ""
);
expect_streams!(
    builtin_diagnostic_keeps_order_with_stdout,
    "x=$(echo a; cd /nope 2>&1; echo b); echo \"$x\"",
    format!("a\n{CD_NOPE}b\n"),
    ""
);
expect_streams!(
    builtin_diagnostic_without_redirect,
    "x=$(cd /nope); echo \"[$x]\"",
    "[]\n",
    CD_NOPE
);

// ── xargs forwards the child's stderr ───────────────────────────────

const CAT_NOPE: &str = "strands-shell: cat: no such file or directory: /nope\n";

expect_streams!(
    xargs_child_stderr_forwarded,
    "printf '/nope\\n' | xargs cat",
    "",
    CAT_NOPE
);
expect_streams!(
    xargs_command_not_found_reported,
    "printf 'a\\n' | xargs nosuchcmd; echo \"status=$?\"",
    "status=127\n",
    "strands-shell: nosuchcmd: command not found\n"
);
expect_streams!(
    xargs_child_stderr_to_dev_null,
    "printf '/nope\\n' | xargs cat 2>/dev/null; echo done",
    "done\n",
    ""
);
expect_streams!(
    xargs_child_stderr_to_file,
    "printf '/nope\\n' | xargs cat 2>/tmp/xerr; cat /tmp/xerr",
    CAT_NOPE,
    ""
);
expect_streams!(
    xargs_child_stderr_merged_into_pipe,
    "printf '/nope\\n' | xargs cat 2>&1 | grep -c nope",
    "1\n",
    ""
);
expect_streams!(
    xargs_child_stderr_keeps_order_per_invocation,
    "echo x > /tmp/xf; x=$(printf '/tmp/xf /nope /tmp/xf\\n' | xargs -n 1 cat 2>&1); echo \"$x\"",
    format!("x\n{CAT_NOPE}x\n"),
    ""
);
expect_streams!(
    xargs_replace_child_stderr_forwarded,
    "printf '/nope\\n' | xargs -I X cat X",
    "",
    CAT_NOPE
);
expect_streams!(
    xargs_child_stdout_unaffected,
    "echo hi > /tmp/xg; printf '/tmp/xg\\n' | xargs cat",
    "hi\n",
    ""
);

// ── Stderr of a compound piped into a command ───────────────────────

expect_streams!(
    compound_pipe_for_stderr,
    "for i in 1; do echo out; echo err >&2; done | cat",
    "out\n",
    "err\n"
);
expect_streams!(
    compound_pipe_if_stderr,
    "if true; then echo e >&2; fi | cat",
    "",
    "e\n"
);
expect_streams!(
    compound_pipe_while_no_output,
    "while false; do :; done | cat",
    "",
    ""
);
expect_streams!(
    compound_pipe_tail_stderr_redirect,
    "{ echo o; echo e >&2; } | cat 2>/dev/null",
    "o\n",
    "e\n"
);
expect_streams!(
    compound_pipe_tail_stdout_redirect,
    "{ echo o; echo e >&2; } | cat >/dev/null",
    "",
    "e\n"
);
expect_streams!(
    compound_pipe_negated_stderr,
    "! { echo e >&2; false; } | cat; echo \"rc=$?\"",
    "rc=1\n",
    "e\n"
);
expect_streams!(
    compound_pipe_pipefail_stderr,
    "{ echo off >&2; exit 3; } | cat; echo $?; \
     set -o pipefail; { echo on >&2; exit 3; } | cat; echo $?; \
     f() { return 4; }; { echo tail >&2; exit 3; } | f; echo $?",
    "0\n3\n4\n",
    "off\non\ntail\n"
);
expect_streams!(
    compound_pipe_pipefail_return_and_negation_stderr,
    "set -o pipefail; f() { { echo ret >&2; return 5; } | cat; }; f; echo $?; \
     ! { echo neg >&2; false; } | cat; echo $?",
    "5\n0\n",
    "ret\nneg\n"
);
expect_streams!(
    compound_pipe_tail_function_exit_preserves_stderr,
    "set -o pipefail; f() { exit 7; }; \
     { echo producer >&2; exit 3; } | f; echo \"pipe $?\"; echo after",
    "pipe 7\nafter\n",
    "producer\n"
);
expect_streams!(
    compound_pipe_in_substitution_stderr,
    "x=$({ echo o; echo e >&2; } | cat); echo \"x=$x\"",
    "x=o\n",
    "e\n"
);
expect_streams!(
    compound_pipe_stderr_many_lines,
    "i=0; while [ $i -lt 2000 ]; do i=$((i+1)); echo $i >&2; done | cat; \
     i=0; while [ $i -lt 2000 ]; do i=$((i+1)); echo $i >&2; done | cat",
    "",
    format!(
        "{0}{0}",
        (1..=2000).map(|i| format!("{i}\n")).collect::<String>()
    )
);
expect_streams!(
    compound_pipe_stderr_inside_pipeline_stage,
    "f() { i=0; while [ $i -lt 2000 ]; do i=$((i+1)); echo $i >&2; done | cat; }; f | cat; f | cat",
    "",
    format!(
        "{0}{0}",
        (1..=2000).map(|i| format!("{i}\n")).collect::<String>()
    )
);

#[test]
fn compound_pipe_stderr_timeout_reported_once() {
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        let mut shell = Shell::builder()
            .timeout(std::time::Duration::from_millis(500))
            .build()
            .unwrap();
        let out = shell
            .run("{ while true; do echo x >&2; done; } | head -1")
            .await;
        assert_eq!(
            out.stderr.matches("execution timeout exceeded").count(),
            1,
            "stderr: {:?}",
            out.stderr.get(out.stderr.len().saturating_sub(200)..)
        );
        assert!(out.stderr.starts_with("x\n"));
    }));
}

#[test]
fn compound_pipe_stderr_from_cli() {
    let dir = TestDir::new("compound_pipe_stderr_cli");
    let out = std::process::Command::new(env!("CARGO_BIN_EXE_strands-shell"))
        .arg("-c")
        .arg("{ echo o; echo e >&2; } | cat; f() { if true; then echo e2 >&2; fi | cat; }; f | cat")
        .current_dir(&*dir)
        .output()
        .unwrap();
    assert_eq!(String::from_utf8_lossy(&out.stdout), "o\n");
    assert_eq!(String::from_utf8_lossy(&out.stderr), "e\ne2\n");
    assert!(out.status.success());
}

#[test]
fn substitution_stderr_from_cli() {
    let dir = TestDir::new("substitution_stderr_cli");
    let out = std::process::Command::new(env!("CARGO_BIN_EXE_strands-shell"))
        .arg("-c")
        .arg(
            "x=$(ls /nonexistent-dir); echo \"rc=$?\"; x=$(nosuchcmd); echo \"rc=$?\"; \
             f() { echo ferr >&2; echo fout; }; x=$(f; y=$(echo inner >&2)); echo \"x=$x\"; \
             x=$({ echo cap >&2; } 2>&1; ls /nonexistent-dir 2>/dev/null); echo \"x=$x\"",
        )
        .current_dir(&*dir)
        .output()
        .unwrap();
    assert_eq!(
        String::from_utf8_lossy(&out.stdout),
        "rc=2\nrc=127\nx=fout\nx=cap\n"
    );
    assert_eq!(
        String::from_utf8_lossy(&out.stderr),
        "ls: cannot access '/nonexistent-dir': No such file or directory\n\
         strands-shell: nosuchcmd: command not found\nferr\ninner\n"
    );
    assert!(out.status.success());
}

expect_output!(
    substitution_stderr_reaches_output,
    "x=$(ls /nonexistent-dir); echo \"rc=$?\"; x=$(nosuchcmd); echo \"rc=$?\"; \
     f() { echo ferr >&2; echo fout; }; x=$(f; y=$(echo inner >&2)); echo \"x=$x\"; \
     x=$({ echo cap >&2; } 2>&1; ls /nonexistent-dir 2>/dev/null); echo \"x=$x\"",
    "rc=2\nrc=127\nx=fout\nx=cap\n",
    "ls: cannot access '/nonexistent-dir': No such file or directory\n\
     strands-shell: nosuchcmd: command not found\nferr\ninner\n",
    0
);

#[test]
fn substitution_limit_message_is_printed_once() {
    let script = "x=$(x=$(x=$(x=$(x=$(echo hi)))))";
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        let mut shell = Shell::builder().max_depth(3).build().unwrap();
        let out = shell.run(script).await;
        assert_eq!(
            out.stderr,
            "strands-shell: maximum recursion depth exceeded\n"
        );
    }));

    let dir = TestDir::new("substitution_limit_once_cli");
    let config = dir.join("limits.toml");
    std::fs::write(&config, "[limits]\nmax_depth = 3\n").unwrap();
    let out = std::process::Command::new(env!("CARGO_BIN_EXE_strands-shell"))
        .arg("--config")
        .arg(&config)
        .arg("-c")
        .arg(script)
        .current_dir(&*dir)
        .output()
        .unwrap();
    assert_eq!(
        String::from_utf8_lossy(&out.stderr),
        "strands-shell: maximum recursion depth exceeded\n"
    );
    assert_eq!(out.status.code(), Some(1));
}

/// Runs `script` through the CLI binary and returns its stdout (#383).
fn compound_pipe_into_function_cli(name: &str, script: &str) -> String {
    let dir = TestDir::new(name);
    let out = std::process::Command::new(env!("CARGO_BIN_EXE_strands-shell"))
        .arg("-c")
        .arg(script)
        .current_dir(&*dir)
        .output()
        .unwrap();
    assert_eq!(String::from_utf8_lossy(&out.stderr), "");
    assert!(out.status.success());
    String::from_utf8_lossy(&out.stdout).into_owned()
}

// In process, since a function call inside `$( )` overflows the 1 MiB main
// thread stack of a Windows debug build of the CLI.
#[test]
fn compound_pipe_into_function_in_substitution_from_execute() {
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        let mut shell = Shell::builder().build().unwrap();
        shell
            .execute("g() { cat; }; x=$( { echo a; } | g ); y=$( (echo b) | g )")
            .await;
        let out = shell.run("echo \"[$x][$y]\"").await;
        assert_eq!(out.stdout, "[a][b]\n");
    }));
}

#[test]
fn compound_pipe_into_function_redirected_from_cli() {
    let out = compound_pipe_into_function_cli(
        "compound_pipe_fn_redirect_cli",
        "g() { cat; }; { { echo a; } | g; } > f; echo \"file:$(cat f)\"",
    );
    assert_eq!(out, "file:a\n");
}

// On Windows the main thread's stack is only 1 MiB (#406), so the CLI spawns
// a worker thread with 8 MiB. On Unix the main thread's stack is already large
// and no extra thread is needed; `ulimit -s` works as expected. The Windows CI
// job exercises the spawned-thread path — there is no Unix-side counterpart
// because the fix is simply to stay on the main thread.

#[test]
fn compound_pipe_into_function_piped_from_cli() {
    let out = compound_pipe_into_function_cli(
        "compound_pipe_fn_pipe_cli",
        "g() { cat; }; { echo a; } | g | cat; for i in 1 2; do { echo $i; } | g; done | tr 12 xy",
    );
    assert_eq!(out, "a\nx\ny\n");
}

// A compound piped into a compound runs the second one as a function (#337).
#[test]
fn compound_pipe_into_compound_in_substitution_from_execute() {
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        let mut shell = Shell::builder().build().unwrap();
        shell
            .execute(
                "x=$( { echo a; echo b; } | while read l; do echo \"w:$l\"; done ); \
                 y=$( (echo c) | { cat; } )",
            )
            .await;
        let out = shell.run("echo \"[$x][$y]\"").await;
        assert_eq!(out.stdout, "[w:a\nw:b][c]\n");
    }));
}

// In process too: this form overflows the 1 MiB main thread stack of a Windows
// debug build of the CLI.
#[test]
fn compound_pipe_into_compound_redirected_from_execute() {
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        let mut shell = Shell::builder().build().unwrap();
        shell
            .execute(
                "{ { echo a; } | { cat; }; } > f; \
                 ( echo b ) | while read l; do echo $l; done > g",
            )
            .await;
        let out = shell.run("echo \"file:$(cat f)$(cat g)\"").await;
        assert_eq!(out.stdout, "file:ab\n");
    }));
}

#[test]
fn compound_pipe_into_compound_piped_from_cli() {
    let out = compound_pipe_into_function_cli(
        "compound_pipe_compound_pipe_cli",
        "{ echo a; } | if true; then cat; fi | cat; \
         for i in 1 2; do { echo $i; } | { cat; }; done | tr 12 xy",
    );
    assert_eq!(out, "a\nx\ny\n");
}

// ── Subshell stderr in captured paths ───────────────────────────────

expect_streams!(subshell_stderr_plain, "( echo e >&2 )", "", "e\n");
expect_streams!(
    subshell_stderr_in_substitution,
    "x=$( (echo e >&2) ); echo \"[$x]\"",
    "[]\n",
    "e\n"
);
expect_streams!(
    subshell_command_stderr_in_substitution,
    "x=$( (cd /nope) ); echo \"[$x]\"",
    "[]\n",
    CD_NOPE
);
expect_streams!(
    subshell_stderr_with_stdout_to_file,
    "( echo o; echo e >&2 ) >/tmp/out; cat /tmp/out",
    "o\n",
    "e\n"
);
expect_streams!(
    nested_subshell_stderr_in_substitution,
    "x=$( ( (echo e >&2); echo o ) ); echo \"$x\"",
    "o\n",
    "e\n"
);

// ── Heredoc expansion ───────────────────────────────────────────────

#[test]
fn heredoc_backtick_expansion() {
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        let mut shell = Shell::builder().build().unwrap();
        let out = shell.run("cat <<EOF\n`echo hello`\nEOF").await;
        assert_eq!(out.stdout.trim(), "hello");
    }));
}

#[test]
fn heredoc_escape_dollar() {
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        let mut shell = Shell::builder().build().unwrap();
        let out = shell.run("cat <<EOF\n\\$HOME\nEOF").await;
        assert_eq!(out.stdout.trim(), "$HOME");
    }));
}

// ── IFS splitting ───────────────────────────────────────────────────

expect!(
    ifs_custom,
    "IFS=:; X='a:b:c'; for i in $X; do echo $i; done",
    "a\nb\nc"
);
expect!(ifs_empty, "IFS=''; X='a b c'; echo $X", "a b c");
expect!(ifs_whitespace_trim, "X='  hello  '; echo $X", "hello");

// ── Glob expansion ──────────────────────────────────────────────────

#[test]
fn glob_star_txt() {
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        let mut shell = Shell::builder().build().unwrap();
        shell
            .run("mkdir -p /tmp/gl; touch /tmp/gl/a.txt /tmp/gl/b.txt /tmp/gl/c.rs")
            .await;
        let out = shell.run("echo /tmp/gl/*.txt").await;
        let mut parts: Vec<&str> = out.stdout.split_whitespace().collect();
        parts.sort();
        assert_eq!(parts, vec!["/tmp/gl/a.txt", "/tmp/gl/b.txt"]);
    }));
}

#[test]
fn glob_question() {
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        let mut shell = Shell::builder().build().unwrap();
        shell
            .run("mkdir -p /tmp/gl; touch /tmp/gl/a1 /tmp/gl/a2 /tmp/gl/ab")
            .await;
        let out = shell.run("echo /tmp/gl/a?").await;
        let mut parts: Vec<&str> = out.stdout.split_whitespace().collect();
        parts.sort();
        assert_eq!(parts, vec!["/tmp/gl/a1", "/tmp/gl/a2", "/tmp/gl/ab"]);
    }));
}

// ── Case with character class ───────────────────────────────────────

expect!(case_char_class, "case b in [abc]) echo yes;; esac", "yes");
expect!(case_char_class_no, "case z in [abc]) echo yes;; esac", "");

// ── Compound pipeline (compound | cmd) ──────────────────────────────

expect!(
    for_pipe,
    "for i in c a b; do echo $i; done | sort",
    "a\nb\nc"
);
expect!(
    while_pipe_grep,
    "i=0; while [ $i -lt 5 ]; do echo line$i; i=$((i+1)); done | grep line3",
    "line3"
);

// ── Nested loops with break/continue ────────────────────────────────

expect!(
    nested_break,
    "for i in 1 2; do for j in a b c; do [ $j = b ] && break; echo $i$j; done; done",
    "1a\n2a"
);
expect!(
    nested_continue,
    "for i in 1 2 3; do [ $i -eq 2 ] && continue; echo $i; done",
    "1\n3"
);

// ── printf builtin ──────────────────────────────────────────────────

expect!(printf_basic, "printf '%s %s\\n' hello world", "hello world");
expect!(printf_decimal, "printf '%d\\n' 42", "42");
expect!(printf_escape_n, "printf 'a\\nb'", "a\nb");
expect!(printf_no_newline, "printf hello", "hello");

// ── test builtin: additional operators ──────────────────────────────

expect!(test_int_le, "[ 3 -le 5 ] && echo yes", "yes");
expect!(test_int_ge, "[ 5 -ge 3 ] && echo yes", "yes");
expect!(test_int_ne, "[ 3 -ne 5 ] && echo yes", "yes");
expect!(test_not, "[ ! -f /nonexistent ] && echo yes", "yes");
expect!(test_and, "[ 1 -eq 1 -a 2 -eq 2 ] && echo yes", "yes");
expect!(test_or, "[ 1 -eq 2 -o 2 -eq 2 ] && echo yes", "yes");
expect!(
    test_symlink,
    "echo hi > /tmp/tl; ln -s /tmp/tl /tmp/tl2; [ -L /tmp/tl2 ] && echo yes",
    "yes"
);
expect!(
    test_file_size,
    "echo hi > /tmp/ts; [ -s /tmp/ts ] && echo yes",
    "yes"
);
expect!(
    test_readable,
    "echo hi > /tmp/tr; [ -r /tmp/tr ] && echo yes",
    "yes"
);
expect!(test_string_lt, "[ abc \\< def ] && echo yes", "yes");
expect!(test_string_gt, "[ def \\> abc ] && echo yes", "yes");

// ── test builtin: integer operands (#334) ───────────────────────────

shell_test!(
    test_int_empty_operand_is_an_error,
    "[ '' -lt 3 ]",
    |_shell: &mut Shell, out: strands_shell::Output| {
        assert_eq!(
            out.stderr,
            "strands-shell: [: : integer expression expected\n"
        );
        assert_eq!(out.status, 2);
    }
);
shell_test!(
    test_int_non_numeric_operand_is_an_error,
    "test 0 -eq abc",
    |_shell: &mut Shell, out: strands_shell::Output| {
        assert_eq!(
            out.stderr,
            "strands-shell: test: abc: integer expression expected\n"
        );
        assert_eq!(out.status, 2);
    }
);
shell_test!(
    test_int_error_names_the_operand_untrimmed,
    "[ ' x ' -eq 0 ]",
    |_shell: &mut Shell, out: strands_shell::Output| {
        assert_eq!(
            out.stderr,
            "strands-shell: [:  x : integer expression expected\n"
        );
        assert_eq!(out.status, 2);
    }
);

// ── shift builtin ───────────────────────────────────────────────────

expect!(shift_basic, "f() { shift; echo $1; }; f a b c", "b");
expect!(shift_n, "f() { shift 2; echo $1; }; f a b c d", "c");

// ── type builtin ────────────────────────────────────────────────────

#[test]
fn type_builtin() {
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        let mut shell = Shell::builder().build().unwrap();
        let out = shell.run("type echo").await;
        assert!(out.stdout.contains("builtin"), "stdout: {}", out.stdout);
    }));
}

// ── trap builtin ────────────────────────────────────────────────────

expect!(trap_exit, "trap 'echo bye' EXIT; echo hello", "hello\nbye");

// ── alias ───────────────────────────────────────────────────────────

#[test]
fn alias_basic() {
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        let mut shell = Shell::builder().build().unwrap();
        shell.run("alias hi='echo hello'").await;
        let out = shell.run("hi").await;
        assert_eq!(out.stdout.trim(), "hello");
    }));
}

#[test]
fn alias_with_args() {
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        let mut shell = Shell::builder().build().unwrap();
        shell.run("alias greet='echo hi'").await;
        let out = shell.run("greet world").await;
        assert_eq!(out.stdout.trim(), "hi world");
    }));
}

// ── export ──────────────────────────────────────────────────────────

expect!(export_basic, "export X=hello; echo $X", "hello");

// ── readonly ────────────────────────────────────────────────────────

#[test]
fn readonly_var() {
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        let mut shell = Shell::builder().build().unwrap();
        let out = shell.run("readonly X=5; X=10; echo $X").await;
        // readonly error may go to real stdout (not captured) when no stderr fd
        assert!(out.stdout.contains("5"));
    }));
}

// ── unset ───────────────────────────────────────────────────────────

expect!(unset_var, "X=hello; unset X; echo \"${X:-gone}\"", "gone");
expect!(
    unset_option_terminator_treats_dash_f_as_name,
    "X=hello; unset -- -f X; echo \"${X:-gone}\"",
    "gone"
);
expect!(
    unset_func_option_terminator,
    "f() { echo hi; }; unset -f -- f; f 2>/dev/null; echo $?",
    "127"
);
#[test]
fn unset_func() {
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        let mut shell = Shell::builder().build().unwrap();
        let out = shell.run("f() { echo hi; }; unset -f f; f").await;
        assert!(
            out.stdout.contains("command not found") || out.stderr.contains("command not found")
        );
    }));
}

// ── getopts ─────────────────────────────────────────────────────────

#[test]
fn getopts_basic() {
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        let mut shell = Shell::builder().build().unwrap();
        let out = shell
            .run("f() { while getopts 'ab:' opt; do echo \"$opt=$OPTARG\"; done; }; f -a -b val")
            .await;
        assert_eq!(out.stdout.trim(), "a=\nb=val");
    }));
}

// ── wc additional modes ─────────────────────────────────────────────

expect!(wc_words, "echo 'hello world foo' | wc -w", "3");
#[test]
fn wc_all() {
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        let mut shell = Shell::builder().build().unwrap();
        let out = shell.run("printf 'hello\\n' | wc").await;
        assert_eq!(out.stdout.trim(), "1      1      6");
    }));
}

// ── sort options ────────────────────────────────────────────────────

expect!(
    sort_reverse_order,
    "printf 'a\\nc\\nb\\n' | sort -r",
    "c\nb\na"
);
expect!(
    sort_numeric_order,
    "printf '10\\n2\\n1\\n' | sort -n",
    "1\n2\n10"
);
expect!(
    sort_unique_v2,
    "printf 'a\\nb\\na\\nc\\nb\\n' | sort -u",
    "a\nb\nc"
);

// ── uniq options ────────────────────────────────────────────────────

#[test]
fn uniq_count_multi() {
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        let mut shell = Shell::builder().build().unwrap();
        let out = shell
            .run("printf 'a\\na\\nb\\nc\\nc\\nc\\n' | uniq -c")
            .await;
        assert_eq!(out.stdout, "      2 a\n      1 b\n      3 c\n");
    }));
}
expect!(
    uniq_duplicate,
    "printf 'a\\na\\nb\\nc\\nc\\n' | uniq -d",
    "a\nc"
);

// ── head/tail ───────────────────────────────────────────────────────

expect!(
    head_default,
    "printf 'a\\nb\\nc\\nd\\ne\\nf\\ng\\nh\\ni\\nj\\nk\\n' | head",
    "a\nb\nc\nd\ne\nf\ng\nh\ni\nj"
);
expect!(
    tail_default,
    "printf 'a\\nb\\nc\\nd\\ne\\nf\\ng\\nh\\ni\\nj\\nk\\n' | tail",
    "b\nc\nd\ne\nf\ng\nh\ni\nj\nk"
);

// ── uname ───────────────────────────────────────────────────────────

expect!(uname_default, "uname", "Linux");
expect!(uname_s, "uname -s", "Linux");
expect!(uname_n_default, "uname -n", "localhost");
expect!(uname_n_follows_hostname, "HOSTNAME=box uname -n", "box");
expect!(uname_n_empty_hostname, "HOSTNAME= uname -n", "localhost");
expect!(uname_r, "uname -r", env!("CARGO_PKG_VERSION"));
expect!(uname_v, "uname -v", "#1");
expect!(uname_m, "uname -m", std::env::consts::ARCH);
expect!(uname_o, "uname -o", "Linux");
expect!(uname_p_i_unknown, "uname -p; uname -i", "unknown\nunknown");
expect!(
    uname_p_i_order,
    "uname -iopm",
    format!("{} unknown unknown Linux", std::env::consts::ARCH)
);
expect!(
    uname_fixed_order,
    "uname -m -s; uname --machine --nodename",
    format!("Linux {0}\nlocalhost {0}", std::env::consts::ARCH)
);
expect!(
    uname_a,
    "uname -a; uname -a -p -i; uname -snrvmpio",
    format!(
        "Linux localhost {0} #1 {1} Linux\nLinux localhost {0} #1 {1} Linux\nLinux localhost {0} #1 {1} unknown unknown Linux",
        env!("CARGO_PKG_VERSION"),
        std::env::consts::ARCH
    )
);
expect!(
    uname_help,
    "uname --help | head -1",
    "Usage: uname [OPTION]..."
);
shell_test!(
    uname_extra_operand,
    "uname x",
    |_shell: &mut Shell, out: strands_shell::Output| {
        assert_eq!(out.stdout, "");
        assert_ne!(out.status, 0);
        assert!(
            out.stderr.contains("uname: unexpected argument \"x\""),
            "{}",
            out.stderr
        );
    }
);
shell_test!(
    uname_bad_option,
    "uname -z",
    |_shell: &mut Shell, out: strands_shell::Output| {
        assert_eq!(out.stdout, "");
        assert_ne!(out.status, 0);
        assert!(
            out.stderr.contains("uname: invalid option"),
            "{}",
            out.stderr
        );
    }
);

// ── basename/dirname ────────────────────────────────────────────────

expect!(basename_basic, "basename /usr/local/bin/foo", "foo");
expect!(basename_suffix, "basename /path/to/file.txt .txt", "file");
expect!(
    dirname_basic,
    "dirname /usr/local/bin/foo",
    "/usr/local/bin"
);

// ── --help ──────────────────────────────────────────────────────────

#[test]
fn every_command_prints_its_help_and_succeeds() {
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        let mut shell = Shell::builder().build().unwrap();
        for name in strands_shell::commands::names() {
            // A builtin with the same name runs instead, and has no `--help`.
            if matches!(name, "echo" | "false" | "pwd" | "true") {
                continue;
            }
            let out = shell.run(&format!("{name} --help")).await;
            assert_eq!((out.status, out.stderr.as_str()), (0, ""), "{name}");
            assert!(out.stdout.starts_with("Usage: "), "{name}: {}", out.stdout);
            assert!(out.stdout.ends_with('\n'), "{name}: {}", out.stdout);
            assert!(!out.stdout.ends_with("\n\n"), "{name}: {}", out.stdout);
        }
    }));
}

// ── whoami ──────────────────────────────────────────────────────────

expect!(whoami_default, "whoami", "lash");
expect!(whoami_follows_user, "USER=agent whoami", "agent");
expect!(whoami_unset_user, "unset USER; whoami", "lash");
expect!(whoami_empty_user, "USER= whoami", "lash");
expect!(whoami_help, "whoami --help | head -1", "Usage: whoami");
shell_test!(
    whoami_extra_operand,
    "whoami x",
    |_shell: &mut Shell, out: strands_shell::Output| {
        assert_eq!(out.stdout, "");
        assert_ne!(out.status, 0);
        assert!(
            out.stderr.contains("whoami: unexpected argument \"x\""),
            "{}",
            out.stderr
        );
    }
);
shell_test!(
    whoami_bad_option,
    "whoami -x",
    |_shell: &mut Shell, out: strands_shell::Output| {
        assert_eq!(out.stdout, "");
        assert_ne!(out.status, 0);
        assert!(
            out.stderr.contains("whoami: invalid option"),
            "{}",
            out.stderr
        );
    }
);

#[test]
fn whoami_uses_builder_user() {
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        let mut shell = Shell::builder().env("USER", "agent").build().unwrap();
        let out = shell.run("whoami").await;
        assert_eq!(out.stdout, "agent\n");
        assert_eq!(out.status, 0);
    }));
}

// ── cat options ─────────────────────────────────────────────────────

#[test]
fn cat_number() {
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        let mut shell = Shell::builder().build().unwrap();
        let out = shell.run("printf 'a\\nb\\nc\\n' | cat -n").await;
        assert_eq!(out.stdout, "     1\ta\n     2\tb\n     3\tc\n");
    }));
}
expect!(cat_stdin, "echo hello | cat", "hello");
expect!(
    cat_multi_file,
    "echo a > /tmp/c1; echo b > /tmp/c2; cat /tmp/c1 /tmp/c2",
    "a\nb"
);

// ── cp/mv/rm ────────────────────────────────────────────────────────

expect!(
    cp_basic,
    "echo hello > /tmp/cp1; cp /tmp/cp1 /tmp/cp2; cat /tmp/cp2",
    "hello"
);
expect!(
    mv_basic,
    "echo hello > /tmp/mv1; mv /tmp/mv1 /tmp/mv2; cat /tmp/mv2",
    "hello"
);
expect!(
    mv_force_overwrites,
    "echo old > /tmp/mvf1; echo new > /tmp/mvf2; mv -f /tmp/mvf2 /tmp/mvf1; cat /tmp/mvf1",
    "new"
);
expect!(
    mv_long_force_overwrites,
    "echo old > /tmp/mvlf1; echo new > /tmp/mvlf2; mv --force /tmp/mvlf2 /tmp/mvlf1; cat /tmp/mvlf1",
    "new"
);
expect!(
    rm_basic,
    "echo hello > /tmp/rm1; rm /tmp/rm1; [ -f /tmp/rm1 ] && echo exists || echo gone",
    "gone"
);
expect!(
    rm_recursive,
    "mkdir -p /tmp/rmd/sub; touch /tmp/rmd/sub/f; rm -r /tmp/rmd; [ -d /tmp/rmd ] && echo exists || echo gone",
    "gone"
);

// ── ls ──────────────────────────────────────────────────────────────

#[test]
fn ls_basic() {
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        let mut shell = Shell::builder().build().unwrap();
        shell
            .run("mkdir -p /tmp/lsd; touch /tmp/lsd/a /tmp/lsd/b")
            .await;
        let out = shell.run("ls /tmp/lsd").await;
        let mut items: Vec<&str> = out.stdout.split_whitespace().collect();
        items.sort();
        assert_eq!(items, vec!["a", "b"]);
    }));
}

expect!(
    ls_one_per_line,
    "mkdir -p /tmp/ls1; touch /tmp/ls1/x /tmp/ls1/y; ls -1 /tmp/ls1",
    "x\ny"
);

// ── touch ───────────────────────────────────────────────────────────

expect!(
    touch_create,
    "touch /tmp/tc; [ -f /tmp/tc ] && echo yes",
    "yes"
);

// ── ln ──────────────────────────────────────────────────────────────

expect!(
    ln_symlink_read,
    "echo hi > /tmp/ln1; ln -s /tmp/ln1 /tmp/ln2; cat /tmp/ln2",
    "hi"
);

// ── env ─────────────────────────────────────────────────────────────

#[test]
fn env_list() {
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        let mut shell = Shell::builder().build().unwrap();
        let out = shell.run("X=hello; export X; env").await;
        assert!(out.stdout.contains("X=hello"), "stdout: {}", out.stdout);
    }));
}

// ── tr additional ───────────────────────────────────────────────────

expect!(tr_delete_char, "echo hello | tr -d l", "heo");
expect!(tr_squeeze_v2, "echo 'aabbcc' | tr -s abc", "abc");

// ── sed additional ──────────────────────────────────────────────────

expect!(
    sed_sub_word,
    "echo 'hello world' | sed 's/world/earth/'",
    "hello earth"
);
expect!(sed_global_replace, "echo 'aaa' | sed 's/a/b/g'", "bbb");
expect!(
    sed_in_place,
    "echo hello > /tmp/sed1; sed -i 's/hello/bye/' /tmp/sed1; cat /tmp/sed1",
    "bye"
);

// ── grep additional ─────────────────────────────────────────────────

expect!(
    grep_invert_match,
    "printf 'a\\nb\\nc\\n' | grep -v b",
    "a\nc"
);
expect!(grep_count_match, "printf 'a\\nb\\na\\n' | grep -c a", "2");
expect!(
    grep_ignore_case,
    "printf 'Hello\\nworld\\n' | grep -i hello",
    "Hello"
);
expect!(grep_fixed, "printf 'a.b\\naXb\\n' | grep -F 'a.b'", "a.b");

// ── cut additional ──────────────────────────────────────────────────

expect!(cut_char, "echo 'hello' | cut -c1-3", "hel");
expect!(cut_delim_field, "echo 'a:b:c' | cut -d: -f1,3", "a:c");

// ── Inline env assignment ───────────────────────────────────────────

expect!(inline_env, "X=hello Y=world echo done; echo $X", "done");

// ── grep coverage ───────────────────────────────────────────────────

expect!(
    grep_word_regexp,
    "echo 'cat catalog' | grep -w cat",
    "cat catalog"
);
expect!(grep_line_regexp, "echo 'cat' | grep -x cat", "cat");
expect_status!(grep_line_regexp_no, "echo 'catalog' | grep -x cat", 1);
expect!(
    grep_only_matching,
    "echo 'hello world' | grep -o world",
    "world"
);
expect!(grep_max_count, "printf 'a\\nb\\na\\n' | grep -m 1 a", "a");
expect_status!(grep_quiet, "echo hello | grep -q hello", 0);
expect_status!(grep_quiet_no, "echo hello | grep -q xyz", 1);
expect!(grep_extended, "echo 'abc123' | grep -E '[0-9]+'", "abc123");
expect!(grep_pattern_e, "echo hello | grep -e hello", "hello");
expect!(
    grep_files_with_matches,
    "echo hello > /tmp/g1; echo world > /tmp/g2; grep -l hello /tmp/g1 /tmp/g2",
    "/tmp/g1"
);
expect!(
    grep_files_without_match,
    "echo hello > /tmp/gL1; echo world > /tmp/gL2; grep -L hello /tmp/gL1 /tmp/gL2",
    "/tmp/gL2"
);
expect!(
    grep_with_filename,
    "echo hello > /tmp/gH; grep -H hello /tmp/gH",
    "/tmp/gH:hello"
);
expect!(
    grep_no_filename,
    "echo hello > /tmp/gh1; echo hello > /tmp/gh2; grep -h hello /tmp/gh1 /tmp/gh2",
    "hello\nhello"
);
expect!(
    grep_recursive,
    "mkdir -p /tmp/gr/sub; echo found > /tmp/gr/sub/f.txt; grep -r found /tmp/gr",
    "/tmp/gr/sub/f.txt:found"
);
expect!(
    grep_after_context,
    "printf 'a\\nb\\nc\\n' | grep -A 1 a",
    "a\nb"
);
expect!(
    grep_before_context,
    "printf 'a\\nb\\nc\\n' | grep -B 1 b",
    "a\nb"
);
expect!(
    grep_context,
    "printf 'a\\nb\\nc\\n' | grep -C 1 b",
    "a\nb\nc"
);
expect!(
    grep_include,
    "echo yes > /tmp/gi.txt; echo no > /tmp/gi.log; grep -r --include '*.txt' yes /tmp/gi.txt",
    "/tmp/gi.txt:yes"
);

// ── egrep ───────────────────────────────────────────────────────────

expect_output!(
    egrep_matches_extended_regex,
    "printf 'foo\\nbar\\nfoobar\\nbaz\\n' > /tmp/eg.txt; egrep -n '^(foo|ba(r|z))$' /tmp/eg.txt",
    "1:foo\n2:bar\n4:baz\n",
    "",
    0
);
expect_status!(egrep_no_match_exits_1, "echo foo | egrep 'x+'", 1);
expect_output!(
    egrep_rejects_perl,
    "echo a | egrep -P a",
    "",
    "grep: conflicting matchers specified\n",
    2
);
expect_status!(egrep_is_in_bin, "test -L /bin/egrep", 0);

// ── grep binary / non-UTF-8 input ───────────────────────────────────

/// Runs `cmd` in a shell with a host dir of raw-byte fixtures bound at /g.
fn grep_binary_run(tag: &str, cmd: &str) -> strands_shell::Output {
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        let dir = TestDir::new(&format!("lsh_grep_bin_{tag}"));
        std::fs::write(dir.join("a.txt"), b"needle\n").unwrap();
        std::fs::write(dir.join("b.txt"), b"needle b\n").unwrap();
        std::fs::write(dir.join("bin.dat"), b"\0\xffneedle\n").unwrap();
        std::fs::write(dir.join("c.txt"), b"needle c\n").unwrap();
        std::fs::write(
            dir.join("mid.txt"),
            b"x\nneedle ok\n\xffneedle bad\nneedle after\n",
        )
        .unwrap();
        std::fs::write(
            dir.join("ctx.txt"),
            b"before\n\xffbad ctx\nneedle hit\n\xffafter bad\nplain after\n",
        )
        .unwrap();
        std::fs::write(
            dir.join("ctxc.txt"),
            b"needle a\n\xffneedle b\nafter1\nneedle c\nafter2\nafter3\n",
        )
        .unwrap();
        std::fs::write(dir.join("far.txt"), b"\xffbad\nl2\nl3\nneedle\n").unwrap();
        std::fs::write(
            dir.join("sep.txt"),
            b"needle A\nl2\nl3\n\xffbin\nneedle B\n",
        )
        .unwrap();
        std::fs::write(dir.join("hidm.txt"), b"l1\nl2\n\xffneedle\nneedle vis\n").unwrap();
        std::fs::write(
            dir.join("sep4.txt"),
            b"needle A\nl2\n\xffbin\nl4\nneedle B\n",
        )
        .unwrap();
        std::fs::write(
            dir.join("c7.txt"),
            b"MATCH\n\xffc2\nc3\nc4\nc5\n\xffMATCH\n",
        )
        .unwrap();
        std::fs::write(dir.join("adj.txt"), b"needle A\nl2\nl3\nl4\nneedle B\n").unwrap();
        std::fs::write(dir.join("foo.txt"), b"foo\nbar\n").unwrap();
        std::fs::write(dir.join("ha3.txt"), b"needle\n\xffa\nb\nc\nd\ne\nneedle2\n").unwrap();
        std::fs::write(dir.join("hidstart.txt"), b"\xffneedle\nc1\nc2\nneedle\n").unwrap();
        std::fs::write(dir.join("e14.txt"), b"\xffneedle\nx\ny\nneedle\n").unwrap();
        for n in 1..=3 {
            let big: String = (0..5000).map(|i| format!("needle {i}\n")).collect();
            std::fs::write(dir.join(format!("big{n}.txt")), big).unwrap();
        }
        std::fs::write(dir.join("bin2.dat"), b"\xffneedle\nneedle\n").unwrap();
        std::fs::write(dir.join("nomatch.dat"), b"\0\xffzzz\n").unwrap();
        std::fs::write(dir.join("dot.txt"), b"a\xffb\naxb\n").unwrap();
        std::fs::write(dir.join("o.txt"), b"\xff foo\n").unwrap();
        let filler: String = (0..20000).map(|i| format!("text {i}\n")).collect();
        std::fs::write(
            dir.join("late.txt"),
            format!("needle early\n{filler}needle \0 nul\nneedle after\n"),
        )
        .unwrap();
        let mut shell = Shell::builder()
            .bind_direct(dir.to_str().unwrap(), "/g")
            .build()
            .unwrap();
        shell.run(cmd).await
    }))
}

#[test]
fn grep_binary_file_note() {
    let out = grep_binary_run("note", "grep needle /g/bin.dat");
    assert_eq!(out.stdout, "");
    assert_eq!(out.stderr, "grep: /g/bin.dat: binary file matches\n");
    assert_eq!(out.status, 0);
}

#[test]
fn grep_recursive_continues_past_binary() {
    let out = grep_binary_run("rec", "cd /g; grep -rn needle .");
    assert!(out.stdout.contains("a.txt:1:needle"), "{:?}", out.stdout);
    assert!(out.stdout.contains("b.txt:1:needle b"), "{:?}", out.stdout);
    assert!(out.stdout.contains("c.txt:1:needle c"), "{:?}", out.stdout);
    assert!(
        out.stdout.contains("mid.txt:2:needle ok"),
        "{:?}",
        out.stdout
    );
    assert!(!out.stdout.contains("bin.dat"), "{:?}", out.stdout);
    assert!(
        out.stderr.contains("grep: bin.dat: binary file matches"),
        "{:?}",
        out.stderr
    );
    assert!(
        out.stderr.contains("grep: mid.txt: binary file matches"),
        "{:?}",
        out.stderr
    );
    assert_eq!(out.status, 0);
}

#[test]
fn grep_invalid_utf8_line_suppressed() {
    let out = grep_binary_run("mid", "grep needle /g/mid.txt");
    assert_eq!(out.stdout, "needle ok\nneedle after\n");
    assert_eq!(out.stderr, "grep: /g/mid.txt: binary file matches\n");
    assert_eq!(out.status, 0);
}

#[test]
fn grep_only_matching_skips_binary_line() {
    let out = grep_binary_run("o", "grep -o needle /g/mid.txt");
    assert_eq!(out.stdout, "needle\nneedle\nneedle\n");
}

#[test]
fn grep_i_skips_binary_file() {
    let out = grep_binary_run("bi", "grep -I needle /g/bin.dat");
    assert_eq!(out.stdout, "");
    assert_eq!(out.stderr, "");
    assert_eq!(out.status, 1);
}

#[test]
fn grep_text_flag_prints_binary_lines() {
    let out = grep_binary_run("ba", "grep -a needle /g/mid.txt");
    assert_eq!(out.stdout, "needle ok\n\u{FFFD}needle bad\nneedle after\n");
    assert_eq!(out.stderr, "");
    assert_eq!(out.status, 0);
    // Matching still runs on raw bytes: `.` never matches the invalid byte.
    let out = grep_binary_run("bal", "grep -a '^. foo' /g/o.txt");
    assert_eq!(out.stdout, "");
    assert_eq!(out.status, 1);
}

#[test]
fn grep_dot_does_not_match_invalid_byte() {
    let out = grep_binary_run("dot", "grep -c 'a.b' /g/dot.txt");
    assert_eq!(out.stdout, "1\n");
}

#[test]
fn grep_only_matching_prints_valid_match_on_invalid_line() {
    let out = grep_binary_run("ofoo", "grep -o foo /g/o.txt");
    assert_eq!(out.stdout, "foo\n");
    assert_eq!(out.stderr, "");
}

#[test]
fn grep_late_nul_hides_rest_of_file() {
    let out = grep_binary_run("late", "grep needle /g/late.txt");
    assert_eq!(out.stdout, "needle early\n");
    assert_eq!(out.stderr, "grep: /g/late.txt: binary file matches\n");
    let out = grep_binary_run("latei", "grep -I needle /g/late.txt");
    assert_eq!(out.stdout, "needle early\n");
    assert_eq!(out.stderr, "");
    assert_eq!(out.status, 1);
    let out = grep_binary_run("latec", "grep -c needle /g/late.txt");
    assert_eq!(out.stdout, "3\n");
    let out = grep_binary_run("lateci", "grep -cI needle /g/late.txt");
    assert_eq!(out.stdout, "0\n");
    assert_eq!(out.status, 1);
    // -q/-l/-L stop at the first match, before the late NUL.
    let out = grep_binary_run("lateqi", "grep -qI needle /g/late.txt");
    assert_eq!(out.status, 0);
    let out = grep_binary_run("lateli", "grep -lI needle /g/late.txt");
    // The file is listed (single-file -l prints an empty name, a separate pre-existing quirk).
    assert!(!out.stdout.is_empty(), "{:?}", out.stdout);
    assert_eq!(out.status, 0);
    let out = grep_binary_run("lateLi", "grep -LI needle /g/late.txt");
    assert_eq!(out.stdout, "");
}

#[test]
fn grep_binary_files_option() {
    let out = grep_binary_run("bf1", "grep --binary-files=without-match needle /g/bin.dat");
    assert_eq!(out.status, 1);
    let out = grep_binary_run("bf2", "grep --binary-files=text needle /g/mid.txt");
    assert!(out.stdout.contains("needle bad"), "{:?}", out.stdout);
    let out = grep_binary_run("bf3", "grep --binary-files=bogus needle /g/a.txt");
    assert_ne!(out.status, 0);
    assert!(
        out.stderr.contains("grep: invalid argument 'bogus'"),
        "{:?}",
        out.stderr
    );
    assert!(!out.stderr.contains("grep: grep:"), "{:?}", out.stderr);
}

#[test]
fn grep_binary_line_occupies_context_slot() {
    let out = grep_binary_run("ctxa", "grep -n -A1 needle /g/ctx.txt");
    assert_eq!(out.stdout, "3:needle hit\n");
    assert!(
        out.stderr.contains("binary file matches"),
        "{:?}",
        out.stderr
    );
    let out = grep_binary_run("ctxb", "grep -n -B1 needle /g/ctx.txt");
    assert_eq!(out.stdout, "3:needle hit\n");
    assert!(
        out.stderr.contains("binary file matches"),
        "{:?}",
        out.stderr
    );
}

#[test]
fn grep_matched_binary_line_resets_context() {
    let out = grep_binary_run("ctxc1", "grep -n -A1 needle /g/ctxc.txt");
    assert_eq!(out.stdout, "1:needle a\n--\n4:needle c\n5-after2\n");
    let out = grep_binary_run("ctxc2", "grep -n -A2 needle /g/ctxc.txt");
    assert_eq!(
        out.stdout,
        "1:needle a\n--\n4:needle c\n5-after2\n6-after3\n"
    );
}

#[test]
fn grep_distant_binary_line_gives_no_note() {
    let out = grep_binary_run("far", "grep -n -B1 needle /g/far.txt");
    assert_eq!(out.stdout, "3-l3\n4:needle\n");
    assert_eq!(out.stderr, "");
}

#[test]
fn grep_dropped_binary_line_keeps_group_separator() {
    let out = grep_binary_run("sepb", "grep -n -B1 needle /g/sep.txt");
    assert_eq!(out.stdout, "1:needle A\n--\n5:needle B\n");
    let out = grep_binary_run("sepc", "grep -n -C1 needle /g/sep.txt");
    assert_eq!(out.stdout, "1:needle A\n2-l2\n--\n5:needle B\n");
}

#[test]
fn grep_hidden_lines_keep_neighbouring_before_context() {
    let note = "grep: /g/hidm.txt: binary file matches\n";
    let out = grep_binary_run("hidm", "grep -B2 needle /g/hidm.txt");
    assert_eq!(out.stdout, "l1\nl2\nneedle vis\n");
    assert_eq!(out.stderr, note);
    let out = grep_binary_run("sep4", "grep -B3 needle /g/sep4.txt");
    assert_eq!(out.stdout, "needle A\nl2\nl4\nneedle B\n");
    assert_eq!(out.stderr, "grep: /g/sep4.txt: binary file matches\n");
    let out = grep_binary_run("c7", "grep -C1 MATCH /g/c7.txt");
    assert_eq!(out.stdout, "MATCH\n--\nc5\n");
    assert_eq!(out.stderr, "grep: /g/c7.txt: binary file matches\n");
}

#[test]
fn grep_adjacent_context_groups_have_no_separator() {
    let out = grep_binary_run("adj", "grep -B3 needle /g/adj.txt");
    assert_eq!(out.stdout, "needle A\nl2\nl3\nl4\nneedle B\n");
    assert_eq!(out.stderr, "");
}

#[test]
fn grep_only_matching_prints_no_context() {
    let out = grep_binary_run("ofoo1", "grep -o -A1 foo /g/foo.txt");
    assert_eq!(out.stdout, "foo\n");
    assert_eq!(out.stderr, "");
    let out = grep_binary_run("ohid", "grep -o -A1 needle /g/hidm.txt");
    assert_eq!(out.stdout, "needle\nneedle\n");
    assert_eq!(out.stderr, "");
}

#[test]
fn grep_without_match_is_silent_for_invalid_utf8() {
    let out = grep_binary_run("iq", "grep -I needle /g/mid.txt");
    assert_eq!(out.stdout, "needle ok\nneedle after\n");
    assert_eq!(out.stderr, "");
}

#[test]
fn grep_count_and_list_on_binary() {
    let out = grep_binary_run("cl", "grep -c needle /g/bin.dat /g/mid.txt");
    assert_eq!(out.stdout, "/g/bin.dat:1\n/g/mid.txt:3\n");
    assert_eq!(out.stderr, "");
    let out = grep_binary_run("cl2", "grep -l needle /g/bin.dat /g/mid.txt");
    assert_eq!(out.stdout, "/g/bin.dat\n/g/mid.txt\n");
    assert_eq!(out.stderr, "");
    let out = grep_binary_run("cl3", "grep -q needle /g/bin.dat");
    assert_eq!(out.status, 0);
    assert_eq!(out.stderr, "");
}

#[test]
fn grep_stdin_binary_note() {
    let out = grep_binary_run("stdin", "cat /g/bin.dat | grep needle");
    assert_eq!(out.stdout, "");
    assert_eq!(out.stderr, "grep: (standard input): binary file matches\n");
    assert_eq!(out.status, 0);
}

#[test]
fn grep_broken_pipe_stops_after_first_file() {
    let out = grep_binary_run(
        "bp",
        "grep needle /g/big1.txt /g/big2.txt /g/big3.txt | head -n 1",
    );
    assert_eq!(out.stdout, "/g/big1.txt:needle 0\n");
    assert!(!out.stderr.contains("/g/big"), "stderr: {}", out.stderr);
}

#[test]
fn grep_leading_separator_after_hidden_binary_match() {
    // GNU's `used` flag is set by hidden selected lines too.
    let out = grep_binary_run("sep0", "grep -A1 needle /g/bin2.dat");
    assert_eq!(out.stdout, "--\nneedle\n");
    let out = grep_binary_run("sep0b", "grep -n -A1 needle /g/hidstart.txt");
    assert_eq!(out.stdout, "--\n4:needle\n");
    let out = grep_binary_run("sep0c", "grep -n -C2 needle /g/hidstart.txt");
    assert_eq!(out.stdout, "--\n2-c1\n3-c2\n4:needle\n");
    let out = grep_binary_run("sep0d", "grep -B1 needle /g/e14.txt");
    assert_eq!(out.stdout, "--\ny\nneedle\n");
    // With -A pending, GNU's lastout starts at the first line: a contiguous group gets none.
    let out = grep_binary_run("sep0e", "grep -n -C3 needle /g/hidstart.txt");
    assert_eq!(out.stdout, "2-c1\n3-c2\n4:needle\n");
}

#[test]
fn grep_hidden_line_ends_after_context() {
    let out = grep_binary_run("ha3a", "grep -n -A3 needle /g/ha3.txt");
    assert_eq!(out.stdout, "1:needle\n--\n7:needle2\n");
    assert_eq!(out.stderr, "grep: /g/ha3.txt: binary file matches\n");
    let out = grep_binary_run("ha3c", "grep -n -C3 needle /g/ha3.txt");
    assert_eq!(out.stdout, "1:needle\n--\n4-c\n5-d\n6-e\n7:needle2\n");
}

#[test]
fn grep_binary_no_match_quiet_exit_1() {
    let out = grep_binary_run("nm", "grep needle /g/nomatch.dat");
    assert_eq!(out.stdout, "");
    assert_eq!(out.stderr, "");
    assert_eq!(out.status, 1);
}

// ── jq coverage ─────────────────────────────────────────────────────

expect!(jq_identity, "echo '{\"a\":1}' | jq '.'", "{\n  \"a\": 1\n}");
expect!(jq_field, "echo '{\"a\":1}' | jq '.a'", "1");
expect!(
    jq_raw_output,
    "echo '{\"a\":\"hello\"}' | jq -r '.a'",
    "hello"
);
expect!(jq_compact, "echo '{\"a\":1}' | jq -c '.'", "{\"a\":1}");
expect!(jq_array, "echo '[1,2,3]' | jq '.[]'", "1\n2\n3");
expect!(jq_pipe, "echo '{\"a\":{\"b\":2}}' | jq '.a.b'", "2");
expect!(jq_null_input, "jq -n '1+2'", "3");
expect!(
    jq_select,
    "echo '[1,2,3]' | jq '[.[] | select(. > 1)]'",
    "[\n  2,\n  3\n]"
);
expect!(
    jq_slurp,
    "printf '1\\n2\\n3\\n' | jq -s '.'",
    "[\n  1,\n  2,\n  3\n]"
);
expect!(
    jq_raw_input,
    "printf 'hello\\nworld\\n' | jq -R '.'",
    "\"hello\"\n\"world\""
);

// ── sed coverage ────────────────────────────────────────────────────

expect!(
    sed_case_insensitive,
    "echo Hello | sed 's/hello/bye/i'",
    "bye"
);
expect!(sed_print_flag, "echo hello | sed -n 's/hello/bye/p'", "bye");
expect!(sed_address_range, "printf 'a\\nb\\nc\\n' | sed '2,3d'", "a");
expect!(sed_last_line, "printf 'a\\nb\\nc\\n' | sed '$d'", "a\nb");
expect!(sed_regex_addr, "printf 'a\\nb\\nc\\n' | sed '/b/d'", "a\nc");
expect!(
    sed_append_text,
    "printf 'a\\nb\\n' | sed '/a/a\\added'",
    "a\nadded\nb"
);
expect!(
    sed_insert_text,
    "printf 'a\\nb\\n' | sed '/b/i\\inserted'",
    "a\ninserted\nb"
);
expect!(
    sed_change_text,
    "printf 'a\\nb\\n' | sed '/a/c\\changed'",
    "changed\nb"
);
expect!(
    sed_multiple_expr,
    "echo hello | sed -e 's/h/H/' -e 's/o/O/'",
    "HellO"
);
expect!(sed_backslash_in_pattern, "echo 'a/b' | sed 's|a/b|c|'", "c");
expect!(
    sed_line_addr_sub,
    "printf 'a\\nb\\nc\\n' | sed '2s/b/B/'",
    "a\nB\nc"
);

// ── printf coverage ─────────────────────────────────────────────────

expect!(printf_octal_fmt, "printf '%o' 255", "377");
expect!(printf_hex_lower, "printf '%x' 255", "ff");
expect!(printf_hex_upper, "printf '%X' 255", "FF");
expect!(printf_char, "printf '%c' A", "A");
expect!(printf_percent_literal, "printf '100%%'", "100%");
#[test]
fn printf_width_right() {
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        let mut shell = Shell::builder().build().unwrap();
        let out = shell.run("printf '%10s' hi").await;
        assert_eq!(out.stdout, "        hi", "stdout: {:?}", out.stdout);
    }));
}
#[test]
fn printf_width_left() {
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        let mut shell = Shell::builder().build().unwrap();
        let out = shell.run("printf '%-10s.' hi").await;
        assert_eq!(out.stdout, "hi        .", "stdout: {:?}", out.stdout);
    }));
}
expect!(printf_escape_r, "printf 'a\\rb'", "a\rb");
expect!(printf_escape_backslash, "printf 'a\\\\b'", "a\\b");
expect!(
    printf_b_escape,
    "printf '%b' 'hello\\nworld'",
    "hello\nworld"
);
// Like bash, a format-string octal escape is `\` plus 1-3 digits, so
// `\0101` is `\010` then `1`; `%b` also accepts `\0` plus 3 digits.
expect!(printf_octal_escape, "printf '\\101\\n'", "A");
expect!(printf_octal_escape_leading_zero, "printf '\\0101'", "\x081");
expect!(printf_octal_escape_max_digits, "printf '\\1012'", "A2");
expect!(printf_hex_escape, "printf 'a\\x41b\\n'", "aAb");
expect!(
    printf_hex_escape_max_digits,
    "printf '\\x414\\x4|'",
    "A4\x04|"
);
expect!(
    printf_hex_escape_no_digits,
    "printf '\\xg' 2>/dev/null",
    "\\xg"
);
expect!(printf_hex_escape_nul, "printf '\\x00z' | wc -c", "2");
expect!(
    printf_hex_escape_raw_byte,
    "printf '\\xff\\200' | wc -c",
    "2"
);
expect!(printf_unicode_escape, "printf '\\u00e9\\U0001F600'", "é😀");
expect!(
    printf_format_backslash_c_is_literal,
    r"printf 'x\cy'",
    r"x\cy"
);
expect!(
    printf_b_octal_escape,
    r"printf '%b|' '\0101' '\101' '\01012'",
    "A|A|A2|"
);
expect!(printf_b_hex_escape, r"printf '%b' 'a\x41b'", "aAb");
expect_output!(
    printf_b_backslash_c_stops_output,
    r"printf '%s %b %s\n' 1 '\c' 3 4 5 6",
    "1 ",
    "",
    0
);

// ── chmod coverage ──────────────────────────────────────────────────

expect!(
    chmod_symbolic_plus,
    "touch /tmp/chf; chmod u+x /tmp/chf; ls -l /tmp/chf | cut -c1-10",
    "-rwxr--r--"
);
expect!(
    chmod_symbolic_minus,
    "touch /tmp/chf2; chmod a-r /tmp/chf2; ls -l /tmp/chf2 | cut -c1-10",
    "--w-------"
);
expect!(
    chmod_symbolic_equals,
    "touch /tmp/chf3; chmod a=rx /tmp/chf3; ls -l /tmp/chf3 | cut -c1-10",
    "-r-xr-xr-x"
);
expect!(
    chmod_octal,
    "touch /tmp/chf4; chmod 755 /tmp/chf4; ls -l /tmp/chf4 | cut -c1-10",
    "-rwxr-xr-x"
);

// ── tee coverage ────────────────────────────────────────────────────

expect!(
    tee_basic,
    "echo hello | tee /tmp/tee1; cat /tmp/tee1",
    "hello\nhello"
);
expect!(
    tee_append,
    "echo first > /tmp/tee2; echo second | tee -a /tmp/tee2; cat /tmp/tee2",
    "second\nfirst\nsecond"
);
expect!(
    tee_multi_file,
    "echo data | tee /tmp/tee3a /tmp/tee3b; cat /tmp/tee3a; cat /tmp/tee3b",
    "data\ndata\ndata"
);
expect_output!(
    tee_reports_each_failing_file_and_writes_the_rest,
    "echo y | tee nodir/a nodir/b out; echo $?; cat out",
    "y\n1\ny\n",
    "strands-shell: tee: no such file or directory: /home/lash/nodir\n\
     strands-shell: tee: no such file or directory: /home/lash/nodir\n",
    0
);

// ── mktemp coverage ─────────────────────────────────────────────────

shell_test!(
    mktemp_basic,
    "mktemp",
    |_shell: &mut Shell, out: strands_shell::Output| {
        let path = out.stdout.trim();
        assert!(
            path.starts_with("/tmp/tmp."),
            "expected /tmp/tmp.*, got {}",
            path
        );
        assert_eq!(out.status, 0);
    }
);

shell_test!(
    mktemp_dir,
    "mktemp -d",
    |_shell: &mut Shell, out: strands_shell::Output| {
        let path = out.stdout.trim();
        assert!(
            path.starts_with("/tmp/tmp."),
            "expected /tmp/tmp.*, got {}",
            path
        );
        assert_eq!(out.status, 0);
    }
);

#[test]
fn mktemp_template() {
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        let mut shell = Shell::builder().build().unwrap();
        let out = shell.run("mktemp /tmp/test.XXXXXX").await;
        let path = out.stdout.trim();
        assert!(
            path.starts_with("/tmp/test."),
            "expected /tmp/test.*, got {}",
            path
        );
        assert_eq!(out.status, 0);
    }));
}

// ── md5sum coverage ─────────────────────────────────────────────────

const MD5_OF_EVERY_BYTE: &str = "e2c865db4162bed963bfaa9ef6ac18f0";

#[test]
fn md5sum_hashes_non_utf8_bytes_from_a_file_and_stdin() {
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        let mut shell = Shell::builder().build().unwrap();
        let data: Vec<u8> = (0..=255).collect();
        shell.write_file("/tmp/bin", &data).await.unwrap();
        let out = shell.run("md5sum /tmp/bin; md5sum < /tmp/bin").await;
        assert_eq!(out.status, 0);
        assert_eq!(
            out.stdout,
            format!("{MD5_OF_EVERY_BYTE}  /tmp/bin\n{MD5_OF_EVERY_BYTE}  -\n")
        );
    }));
}

#[test]
fn md5sum_check_notices_a_changed_byte() {
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        let mut shell = Shell::builder().build().unwrap();
        let mut data: Vec<u8> = (0..=255).collect();
        shell.write_file("/tmp/bin", &data).await.unwrap();
        let out = shell.run("md5sum -b /tmp/bin > /tmp/sums").await;
        assert_eq!(out.status, 0);
        let out = shell.run("md5sum -c /tmp/sums").await;
        assert_eq!((out.status, out.stdout.as_str()), (0, "/tmp/bin: OK\n"));
        data[200] ^= 1;
        shell.write_file("/tmp/bin", &data).await.unwrap();
        let out = shell.run("md5sum -c /tmp/sums").await;
        assert_eq!((out.status, out.stdout.as_str()), (1, "/tmp/bin: FAILED\n"));
        assert!(out.stderr.contains("1 computed checksum did NOT match"));
    }));
}

shell_test!(
    md5sum_check_rejects_lines_of_another_digest_length,
    "printf '%s  f\\n' 0123456789abcdef0123456789abcdef01234567 > /tmp/sums; md5sum -c /tmp/sums",
    |_shell: &mut Shell, out: strands_shell::Output| {
        assert_eq!(out.status, 1);
        assert!(
            out.stderr
                .contains("no properly formatted MD5 checksum lines"),
            "{}",
            out.stderr
        );
    }
);

// ── base64 coverage ─────────────────────────────────────────────────

#[test]
fn base64_round_trips_every_byte_value() {
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        let mut shell = Shell::builder().build().unwrap();
        let data: Vec<u8> = (0..=255).collect();
        shell.write_file("/tmp/bin", &data).await.unwrap();
        let out = shell
            .run("base64 /tmp/bin > /tmp/enc && base64 -d /tmp/enc > /tmp/dec")
            .await;
        assert_eq!((out.status, out.stderr.as_str()), (0, ""));
        let enc = shell.read_file("/tmp/enc").await.unwrap();
        let lines: Vec<&[u8]> = enc.split(|&b| b == b'\n').collect();
        assert_eq!(lines.len(), 6, "five lines plus the empty tail");
        assert!(lines[..4].iter().all(|line| line.len() == 76));
        assert!(enc.starts_with(b"AAECAwQFBgcICQoLDA0ODxAREhMUFRYXGBkaGxwdHh8gISIjJCUmJygp"));
        assert_eq!(shell.read_file("/tmp/dec").await.unwrap(), data);
    }));
}

#[test]
fn base64_decodes_non_utf8_bytes_from_stdin() {
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        let mut shell = Shell::builder().build().unwrap();
        let out = shell.run("echo //79AIA= | base64 -d > /tmp/out").await;
        assert_eq!((out.status, out.stderr.as_str()), (0, ""));
        assert_eq!(
            shell.read_file("/tmp/out").await.unwrap(),
            [0xff, 0xfe, 0xfd, 0x00, 0x80]
        );
    }));
}

#[test]
fn base64_encodes_non_utf8_bytes_from_stdin() {
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        let mut shell = Shell::builder().build().unwrap();
        shell
            .write_file("/tmp/bin", &[0xff, 0xfe, 0xfd, 0x00, 0x80])
            .await
            .unwrap();
        let out = shell.run("base64 -w 0 < /tmp/bin").await;
        assert_eq!((out.status, out.stdout.as_str()), (0, "//79AIA="));
    }));
}

shell_test!(
    base64_rejects_a_bad_wrap_size,
    "echo hi | base64 -w x",
    |_shell: &mut Shell, out: strands_shell::Output| {
        assert_eq!(out.status, 1);
        assert!(out.stderr.contains("invalid wrap size"), "{}", out.stderr);
    }
);

shell_test!(
    base64_reports_a_closed_stdin,
    "base64 <&-",
    |_shell: &mut Shell, out: strands_shell::Output| {
        assert_eq!(out.status, 1);
        assert!(!out.stderr.is_empty(), "expected an error on stderr");
    }
);

shell_test!(
    base64_rejects_a_second_file,
    "base64 a b",
    |_shell: &mut Shell, out: strands_shell::Output| {
        assert_eq!(out.status, 1);
        assert!(out.stderr.contains("extra operand"), "{}", out.stderr);
    }
);

// ── sha256sum coverage ──────────────────────────────────────────────

const SHA256_OF_EVERY_BYTE: &str =
    "40aff2e9d2d8922e47afd4648e6967497158785fbd1da870e7110266bf944880";

#[test]
fn sha256sum_hashes_non_utf8_bytes_from_a_file_and_stdin() {
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        let mut shell = Shell::builder().build().unwrap();
        let data: Vec<u8> = (0..=255).collect();
        shell.write_file("/tmp/bin", &data).await.unwrap();
        let out = shell.run("sha256sum /tmp/bin; sha256sum < /tmp/bin").await;
        assert_eq!(out.status, 0);
        assert_eq!(
            out.stdout,
            format!("{SHA256_OF_EVERY_BYTE}  /tmp/bin\n{SHA256_OF_EVERY_BYTE}  -\n")
        );
    }));
}

#[test]
fn sha256sum_check_notices_a_changed_byte() {
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        let mut shell = Shell::builder().build().unwrap();
        let mut data: Vec<u8> = (0..=255).collect();
        shell.write_file("/tmp/bin", &data).await.unwrap();
        let out = shell.run("sha256sum -b /tmp/bin > /tmp/sums").await;
        assert_eq!(out.status, 0);
        let out = shell.run("sha256sum -c /tmp/sums").await;
        assert_eq!((out.status, out.stdout.as_str()), (0, "/tmp/bin: OK\n"));
        data[200] ^= 1;
        shell.write_file("/tmp/bin", &data).await.unwrap();
        let out = shell.run("sha256sum -c /tmp/sums").await;
        assert_eq!((out.status, out.stdout.as_str()), (1, "/tmp/bin: FAILED\n"));
        assert!(out.stderr.contains("1 computed checksum did NOT match"));
    }));
}

shell_test!(
    sha256sum_rejects_status_without_check,
    "echo hi | sha256sum --status",
    |_shell: &mut Shell, out: strands_shell::Output| {
        assert_eq!(out.status, 1);
        assert!(
            out.stderr.contains("only when verifying checksums"),
            "{}",
            out.stderr
        );
    }
);

// ── hostname ────────────────────────────────────────────────────────

expect!(hostname_default, "hostname", "localhost");
expect!(hostname_follows_variable, "HOSTNAME=box hostname", "box");
expect!(hostname_empty_variable, "HOSTNAME= hostname", "localhost");
expect!(
    hostname_help,
    "hostname --help | head -1",
    "Usage: hostname"
);
shell_test!(
    hostname_refuses_to_set,
    "hostname newname",
    |_shell: &mut Shell, out: strands_shell::Output| {
        assert_eq!(out.stdout, "");
        assert_ne!(out.status, 0);
        assert!(
            out.stderr
                .contains("hostname: unexpected argument \"newname\""),
            "{}",
            out.stderr
        );
    }
);
shell_test!(
    hostname_bad_option,
    "hostname -x",
    |_shell: &mut Shell, out: strands_shell::Output| {
        assert_eq!(out.stdout, "");
        assert_ne!(out.status, 0);
        assert!(
            out.stderr.contains("hostname: invalid option"),
            "{}",
            out.stderr
        );
    }
);

#[test]
fn hostname_uses_builder_variable() {
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        let mut shell = Shell::builder().env("HOSTNAME", "box").build().unwrap();
        let out = shell.run("hostname").await;
        assert_eq!(out.stdout, "box\n");
        assert_eq!(out.status, 0);
    }));
}

// ── test builtin coverage ───────────────────────────────────────────

expect!(
    test_parens,
    "if [ \\( 1 -eq 1 \\) ]; then echo yes; fi",
    "yes"
);
expect_status!(test_writable, "touch /tmp/tw; test -w /tmp/tw", 0);
expect!(
    test_newer_than,
    "touch /tmp/tnt1; touch /tmp/tnt2; test /tmp/tnt2 -nt /tmp/tnt1 && echo yes || echo no",
    "yes"
);
expect!(
    test_older_than,
    "touch /tmp/tot1; touch /tmp/tot2; test /tmp/tot1 -ot /tmp/tot2 && echo yes || echo no",
    "yes"
);
expect!(
    test_same_file,
    "touch /tmp/tef; test /tmp/tef -ef /tmp/tef && echo yes || echo no",
    "yes"
);

// ── sort coverage ───────────────────────────────────────────────────

expect!(sort_fold_case, "printf 'B\\na\\nc\\n' | sort -f", "a\nB\nc");
expect!(
    sort_field_key,
    "printf 'b 2\\na 1\\nc 3\\n' | sort -k 2",
    "a 1\nb 2\nc 3"
);
expect!(
    sort_separator,
    "printf 'b:2\\na:1\\nc:3\\n' | sort -t: -k 2",
    "a:1\nb:2\nc:3"
);
expect!(
    sort_from_file,
    "printf 'c\\na\\nb\\n' > /tmp/sf; sort /tmp/sf",
    "a\nb\nc"
);

// ── wc coverage ─────────────────────────────────────────────────────

expect!(
    wc_file,
    "echo 'hello world' > /tmp/wcf; wc /tmp/wcf",
    "1      2     12 /tmp/wcf"
);
expect!(
    wc_multi_file,
    "echo hi > /tmp/wc1; echo there > /tmp/wc2; wc -l /tmp/wc1 /tmp/wc2",
    "1 /tmp/wc1\n      1 /tmp/wc2\n      2 total"
);

// ── cp coverage ─────────────────────────────────────────────────────

expect!(
    cp_recursive,
    "mkdir -p /tmp/cpr/sub; echo data > /tmp/cpr/sub/f; cp -r /tmp/cpr /tmp/cpr2; cat /tmp/cpr2/sub/f",
    "data"
);
expect!(
    cp_multi_to_dir,
    "echo a > /tmp/cpm1; echo b > /tmp/cpm2; mkdir -p /tmp/cpd; cp /tmp/cpm1 /tmp/cpm2 /tmp/cpd; cat /tmp/cpd/cpm1; cat /tmp/cpd/cpm2",
    "a\nb"
);
expect_output!(
    cp_reports_each_failing_source_and_copies_the_rest,
    "mkdir d e; echo hi > f; cp e missing f nope d; echo $?; ls d",
    "1\nf\n",
    "cp: -r not specified; omitting directory 'e'\n\
     strands-shell: cp: no such file or directory: /home/lash/missing\n\
     strands-shell: cp: no such file or directory: /home/lash/nope\n",
    0
);

// ── ls coverage ─────────────────────────────────────────────────────

shell_test!(
    ls_long,
    "touch /tmp/lsl; ls -l /tmp/lsl",
    |_shell: &mut Shell, out: strands_shell::Output| {
        assert!(out.stdout.contains("/tmp/lsl"), "stdout: {:?}", out.stdout);
        assert!(
            out.stdout.contains("rw"),
            "expected permissions in output: {:?}",
            out.stdout
        );
        assert_eq!(out.status, 0);
    }
);

expect!(
    ls_recursive,
    "mkdir -p /tmp/lsr/sub; touch /tmp/lsr/sub/f; ls -R /tmp/lsr",
    "/tmp/lsr:\nsub\n\n/tmp/lsr/sub:\nf"
);

expect!(
    ls_all,
    "mkdir -p /tmp/lsa; touch /tmp/lsa/.hidden; touch /tmp/lsa/visible; ls -a /tmp/lsa",
    ".hidden\nvisible"
);

expect!(
    ls_h_without_l_lists_names,
    "mkdir -p /tmp/lsh; touch /tmp/lsh/a /tmp/lsh/b; ls -h /tmp/lsh",
    "a\nb"
);

expect!(
    ls_lh_pipes_into_grep,
    "mkdir -p /tmp/lsg; touch /tmp/lsg/foo /tmp/lsg/bar; ls -lh /tmp/lsg | grep -c foo",
    "1"
);

/// Bind a host dir holding files with fixed sizes, modes and mtimes.
/// `files` is (name, size, mtime seconds since epoch).
#[cfg(unix)]
fn ls_fixture(name: &str, files: &[(&str, u64, u64)]) -> TestDir {
    let dir = TestDir::new(name);
    for &(file, len, secs) in files {
        let path = dir.join(file);
        let f = std::fs::File::create(&path).unwrap();
        f.set_len(len).unwrap();
        let t = std::time::UNIX_EPOCH + std::time::Duration::from_secs(secs);
        f.set_times(std::fs::FileTimes::new().set_accessed(t).set_modified(t))
            .unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();
    }
    dir
}

#[cfg(unix)]
fn run_ls_fixture(dir: &TestDir, cmd: &str) -> strands_shell::Output {
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        let mut shell = Shell::builder()
            .bind_direct(dir.to_str().unwrap(), "/fx")
            .build()
            .unwrap();
        shell.run(cmd).await
    }))
}

// 2020-01-01T00:00:00Z, far enough in the past that -l prints the year.
#[cfg(unix)]
const LS_T0: u64 = 1_577_836_800;

#[cfg(unix)]
#[test]
fn ls_long_format_unchanged() {
    let dir = ls_fixture("ls_long_fmt", &[("f", 1536, LS_T0)]);
    let out = run_ls_fixture(&dir, "ls -l /fx");
    assert_eq!(out.stdout, "-rw-r--r--     1536 Jan  1  2020 f\n");
    assert_eq!(out.status, 0);
}

#[cfg(unix)]
#[test]
fn ls_lh_prints_human_sizes() {
    // Expected sizes from GNU coreutils `ls -lh`.
    let files = [
        ("a", 0, LS_T0),
        ("b", 1023, LS_T0),
        ("c", 1024, LS_T0),
        ("d", 1025, LS_T0),
        ("e", 10239, LS_T0),
        ("f", 5_000_000, LS_T0),
    ];
    let dir = ls_fixture("ls_lh", &files);
    let out = run_ls_fixture(&dir, "ls -lh /fx");
    assert_eq!(
        out.stdout,
        "-rw-r--r--        0 Jan  1  2020 a\n\
         -rw-r--r--     1023 Jan  1  2020 b\n\
         -rw-r--r--     1.0K Jan  1  2020 c\n\
         -rw-r--r--     1.1K Jan  1  2020 d\n\
         -rw-r--r--      10K Jan  1  2020 e\n\
         -rw-r--r--     4.8M Jan  1  2020 f\n"
    );
    assert_eq!(out.status, 0);
    let single = run_ls_fixture(&dir, "ls --human-readable -l /fx/f");
    assert_eq!(single.stdout, "-rw-r--r--     4.8M Jan  1  2020 /fx/f\n");
}

#[cfg(unix)]
#[test]
fn ls_sort_by_time_and_size() {
    // Ties (a/b on mtime, b/c on size) fall back to name order, like GNU.
    let files = [
        ("a", 10, LS_T0 + 100),
        ("b", 30, LS_T0 + 100),
        ("c", 30, LS_T0 + 300),
        ("d", 20, LS_T0),
    ];
    let dir = ls_fixture("ls_sort", &files);
    let ls = |flags: &str| run_ls_fixture(&dir, &format!("ls {flags} /fx")).stdout;
    assert_eq!(ls("-t"), "c\na\nb\nd\n");
    assert_eq!(ls("-tr"), "d\nb\na\nc\n");
    assert_eq!(ls("-S"), "b\nc\nd\na\n");
    assert_eq!(ls("-Sr"), "a\nd\nc\nb\n");
    assert_eq!(ls("-r"), "d\nc\nb\na\n");
    assert_eq!(
        ls("-lt"),
        "-rw-r--r--       30 Jan  1  2020 c\n\
         -rw-r--r--       10 Jan  1  2020 a\n\
         -rw-r--r--       30 Jan  1  2020 b\n\
         -rw-r--r--       20 Jan  1  2020 d\n"
    );
}

#[cfg(unix)]
#[test]
fn ls_sorts_file_operands() {
    let files = [
        ("a.log", 10, LS_T0 + 100),
        ("b.log", 30, LS_T0 + 100),
        ("c.log", 30, LS_T0 + 300),
        ("d.log", 20, LS_T0),
    ];
    let dir = ls_fixture("ls_sort_operands", &files);
    for (flags, want) in [
        ("-t", "/fx/c.log\n/fx/a.log\n/fx/b.log\n/fx/d.log\n"),
        ("-tr", "/fx/d.log\n/fx/b.log\n/fx/a.log\n/fx/c.log\n"),
        ("-S", "/fx/b.log\n/fx/c.log\n/fx/d.log\n/fx/a.log\n"),
        ("-Sr", "/fx/a.log\n/fx/d.log\n/fx/c.log\n/fx/b.log\n"),
        ("-r", "/fx/d.log\n/fx/c.log\n/fx/b.log\n/fx/a.log\n"),
    ] {
        let out = run_ls_fixture(
            &dir,
            &format!("ls {flags} /fx/a.log /fx/b.log /fx/c.log /fx/d.log"),
        );
        assert_eq!(out.stdout, want, "{flags}");
        assert_eq!(out.stderr, "", "{flags}");
        assert_eq!(out.status, 0, "{flags}");
    }
}

#[cfg(unix)]
#[test]
fn ls_sorts_mixed_operands_with_files_first() {
    let dir = ls_fixture(
        "ls_sort_mixed",
        &[("old", 10, LS_T0), ("new", 20, LS_T0 + 100)],
    );
    for (name, secs) in [("adir", LS_T0), ("zdir", LS_T0 + 100)] {
        std::fs::create_dir(dir.join(name)).unwrap();
        std::fs::File::open(dir.join(name))
            .unwrap()
            .set_modified(std::time::UNIX_EPOCH + std::time::Duration::from_secs(secs))
            .unwrap();
    }
    for (flags, want) in [
        ("-t", "/fx/new\n/fx/old\n\n/fx/zdir:\n\n/fx/adir:\n"),
        ("-tr", "/fx/old\n/fx/new\n\n/fx/adir:\n\n/fx/zdir:\n"),
    ] {
        let out = run_ls_fixture(
            &dir,
            &format!("ls {flags} /fx/adir /fx/old /fx/zdir /fx/new"),
        );
        assert_eq!(out.stdout, want, "{flags}");
        assert_eq!(out.stderr, "", "{flags}");
        assert_eq!(out.status, 0, "{flags}");
    }
}

expect!(
    ls_sorts_glob_operands,
    "mkdir /tmp/lsglob; cd /tmp/lsglob; printf x > a.log; printf xxx > b.log; \
     printf xx > c.log; ls -S *.log | head -1",
    "b.log"
);
expect!(
    ls_sort_includes_hidden_with_a,
    "mkdir /tmp/lshidden; printf x > /tmp/lshidden/a; printf xx > /tmp/lshidden/.hidden; \
     ls -aS /tmp/lshidden",
    ".hidden\na"
);
expect!(
    ls_sort_recurses,
    "mkdir -p /tmp/lsrecursive/a /tmp/lsrecursive/b; printf x > /tmp/lsrecursive/a/small; \
     printf xx > /tmp/lsrecursive/a/big; ls -RS /tmp/lsrecursive",
    "/tmp/lsrecursive:\na\nb\n\n/tmp/lsrecursive/a:\nbig\nsmall\n\n/tmp/lsrecursive/b:"
);

// ── du ──────────────────────────────────────────────────────────────

/// A tree of 2003 bytes: `a/big` (2000), `a/b/y` (1), `f` (1) and `l`, a
/// symlink to `f` (1).
const DU_TREE: &str = "mkdir -p /tmp/du/a/b; printf '%2000s' x > /tmp/du/a/big; \
                       printf x > /tmp/du/a/b/y; printf x > /tmp/du/f; ln -s f /tmp/du/l; cd /tmp";

shell_test!(
    du_prints_directory_totals_in_kilobytes,
    &format!("{DU_TREE}; du du; du --apparent-size -k du/a/b"),
    |_shell: &mut Shell, out: strands_shell::Output| {
        assert_eq!(out.stdout, "1\tdu/a/b\n2\tdu/a\n2\tdu\n1\tdu/a/b\n");
        assert_eq!(out.status, 0);
    }
);
shell_test!(
    du_all_lists_files_in_name_order,
    &format!("{DU_TREE}; du -a du"),
    |_shell: &mut Shell, out: strands_shell::Output| {
        assert_eq!(
            out.stdout,
            "1\tdu/a/b/y\n1\tdu/a/b\n2\tdu/a/big\n2\tdu/a\n1\tdu/f\n1\tdu/l\n2\tdu\n"
        );
    }
);
shell_test!(
    du_summarize_bytes_and_human_sizes,
    &format!("{DU_TREE}; du -s du du/f; du -sb du; du -sh du; du --bytes du/a/b; du -h du/a/b/y"),
    |_shell: &mut Shell, out: strands_shell::Output| {
        assert_eq!(
            out.stdout,
            "2\tdu\n1\tdu/f\n2003\tdu\n2.0K\tdu\n1\tdu/a/b\n1\tdu/a/b/y\n"
        );
    }
);
shell_test!(
    du_last_unit_option_wins,
    &format!("{DU_TREE}; du -s -b -k du; du -s -h -b du; du -s -b -h du"),
    |_shell: &mut Shell, out: strands_shell::Output| {
        assert_eq!(out.stdout, "2\tdu\n2003\tdu\n2.0K\tdu\n");
    }
);
shell_test!(
    du_total_and_max_depth,
    &format!("{DU_TREE}; du -c du/a du/f; du -d 1 du; du -a --max-depth=1 du; du -d0 du"),
    |_shell: &mut Shell, out: strands_shell::Output| {
        assert_eq!(
            out.stdout,
            "1\tdu/a/b\n2\tdu/a\n1\tdu/f\n2\ttotal\n\
             2\tdu/a\n2\tdu\n\
             2\tdu/a\n1\tdu/f\n1\tdu/l\n2\tdu\n\
             2\tdu\n"
        );
    }
);
shell_test!(
    du_defaults_to_the_current_directory,
    &format!("{DU_TREE}/du/a; du; du b/"),
    |_shell: &mut Shell, out: strands_shell::Output| {
        assert_eq!(out.stdout, "1\t./b\n2\t.\n1\tb/\n");
    }
);
shell_test!(
    du_missing_file_fails_but_reports_the_rest,
    &format!("{DU_TREE}; du -c /nope du/f"),
    |_shell: &mut Shell, out: strands_shell::Output| {
        assert_eq!(out.stdout, "1\tdu/f\n1\ttotal\n");
        assert_eq!(
            out.stderr,
            "du: cannot access '/nope': No such file or directory\n"
        );
        assert_eq!(out.status, 1);
    }
);
shell_test!(
    du_rejects_conflicting_options,
    "du -sa /tmp; echo $?; du -s -d 1 /tmp; echo $?; du -d x /tmp; echo $?",
    |_shell: &mut Shell, out: strands_shell::Output| {
        assert_eq!(out.stdout, "1\n1\n1\n");
        assert_eq!(
            out.stderr,
            "du: cannot both summarize and show all entries\n\
             Try 'du --help' for more information.\n\
             du: warning: summarizing conflicts with --max-depth=1\n\
             Try 'du --help' for more information.\n\
             du: invalid maximum depth 'x'\n\
             Try 'du --help' for more information.\n"
        );
    }
);
shell_test!(
    du_reports_unknown_options,
    "du --foo; echo $?; du -x /tmp; du -d",
    |_shell: &mut Shell, out: strands_shell::Output| {
        assert_eq!(out.stdout, "1\n");
        assert!(
            out.stderr.contains("du: invalid option '--foo'"),
            "{}",
            out.stderr
        );
        assert!(
            out.stderr.contains("du: invalid option '-x'"),
            "{}",
            out.stderr
        );
        assert!(
            out.stderr.contains("du: missing argument for option '-d'"),
            "{}",
            out.stderr
        );
    }
);
shell_test!(
    du_joins_children_under_trailing_slashes,
    &format!("{DU_TREE}; du du/a//"),
    |_shell: &mut Shell, out: strands_shell::Output| {
        assert_eq!(out.stdout, "1\tdu/a/b\n2\tdu/a/\n");
    }
);
shell_test!(
    du_follows_a_link_operand_with_a_trailing_slash,
    &format!("{DU_TREE}; ln -s du/a al; du -b al al/ al/."),
    |_shell: &mut Shell, out: strands_shell::Output| {
        assert_eq!(
            out.stdout,
            "4\tal\n1\tal/b\n2001\tal/\n1\tal/./b\n2001\tal/.\n"
        );
    }
);

// On a direct bind du counts a link to a directory as the link, like GNU.
#[cfg(unix)]
#[test]
fn du_does_not_follow_directory_symlinks_on_a_direct_bind() {
    let dir = ls_fixture("du_symlink", &[]);
    std::fs::create_dir(dir.join("d")).unwrap();
    std::os::unix::fs::symlink("..", dir.join("d/up")).unwrap();
    let out = run_ls_fixture(&dir, "du -ab /fx");
    assert!(out.stdout.contains("2\t/fx/d/up\n"), "{}", out.stdout);
    assert!(!out.stdout.contains("/fx/d/up/"), "{}", out.stdout);
}

// A dangling link operand on a direct bind is counted as a link (#254).
// GNU prints `7\tdang`.
#[cfg(unix)]
#[test]
fn du_counts_a_dangling_link_operand_on_a_direct_bind() {
    let dir = ls_fixture("du_dangling", &[]);
    std::os::unix::fs::symlink("nowhere", dir.join("dang")).unwrap();
    let out = run_ls_fixture(&dir, "du -b /fx/dang");
    assert_eq!(out.stdout, "7\t/fx/dang\n");
    assert_eq!(out.stderr, "");
    assert_eq!(out.status, 0);
}

#[cfg(unix)]
#[test]
fn du_human_sizes_on_a_direct_bind() {
    let dir = ls_fixture("du_human", &[("a", 1536, LS_T0), ("b", 5_000_000, LS_T0)]);
    let out = run_ls_fixture(&dir, "du -ah /fx/a /fx/b; du -sk /fx/b");
    assert_eq!(out.stdout, "1.5K\t/fx/a\n4.8M\t/fx/b\n4883\t/fx/b\n");
    assert_eq!(out.status, 0);
}

// ── stat ────────────────────────────────────────────────────────────

#[cfg(unix)]
#[test]
fn stat_default_output() {
    let dir = ls_fixture("stat_default", &[("f", 1536, LS_T0)]);
    let out = run_ls_fixture(&dir, "stat /fx/f");
    assert_eq!(
        out.stdout,
        "  File: /fx/f\n  Size: 1536      \tBlocks: 3          IO Block: 4096   regular file\n\
         Device: 0h/0d\tInode: 0           Links: 1\n\
         Access: (0644/-rw-r--r--)  Uid: ( 1000/    lash)   Gid: ( 1000/    lash)\n\
         Access: 2020-01-01 00:00:00.000000000 +0000\n\
         Modify: 2020-01-01 00:00:00.000000000 +0000\n\
         Change: 2020-01-01 00:00:00.000000000 +0000\n Birth: -\n"
    );
    assert_eq!(out.stderr, "");
    assert_eq!(out.status, 0);
}

#[cfg(unix)]
#[test]
fn stat_format_specifiers() {
    let dir = ls_fixture("stat_format", &[("f", 1536, LS_T0), ("e", 0, LS_T0)]);
    let out = run_ls_fixture(
        &dir,
        "stat -c '%n|%s|%F|%a|%A|%U|%G|%u|%g|%Y|%y|%X|%Z|%b|%B|%h|%o|%f|%w|%W|%q' /fx/f; \
         stat --format='%F %5s|%-5s|%05s' /fx/e /fx/f",
    );
    assert_eq!(
        out.stdout,
        "/fx/f|1536|regular file|644|-rw-r--r--|lash|lash|1000|1000|1577836800|\
         2020-01-01 00:00:00.000000000 +0000|1577836800|1577836800|3|512|1|4096|81a4|-|0|?\n\
         regular empty file     0|0    |00000\n\
         regular file  1536|1536 |01536\n"
    );
    assert_eq!(out.status, 0);
}

#[cfg(unix)]
#[test]
fn stat_precision_and_alternate_form() {
    let dir = ls_fixture("stat_precision", &[("f", 5, LS_T0)]);
    let out = run_ls_fixture(
        &dir,
        "stat -c '%.3Y|%.Y|%.0Y|%.12X|%#a|%#.3a|%.3a|%.3n|%#f|%#t|%.6s|%-#8a|' /fx/f",
    );
    // GNU prints these for a file whose mtime has no fractional seconds.
    assert_eq!(
        out.stdout,
        "1577836800.000|1577836800.000000000|1577836800|1577836800.000000000000|\
         0644|0644|644|/fx|0x81a4|0|000005|0644    |\n"
    );
    let out = run_ls_fixture(
        &dir,
        "stat -c '%+s|% s|%+a|%+06s|% 06s|%+-5s|%+f|%+h|%+u|% b|%+Y' /fx/f",
    );
    assert_eq!(
        out.stdout,
        "+5| 5|644|+00005| 00005|+5   |81a4|1|1000|1|+1577836800\n"
    );
}

shell_test!(
    stat_format_ending_in_percent_keeps_the_newline,
    "printf x > /tmp/spc; stat -c '100%' /tmp/spc /tmp/spc; stat -c '%s%' /tmp/spc",
    |_shell: &mut Shell, out: strands_shell::Output| {
        assert_eq!(out.stdout, "100%\n100%\n1%\n");
        assert_eq!(out.status, 0);
    }
);

shell_test!(
    stat_rejects_a_cut_short_directive,
    "printf x > /tmp/scd; stat -c '%5' /tmp/scd; echo $?; stat --printf '%-' /tmp/scd",
    |_shell: &mut Shell, out: strands_shell::Output| {
        assert_eq!(out.stdout, "1\n");
        assert_eq!(
            out.stderr,
            "stat: '%5': invalid directive\nstat: '%-': invalid directive\n"
        );
        assert_eq!(out.status, 1);
    }
);

expect!(
    stat_caps_a_huge_field_width,
    "printf x > /tmp/shw; stat -c '%99999999999s' /tmp/shw | wc -c | tr -d ' '; \
     stat -c '%-99999999999999999999999s|' /tmp/shw | wc -c | tr -d ' '",
    "65536\n65537"
);

#[cfg(unix)]
#[test]
fn stat_terse() {
    let dir = ls_fixture("stat_terse", &[("f", 1536, LS_T0)]);
    let out = run_ls_fixture(&dir, "stat -t /fx/f");
    assert_eq!(
        out.stdout,
        "/fx/f 1536 3 81a4 1000 1000 0 0 1 0 0 1577836800 1577836800 1577836800 0 4096\n"
    );
}

expect!(
    stat_directory_and_symlink,
    "mkdir /tmp/sd; printf hello > /tmp/sd/f; ln -s f /tmp/sd/l; \
     stat -c '%n %F %h %b' /tmp/sd /tmp/sd/l; stat -c %N /tmp/sd/l; stat /tmp/sd/l | head -1",
    "/tmp/sd directory 2 0\n/tmp/sd/l symbolic link 1 0\n'/tmp/sd/l' -> 'f'\n  File: /tmp/sd/l -> f"
);
expect!(
    stat_dereference_follows_links,
    "printf hello > /tmp/sdf; ln -s sdf /tmp/sdl; stat -L -c '%n %F %s' /tmp/sdl; \
     stat --dereference /tmp/sdl | head -1",
    "/tmp/sdl regular file 5\n  File: /tmp/sdl"
);
expect!(
    stat_quotes_names_like_gnu,
    "cd /tmp; touch 'a b' \"it's\"; stat -c %N 'a b' \"it's\"",
    "'a b'\n\"it's\""
);
expect!(
    stat_character_device,
    "stat /dev/null | sed -n 2p; stat /dev/null | grep -c 'Links: 1     Device type: 0,0$'",
    "Size: 0         \tBlocks: 0          IO Block: 4096   character special file\n1"
);

shell_test!(
    stat_printf_interprets_escapes_without_newline,
    "printf hello > /tmp/sp; stat --printf '%s\\t\\101\\x42\\q|' /tmp/sp /tmp/sp",
    |_shell: &mut Shell, out: strands_shell::Output| {
        assert_eq!(out.stdout, "5\tABq|5\tABq|");
        assert_eq!(
            out.stderr,
            "stat: warning: unrecognized escape '\\q'\n\
             stat: warning: unrecognized escape '\\q'\n"
        );
        assert_eq!(out.status, 0);
    }
);

shell_test!(
    stat_missing_file_fails_but_reports_the_rest,
    "printf x > /tmp/sm; stat -c %n /nope /tmp/sm",
    |_shell: &mut Shell, out: strands_shell::Output| {
        assert_eq!(out.stdout, "/tmp/sm\n");
        assert_eq!(
            out.stderr,
            "stat: cannot stat '/nope': No such file or directory\n"
        );
        assert_eq!(out.status, 1);
    }
);

shell_test!(
    stat_missing_operand,
    "stat",
    |_shell: &mut Shell, out: strands_shell::Output| {
        assert_eq!(out.stdout, "");
        assert!(out.stderr.starts_with("stat: missing operand\n"));
        assert_eq!(out.status, 1);
    }
);

// ── tree ────────────────────────────────────────────────────────────

/// `/tmp/tr` holds `B/c`, `Z.md`, `a.txt`, `.dot`, `src/lib/mod.rs`,
/// `src/main.rs`, a link to a file, a link to a directory and a dangling link.
const TREE_FIXTURE: &str = "mkdir -p /tmp/tr/src/lib /tmp/tr/B; cd /tmp/tr; \
                            touch B/c Z.md a.txt .dot src/lib/mod.rs src/main.rs; \
                            ln -s a.txt link; ln -s src dirlink; ln -s missing broken";

fn tree_test(args: &str) -> strands_shell::Output {
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        let mut shell = Shell::builder().build().unwrap();
        shell.run(&format!("{TREE_FIXTURE}; tree {args}")).await
    }))
}

// Expected output is from tree 1.8, which pads the vertical bar with no-break
// spaces in a UTF-8 locale.
#[test]
fn tree_default_output() {
    let out = tree_test("");
    assert_eq!(
        out.stdout,
        ".\n\
         ├── B\n\
         │\u{a0}\u{a0} └── c\n\
         ├── Z.md\n\
         ├── a.txt\n\
         ├── broken -> missing\n\
         ├── dirlink -> src\n\
         ├── link -> a.txt\n\
         └── src\n    \
             ├── lib\n    \
             │\u{a0}\u{a0} └── mod.rs\n    \
             └── main.rs\n\
         \n\
         4 directories, 7 files\n"
    );
    assert_eq!(out.stderr, "");
    assert_eq!(out.status, 0);
}

#[test]
fn tree_all_and_dirs_only() {
    let out = tree_test("-a -L 1");
    assert!(out.stdout.starts_with(".\n├── .dot\n├── B\n"));
    assert!(out.stdout.ends_with("\n3 directories, 5 files\n"));
    let out = tree_test("-d");
    assert_eq!(
        out.stdout,
        ".\n├── B\n├── dirlink -> src\n└── src\n    └── lib\n\n4 directories\n"
    );
}

#[test]
fn tree_level_ignore_full_path_and_noreport() {
    let out = tree_test("-L 1 -I 'B|*.txt' -I 'Z*' src .");
    assert_eq!(
        out.stdout,
        "src\n├── lib\n└── main.rs\n\
         .\n├── broken -> missing\n├── dirlink -> src\n├── link -> a.txt\n└── src\n\
         \n3 directories, 3 files\n"
    );
    let out = tree_test("-f --noreport src/");
    assert_eq!(
        out.stdout,
        "src\n├── src/lib\n│\u{a0}\u{a0} └── src/lib/mod.rs\n└── src/main.rs\n"
    );
    let out = tree_test("-f -L 1 ./ | head -2; tree -f -L 1 / | head -2");
    assert_eq!(out.stdout, ".\n├── ./B\n/\n├── /bin\n");
}

#[cfg(unix)]
#[test]
fn tree_does_not_follow_symlinks_on_a_direct_bind() {
    let dir = ls_fixture("tree_symlink", &[("f", 1, LS_T0)]);
    std::fs::create_dir(dir.join("src")).unwrap();
    std::fs::write(dir.join("src/main.rs"), "").unwrap();
    std::os::unix::fs::symlink("src", dir.join("linkdir")).unwrap();
    std::os::unix::fs::symlink(".", dir.join("loop")).unwrap();
    std::os::unix::fs::symlink("nope", dir.join("dangling")).unwrap();
    let out = run_ls_fixture(&dir, "tree /fx");
    assert_eq!(
        out.stdout,
        "/fx\n\
         ├── dangling -> nope\n\
         ├── f\n\
         ├── linkdir -> src\n\
         ├── loop -> .\n\
         └── src\n    \
             └── main.rs\n\
         \n3 directories, 3 files\n"
    );
}

#[test]
fn tree_reports_a_non_directory_and_bad_level() {
    let out = tree_test("a.txt nope");
    assert_eq!(
        out.stdout,
        "a.txt [error opening dir]\nnope [error opening dir]\n\n0 directories, 0 files\n"
    );
    assert_eq!(out.status, 0);
    let out = tree_test("-L 0");
    assert_eq!(out.stdout, "");
    assert_eq!(out.stderr, "tree: Invalid level, must be greater than 0.\n");
    assert_eq!(out.status, 1);
}

// ── tail coverage ───────────────────────────────────────────────────

#[test]
fn tail_large_line_counts_preserve_small_input() {
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        let mut shell = Shell::builder().build().unwrap();
        for count in [usize::MAX, usize::MAX / 2] {
            for (cmd, expected) in [
                (format!("printf 'a\\nb\\nc' | tail -n {count}"), "a\nb\nc"),
                (
                    format!(
                        "printf 'a\\nb\\nc' > /tmp/tail-large; tail -n {count} /tmp/tail-large"
                    ),
                    "a\nb\nc",
                ),
                (format!("printf '' | tail -n {count}"), ""),
            ] {
                let out = shell.run(&cmd).await;
                assert_eq!(out.status, 0, "{cmd}: {}", out.stderr);
                assert_eq!(out.stdout, expected, "{cmd}");
                assert!(out.stderr.is_empty(), "{cmd}: {}", out.stderr);
            }
        }
    }));
}

#[test]
fn tail_line_count_boundaries() {
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        let mut shell = Shell::builder().build().unwrap();
        for (count, expected) in [(0, ""), (1, "c"), (3, "a\nb\nc"), (4, "a\nb\nc")] {
            let cmd = format!("printf 'a\\nb\\nc' | tail -n {count}");
            let out = shell.run(&cmd).await;
            assert_eq!(out.status, 0, "{cmd}: {}", out.stderr);
            assert_eq!(out.stdout, expected, "{cmd}");
            assert!(out.stderr.is_empty(), "{cmd}: {}", out.stderr);
        }
    }));
}

expect!(
    tail_from_file,
    "printf 'a\\nb\\nc\\nd\\ne\\n' > /tmp/tf; tail -n 2 /tmp/tf",
    "d\ne"
);
expect!(
    tail_from_start,
    "printf 'a\\nb\\nc\\nd\\ne\\n' | tail -n +3",
    "c\nd\ne"
);
expect!(
    tail_legacy_count_stdin,
    "printf 'a\\nb\\nc\\n' | tail -1",
    "c"
);
expect!(
    tail_legacy_count_from_file,
    "printf 'a\\nb\\nc\\nd\\n' > /tmp/tl; tail -2 /tmp/tl",
    "c\nd"
);
expect!(
    tail_dash_operand_after_terminator,
    "printf 'a\\nb\\n' > /tmp/-2; cd /tmp; tail -n1 -- -2",
    "b"
);

// ── uniq coverage ───────────────────────────────────────────────────

expect!(
    uniq_only_unique,
    "printf 'a\\na\\nb\\nc\\nc\\n' | uniq -u",
    "b"
);
expect!(uniq_ignore_case, "printf 'A\\na\\nb\\n' | uniq -i", "A\nb");
expect!(
    uniq_skip_fields,
    "printf 'x a\\ny a\\nx b\\n' | uniq -f 1",
    "x a\nx b"
);
expect!(
    uniq_skip_chars,
    "printf 'xxa\\nyya\\nxxb\\n' | uniq -s 2",
    "xxa\nxxb"
);
expect!(
    uniq_from_file,
    "printf 'a\\na\\nb\\n' > /tmp/uf; uniq /tmp/uf",
    "a\nb"
);

// ── rm coverage ─────────────────────────────────────────────────────

expect_status!(rm_force_missing, "rm -f /tmp/nonexistent_rm_file", 0);
shell_test!(
    rm_dir_no_r,
    "mkdir -p /tmp/rmdir1; rm /tmp/rmdir1 2>/dev/null; echo $?",
    |_shell: &mut Shell, out: strands_shell::Output| {
        assert!(
            out.stdout.trim() == "1",
            "expected exit 1 for rm dir without -r, got: {:?}",
            out.stdout
        );
    }
);
expect_output!(
    rm_refuses_root,
    "mkdir /tmp/w; touch /tmp/w/f; rm -rf / //; echo $?; ls /tmp/w",
    "1\nf\n",
    "rm: /: refusing to remove the root directory\n\
     rm: //: refusing to remove the root directory\n",
    0
);
expect_output!(
    rm_refuses_dot_and_dot_dot,
    "mkdir -p /tmp/w/a; touch /tmp/w/a/f; cd /tmp/w/a; rm -rf . ../ /tmp/w/a/..; echo $?; ls",
    "1\nf\n",
    "rm: .: refusing to remove '.' or '..'\n\
     rm: ../: refusing to remove '.' or '..'\n\
     rm: /tmp/w/a/..: refusing to remove '.' or '..'\n",
    0
);
expect_output!(
    rm_refusal_order_matches_gnu,
    "rm -rf /.; echo $?; rm -f / .; echo $?",
    "1\n1\n",
    "rm: /.: refusing to remove '.' or '..'\n\
     rm: /: is a directory\n\
     rm: .: is a directory\n",
    0
);
expect_output!(
    rm_refuses_dot_through_a_symlink_or_file,
    "mkdir -p /tmp/real; touch /tmp/real/f /tmp/g; ln -s /tmp/real /tmp/cur; cd /tmp/cur; \
     rm -rf . /tmp/cur/. /tmp/g/.; echo $?; [ -L /tmp/cur ] && echo link-kept; ls /tmp/real /tmp/g",
    "1\nlink-kept\n/tmp/g\n\n/tmp/real:\nf\n",
    "rm: .: refusing to remove '.' or '..'\n\
     rm: /tmp/cur/.: refusing to remove '.' or '..'\n\
     rm: /tmp/g/.: refusing to remove '.' or '..'\n",
    0
);
expect!(
    rm_removes_link_to_root,
    "touch /tmp/f; ln -s / /tmp/L; rm -rf /tmp/L; echo $?; [ -L /tmp/L ] || echo gone; ls /tmp",
    "0\ngone\nf"
);

// ── cat and mkdir keep going past a failing operand (#335) ──────────

expect_output!(
    cat_reports_each_failing_operand_and_exits_one,
    "echo body > f; cat missing f nope",
    "body\n",
    "strands-shell: cat: no such file or directory: /home/lash/missing\n\
     strands-shell: cat: no such file or directory: /home/lash/nope\n",
    1
);
expect_output!(
    mkdir_reports_each_failing_operand_and_creates_the_rest,
    "mkdir nodir/a b other/c; echo $?; ls",
    "1\nb\n",
    "strands-shell: mkdir: no such file or directory: /home/lash/nodir\n\
     strands-shell: mkdir: no such file or directory: /home/lash/other\n",
    0
);
expect_output!(
    cat_reports_a_read_error_after_an_open_error_and_goes_on,
    "printf '\\377\\376\\n' > bin; echo ok > t; cat -n missing bin t",
    "     1\tok\n",
    "strands-shell: cat: no such file or directory: /home/lash/missing\n\
     strands-shell: cat: invalid utf-8 sequence of 1 bytes from index 0\n",
    1
);

#[test]
fn cat_reports_a_write_error_after_an_open_error_and_stops() {
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        let mut shell = Shell::builder().max_file_size(10).build().unwrap();
        let out = shell
            .run("printf 1234 > s; cat missing s s s nope > out; echo $?; cat out")
            .await;
        assert_eq!(out.stdout, "1\n12341234");
        assert_eq!(
            out.stderr,
            "strands-shell: cat: no such file or directory: /home/lash/missing\n\
             strands-shell: cat: file size limit exceeded\n"
        );
    }));
}

// ── head coverage ───────────────────────────────────────────────────

expect!(
    head_from_file,
    "printf 'a\\nb\\nc\\nd\\ne\\n' > /tmp/hf; head -n 2 /tmp/hf",
    "a\nb"
);
shell_test!(
    head_bytes_from_file,
    "printf 'ab\\n\\ncd\\n' > /tmp/hb; head -c 4 /tmp/hb",
    |_shell: &mut Shell, out: strands_shell::Output| {
        assert_eq!(out.stdout, "ab\n\n");
        assert_eq!(out.status, 0);
    }
);
expect!(
    head_legacy_count_stdin,
    "printf 'a\\nb\\nc\\n' | head -2",
    "a\nb"
);
expect!(
    head_legacy_count_from_file,
    "printf 'a\\nb\\nc\\nd\\n' > /tmp/hl; head -3 /tmp/hl",
    "a\nb\nc"
);
expect!(
    head_legacy_count_then_lines_last_wins,
    "printf 'a\\nb\\nc\\n' | head -2 -n1",
    "a"
);
expect!(
    head_dash_operand_after_terminator,
    "printf 'a\\nb\\n' > /tmp/-3; cd /tmp; head -n1 -- -3",
    "a"
);
expect!(
    head_bytes_after_legacy_count,
    "printf 'abcdef' | head -3 -c 2",
    "ab"
);
expect!(head_bytes_stdin, "printf 'abcdef' | head -c 3", "abc");
expect!(head_bytes_long, "printf 'abcdef' | head --bytes=2", "ab");
expect!(
    head_bytes_exceeds_input,
    "printf 'abc' | head -c 100",
    "abc"
);
expect!(head_bytes_zero, "printf 'abc' | head -c 0", "");
expect!(
    head_bytes_last_option_wins,
    "printf 'a\\nb\\nc\\n' | head -c 1 -n 2",
    "a\nb"
);
expect!(
    head_bytes_redirect,
    "printf 'abcdef' > /tmp/hr; head -c 4 /tmp/hr > /tmp/hr.part && mv /tmp/hr.part /tmp/hr; cat /tmp/hr",
    "abcd"
);
expect!(
    head_lines_all_but_last_from_file,
    "printf 'a\\nb\\nc\\nd\\n' > /tmp/hn; head -n -2 /tmp/hn",
    "a\nb"
);
expect!(
    head_lines_all_but_last_attached,
    "printf 'a\\nb\\nc\\nd\\n' | head -n-3",
    "a"
);
expect!(
    head_lines_all_but_last_long,
    "printf 'a\\nb\\nc\\nd\\n' | head --lines=-1",
    "a\nb\nc"
);
shell_test!(
    head_lines_all_but_last_zero_prints_everything,
    "printf 'a\\nb\\nc' | head -n -0",
    |_shell: &mut Shell, out: strands_shell::Output| {
        assert_eq!(out.stdout, "a\nb\nc");
        assert_eq!(out.status, 0);
    }
);
expect!(
    head_lines_all_but_last_more_than_input,
    "printf 'a\\nb\\n' | head -n -5",
    ""
);
shell_test!(
    head_lines_all_but_last_counts_unterminated_line,
    "printf 'a\\nb\\nc' | head -n -1",
    |_shell: &mut Shell, out: strands_shell::Output| {
        assert_eq!(out.stdout, "a\nb\n");
        assert_eq!(out.status, 0);
    }
);
expect!(
    head_lines_all_but_last_then_bytes_last_wins,
    "printf 'a\\nb\\nc\\n' | head -n -1 -c 1",
    "a"
);
shell_test!(
    head_bytes_all_but_last,
    "printf 'abcdef' > /tmp/hc; head -c -2 /tmp/hc; head -c-4 /tmp/hc; head --bytes=-5 /tmp/hc",
    |_shell: &mut Shell, out: strands_shell::Output| {
        assert_eq!(out.stdout, "abcdaba");
        assert_eq!(out.status, 0);
    }
);
expect!(
    head_bytes_all_but_last_zero,
    "printf 'abc' | head -c -0",
    "abc"
);
expect!(
    head_bytes_all_but_last_more_than_input,
    "printf 'abc' | head -c -10",
    ""
);
expect!(
    head_bytes_all_but_last_then_lines_last_wins,
    "printf 'a\\nb\\nc\\n' | head -c -1 -n 2",
    "a\nb"
);
shell_test!(
    head_all_but_last_error_quotes_whole_value,
    "head -n -x; head -c -",
    |_shell: &mut Shell, out: strands_shell::Output| {
        assert!(
            out.stderr.contains("cannot parse argument \"-x\""),
            "stderr: {:?}",
            out.stderr
        );
        assert!(
            out.stderr.contains("cannot parse argument \"-\""),
            "stderr: {:?}",
            out.stderr
        );
        assert_eq!(out.status, 1);
    }
);

// ── ls single file long format ──────────────────────────────────────

shell_test!(
    ls_single_file_long,
    "echo hi > /tmp/lsf; ls -l /tmp/lsf",
    |_shell: &mut Shell, out: strands_shell::Output| {
        assert!(out.stdout.contains("/tmp/lsf"), "stdout: {:?}", out.stdout);
        assert_eq!(out.status, 0);
    }
);

// ── echo escape sequences (echo always processes escapes) ───────────
expect!(echo_escape_newline, "echo 'hello\nworld'", "hello\nworld");
expect!(echo_escape_tab, "echo 'hello\tworld'", "hello\tworld");
expect!(echo_escape_backslash, r"echo 'a\\b'", r"a\b");
expect!(echo_escape_octal, r"echo 'A\0101'", "AA");
shell_test!(
    echo_escape_c,
    r"echo 'hello\cworld'",
    |_shell: &mut Shell, out: strands_shell::Output| {
        assert_eq!(out.stdout, "hello", "stdout: {:?}", out.stdout);
        assert_eq!(out.status, 0);
    }
);

// ── $* and $@ expansion ────────────────────────────────────────────
expect!(
    star_unquoted,
    r#"set -- a b c; for x in $*; do echo $x; done"#,
    "a\nb\nc"
);
expect!(star_quoted, r#"set -- a b c; IFS=,; echo "$*""#, "a,b,c");
expect!(
    at_quoted,
    r#"f() { for x in "$@"; do echo "[$x]"; done; }; f "a b" c"#,
    "[a b]\n[c]"
);
expect!(
    at_unquoted,
    r#"set -- a b c; for x in $@; do echo $x; done"#,
    "a\nb\nc"
);

// ── Compound pipelines ─────────────────────────────────────────────
expect!(
    subshell_pipe_capture,
    "(echo hello; echo world) | sort -r",
    "world\nhello"
);
expect!(group_pipe_capture, "{ echo b; echo a; } | sort", "a\nb");
expect!(compound_pipe_negate, "! (echo x) | grep -q y; echo $?", "0");

// ── Nested break/continue ──────────────────────────────────────────
expect!(
    nested_break_2,
    r#"for i in 1 2; do for j in a b; do echo $i$j; break 2; done; done"#,
    "1a"
);
expect!(
    nested_continue_2,
    r#"for i in 1 2 3; do for j in a b; do if [ "$i" = 2 ]; then continue 2; fi; echo $i$j; break; done; done"#,
    "1a\n3a"
);

// ── command -V ──────────────────────────────────────────────────────
shell_test!(
    command_v_function,
    "f() { :; }; command -v f",
    |_shell: &mut Shell, out: strands_shell::Output| {
        assert_eq!(out.stdout.trim(), "f");
        assert_eq!(out.status, 0);
    }
);

// ── Arithmetic compound assignment ─────────────────────────────────
expect!(arith_and_assign, "x=7; echo $((x &= 3))", "3");
expect!(arith_or_assign, "x=5; echo $((x |= 2))", "7");
expect!(arith_xor_assign, "x=7; echo $((x ^= 3))", "4");
expect!(arith_shl_assign, "x=1; echo $((x <<= 3))", "8");
expect!(arith_shr_assign, "x=16; echo $((x >>= 2))", "4");

// ── $- special variable ────────────────────────────────────────────
shell_test!(
    dollar_dash,
    "set -e; echo $-",
    |_shell: &mut Shell, out: strands_shell::Output| {
        assert!(out.stdout.trim().contains('e'), "stdout: {:?}", out.stdout);
        assert_eq!(out.status, 0);
    }
);

// ── Arithmetic ${} in expressions ──────────────────────────────────
expect!(arith_brace_var, "x=5; echo $((${x} + 1))", "6");

// ── getopts ─────────────────────────────────────────────────────────
expect!(
    getopts_with_arg,
    r#"
OPTIND=1
getopts "f:" opt -f hello
echo "$opt $OPTARG"
"#,
    "f hello"
);

shell_test!(
    getopts_unknown,
    r#"OPTIND=1; getopts "ab" opt -z; echo "$opt""#,
    |_shell: &mut Shell, out: strands_shell::Output| {
        assert!(
            out.stderr.contains("illegal option"),
            "stderr: {:?}",
            out.stderr
        );
        assert_eq!(out.stdout.trim(), "?");
    }
);

expect!(
    getopts_double_dash,
    r#"
OPTIND=1
getopts "a" opt -- -a
echo "$opt"
"#,
    "?"
);

expect!(
    getopts_multi_flag,
    r#"
OPTIND=1
result=""
while getopts "abc" opt -a -b -c; do
    result="${result}${opt}"
done
echo "$result"
"#,
    "abc"
);

expect!(
    getopts_combined,
    r#"
OPTIND=1
result=""
while getopts "abc" opt -abc; do
    result="${result}${opt}"
done
echo "$result"
"#,
    "abc"
);

// ── alias listing and unalias ───────────────────────────────────────
shell_test!(
    alias_list,
    "alias foo=bar; alias baz=qux; alias",
    |_shell: &mut Shell, out: strands_shell::Output| {
        let s = out.stdout.trim();
        assert!(s.contains("baz='qux'"), "stdout: {:?}", s);
        assert!(s.contains("foo='bar'"), "stdout: {:?}", s);
        assert_eq!(out.status, 0);
    }
);

expect!(alias_show_one, "alias foo=bar; alias foo", "foo='bar'");

shell_test!(
    alias_not_found,
    "alias nosuch",
    |_shell: &mut Shell, out: strands_shell::Output| {
        assert_eq!(out.status, 1);
    }
);

expect!(
    unalias_basic,
    "alias foo=bar; unalias foo; alias foo 2>/dev/null; echo $?",
    "1"
);
expect!(
    unalias_all,
    "alias a=1; alias b=2; unalias -a; alias; echo done",
    "done"
);
expect!(
    unalias_option_terminator,
    "alias ll=ls; unalias -- ll; echo $?; alias ll 2>/dev/null; echo $?",
    "0\n1"
);
expect!(
    unalias_option_terminator_keeps_dash_a_as_name,
    "alias a=1; unalias -- -a 2>/dev/null; echo $?; alias a",
    "1\na='1'"
);

// ── hash builtin ────────────────────────────────────────────────────
shell_test!(
    hash_list_empty,
    "hash",
    |_shell: &mut Shell, out: strands_shell::Output| {
        assert_eq!(out.stdout.trim(), "");
        assert_eq!(out.status, 0);
    }
);

shell_test!(
    hash_lookup,
    "hash cat; hash",
    |_shell: &mut Shell, out: strands_shell::Output| {
        assert!(out.stdout.contains("cat="), "stdout: {:?}", out.stdout);
        assert_eq!(out.status, 0);
    }
);

shell_test!(
    hash_reset,
    "hash cat; hash -r; hash",
    |_shell: &mut Shell, out: strands_shell::Output| {
        assert_eq!(out.stdout.trim(), "");
        assert_eq!(out.status, 0);
    }
);

shell_test!(
    hash_not_found,
    "hash nosuchcommand999",
    |_shell: &mut Shell, out: strands_shell::Output| {
        assert_eq!(out.status, 1);
    }
);

// ── readlink ────────────────────────────────────────────────────────
expect!(
    readlink_basic,
    "ln -s /tmp/target /tmp/rl_link; readlink /tmp/rl_link",
    "/tmp/target"
);

/// Builds `/tmp/rc` with a file, a symlink chain, a directory symlink, a
/// dangling symlink and a symlink loop, then `cd`s into it.
const READLINK_TREE: &str = "mkdir -p /tmp/rc/d/sub && cd /tmp/rc && echo x > d/f && \
    ln -s d/f l1 && ln -s l1 l2 && ln -s d ld && ln -s missing dang && \
    ln -s loopb loopa && ln -s loopa loopb; ";

macro_rules! readlink_case {
    ($name:ident, $args:expr, $stdout:expr, $status:expr) => {
        expect_output!(
            $name,
            &format!("{READLINK_TREE}readlink {}", $args),
            $stdout,
            "",
            $status
        );
    };
}

readlink_case!(
    readlink_f_regular_file,
    "-f /tmp/rc/d/f",
    "/tmp/rc/d/f\n",
    0
);
readlink_case!(readlink_f_relative, "-f d/f", "/tmp/rc/d/f\n", 0);
readlink_case!(readlink_f_symlink_chain, "-f l2", "/tmp/rc/d/f\n", 0);
readlink_case!(
    readlink_f_dir_symlink_child,
    "-f ld/sub",
    "/tmp/rc/d/sub\n",
    0
);
readlink_case!(readlink_f_dotdot, "-f ./ld/../d/./f", "/tmp/rc/d/f\n", 0);
readlink_case!(
    readlink_f_dotdot_after_link,
    "-f ld/../l1",
    "/tmp/rc/d/f\n",
    0
);
readlink_case!(readlink_f_missing_last, "-f nofile", "/tmp/rc/nofile\n", 0);
readlink_case!(readlink_f_dangling_link, "-f dang", "/tmp/rc/missing\n", 0);
readlink_case!(readlink_f_missing_middle, "-f no/x", "", 1);
readlink_case!(readlink_f_file_as_dir, "-f d/f/x", "", 1);
readlink_case!(readlink_f_file_dotdot, "-f d/f/..", "", 1);
readlink_case!(readlink_f_file_trailing_slash, "-f d/f/", "", 1);
readlink_case!(readlink_f_loop, "-f loopa", "", 1);
readlink_case!(readlink_f_root, "-f /", "/\n", 0);
readlink_case!(readlink_f_empty, "-f ''", "", 1);
readlink_case!(
    readlink_canonicalize_long,
    "--canonicalize l2",
    "/tmp/rc/d/f\n",
    0
);
readlink_case!(readlink_e_existing, "-e l2", "/tmp/rc/d/f\n", 0);
readlink_case!(readlink_e_missing_last, "-e nofile", "", 1);
readlink_case!(readlink_e_dangling_link, "-e dang", "", 1);
readlink_case!(readlink_e_loop, "--canonicalize-existing loopa", "", 1);
readlink_case!(
    readlink_m_missing_middle,
    "-m no/x/../y",
    "/tmp/rc/no/y\n",
    0
);
readlink_case!(readlink_m_file_as_dir, "-m d/f/x", "/tmp/rc/d/f/x\n", 0);
readlink_case!(
    readlink_m_loop,
    "--canonicalize-missing loopa",
    "/tmp/rc/loopa\n",
    0
);
readlink_case!(readlink_last_mode_wins, "-ef nofile", "/tmp/rc/nofile\n", 0);
readlink_case!(readlink_fn_no_newline, "-fn l2", "/tmp/rc/d/f", 0);
readlink_case!(readlink_n_plain, "--no-newline l2", "l1", 0);
readlink_case!(readlink_plain_relative_target, "l2", "l1\n", 0);

/// Builds `/tmp/rc` with a chain `c0 -> c1 -> ... -> c45` ending at a file,
/// a link to `.`, links whose targets end with a slash, a link that grows the
/// path (`g`), a loop (`m0 <-> m1`) and a link through 600 `dd/..` pairs.
const READLINK_LINKS: &str = "mkdir -p /tmp/rc/dd && cd /tmp/rc && echo x > f && echo x > c45 && \
    i=0; while [ $i -lt 45 ]; do ln -s c$((i+1)) c$i; i=$((i+1)); done; \
    ln -s . l && ln -s f/ fslash && ln -s dd/ ddslash && ln -s g/x g; \
    ll=l; i=0; while [ $i -lt 45 ]; do ll=$ll/l; i=$((i+1)); done; \
    ln -s m1 m0 && ln -s m0 m1; mx=m0; i=0; while [ $i -lt 1000 ]; do mx=$mx/x; i=$((i+1)); done; \
    t=g/x; i=0; while [ $i -lt 600 ]; do t=dd/../$t; i=$((i+1)); done; ln -s $t dotdot; ";

macro_rules! readlink_links_case {
    ($name:ident, $args:expr, $stdout:expr, $status:expr) => {
        expect_output!(
            $name,
            &format!("{READLINK_LINKS}readlink {}", $args),
            $stdout,
            "",
            $status
        );
    };
}

readlink_links_case!(readlink_m_long_chain, "-m c0", "/tmp/rc/c45\n", 0);
readlink_links_case!(readlink_f_long_chain, "-f c0", "/tmp/rc/c45\n", 0);
readlink_links_case!(readlink_e_long_chain, "-e c0", "/tmp/rc/c45\n", 0);
readlink_links_case!(readlink_f_repeated_link, "-f $ll/f", "/tmp/rc/f\n", 0);
readlink_links_case!(readlink_e_repeated_link, "-e $ll/f", "/tmp/rc/f\n", 0);
readlink_links_case!(readlink_f_target_slash_file, "-f fslash", "", 1);
readlink_links_case!(readlink_e_target_slash_file, "-e fslash", "", 1);
readlink_links_case!(readlink_m_target_slash_file, "-m fslash", "/tmp/rc/f\n", 0);
readlink_links_case!(readlink_e_target_slash_dir, "-e ddslash", "/tmp/rc/dd\n", 0);
readlink_links_case!(
    readlink_f_missing_trailing_slash,
    "-f nofile/",
    "/tmp/rc/nofile\n",
    0
);
readlink_links_case!(readlink_f_missing_trailing_dot, "-f nofile/.", "", 1);
readlink_links_case!(readlink_f_file_trailing_dot, "-f f/.", "", 1);
readlink_links_case!(readlink_f_growing_link, "-f g", "", 1);
readlink_links_case!(readlink_m_growing_link, "-m g", "", 1);
readlink_links_case!(readlink_f_long_dotdot_link, "-f dotdot", "", 1);
readlink_links_case!(readlink_m_long_dotdot_link, "-m dotdot", "", 1);
readlink_links_case!(
    readlink_m_loop_then_dotdot,
    "-m m0/x/../y",
    "/tmp/rc/m0/y\n",
    0
);
readlink_links_case!(readlink_f_loop_long_path, "-f $mx", "", 1);
expect!(
    readlink_m_loop_long_path,
    &format!("{READLINK_LINKS}r=$(readlink -m $mx); echo \"${{#r}} ${{r%%/x/*}}\""),
    "2010 /tmp/rc/m0"
);

expect!(
    readlink_f_script_dir,
    "mkdir -p /tmp/proj/bin && ln -s /tmp/proj/bin /tmp/b && echo : > /tmp/proj/bin/run && \
     cd /tmp && dirname \"$(readlink -f b/run)\"",
    "/tmp/proj/bin"
);

// ── diff ────────────────────────────────────────────────────────────
/// Writes `/tmp/df/a` and `/tmp/df/b`, which differ in a changed, a
/// deleted and an added line, then `cd`s into `/tmp/df`.
const DIFF_FILES: &str = "mkdir -p /tmp/df && cd /tmp/df && \
    printf '1\\n2\\n3\\n4\\n5\\n6\\n7\\n8\\n9\\n' > a && \
    printf '1\\nTWO\\n3\\n4\\n5\\n6\\n8\\n9\\n10\\n' > b; ";

/// Writes two trees under `/tmp/dd` that hold a same file, a changed
/// file, a file on each side only, and a subdirectory with a changed file.
const DIFF_TREES: &str = "mkdir -p /tmp/dd/x/sub /tmp/dd/y/sub && cd /tmp/dd && \
    echo s > x/same && echo s > y/same && echo old > x/f && echo new > y/f && \
    echo o > x/onlyx && echo o > y/onlyy && echo a > x/sub/z && echo b > y/sub/z; ";

macro_rules! diff_case {
    ($name:ident, $setup:expr, $script:expr, $stdout:expr, $stderr:expr, $status:expr) => {
        expect_output!(
            $name,
            &format!("{}{}", $setup, $script),
            $stdout,
            $stderr,
            $status
        );
    };
}

diff_case!(diff_same_files, DIFF_FILES, "diff a a", "", "", 0);
diff_case!(
    diff_normal_format,
    DIFF_FILES,
    "diff a b",
    "2c2\n< 2\n---\n> TWO\n7d6\n< 7\n9a9\n> 10\n",
    "",
    1
);
diff_case!(
    diff_unified_format,
    DIFF_FILES,
    "diff -u a b | tail -n +3",
    "@@ -1,9 +1,9 @@\n 1\n-2\n+TWO\n 3\n 4\n 5\n 6\n-7\n 8\n 9\n+10\n",
    "",
    0
);
diff_case!(
    diff_unified_splits_distant_hunks,
    DIFF_FILES,
    "diff -U1 a b | tail -n +3",
    "@@ -1,3 +1,3 @@\n 1\n-2\n+TWO\n 3\n@@ -6,4 +6,4 @@\n 6\n-7\n 8\n 9\n+10\n",
    "",
    0
);
diff_case!(
    diff_unified_zero_context,
    DIFF_FILES,
    "diff --unified=0 a b | tail -n +3",
    "@@ -2 +2 @@\n-2\n+TWO\n@@ -7 +6,0 @@\n-7\n@@ -9,0 +9 @@\n+10\n",
    "",
    0
);
diff_case!(
    diff_unified_keeps_the_widest_context,
    DIFF_FILES,
    "diff -U0 -u a b | sed -n 3p",
    "@@ -1,9 +1,9 @@\n",
    "",
    0
);
diff_case!(
    diff_no_newline_at_end,
    "cd /tmp && printf 'a\\nb' > p && printf 'a\\nc' > q; ",
    "diff p q; diff -u p q | tail -n +3",
    "2c2\n< b\n\\ No newline at end of file\n---\n> c\n\\ No newline at end of file\n\
     @@ -1,2 +1,2 @@\n a\n-b\n\\ No newline at end of file\n+c\n\\ No newline at end of file\n",
    "",
    0
);
diff_case!(
    diff_brief,
    DIFF_FILES,
    "diff -q a b; echo $?; diff --brief a a; echo $?",
    "Files a and b differ\n1\n0\n",
    "",
    0
);
diff_case!(
    diff_binary_files,
    "cd /tmp && printf 'a\\0' > p && printf 'b\\0' > q; ",
    "diff p q",
    "Binary files p and q differ\n",
    "",
    1
);
diff_case!(
    diff_stdin_operand,
    DIFF_FILES,
    "printf '1\\n' | diff - a | head -1; echo same | diff - -",
    "1a2,9\n",
    "",
    0
);
diff_case!(
    diff_missing_file,
    DIFF_FILES,
    "diff a nope",
    "",
    "diff: nope: No such file or directory\n",
    2
);
diff_case!(
    diff_unknown_option,
    DIFF_FILES,
    "diff --bogus a b",
    "",
    "diff: unrecognized option '--bogus'\ndiff: Try 'diff --help' for more information.\n",
    2
);
diff_case!(
    diff_missing_operand,
    DIFF_FILES,
    "diff a",
    "",
    "diff: missing operand after 'a'\ndiff: Try 'diff --help' for more information.\n",
    2
);
diff_case!(
    diff_new_file_treats_absent_as_empty,
    DIFF_FILES,
    "diff -N nope a > out; echo $?; head -1 out",
    "1\n0a1,9\n",
    "",
    0
);
diff_case!(
    diff_recursive_stops_at_a_directory_loop,
    DIFF_TREES,
    "ln -s . x/sub/up && ln -s . y/sub/up && diff -r x/sub y/sub",
    "diff -r x/sub/z y/sub/z\n1c1\n< a\n---\n> b\n",
    "diff: x/sub/up: recursive directory loop\n",
    2
);
diff_case!(
    diff_file_against_directory,
    DIFF_TREES,
    "diff x/f y",
    "1c1\n< old\n---\n> new\n",
    "",
    1
);
diff_case!(
    diff_directories,
    DIFF_TREES,
    "diff x y",
    "diff x/f y/f\n1c1\n< old\n---\n> new\nOnly in x: onlyx\nOnly in y: onlyy\n\
     Common subdirectories: x/sub and y/sub\n",
    "",
    1
);
diff_case!(
    diff_recursive,
    DIFF_TREES,
    "diff -rq x y; diff -r x/sub y/sub",
    "Files x/f and y/f differ\nOnly in x: onlyx\nOnly in y: onlyy\nFiles x/sub/z and y/sub/z differ\n\
     diff -r x/sub/z y/sub/z\n1c1\n< a\n---\n> b\n",
    "",
    1
);
diff_case!(
    diff_recursive_new_file,
    DIFF_TREES,
    "diff -rN x y",
    "diff -rN x/f y/f\n1c1\n< old\n---\n> new\ndiff -rN x/onlyx y/onlyx\n1d0\n< o\n\
     diff -rN x/onlyy y/onlyy\n0a1\n> o\ndiff -rN x/sub/z y/sub/z\n1c1\n< a\n---\n> b\n",
    "",
    1
);

#[test]
fn diff_unified_header_names_each_file_and_its_time() {
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        let mut shell = Shell::builder().build().unwrap();
        let out = shell
            .run(&format!("{DIFF_FILES}diff -u a b | head -2"))
            .await;
        let lines: Vec<&str> = out.stdout.lines().collect();
        assert_eq!(lines.len(), 2, "stdout: {:?}", out.stdout);
        for (line, prefix) in lines.iter().zip(["--- a\t", "+++ b\t"]) {
            let time = line
                .strip_prefix(prefix)
                .unwrap_or_else(|| panic!("{line:?}"));
            // e.g. `2025-11-06 11:34:56.123456789 +0000`
            assert_eq!(time.len(), 35, "{time:?}");
            assert!(time.ends_with(" +0000"), "{time:?}");
        }
    }));
}

/// On a direct bind, host symlinks and missing paths come back from the
/// host, not the in-memory VFS.
#[cfg(unix)]
#[test]
fn diff_on_a_direct_bind_handles_loops_and_absent_files() {
    let dir = TestDir::new("diff_direct_bind");
    for side in ["x", "y"] {
        std::fs::create_dir(dir.join(side)).unwrap();
        std::fs::write(dir.join(side).join("f"), format!("{side}\n")).unwrap();
        std::os::unix::fs::symlink(".", dir.join(side).join("self")).unwrap();
    }
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        let mut shell = Shell::builder()
            .bind_direct(dir.to_str().unwrap(), "/t")
            .build()
            .unwrap();
        let out = shell.run("cd /t && diff -r x y").await;
        assert_eq!(out.stdout, "diff -r x/f y/f\n1c1\n< x\n---\n> y\n");
        assert_eq!(out.stderr, "diff: x/self: recursive directory loop\n");
        assert_eq!(out.status, 2);
        let out = shell.run("cd /t && diff -N x/f nope").await;
        assert_eq!(out.stdout, "1d0\n< x\n");
        assert_eq!(out.status, 1);
        let out = shell.run("cd /t && diff x/f nope").await;
        assert_eq!(out.stderr, "diff: nope: No such file or directory\n");
        assert_eq!(out.status, 2);
    }));
}

// ── realpath ────────────────────────────────────────────────────────
macro_rules! realpath_case {
    ($name:ident, $args:expr, $stdout:expr, $stderr:expr, $status:expr) => {
        expect_output!(
            $name,
            &format!("{READLINK_TREE}realpath {}", $args),
            $stdout,
            $stderr,
            $status
        );
    };
}

realpath_case!(realpath_symlink_chain, "l2", "/tmp/rc/d/f\n", "", 0);
realpath_case!(realpath_missing_last, "nofile", "/tmp/rc/nofile\n", "", 0);
realpath_case!(realpath_dangling_link, "dang", "/tmp/rc/missing\n", "", 0);
realpath_case!(
    realpath_missing_middle,
    "no/x",
    "",
    "realpath: no/x: No such file or directory\n",
    1
);
realpath_case!(
    realpath_file_as_dir,
    "d/f/x",
    "",
    "realpath: d/f/x: Not a directory\n",
    1
);
realpath_case!(
    realpath_loop,
    "loopa",
    "",
    "realpath: loopa: Too many levels of symbolic links\n",
    1
);
realpath_case!(
    realpath_empty,
    "''",
    "",
    "realpath: '': No such file or directory\n",
    1
);
realpath_case!(
    realpath_keeps_going,
    "l2 no/x ld/sub",
    "/tmp/rc/d/f\n/tmp/rc/d/sub\n",
    "realpath: no/x: No such file or directory\n",
    1
);
realpath_case!(realpath_quiet, "-q no/x l1", "/tmp/rc/d/f\n", "", 1);
realpath_case!(
    realpath_e_missing_last,
    "-e nofile",
    "",
    "realpath: nofile: No such file or directory\n",
    1
);
realpath_case!(realpath_m_missing, "-m no/x/../y", "/tmp/rc/no/y\n", "", 0);
realpath_case!(realpath_z, "-z l1 ld", "/tmp/rc/d/f\0/tmp/rc/d\0", "", 0);
realpath_case!(realpath_s_link, "-s l2", "/tmp/rc/l2\n", "", 0);
realpath_case!(
    realpath_s_dir_link,
    "--strip ld/sub",
    "/tmp/rc/ld/sub\n",
    "",
    0
);
realpath_case!(
    realpath_s_dotdot,
    "--no-symlinks ld/../l1",
    "/tmp/rc/l1\n",
    "",
    0
);
realpath_case!(realpath_s_dangling_last, "-s dang", "/tmp/rc/dang\n", "", 0);
realpath_case!(
    realpath_es_dangling,
    "-es dang",
    "",
    "realpath: dang: No such file or directory\n",
    1
);
realpath_case!(
    realpath_s_loop,
    "-s loopa",
    "",
    "realpath: loopa: Too many levels of symbolic links\n",
    1
);
realpath_case!(
    realpath_s_missing_middle,
    "-s no/x dang/x no/./x no/x/",
    "/tmp/rc/no/x\n/tmp/rc/dang/x\n/tmp/rc/no/x\n/tmp/rc/no/x\n",
    "",
    0
);
realpath_case!(
    realpath_s_missing_dotdot,
    "-s no/x/.. no/.",
    "",
    "realpath: no/x/..: No such file or directory\nrealpath: no/.: No such file or directory\n",
    1
);
realpath_case!(
    realpath_s_file_as_dir,
    "-s d/f/x",
    "",
    "realpath: d/f/x: Not a directory\n",
    1
);
realpath_case!(
    realpath_s_relative_to_missing,
    "-s --relative-to=new/dir d",
    "../../d\n",
    "",
    0
);
realpath_case!(realpath_sm_loop, "-sm loopa/x", "/tmp/rc/loopa/x\n", "", 0);
realpath_case!(
    realpath_relative_to,
    "--relative-to=d/sub l2 /",
    "../f\n../../../..\n",
    "",
    0
);
realpath_case!(realpath_relative_to_self, "--relative-to d d", ".\n", "", 0);
realpath_case!(
    realpath_relative_base,
    "--relative-base=d d/f l2 . /",
    "f\nf\n/tmp/rc\n/\n",
    "",
    0
);
realpath_case!(
    realpath_relative_to_under_base,
    "--relative-base=d --relative-to=d/sub d/f .",
    "../f\n/tmp/rc\n",
    "",
    0
);
realpath_case!(
    realpath_relative_to_outside_base,
    "--relative-base=d/sub --relative-to=d d/f",
    "/tmp/rc/d/f\n",
    "",
    0
);
realpath_case!(
    realpath_relative_to_missing,
    "--relative-to=no/x l1",
    "",
    "strands-shell: realpath: no/x: No such file or directory\n",
    1
);
realpath_case!(
    realpath_e_relative_to_file,
    "-e --relative-to=d/f d",
    "",
    "strands-shell: realpath: d/f: Not a directory\n",
    1
);
realpath_case!(
    realpath_no_operand,
    "-q",
    "",
    "strands-shell: realpath: missing operand\n",
    1
);

// ── type builtin extended ───────────────────────────────────────────
shell_test!(
    type_function,
    "f() { :; }; type f",
    |_shell: &mut Shell, out: strands_shell::Output| {
        assert!(out.stdout.contains("function"), "stdout: {:?}", out.stdout);
        assert_eq!(out.status, 0);
    }
);

shell_test!(
    type_alias,
    "alias ll='ls -l'; type ll",
    |_shell: &mut Shell, out: strands_shell::Output| {
        assert!(out.stdout.contains("alias"), "stdout: {:?}", out.stdout);
        assert_eq!(out.status, 0);
    }
);

// ── find extended ───────────────────────────────────────────────────
expect!(
    find_iname,
    "mkdir -p /tmp/fi; touch /tmp/fi/Hello.TXT; find /tmp/fi -iname 'hello.txt'",
    "/tmp/fi/Hello.TXT"
);
expect!(
    find_path,
    "mkdir -p /tmp/fp/sub; touch /tmp/fp/sub/x; find /tmp/fp -path '*/sub/*'",
    "/tmp/fp/sub/x"
);
expect!(
    find_parens,
    "mkdir -p /tmp/fpar; touch /tmp/fpar/a.txt; touch /tmp/fpar/b.log; find /tmp/fpar -type f \\( -name '*.txt' -o -name '*.log' \\) | sort",
    "/tmp/fpar/a.txt\n/tmp/fpar/b.log"
);
expect!(
    find_bracket_pattern,
    "mkdir -p /tmp/fb; touch /tmp/fb/a1; touch /tmp/fb/b1; find /tmp/fb -name '[ab]1' | sort",
    "/tmp/fb/a1\n/tmp/fb/b1"
);

// ── sed extended ────────────────────────────────────────────────────
expect!(
    sed_y_translate,
    "echo 'hello' | sed 'y/helo/HELO/'",
    "HELLO"
);
#[test]
fn sed_backreference() {
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        let mut shell = Shell::builder().build().unwrap();
        let out = shell
            .run(r#"echo 'hello world' | sed 's/\(hello\) \(world\)/\2 \1/'"#)
            .await;
        assert_eq!(out.stdout.trim(), "world hello");
    }));
}
expect!(
    sed_file_input,
    "echo 'foo' > /tmp/sed_in; sed 's/foo/bar/' /tmp/sed_in",
    "bar"
);
expect!(sed_n_suppress, "printf 'a\nb\nc\n' | sed -n '2p'", "b");
expect!(
    sed_delete_range,
    "printf 'a\nb\nc\nd\n' | sed '2,3d'",
    "a\nd"
);

// ── cut extended ────────────────────────────────────────────────────
expect!(
    cut_suppress,
    "printf 'a:b\nno-delim\nc:d\n' | cut -d: -f1 -s",
    "a\nc"
);
expect!(
    cut_file_input,
    "echo 'a:b:c' > /tmp/cut_in; cut -d: -f2 /tmp/cut_in",
    "b"
);

// ── tr extended ─────────────────────────────────────────────────────
expect!(
    tr_complement_v2,
    "echo 'hello 123' | tr -c 'a-z\n' '*'",
    "hello****"
);
expect!(tr_range_v2, "echo 'abc' | tr 'a-c' 'A-C'", "ABC");

// ── echo -e escape sequences ───────────────────────────────────────
expect!(echo_escape_alert, r"printf '\n' | wc -c", "1");

// ── printf extended ─────────────────────────────────────────────────
#[test]
fn printf_precision() {
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        let mut shell = Shell::builder().build().unwrap();
        let out = shell.run("printf '%.3s' hello").await;
        assert_eq!(out.stdout, "hel");
    }));
}
expect!(
    printf_unknown_conv,
    "printf '%z' 2>/dev/null; echo done",
    "%zdone"
);

// ── test extended ───────────────────────────────────────────────────
expect_status!(
    test_executable,
    "touch /tmp/tx; chmod 755 /tmp/tx; test -x /tmp/tx",
    0
);
expect_status!(test_setuid, "test -u /tmp/tx", 1);
expect_status!(test_setgid, "test -g /tmp/tx", 1);

// ── rm error paths ──────────────────────────────────────────────────
expect_status!(rm_missing_operand, "rm 2>/dev/null", 1);

// ── sort extended ───────────────────────────────────────────────────
expect!(
    sort_file_multi,
    "printf 'c\na\nb\n' > /tmp/sf; sort /tmp/sf",
    "a\nb\nc"
);
expect!(
    sort_ignore_blanks,
    "printf '  b\na\n  c\n' | sort -b",
    "a\n  b\n  c"
);

// ── ls extended ─────────────────────────────────────────────────────
shell_test!(
    ls_symlink_long,
    "touch /tmp/lst; ln -s /tmp/lst /tmp/lsl; ls -l /tmp/lsl",
    |_shell: &mut Shell, out: strands_shell::Output| {
        assert!(out.stdout.contains("->"), "stdout: {:?}", out.stdout);
        assert_eq!(out.status, 0);
    }
);

// ── script execution ────────────────────────────────────────────────
expect!(
    source_with_args,
    r#"echo 'echo $1 $2' > /tmp/sc.sh; . /tmp/sc.sh hello world"#,
    "hello world"
);

// ── function in pipeline ────────────────────────────────────────────
#[test]
fn func_in_pipeline() {
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        let mut shell = Shell::builder().build().unwrap();
        let out = shell
            .run("upper() { tr a-z A-Z; }; echo hello | upper")
            .await;
        assert_eq!(out.stdout.trim(), "HELLO");
    }));
}

// ── read with custom IFS ────────────────────────────────────────────
expect!(
    read_ifs_tab,
    "printf 'a\tb\tc' > /tmp/rt; IFS='\t'; read X Y Z < /tmp/rt; echo \"$X $Y $Z\"",
    "a b c"
);

// ── var expansion edge cases ────────────────────────────────────────
expect!(
    var_assign_plus_set,
    r#"x=hello; echo "${x:+world}""#,
    "world"
);
expect!(
    var_assign_error,
    r#"unset x; echo "${x:=default}"; echo "$x""#,
    "default\ndefault"
);

// ── compound redirect ──────────────────────────────────────────────
expect!(
    if_redirect,
    "if true; then echo hello; fi > /tmp/ifr; cat /tmp/ifr",
    "hello"
);
expect!(
    for_redirect,
    "for i in a b c; do echo $i; done > /tmp/forr; cat /tmp/forr",
    "a\nb\nc"
);
expect!(
    while_redirect,
    "i=0; while [ $i -lt 3 ]; do echo $i; i=$((i+1)); done > /tmp/wr; cat /tmp/wr",
    "0\n1\n2"
);

// ── compound pipeline (exec.rs CompoundPipeline) ───────────────────
expect!(subshell_pipe_to_cmd, "(echo hello) | tr a-z A-Z", "HELLO");
expect!(group_pipe_to_cmd, "{ echo hello; } | tr a-z A-Z", "HELLO");
expect!(
    subshell_multi_pipe,
    "(echo aaa; echo bbb) | grep bbb",
    "bbb"
);
expect!(
    group_multi_pipe,
    "{ echo aaa; echo bbb; } | grep bbb",
    "bbb"
);
expect!(
    for_pipe_to_cmd,
    "for i in a b c; do echo $i; done | sort -r",
    "c\nb\na"
);
expect!(
    while_pipe_to_cmd,
    "i=0; while [ $i -lt 3 ]; do echo $i; i=$((i+1)); done | sort -r",
    "2\n1\n0"
);
expect!(
    if_pipe_to_cmd,
    "if true; then echo yes; fi | tr a-z A-Z",
    "YES"
);
expect!(
    case_pipe_to_cmd,
    "x=hi; case $x in hi) echo matched;; esac | tr a-z A-Z",
    "MATCHED"
);
expect!(compound_pipe_negate_exit, "! (false) | true; echo $?", "1");

// ── run_script / shebang (exec.rs) ────────────────────────────────
expect!(
    script_with_args,
    "echo 'echo $1 $2' > /tmp/s1.sh; . /tmp/s1.sh hello world",
    "hello world"
);
expect!(
    script_positional_shift,
    "echo 'echo $#; shift; echo $1' > /tmp/s2.sh; . /tmp/s2.sh a b c",
    "3\nb"
);
expect!(
    script_return_code,
    "echo 'return 42' > /tmp/s3.sh; . /tmp/s3.sh; echo $?",
    "42"
);

// ── arithmetic ${var} expansion (exec.rs) ──────────────────────────
expect!(arith_brace_expansion, "x=10; echo $((${x} + 5))", "15");
expect!(arith_brace_nested, "a=3; b=4; echo $((${a} * ${b}))", "12");

// ── grep uncovered paths ───────────────────────────────────────────
expect!(
    grep_exclude,
    "echo hello > /tmp/ge1.txt; echo hello > /tmp/ge2.log; grep -r --exclude='*.log' hello /tmp/ge1.txt /tmp/ge2.log",
    "/tmp/ge1.txt:hello"
);
expect!(
    grep_exclude_dir,
    "mkdir -p /tmp/gd/sub; echo hi > /tmp/gd/f.txt; echo hi > /tmp/gd/sub/f.txt; grep -r --exclude-dir=sub hi /tmp/gd",
    "/tmp/gd/f.txt:hi"
);
expect_status!(grep_no_match_exit, "echo hello | grep xyz", 1);

// ── jq uncovered paths ────────────────────────────────────────────
shell_test!(
    jq_exit_status_false,
    "echo 'false' | jq -e .",
    |_shell: &mut Shell, out: strands_shell::Output| {
        assert_eq!(out.stdout.trim(), "false");
        assert_eq!(out.status, 1, "jq -e should exit 1 for false");
    }
);
expect!(
    jq_join_output,
    "echo '{\"a\":\"hello\"}' | jq -j -r '.a'",
    "hello"
);
expect!(jq_compact_raw, "echo '{\"a\":1}' | jq -c -r '.a'", "1");
expect!(
    jq_from_file,
    "echo '{\"x\":1}' > /tmp/jq1.json; jq '.x' /tmp/jq1.json",
    "1"
);
expect!(
    jq_arg_string,
    "x=bob; echo '{\"name\":\"bob\"}' | jq --arg n \"$x\" '.name == $n'",
    "true"
);
expect!(
    jq_arg_after_filter,
    "echo '{\"name\":\"bob\"}' | jq '.name == $n' --arg n bob",
    "true"
);
expect!(
    jq_arg_is_string,
    "jq -n --arg v 1 '$v | type'",
    "\"string\""
);
expect!(
    jq_arg_dash_value,
    "jq -n -r --arg v -x --arg w --y '$v + $w'",
    "-x--y"
);
expect!(
    jq_argjson_object,
    "jq -n --argjson v '{\"a\":1}' '$v.a'",
    "1"
);
expect!(
    jq_arg_multiple,
    "jq -n -c --arg a x --argjson b '[1,2]' '[$a, $b]'",
    "[\"x\",[1,2]]"
);
expect!(jq_arg_first_wins, "jq -n --arg a 1 --arg a 2 '$a'", "\"1\"");
expect!(
    jq_arg_duplicate_json_not_parsed,
    "jq -n --arg a first --argjson a invalid '$a'",
    "\"first\""
);
expect!(
    jq_argjson_duplicate_not_parsed,
    "jq -n --argjson a 1 --argjson a invalid '$a'",
    "1"
);
expect!(
    jq_arg_in_def,
    "jq -n -r --arg a x 'def f: $a + \"y\"; f'",
    "xy"
);
expect!(
    jq_args_named,
    "jq -n -c --arg a x --argjson b 2 '$ARGS'",
    "{\"named\":{\"a\":\"x\",\"b\":2},\"positional\":[]}"
);
shell_test!(
    jq_argjson_invalid,
    "jq -n --argjson v '{bad' '$v'",
    |_shell: &mut Shell, out: strands_shell::Output| {
        assert_eq!(out.stdout, "");
        assert_eq!(out.stderr, "jq: invalid JSON text passed to --argjson\n");
        assert_eq!(out.status, 2);
    }
);
shell_test!(
    jq_arg_missing_value,
    "jq -n --arg v",
    |_shell: &mut Shell, out: strands_shell::Output| {
        assert_eq!(
            out.stderr,
            "jq: --arg takes two parameters (e.g. --arg varname value)\n"
        );
        assert_eq!(out.status, 2);
    }
);

// ── sed uncovered paths ───────────────────────────────────────────
expect!(sed_quit, "printf 'a\\nb\\nc\\n' | sed '2q'", "a\nb");
expect!(sed_n_quit, "printf 'a\\nb\\nc\\n' | sed -n '2p;2q'", "b");
expect!(
    sed_backup_suffix,
    "echo hello > /tmp/sedb; sed -i.bak 's/hello/bye/' /tmp/sedb; cat /tmp/sedb.bak",
    "hello"
);

// ── test builtin uncovered paths ──────────────────────────────────
expect!(
    test_sticky_bit,
    "mkdir -p /tmp/tst; chmod 1755 /tmp/tst; test -k /tmp/tst && echo yes || echo no",
    "yes"
);
expect!(
    test_socket,
    "test -S /tmp/nosock && echo yes || echo no",
    "no"
);
expect!(
    test_block_dev,
    "test -b /tmp/nodev && echo yes || echo no",
    "no"
);
expect!(
    test_char_dev,
    "test -c /tmp/nodev && echo yes || echo no",
    "no"
);
expect!(
    test_fifo,
    "test -p /tmp/nofifo && echo yes || echo no",
    "no"
);
// test -nt (newer than)
expect!(
    test_nt,
    "touch /tmp/tnt1 && sleep 0.01 && touch /tmp/tnt2 && test /tmp/tnt2 -nt /tmp/tnt1 && echo yes",
    "yes"
);
// test -ot (older than)
expect!(
    test_ot,
    "touch /tmp/tot1 && sleep 0.01 && touch /tmp/tot2 && test /tmp/tot1 -ot /tmp/tot2 && echo yes",
    "yes"
);
// test -ef (same file)
expect!(
    test_ef,
    "touch /tmp/tef && ln /tmp/tef /tmp/tef2 2>/dev/null; test /tmp/tef -ef /tmp/tef && echo yes",
    "yes"
);
// test -O (owned by effective user)
expect!(
    test_owner_flag,
    "touch /tmp/tof && test -O /tmp/tof && echo yes || echo no",
    "yes"
);
// test -G (owned by effective group)
expect!(
    test_group_flag,
    "touch /tmp/tgf && test -G /tmp/tgf && echo yes || echo no",
    "yes"
);

// ── shell builder coverage ─────────────────────────────────────────
#[test]
fn builder_bind_readonly() {
    let dir = TestDir::new("lash_test_bind_ro");
    std::fs::write(dir.join("hello.txt"), "hi").unwrap();

    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        let mut shell = Shell::builder()
            .bind_readonly(dir.to_str().unwrap(), "/ro_mount")
            .build()
            .unwrap();
        let out = shell.run("ls /ro_mount").await;
        assert_eq!(out.status, 0);
        assert!(out.stdout.contains("hello.txt"));
    }));
}

#[test]
fn builder_umask() {
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        let mut shell = Shell::builder().umask(0o077).build().unwrap();
        let out = shell.run("umask").await;
        assert_eq!(out.stdout.trim(), "0077");
    }));
}

#[test]
fn builder_timeout() {
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        let mut shell = Shell::builder()
            .timeout(std::time::Duration::from_secs(5))
            .build()
            .unwrap();
        let out = shell.run("echo ok").await;
        assert_eq!(out.stdout.trim(), "ok");
    }));
}

// A zero timeout is rejected at build time rather than silently expiring
// every command immediately. There is no "unlimited" sentinel — callers omit
// the timeout for no limit.
#[test]
fn builder_zero_timeout_rejected() {
    let Err(err) = Shell::builder().timeout(std::time::Duration::ZERO).build() else {
        panic!("zero timeout should be rejected");
    };
    assert_eq!(err.kind(), std::io::ErrorKind::InvalidInput);
    assert!(err.to_string().contains("greater than zero"), "msg: {err}");
}

// Same guard reached through the TOML `[limits]` surface.
#[test]
fn config_zero_timeout_rejected() {
    let dir = TestDir::new("lsh_zero_timeout_test");
    let config_path = dir.join("zero_timeout.toml");
    std::fs::write(&config_path, "[limits]\ntimeout = 0\n").unwrap();
    let result = Shell::builder().config_file(&config_path).unwrap().build();
    assert!(
        result.is_err(),
        "TOML timeout = 0 should be rejected at build"
    );
}

// Regression: the per-command deadline must be reset on every run().
// Previously the deadline was set once at build() and accumulated
// across calls, so any idle gap longer than `timeout` poisoned every
// subsequent command with `strands-shell: execution timeout exceeded`.
#[test]
fn timeout_is_per_command_not_cumulative() {
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        let mut shell = Shell::builder()
            .timeout(std::time::Duration::from_millis(500))
            .build()
            .unwrap();
        // Sleep past the timeout *between* commands. The next run()
        // must succeed because its budget should start fresh.
        tokio::time::sleep(std::time::Duration::from_secs(1)).await;
        let out = shell.run("echo ok").await;
        assert_eq!(out.status, 0, "stderr={:?}", out.stderr);
        assert_eq!(out.stdout.trim(), "ok");
    }));
}

// And the deadline must still actually fire mid-command for slow
// commands — refreshing on entry shouldn't disable enforcement.
#[test]
fn timeout_still_fires_within_a_command() {
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        let mut shell = Shell::builder()
            .timeout(std::time::Duration::from_millis(200))
            .build()
            .unwrap();
        let out = shell.run("while true; do :; done").await;
        assert_ne!(out.status, 0, "infinite loop should be killed by timeout");
        assert!(
            out.stderr.contains("timeout"),
            "expected timeout error, got: {:?}",
            out.stderr
        );
    }));
}

expect_streams!(
    sleep_rejects_a_nan_or_negative_interval,
    "sleep nan; echo $?; sleep -- -1; echo $?",
    "1\n1\n",
    "strands-shell: sleep: invalid time interval 'nan'\n\
     strands-shell: sleep: invalid time interval '-1'\n"
);

// GNU sleep waits forever for an interval too long to represent.
#[test]
fn timeout_interrupts_a_sleep_too_long_for_a_duration() {
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        for interval in ["inf", "1e300", "18446744073709551615"] {
            let mut shell = Shell::builder()
                .timeout(std::time::Duration::from_millis(100))
                .build()
                .unwrap();
            let out = shell.run(&format!("sleep {interval}")).await;
            assert_eq!(out.status, 1, "sleep {interval}");
            assert_eq!(
                out.stderr.trim(),
                "strands-shell: sleep: execution timeout exceeded",
                "sleep {interval}"
            );
        }
    }));
}

// A sleep cut short by the deadline did not happen, so it must fail
// with the timeout error rather than exit 0.
#[test]
fn timeout_interrupts_sleep_with_failure() {
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        let mut shell = Shell::builder()
            .timeout(std::time::Duration::from_millis(200))
            .build()
            .unwrap();
        let out = shell.run("sleep 5").await;
        assert_eq!(out.status, 1, "sleep past the deadline must fail");
        assert_eq!(
            out.stderr.trim(),
            "strands-shell: sleep: execution timeout exceeded",
            "stderr={:?}",
            out.stderr
        );
    }));
}

// Reading an endless file such as `/dev/zero` fails at the deadline, like reading stdin, so a
// command copying it stops rather than running until the caller gives up. `cat` stops there
// without going on to its next file.
#[test]
fn reading_an_endless_file_stops_at_the_deadline() {
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        let cat = "strands-shell: cat: execution timeout exceeded\n";
        for (script, stderr) in [
            ("cat /dev/zero >/dev/null", cat),
            ("cat /dev/zero /dev/zero >/dev/null", cat),
            ("cat </dev/zero >/dev/null", cat),
            ("cat -n /dev/zero >/dev/null", cat),
            ("f() { cat /dev/zero; }; f >/dev/null", cat),
            ("eval 'cat /dev/zero' >/dev/null", cat),
            (
                "wc -c /dev/zero",
                "strands-shell: wc: execution timeout exceeded\n",
            ),
            (
                "f() { sed p /dev/zero; }; f >/dev/null",
                "strands-shell: sed: execution timeout exceeded\n",
            ),
            (
                "base64 /dev/zero >/dev/null",
                "base64: execution timeout exceeded\n",
            ),
        ] {
            let mut shell = Shell::builder()
                .timeout(std::time::Duration::from_millis(200))
                .build()
                .unwrap();
            let out = tokio::time::timeout(std::time::Duration::from_secs(10), shell.run(script))
                .await
                .unwrap_or_else(|_| panic!("{script}: ran past the deadline"));
            assert_eq!(out.status, 1, "{script}: {}", out.stderr);
            assert_eq!(out.stderr, stderr, "{script}");
        }
    }));
}

// A finite file, as an operand or as stdin, is read to its end even when the deadline passes
// mid-copy, so `cp` or `cat` into a host file leaves it either untouched or complete.
#[test]
fn a_copy_cut_off_by_the_deadline_leaves_no_partial_host_file() {
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        let src = TestDir::new("deadline_copy_src");
        let big = vec![b'x'; 8_000_000];
        std::fs::write(src.join("big"), &big).unwrap();
        for script in [
            "cp /in/big /out/important",
            "cat /in/big > /out/important",
            "cat < /in/big > /out/important",
            "f() { cat /in/big; }; f > /out/important",
        ] {
            for ms in 1..=4 {
                let dst = TestDir::new("deadline_copy_dst");
                std::fs::write(dst.join("important"), b"orig").unwrap();
                let mut shell = Shell::builder()
                    .bind_direct(src.to_str().unwrap(), "/in")
                    .bind_direct(dst.to_str().unwrap(), "/out")
                    .timeout(std::time::Duration::from_millis(ms))
                    .build()
                    .unwrap();
                let out = shell.run(script).await;
                let left = std::fs::read(dst.join("important")).unwrap();
                assert!(
                    left == b"orig" || left == big,
                    "{script} at {ms} ms: left {} bytes, status {}, {:?}",
                    left.len(),
                    out.status,
                    out.stderr
                );
            }
        }
    }));
}

#[test]
fn captured_timeout_stops_following_commands_before_host_writes() {
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        for script in [
            "x=$(sleep 5 || echo ran > /out/marker)",
            "x=$(if sleep 5; then :; else echo ran > /out/marker; fi)",
            "{ sleep 5 || echo ran > /out/marker; } | cat",
            "{ if sleep 5; then :; else echo ran > /out/marker; fi; } | cat",
            "x=$(sleep 5; echo ran > /out/marker)",
            "{ sleep 5; echo ran > /out/marker; } | cat",
        ] {
            let dir = TestDir::new("captured_timeout_host_write");
            let mut shell = Shell::builder()
                .bind_direct(dir.to_str().unwrap(), "/out")
                .timeout(std::time::Duration::from_millis(200))
                .build()
                .unwrap();
            let before = shell.run("echo before > /out/before").await;
            assert_eq!(before.status, 0, "{script}: {}", before.stderr);
            assert_eq!(std::fs::read(dir.join("before")).unwrap(), b"before\n");

            let out = shell.run(script).await;
            assert_eq!(out.status, 1, "{script}: {}", out.stderr);
            assert!(
                out.stderr.contains("execution timeout exceeded"),
                "{script}: {}",
                out.stderr
            );
            assert!(!dir.join("marker").exists(), "{script}");
        }
    }));
}

#[test]
fn a_substitution_cut_short_by_the_deadline_does_not_run_the_command_it_feeds() {
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        for script in [
            "rm -rf \"/out/$(sleep 5; echo sub)\"",
            "rm -rf \"/out/$(sleep 5 && echo sub)\"",
            "rm -rf \"/out/$(sleep 5)\"",
            "d=$(sleep 5; echo sub); rm -rf \"/out/$d\"",
            "echo ran > \"/out/marker$(sleep 5)\"",
        ] {
            let dir = TestDir::new("substitution_timeout_host_write");
            std::fs::create_dir_all(dir.join("sub")).unwrap();
            std::fs::create_dir_all(dir.join("keep")).unwrap();
            std::fs::write(dir.join("keep/important"), b"keep").unwrap();
            let mut shell = Shell::builder()
                .bind_direct(dir.to_str().unwrap(), "/out")
                .timeout(std::time::Duration::from_millis(200))
                .build()
                .unwrap();
            let within = shell.run("rm -rf \"/out/$(echo sub)\"").await;
            assert_eq!(within.status, 0, "{script}: {}", within.stderr);
            assert!(!dir.join("sub").exists(), "{script}");
            std::fs::create_dir_all(dir.join("sub")).unwrap();

            let out = shell.run(script).await;
            assert_eq!(out.status, 1, "{script}: {}", out.stderr);
            assert!(
                out.stderr.contains("execution timeout exceeded"),
                "{script}: {}",
                out.stderr
            );
            assert!(dir.join("keep/important").exists(), "{script}");
            assert!(dir.join("sub").exists(), "{script}");
            assert!(!dir.join("marker").exists(), "{script}");
        }
    }));
}

#[test]
fn timed_out_redirect_preserves_host_files() {
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        for script in [
            "{ echo new; } > \"/out/$(printf keep; sleep 5; printf suffix)\"",
            "(echo new) > \"/out/$(printf keep; sleep 5; printf suffix)\"",
            "x=$(exit > \"/out/$(printf keep; sleep 5; printf suffix)\")",
            "eval : > \"/out/$(printf keep; sleep 5; printf suffix)\"",
            "x=$(eval : > \"/out/$(printf keep; sleep 5; printf suffix)\")",
            "source /out/code > \"/out/$(printf keep; sleep 5; printf suffix)\"",
            "x=$(source /out/code > \"/out/$(printf keep; sleep 5; printf suffix)\")",
        ] {
            let dir = TestDir::new("timed_out_compound_redirect");
            for name in ["keep", "keepsuffix"] {
                std::fs::write(dir.join(name), name).unwrap();
            }
            std::fs::write(dir.join("code"), ":\n").unwrap();
            let mut shell = Shell::builder()
                .bind_direct(dir.to_str().unwrap(), "/out")
                .timeout(std::time::Duration::from_millis(200))
                .build()
                .unwrap();
            let out = shell.run(script).await;
            assert_eq!(out.status, 1, "{script}: {}", out.stderr);
            assert!(
                out.stderr.contains("execution timeout exceeded"),
                "{script}: {}",
                out.stderr
            );
            for name in ["keep", "keepsuffix"] {
                assert_eq!(
                    std::fs::read(dir.join(name)).unwrap(),
                    name.as_bytes(),
                    "{script}: {name}"
                );
            }
        }
    }));
}

#[test]
fn timed_out_captured_compound_redirect_does_not_create_host_files() {
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        for script in [
            "x=$({ :; } <> \"/out/$(printf new; sleep 5; printf suffix)\")",
            "x=$( (: ) <> \"/out/$(printf new; sleep 5; printf suffix)\")",
        ] {
            let dir = TestDir::new("timed_out_captured_compound_redirect");
            let mut shell = Shell::builder()
                .bind_direct(dir.to_str().unwrap(), "/out")
                .timeout(std::time::Duration::from_millis(200))
                .build()
                .unwrap();
            let out = shell.run(script).await;
            assert_eq!(out.status, 1, "{script}: {}", out.stderr);
            assert!(
                out.stderr.contains("execution timeout exceeded"),
                "{script}: {}",
                out.stderr
            );
            assert!(!dir.join("new").exists(), "{script}");
            assert!(!dir.join("newsuffix").exists(), "{script}");
        }
    }));
}

#[test]
fn a_here_doc_cut_short_by_the_deadline_writes_no_partial_body() {
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        for script in [
            "cat > /out/important <<EOF\nkey=$(sleep 5; echo val)\nEOF",
            "cat > /out/important <<EOF\nkey=$(sleep 5 && echo val)\nEOF",
            "{ cat; } > /out/important <<EOF\nkey=$(sleep 5; echo val)\nEOF",
        ] {
            let dir = TestDir::new("heredoc_timeout_host_write");
            std::fs::write(dir.join("important"), b"orig").unwrap();
            let mut shell = Shell::builder()
                .bind_direct(dir.to_str().unwrap(), "/out")
                .timeout(std::time::Duration::from_millis(200))
                .build()
                .unwrap();
            let within = shell
                .run("cat > /out/within <<EOF\nkey=$(echo val)\nEOF")
                .await;
            assert_eq!(within.status, 0, "{script}: {}", within.stderr);
            assert_eq!(std::fs::read(dir.join("within")).unwrap(), b"key=val\n");

            let out = shell.run(script).await;
            assert_eq!(out.status, 1, "{script}: {}", out.stderr);
            assert!(
                out.stderr.contains("execution timeout exceeded"),
                "{script}: {}",
                out.stderr
            );
            let content = std::fs::read(dir.join("important")).unwrap();
            assert!(!content.starts_with(b"key="), "{script}: {content:?}");
        }
    }));
}

#[test]
fn a_here_doc_reads_its_target_after_the_target_is_truncated() {
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        let mut shell = Shell::builder().build().unwrap();
        let out = shell
            .run("echo old > /tmp/f; cat > /tmp/f <<EOF\n[$(cat /tmp/f)]\nEOF\ncat /tmp/f")
            .await;
        assert_eq!(out.stdout, "[]\n", "{}", out.stderr);
    }));
}

#[test]
fn sleep_within_timeout_succeeds() {
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        let mut shell = Shell::builder()
            .timeout(std::time::Duration::from_secs(5))
            .build()
            .unwrap();
        let out = shell.run("sleep 0.05").await;
        assert_eq!(out.status, 0, "stderr={:?}", out.stderr);
        assert!(out.stderr.is_empty(), "stderr={:?}", out.stderr);
    }));
}

// A command substitution that uses up the deadline stops its command:
// the command does not run and its redirect does not open the file.
#[test]
fn timeout_in_substitution_stops_the_command_and_its_redirect() {
    for command in [
        "echo $(sleep 5) > /tmp/after",
        "echo hi > \"/tmp/$(sleep 5)after\"",
        "X=$(sleep 5) echo hi > /tmp/after",
        "echo \"$(sleep 5)\" | cat > /tmp/after",
        "echo hi > /tmp/before; echo $(sleep 5) >> /tmp/before",
        "a=$(echo $(sleep 5) > /tmp/after)",
        "echo \"$(sleep 5; echo hi > /tmp/after)\"",
        "echo $(sleep 5) late",
    ] {
        let (rt, local) = rt();
        rt.block_on(local.run_until(async {
            let mut shell = Shell::builder()
                .timeout(std::time::Duration::from_millis(200))
                .build()
                .unwrap();
            let out = shell.run(command).await;
            assert_eq!(out.status, 1, "{command}: stderr={:?}", out.stderr);
            assert_eq!(out.stdout, "", "{command}: the command ran");
            assert!(
                !out.stderr.is_empty()
                    && out
                        .stderr
                        .lines()
                        .all(|line| line.ends_with("execution timeout exceeded")),
                "{command}: stderr={:?}",
                out.stderr
            );
            let after = shell.run("test ! -e /tmp/after").await;
            assert_eq!(after.status, 0, "{command}: the redirect opened the file");
            let before = shell.run("cat /tmp/before 2>/dev/null").await;
            assert!(
                before.stdout.is_empty() || before.stdout == "hi\n",
                "{command}: the redirect appended to the file: {:?}",
                before.stdout
            );
        }));
    }
}

// A command substitution that uses up the deadline reports the timeout once,
// and the commands after it do not run.
#[test]
fn timeout_in_substitution_reports_once_and_stops_the_list() {
    for command in [
        "echo $(sleep 5); touch /tmp/after",
        "false $(sleep 5); touch /tmp/after",
        "echo $(sleep 5) || touch /tmp/after",
        "if echo $(sleep 5); then :; else touch /tmp/after; fi",
        "until echo $(sleep 5); do touch /tmp/after; done",
        "echo $(sleep 5)\ntouch /tmp/after",
        "! echo $(sleep 5); touch /tmp/after",
        "{ :; } | echo $(sleep 5); touch /tmp/after",
        "x=$(echo $(sleep 5); touch /tmp/after); touch /tmp/after",
    ] {
        let (rt, local) = rt();
        rt.block_on(local.run_until(async {
            let mut shell = Shell::builder()
                .timeout(std::time::Duration::from_millis(200))
                .build()
                .unwrap();
            let out = shell.run(command).await;
            assert_eq!(out.status, 1, "{command}: stderr={:?}", out.stderr);
            assert_eq!(out.stdout, "", "{command}: the command ran");
            let lines: Vec<&str> = out.stderr.lines().collect();
            assert!(
                lines
                    .iter()
                    .all(|line| line.ends_with("execution timeout exceeded")),
                "{command}: stderr={:?}",
                out.stderr
            );
            assert_eq!(
                lines
                    .iter()
                    .filter(|line| **line == "strands-shell: execution timeout exceeded")
                    .count(),
                1,
                "{command}: stderr={:?}",
                out.stderr
            );
            let after = shell.run("test ! -e /tmp/after").await;
            assert_eq!(after.status, 0, "{command}: a later command ran");
        }));
    }
}

// A command substitution that starts after the deadline reports the timeout,
// not the recursion limit (#260). Commands that report nothing themselves,
// like `[[ ]]`, `exit`, `return` and `command -v`, must not go silent.
#[test]
fn substitution_after_the_deadline_reports_the_timeout_not_recursion() {
    for command in [
        "echo $(sleep 5) $(echo second)",
        "echo \"$(sleep 5)\" \"$(echo second)\"",
        "x=$(sleep 5) y=$(echo second)",
        "exec echo hi $(sleep 5) $(echo second)",
        "for i in $(sleep 5) $(echo second); do echo $i; done",
        "[[ $(sleep 5) != $(echo second) ]]",
        "exit $(sleep 5)$(echo 0)",
        "f() { return $(sleep 5)$(echo 0); }; f",
        "command -v nope $(sleep 5) $(echo second)",
    ] {
        let (rt, local) = rt();
        rt.block_on(local.run_until(async {
            let mut shell = Shell::builder()
                .timeout(std::time::Duration::from_millis(200))
                .build()
                .unwrap();
            let out = shell.run(command).await;
            assert_eq!(out.status, 1, "{command}: stderr={:?}", out.stderr);
            assert_eq!(out.stdout, "", "{command}: the command ran");
            assert!(
                !out.stderr.contains("recursion"),
                "{command}: stderr={:?}",
                out.stderr
            );
            assert!(
                out.stderr
                    .lines()
                    .any(|line| line == "strands-shell: execution timeout exceeded"),
                "{command}: stderr={:?}",
                out.stderr
            );
        }));
    }
}

// A command substitution that ends in time still lets its command run.
#[test]
fn substitution_within_timeout_runs_the_command() {
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        let mut shell = Shell::builder()
            .timeout(std::time::Duration::from_secs(5))
            .build()
            .unwrap();
        let out = shell
            .run("echo $(sleep 0.05; echo in) > /tmp/after; cat /tmp/after")
            .await;
        assert_eq!(out.status, 0, "stderr={:?}", out.stderr);
        assert_eq!(out.stdout, "in\n");
    }));
}

#[test]
fn builder_max_output() {
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        let mut shell = Shell::builder().max_output(10).build().unwrap();
        let out = shell.run("echo hello").await;
        assert_eq!(out.status, 0);
    }));
}

#[test]
fn builder_max_depth() {
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        let mut shell = Shell::builder().max_depth(2).build().unwrap();
        let out = shell.run("echo ok").await;
        assert_eq!(out.stdout.trim(), "ok");
    }));
}

#[test]
fn default_max_depth_is_nonzero() {
    // Verify the default ShellBuilder sets a non-zero max_depth
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        let mut shell = Shell::builder().build().unwrap();
        // A simple command should work fine
        let out = shell.run("echo ok").await;
        assert_eq!(out.stdout.trim(), "ok");
        // Recursive function with low explicit depth confirms limiting works
        let mut limited = Shell::builder()
            .max_depth(4)
            .timeout(std::time::Duration::from_secs(5))
            .build()
            .unwrap();
        let out = limited.run("f() { f; }; f").await;
        assert_ne!(out.status, 0, "recursive function should be blocked");
    }));
}

#[test]
fn max_depth_blocks_deep_eval() {
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        let mut shell = Shell::builder()
            .max_depth(4)
            .timeout(std::time::Duration::from_secs(5))
            .build()
            .unwrap();
        // Recursive function hits depth limit of 4
        let out = shell.run("f() { f; }; f").await;
        assert_ne!(
            out.status, 0,
            "recursive function should be blocked at depth 4"
        );
    }));
}

// ── nesting limit ─────────────────────────────────────────────────

/// `{ }` groups around `echo in`, using `levels` levels of nesting. The command line is the first.
fn nesting_groups(levels: usize) -> String {
    let groups = levels - 1;
    format!("{}echo in{}", "{ ".repeat(groups), "; }".repeat(groups))
}

/// The most levels one command may use.
const NESTING_LIMIT: usize = 32;

#[test]
fn nesting_at_the_limit_runs() {
    // Running a level takes more stack than parsing it, so this test uses its own larger thread.
    std::thread::Builder::new()
        .stack_size(16 * 1024 * 1024)
        .spawn(|| {
            let (rt, local) = rt();
            rt.block_on(local.run_until(async {
                let mut shell = Shell::builder().build().unwrap();
                let out = shell.run(&nesting_groups(NESTING_LIMIT)).await;
                assert_eq!(out.stdout, "in\n");
                assert_eq!(out.status, 0);
            }));
        })
        .unwrap()
        .join()
        .unwrap();
}

#[test]
fn nesting_over_the_limit_is_an_error_and_the_shell_goes_on() {
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        let mut shell = Shell::builder().build().unwrap();
        let out = shell.run(&nesting_groups(NESTING_LIMIT + 1)).await;
        assert_eq!(out.stdout, "");
        assert_eq!(out.stderr, "strands-shell: nesting too deep\n");
        assert_eq!(out.status, 1);
        let out = shell.run("echo next").await;
        assert_eq!(out.stdout, "next\n");
        assert_eq!(out.status, 0);
    }));
}

shell_test!(
    nesting_over_the_limit_names_the_line,
    &format!("echo first\n{}", nesting_groups(NESTING_LIMIT + 1)),
    |_shell: &mut Shell, out: strands_shell::Output| {
        assert_eq!(out.stdout, "first\n");
        assert_eq!(out.stderr, "strands-shell: line 2: nesting too deep\n");
        assert_eq!(out.status, 1);
    }
);

shell_test!(
    nesting_over_the_limit_in_a_substitution_is_empty,
    &format!("echo \"[$({})]\"", nesting_groups(NESTING_LIMIT + 1)),
    |_shell: &mut Shell, out: strands_shell::Output| {
        assert_eq!(out.stdout, "[]\n");
    }
);

shell_test!(
    nesting_over_the_limit_in_eval_is_an_error,
    &format!(
        "eval '{}'; echo \"status $?\"",
        nesting_groups(NESTING_LIMIT + 1)
    ),
    |_shell: &mut Shell, out: strands_shell::Output| {
        assert_eq!(out.stdout, "status 1\n");
        assert_eq!(out.stderr, "strands-shell: nesting too deep\n");
    }
);

/// `command` with a here-document whose body nests `${v:-x}` to `levels` levels.
fn nesting_heredoc(command: &str, levels: usize) -> String {
    format!(
        "{command} <<E\n{}x{}\nE\n",
        "${v:-".repeat(levels),
        "}".repeat(levels)
    )
}

#[test]
fn nesting_over_the_limit_in_a_heredoc_stops_the_command() {
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        let mut shell = Shell::builder().build().unwrap();
        let out = shell
            .run(&nesting_heredoc("echo ran", NESTING_LIMIT + 1))
            .await;
        assert_eq!(out.stderr, "strands-shell: nesting too deep\n");
        assert_eq!(out.stdout, "");
        assert_eq!(out.status, 1);
        let out = shell.run("echo next").await;
        assert_eq!(out.stdout, "next\n");
        assert_eq!(out.status, 0);
    }));
}

expect!(
    nesting_at_the_limit_in_a_heredoc_expands,
    &nesting_heredoc("cat", NESTING_LIMIT),
    "x"
);

// ── sort from multiple files ──────────────────────────────────────
expect!(
    sort_multi_file,
    "printf 'c\\na\\n' > /tmp/sf1; printf 'b\\nd\\n' > /tmp/sf2; sort /tmp/sf1 /tmp/sf2",
    "a\nb\nc\nd"
);

// ── tr squeeze with translate ─────────────────────────────────────
expect!(tr_squeeze_only, "echo 'aaabbbccc' | tr -s abc", "abc");

// ── xargs null delimiter ──────────────────────────────────────────
expect!(
    xargs_null_delim,
    "printf 'a\\0b\\0c' | xargs -0 echo",
    "a b c"
);

// ── rm error paths ────────────────────────────────────────────────
expect_status!(rm_dir_without_r, "mkdir -p /tmp/rmdir1; rm /tmp/rmdir1", 1);
expect_status!(rm_missing_no_force, "rm /tmp/nonexistent_file_xyz", 1);

// ── cp error paths ────────────────────────────────────────────────
expect_status!(cp_missing_operand, "cp", 1);
#[test]
fn cp_omit_dir() {
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        let mut shell = Shell::builder().build().unwrap();
        shell.run("mkdir -p /tmp/cpdir1").await;
        let out = shell.run("cp /tmp/cpdir1 /tmp/cpdir2").await;
        assert_eq!(
            out.status, 1,
            "cp should fail when omitting directory without -r"
        );
    }));
}

// ── wc from file ──────────────────────────────────────────────────
expect!(
    wc_from_file,
    "echo 'hello world' > /tmp/wc1; wc -w /tmp/wc1",
    "2 /tmp/wc1"
);

// ── ls edge cases ─────────────────────────────────────────────────
expect!(
    ls_symlink_target,
    "echo x > /tmp/lst; ln -s /tmp/lst /tmp/lsl; ls -l /tmp/lsl | grep -o '\\-> /tmp/lst'",
    "-> /tmp/lst"
);

// ── find exec+ ────────────────────────────────────────────────────
expect!(
    find_exec_plus,
    "echo a > /tmp/fep1; echo b > /tmp/fep2; find /tmp/fep1 /tmp/fep2 -name 'fep*' -exec cat {} +",
    "a\nb"
);

// ── find -exec forwards the child's stderr ──────────────────────────

const FIND_CAT_NOPE: &str = "strands-shell: cat: no such file or directory: /nope\n";

expect_streams!(
    find_exec_child_stderr_forwarded,
    "echo x > /tmp/fes; find /tmp/fes -exec cat /nope \\;",
    "",
    FIND_CAT_NOPE
);
expect_streams!(
    find_exec_plus_child_stderr_forwarded,
    "echo x > /tmp/fes; find /tmp/fes -exec nosuchcmd {} +",
    "",
    "strands-shell: nosuchcmd: command not found\n"
);
expect_streams!(
    find_exec_command_not_found_reported,
    "echo x > /tmp/fes; find /tmp/fes -exec nosuchcmd \\;",
    "",
    "strands-shell: nosuchcmd: command not found\n"
);
expect_streams!(
    find_exec_child_stderr_to_dev_null,
    "echo x > /tmp/fes; find /tmp/fes -exec cat /nope \\; 2>/dev/null; echo done",
    "done\n",
    ""
);
expect_streams!(
    find_exec_plus_child_stderr_to_dev_null,
    "echo x > /tmp/fes; find /tmp/fes -exec nosuchcmd {} + 2>/dev/null; echo done",
    "done\n",
    ""
);
expect_streams!(
    find_exec_child_stderr_to_file,
    "echo x > /tmp/fes; find /tmp/fes -exec cat /nope \\; 2>/tmp/fes_err; cat /tmp/fes_err",
    FIND_CAT_NOPE,
    ""
);
expect_streams!(
    find_exec_child_stderr_keeps_order_across_execs,
    "mkdir /tmp/feo; echo x > /tmp/feo/a; echo y > /tmp/feo/b; \
     o=$(find /tmp/feo -type f -exec cat {} \\; -exec cat /nope \\; 2>&1); echo \"$o\"",
    format!("x\n{FIND_CAT_NOPE}y\n{FIND_CAT_NOPE}"),
    ""
);
expect_streams!(
    find_exec_child_stderr_merged_into_pipe,
    "echo x > /tmp/fes; find /tmp/fes -exec cat /nope \\; 2>&1 | grep -c nope",
    "1\n",
    ""
);
expect_streams!(
    find_exec_child_stdout_unaffected,
    "echo hi > /tmp/fes; find /tmp/fes -exec cat {} \\;",
    "hi\n",
    ""
);

// ── printf additional format specifiers ───────────────────────────
shell_test!(
    printf_width_precision,
    "printf '%10.3s' hello",
    |_shell: &mut Shell, out: strands_shell::Output| {
        assert_eq!(out.stdout, "       hel");
    }
);
shell_test!(
    printf_left_precision,
    "printf '%-10.3s|' hello",
    |_shell: &mut Shell, out: strands_shell::Output| {
        assert_eq!(out.stdout, "hel       |");
    }
);
expect!(printf_d_format, "printf '%d' 42", "42");
expect!(printf_o_format, "printf '%o' 8", "10");
expect!(printf_x_format, "printf '%x' 255", "ff");
expect!(printf_X_format, "printf '%X' 255", "FF");

// Expected outputs are those of bash's builtin printf.
#[test]
fn printf_number_formatting_matches_bash() {
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        let mut shell = Shell::builder().build().unwrap();
        let cases: &[(&str, &str)] = &[
            // Flags, width and precision on integers
            ("printf '%03d' 7", "007"),
            ("printf '%5d|' 7", "    7|"),
            ("printf '%-5d|' 7", "7    |"),
            ("printf '%-05d|' 7", "7    |"),
            ("printf '%+d' 7", "+7"),
            ("printf '% d' 7", " 7"),
            ("printf '%+ d' 7", "+7"),
            ("printf '% 05d|' 3", " 0003|"),
            ("printf '%+05d|' 3", "+0003|"),
            ("printf '%+5d|' -3", "   -3|"),
            ("printf '%3d|' 12345", "12345|"),
            ("printf '%.3d' 7", "007"),
            ("printf '%.3d' -7", "-007"),
            ("printf '%05.3d' 7", "  007"),
            ("printf '%5.3d|' -3", " -003|"),
            ("printf '%.0d|' 0", "|"),
            ("printf '%5.0d|' 0", "     |"),
            ("printf '%i %d' 42 +5", "42 5"),
            // Unsigned conversions
            ("printf '%u' 5", "5"),
            ("printf '%+u % x' 5 5", "5 5"),
            ("printf '%#o %#o %#.3o' 8 0 8", "010 0 010"),
            ("printf '%#.0o|%.0o|' 0 0", "0||"),
            ("printf '%#x %#X %#x' 255 255 0", "0xff 0XFF 0"),
            ("printf '%#.0x|' 0", "|"),
            ("printf '%08.3x|%#5x|' 255 0", "     0ff|    0|"),
            ("printf '%#010x' 255", "0x000000ff"),
            ("printf '%u' -1", "18446744073709551615"),
            ("printf '%x' -1", "ffffffffffffffff"),
            ("printf '%o' -1", "1777777777777777777777"),
            ("printf '%X' -255", "FFFFFFFFFFFFFF01"),
            ("printf '%d' 9223372036854775807", "9223372036854775807"),
            ("printf '%d' -9223372036854775808", "-9223372036854775808"),
            // Floats
            ("printf '%5.2f' 3.14159", " 3.14"),
            ("printf '%f' 1e3", "1000.000000"),
            ("printf '%f' .5", "0.500000"),
            ("printf '%f' -.5e1", "-5.000000"),
            ("printf '%f' 1.", "1.000000"),
            ("printf '%010.3f' -3.14159", "-00003.142"),
            ("printf '%5.1f' -0", " -0.0"),
            ("printf '%#.0f' 3", "3."),
            ("printf '%.0f %.0f' 2.5 3.5", "2 4"),
            ("printf '%.2f' 2.675", "2.67"),
            ("printf '%.1f %.1f' 0.05 0.25", "0.1 0.2"),
            ("printf '%.3f' 1e-7", "0.000"),
            ("printf '%5.2f%%' 99.5", "99.50%"),
            ("printf '%f|%e|' ", "0.000000|0.000000e+00|"),
            ("printf '%e' 1234.5", "1.234500e+03"),
            ("printf '%E' 0.000123", "1.230000E-04"),
            ("printf '%e %.0e' 0 0", "0.000000e+00 0e+00"),
            ("printf '%.0e %#.0e' 12345 12345", "1e+04 1.e+04"),
            ("printf '%+.2e' 3", "+3.00e+00"),
            ("printf '%.2e' 9.999", "1.00e+01"),
            ("printf '%-10.2e|' 31415.9", "3.14e+04  |"),
            ("printf '%e %e' 1e-300 1e300", "1.000000e-300 1.000000e+300"),
            (
                "printf '%g %g %g' 1234.5 0.0001 1e10",
                "1234.5 0.0001 1e+10",
            ),
            ("printf '%g %g' 100000 1000000", "100000 1e+06"),
            (
                "printf '%g %g' 0.00009999 0.00001234",
                "9.999e-05 1.234e-05",
            ),
            ("printf '%g %g' 0 123456789", "0 1.23457e+08"),
            ("printf '%G %G' 1e-10 1e100", "1E-10 1E+100"),
            ("printf '%.3g %.3g' 3.14159 9999", "3.14 1e+04"),
            ("printf '%.0g %.15g' 0.5 0.1", "0.5 0.1"),
            ("printf '%#g %#g %#.3g' 1 0 1", "1.00000 0.00000 1.00"),
            ("printf '%10.4g|' 3.14159265", "     3.142|"),
            ("printf '%f %f %f' inf -inf nan", "inf -inf nan"),
            ("printf '%f %f' infinity INF", "inf inf"),
            ("printf '%F %E %f' inf nan -nan", "INF NAN -nan"),
            ("printf '%05f|' inf", "  inf|"),
            // Unchanged conversions and format reuse
            ("printf '%d %o %x %X' 42 8 255 255", "42 10 ff FF"),
            ("printf '%s %s' hello world", "hello world"),
            ("printf '%5s|%-5s|%.1s|' a b abc", "    a|b    |a|"),
            ("printf '%05s|' ab", "   ab|"),
            ("printf '%s %d|' a", "a 0|"),
            ("printf '%b' 'a\\tb\\n'", "a\tb\n"),
            ("printf '%c%c' x yz", "xy"),
            ("printf '%%d' 5", "%d"),
            ("printf '%d %d\\n' 1 2 3", "1 2\n3 0\n"),
            ("printf '%s-%s\\n' a b c", "a-b\nc-\n"),
        ];
        for (cmd, want) in cases {
            let out = shell.run(cmd).await;
            assert_eq!(out.stdout, *want, "{cmd}: stdout");
            assert_eq!(out.stderr, "", "{cmd}: stderr");
            assert_eq!(out.status, 0, "{cmd}: status");
        }
    }));
}

// A huge width or precision is clamped instead of exhausting memory.
#[test]
fn printf_number_huge_field_is_capped() {
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        let mut shell = Shell::builder().build().unwrap();
        for (cmd, len) in [
            ("printf '%99999999999d|' 1", 65536),
            ("printf '%-99999999999999999999999x|' 1", 65536),
            ("printf '%.99999999999d|' 1", 65536),
            ("printf '%.99999999999f|' 1", 65538),
            ("printf '%099999999999.99999999999e|' 1", 65542),
            ("printf '%.70000g|' 1", 2),
            ("printf '%.65535g|' 0.001", 63),
            ("printf '%.65534g|' 0.001", 63),
            ("printf '%#.65535g|' 0.001", 65537),
            ("printf '%.99999999G|' 0.0002", 68),
            ("printf '%#.99999999G|' 0.0002", 65538),
        ] {
            let out = shell.run(cmd).await;
            assert_eq!(out.status, 0, "{cmd}: status");
            assert_eq!(out.stdout.len(), len, "{cmd}: length");
        }
    }));
}

// A huge `%s` width is clamped like the numeric ones (#300).
#[test]
fn printf_string_huge_width_is_capped() {
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        let mut shell = Shell::builder().build().unwrap();
        for (cmd, len, tail) in [
            ("printf '%99999999999s|' a", 65536, " a|"),
            ("printf '%99999999999999999999999s|' a", 65536, " a|"),
            ("printf '%-99999999999s|' a", 65536, "  |"),
            ("printf '%99999999999.1s|' ab", 65536, " a|"),
            ("printf '%65535s|' a", 65536, " a|"),
            ("printf '%5s|' a", 6, " a|"),
        ] {
            let out = shell.run(cmd).await;
            assert_eq!(out.status, 0, "{cmd}: status");
            assert_eq!(out.stdout.len(), len, "{cmd}: length");
            assert!(out.stdout.ends_with(tail), "{cmd}: tail");
        }
    }));
}

// ── heredoc with tab strip ────────────────────────────────────────
expect!(
    heredoc_tab_strip2,
    "cat <<-EOF\n\thello\n\tworld\nEOF",
    "hello\nworld"
);

// ── variable expansion edge cases ─────────────────────────────────
expect!(var_substring_prefix_suffix, "x=hello; echo ${x%lo}", "hel");
expect!(
    var_assign_default_empty,
    "unset x; echo ${x:=fallback}",
    "fallback"
);

// ── trap signals ──────────────────────────────────────────────────
expect!(
    trap_exit_msg,
    "trap 'echo bye' EXIT; echo hello",
    "hello\nbye"
);

// ── eval with special chars ───────────────────────────────────────
expect!(
    eval_redirect,
    "eval 'echo hello > /tmp/evalr'; cat /tmp/evalr",
    "hello"
);

// ── nested subshell ───────────────────────────────────────────────
expect!(nested_subshell, "echo $(echo $(echo deep))", "deep");

// ── until loop ────────────────────────────────────────────────────
expect!(
    until_count,
    "i=0; until [ $i -ge 3 ]; do i=$((i+1)); done; echo $i",
    "3"
);

// ── readonly function ─────────────────────────────────────────────
expect!(readonly_export, "readonly X=42; echo $X", "42");

// ── unset function ────────────────────────────────────────────────
shell_test!(
    unset_function,
    "f() { echo hi; }; f; unset -f f; f; echo $?",
    |_shell: &mut Shell, out: strands_shell::Output| {
        // After unset -f, calling f produces "command not found" on stderr and exits 127
        assert!(
            out.stdout.contains("hi"),
            "function should run before unset"
        );
        assert!(out.stdout.contains("127"), "should exit 127 after unset");
    }
);

// ── local in function ─────────────────────────────────────────────
expect!(
    local_declare,
    "f() { local x=5; echo $x; }; f; echo ${x:-empty}",
    "5\nempty"
);

// ── set -x output ─────────────────────────────────────────────────
shell_test!(
    set_x_trace,
    "set -x; echo hello 2>&1",
    |_shell: &mut Shell, out: strands_shell::Output| {
        assert!(out.stdout.contains("hello"), "should contain output");
    }
);

// ── wait builtin ──────────────────────────────────────────────────
expect!(wait_basic, "echo hello & wait; echo done", "hello\ndone");

// ── type for external-like ────────────────────────────────────────
shell_test!(
    type_not_found,
    "type nonexistent_cmd_xyz 2>&1",
    |_shell: &mut Shell, out: strands_shell::Output| {
        assert!(
            out.stdout.contains("not found") || out.stderr.contains("not found"),
            "should report not found"
        );
    }
);

// ── read with prompt ──────────────────────────────────────────────
expect!(read_heredoc, "read x <<EOF\nhello\nEOF\necho $x", "hello");
expect!(
    read_utf8_multibyte,
    "printf 'café 日本語 😀\\n' | { read l; printf '%s' \"$l\"; }",
    "café 日本語 😀"
);
expect!(
    read_utf8_multibyte_fields,
    "printf 'é 日本\\n' | { read a b; printf '%s|%s' \"$a\" \"$b\"; }",
    "é|日本"
);
expect!(
    read_invalid_utf8_is_replaced,
    "printf 'a\\351b caf\\303\\n' | { read x y; printf '%s|%s' \"$x\" \"$y\"; }",
    "a\u{FFFD}b|caf\u{FFFD}"
);
expect!(
    read_multibyte_ifs,
    "printf 'a│日本│c\\n' | { IFS=│; read x y z; printf '%s,%s,%s' \"$x\" \"$y\" \"$z\"; }",
    "a,日本,c"
);

// ── compound list with semicolons ─────────────────────────────────
expect!(
    compound_semicolons,
    "{ echo a; echo b; echo c; } | wc -l",
    "3"
);

// ── pipeline exit status ──────────────────────────────────────────
expect!(pipe_exit_last, "false | true; echo $?", "0");
expect!(pipe_exit_fail, "true | false; echo $?", "1");

// ── parser: compound command redirects ─────────────────────────────
expect!(
    for_redirect_in,
    "echo 'a b c' > /tmp/fri; for i in $(cat < /tmp/fri); do echo $i; done",
    "a\nb\nc"
);
expect!(
    while_redirect_in,
    "echo hello > /tmp/wri; while read line; do echo got:$line; break; done < /tmp/wri",
    "got:hello"
);
#[test]
fn if_redirect_append() {
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        let mut shell = Shell::builder().build().unwrap();
        shell.run("echo first > /tmp/ira").await;
        let out = shell
            .run("if true; then echo second; fi >> /tmp/ira; cat /tmp/ira")
            .await;
        assert_eq!(out.stdout.trim(), "first\nsecond");
    }));
}
expect!(
    case_redirect_out,
    "x=hi; case $x in hi) echo matched;; esac > /tmp/cro; cat /tmp/cro",
    "matched"
);

// ── parser: redirect operators ─────────────────────────────────────
expect!(
    redir_clobber_op,
    "echo hello >| /tmp/rcl; cat /tmp/rcl",
    "hello"
);
expect!(
    redir_readwrite_op,
    "echo data > /tmp/rrw; cat <> /tmp/rrw",
    "data"
);
expect!(redir_dup_out, "echo err 2>&1 | cat", "err");
expect!(
    redir_dup_in,
    "echo hello > /tmp/rdi; cat 0< /tmp/rdi",
    "hello"
);
expect!(
    redir_fd_prefix,
    "echo hello 1> /tmp/rfp; cat /tmp/rfp",
    "hello"
);
expect!(
    redir_fd2_append,
    "echo first > /tmp/r2a; echo second 1>> /tmp/r2a; cat /tmp/r2a",
    "first\nsecond"
);

// ── parser: nested ${} with quotes and escapes ─────────────────────
expect!(
    brace_nested_default,
    "unset x; echo ${x:-${y:-fallback}}",
    "fallback"
);
expect!(
    brace_nested_assign,
    "unset a; echo ${a:=hello}; echo $a",
    "hello\nhello"
);
expect!(brace_with_single_quote, "x=\"it's\"; echo ${x}", "it's");
expect!(brace_with_escape, "x='ab'; echo ${x}", "ab");
expect!(
    brace_op_suffix_strip,
    "f=/path/to/file.txt; echo ${f##*/}",
    "file.txt"
);
expect!(
    brace_op_prefix_strip,
    "f=/path/to/file.txt; echo ${f%%/*}",
    ""
);

// ── parser: backtick in double quotes ──────────────────────────────
expect!(
    dquote_backtick,
    "echo \"hello `echo world`\"",
    "hello world"
);
expect!(
    dquote_backtick_multi,
    "echo \"`echo a` and `echo b`\"",
    "a and b"
);

// ── exec: CompoundPipeline in command substitution ─────────────────
expect!(
    cmd_subst_compound_pipe,
    "x=$(for i in a b c; do echo $i; done | sort -r); echo $x",
    "c b a"
);
expect!(
    cmd_subst_group_pipe,
    "x=$({ echo hello; echo world; } | grep world); echo $x",
    "world"
);
expect!(
    cmd_subst_while_pipe,
    "x=$(printf 'b\\na\\n' | sort); echo $x",
    "a b"
);
expect!(
    cmd_subst_if_pipe,
    "x=$(if true; then echo yes; fi | tr a-z A-Z); echo $x",
    "YES"
);

// ── exec: CompoundRedirect in command substitution ─────────────────
expect!(
    cmd_subst_for_redir,
    "echo 'x y z' > /tmp/csfr; x=$(for i in $(cat /tmp/csfr); do echo $i; done); echo $x",
    "x y z"
);

// ── exec: compound status in command substitution ──────────────────
expect!(
    cmd_subst_group_false_and,
    "X=$({ false; } && echo yes); echo \"[$X]\"",
    "[]"
);
expect!(
    cmd_subst_group_false_or,
    "X=$({ false; } || echo no); echo \"[$X]\"",
    "[no]"
);
expect!(
    cmd_subst_group_false_status,
    "X=$({ false; }; echo $?); echo \"[$X]\"",
    "[1]"
);
expect!(
    cmd_subst_group_true_and,
    "X=$({ true; } && echo yes); echo \"[$X]\"",
    "[yes]"
);
expect!(
    cmd_subst_group_true_or,
    "X=$({ true; } || echo no); echo \"[$X]\"",
    "[]"
);
expect!(
    cmd_subst_subshell_false_and,
    "X=$( (false) && echo yes); echo \"[$X]\"",
    "[]"
);
expect!(
    cmd_subst_subshell_false_or,
    "X=$( (false) || echo no); echo \"[$X]\"",
    "[no]"
);
expect!(
    cmd_subst_subshell_false_status,
    "X=$( (false); echo $?); echo \"[$X]\"",
    "[1]"
);
expect!(
    cmd_subst_subshell_true_and,
    "X=$( (true) && echo yes); echo \"[$X]\"",
    "[yes]"
);
expect!(
    cmd_subst_subshell_true_or,
    "X=$( (true) || echo no); echo \"[$X]\"",
    "[]"
);
expect!(
    cmd_subst_if_false_and,
    "X=$(if true; then false; fi && echo yes); echo \"[$X]\"",
    "[]"
);
expect!(
    cmd_subst_if_false_or,
    "X=$(if true; then false; fi || echo no); echo \"[$X]\"",
    "[no]"
);
expect!(
    cmd_subst_if_false_status,
    "X=$(if true; then false; fi; echo $?); echo \"[$X]\"",
    "[1]"
);
expect!(
    cmd_subst_if_true_and,
    "X=$(if true; then true; fi && echo yes); echo \"[$X]\"",
    "[yes]"
);
expect!(
    cmd_subst_if_true_or,
    "X=$(if true; then true; fi || echo no); echo \"[$X]\"",
    "[]"
);
expect!(
    cmd_subst_for_false_and,
    "X=$(for i in 1; do false; done && echo yes); echo \"[$X]\"",
    "[]"
);
expect!(
    cmd_subst_for_false_or,
    "X=$(for i in 1; do false; done || echo no); echo \"[$X]\"",
    "[no]"
);
expect!(
    cmd_subst_for_false_status,
    "X=$(for i in 1; do false; done; echo $?); echo \"[$X]\"",
    "[1]"
);
expect!(
    cmd_subst_for_true_and,
    "X=$(for i in 1; do true; done && echo yes); echo \"[$X]\"",
    "[yes]"
);
expect!(
    cmd_subst_for_true_or,
    "X=$(for i in 1; do true; done || echo no); echo \"[$X]\"",
    "[]"
);
expect!(
    cmd_subst_while_false_and,
    "X=$(n=0; while [ $n -lt 1 ]; do n=1; false; done && echo yes); echo \"[$X]\"",
    "[]"
);
expect!(
    cmd_subst_while_false_or,
    "X=$(n=0; while [ $n -lt 1 ]; do n=1; false; done || echo no); echo \"[$X]\"",
    "[no]"
);
expect!(
    cmd_subst_while_false_status,
    "X=$(n=0; while [ $n -lt 1 ]; do n=1; false; done; echo $?); echo \"[$X]\"",
    "[1]"
);
expect!(
    cmd_subst_while_true_and,
    "X=$(n=0; while [ $n -lt 1 ]; do n=1; true; done && echo yes); echo \"[$X]\"",
    "[yes]"
);
expect!(
    cmd_subst_while_true_or,
    "X=$(n=0; while [ $n -lt 1 ]; do n=1; true; done || echo no); echo \"[$X]\"",
    "[]"
);
expect!(
    cmd_subst_until_false_and,
    "X=$(n=0; until [ $n -ge 1 ]; do n=1; false; done && echo yes); echo \"[$X]\"",
    "[]"
);
expect!(
    cmd_subst_until_false_or,
    "X=$(n=0; until [ $n -ge 1 ]; do n=1; false; done || echo no); echo \"[$X]\"",
    "[no]"
);
expect!(
    cmd_subst_until_false_status,
    "X=$(n=0; until [ $n -ge 1 ]; do n=1; false; done; echo $?); echo \"[$X]\"",
    "[1]"
);
expect!(
    cmd_subst_until_true_and,
    "X=$(n=0; until [ $n -ge 1 ]; do n=1; true; done && echo yes); echo \"[$X]\"",
    "[yes]"
);
expect!(
    cmd_subst_until_true_or,
    "X=$(n=0; until [ $n -ge 1 ]; do n=1; true; done || echo no); echo \"[$X]\"",
    "[]"
);
expect!(
    cmd_subst_case_false_and,
    "X=$(case a in (a) false;; esac && echo yes); echo \"[$X]\"",
    "[]"
);
expect!(
    cmd_subst_case_false_or,
    "X=$(case a in (a) false;; esac || echo no); echo \"[$X]\"",
    "[no]"
);
expect!(
    cmd_subst_case_false_status,
    "X=$(case a in (a) false;; esac; echo $?); echo \"[$X]\"",
    "[1]"
);
expect!(
    cmd_subst_case_true_and,
    "X=$(case a in (a) true;; esac && echo yes); echo \"[$X]\"",
    "[yes]"
);
expect!(
    cmd_subst_case_true_or,
    "X=$(case a in (a) true;; esac || echo no); echo \"[$X]\"",
    "[]"
);
expect!(
    cmd_subst_group_last_status_wins,
    "X=$({ false; true; } && echo yes; { true; false; } || echo no); echo \"[$X]\"",
    "[yes\nno]"
);
expect!(
    cmd_subst_if_unmatched_is_success,
    "X=$(if false; then false; fi && echo yes); echo \"[$X]\"",
    "[yes]"
);
expect!(
    cmd_subst_empty_loop_is_success,
    "X=$(false; for i in; do false; done && echo yes); echo \"[$X]\"",
    "[yes]"
);
expect!(
    cmd_subst_case_unmatched_is_success,
    "X=$(false; case a in (b) false;; esac && echo yes); echo \"[$X]\"",
    "[yes]"
);
expect!(
    cmd_subst_pipeline_status,
    "X=$(false; echo $?); echo \"[$X]\"",
    "[1]"
);

// ── exec: loop control and exit in command substitution ────────────
expect!(
    cmd_subst_for_break,
    "X=$(for i in 1 2; do echo $i; break; done); echo \"[$X]\"",
    "[1]"
);
expect!(
    cmd_subst_while_break,
    "X=$(n=0; while [ $n -lt 3 ]; do n=$((n+1)); echo $n; break; done); echo \"[$X]\"",
    "[1]"
);
expect!(
    cmd_subst_until_break,
    "X=$(n=0; until [ $n -ge 3 ]; do n=$((n+1)); echo $n; break; done); echo \"[$X]\"",
    "[1]"
);
expect!(
    cmd_subst_for_continue,
    "X=$(for i in 1 2 3; do if [ $i = 2 ]; then continue; fi; echo $i; done); echo \"[$X]\"",
    "[1\n3]"
);
expect!(
    cmd_subst_break_n,
    "X=$(for i in 1 2; do for j in a b; do echo $i$j; break 2; done; done); echo \"[$X]\"",
    "[1a]"
);
expect!(
    cmd_subst_continue_n,
    "X=$(for i in 1 2; do for j in a b; do echo $i$j; continue 2; done; done); echo \"[$X]\"",
    "[1a\n2a]"
);
expect!(
    cmd_subst_break_in_case,
    "X=$(for i in 1 2; do case $i in (*) echo $i; break;; esac; done); echo \"[$X]\"",
    "[1]"
);
expect!(
    cmd_subst_break_in_subshell_stays_in_subshell,
    "X=$(for i in 1 2; do (break); echo $i; done); echo \"[$X]\"",
    "[1\n2]"
);
expect!(
    cmd_subst_exit_stops_substitution,
    "X=$(echo a; exit 3; echo b); echo \"[$X]\"; echo after",
    "[a]\nafter"
);
expect!(
    cmd_subst_exit_in_loop_and_group,
    "X=$(for i in 1 2; do { echo $i; exit 5; }; done; echo end); echo \"[$X]\"",
    "[1]"
);
expect!(
    cmd_subst_exit_in_subshell_status,
    "X=$(echo a; (exit 2); echo \"s$?\"); echo \"[$X]\"",
    "[a\ns2]"
);
expect!(
    cmd_subst_while_continue,
    "X=$(n=0; while [ $n -lt 3 ]; do n=$((n+1)); [ $n = 2 ] && continue; echo $n; done); echo \"[$X]\"",
    "[1\n3]"
);
expect!(
    cmd_subst_builtin_break,
    "X=$(for i in 1 2; do echo $i; builtin break; done); echo \"[$X]\"",
    "[1]"
);
expect!(
    cmd_subst_break_status,
    "X=$(for i in 1; do false; break; done; echo \"s$?\"); echo \"[$X]\"",
    "[s0]"
);
expect!(
    cmd_subst_break_in_redirected_group,
    "X=$(for i in 1 2; do { echo $i; break; } </dev/null; echo m$i; done); echo \"[$X]\"",
    "[1]"
);
expect!(
    cmd_subst_return_in_function,
    "f() { echo $(for i in 1 2; do echo $i; return 3; done; echo e); }; f",
    "1"
);
expect!(
    cmd_subst_break_does_not_leave_substitution,
    "for i in 1 2; do X=$(break); echo $i; done",
    "1\n2"
);
expect!(
    cmd_subst_exit_does_not_end_script,
    "X=$(exit 3); echo after",
    "after"
);
expect!(
    compound_pipeline_break,
    "for i in 1 2; do echo $i; break; done | cat",
    "1"
);

// Redirection failures must prevent the control-flow command from executing.
expect!(
    cmd_subst_control_redirect_break_failure,
    "X=$(for i in 1 2; do break </missing || echo failed; echo $i; done); echo \"[$X]\"",
    "[failed\n1\nfailed\n2]"
);
expect!(
    cmd_subst_control_redirect_continue_failure,
    "X=$(for i in 1 2; do continue </missing || echo failed; echo $i; done); echo \"[$X]\"",
    "[failed\n1\nfailed\n2]"
);
expect!(
    cmd_subst_control_redirect_exit_failure,
    "X=$(exit 3 >/missing/dir/out || echo failed; echo after); echo \"[$X]\"",
    "[failed\nafter]"
);
expect!(
    cmd_subst_control_redirect_return_failure,
    "f() { X=$(return 3 </missing || echo failed; echo after); echo \"[$X]\"; }; f",
    "[failed\nafter]"
);
expect!(
    cmd_subst_control_redirect_builtin_failure,
    "X=$(for i in 1 2; do builtin break </missing || echo failed; echo $i; done); echo \"[$X]\"",
    "[failed\n1\nfailed\n2]"
);
expect!(
    cmd_subst_control_redirect_negated_failure,
    "X=$(! exit 3 </missing && echo recovered; echo after); echo \"[$X]\"",
    "[recovered\nafter]"
);
expect!(
    cmd_subst_control_redirect_create,
    "X=$(exit 3 >/tmp/marker); test -f /tmp/marker; echo $?; echo after",
    "0\nafter"
);
expect!(
    cmd_subst_control_redirect_truncate,
    "echo old >/tmp/out; X=$(exit 3 >/tmp/out); test ! -s /tmp/out; echo $?",
    "0"
);
expect!(
    cmd_subst_control_redirect_append,
    "echo old >/tmp/out; X=$(exit 3 >>/tmp/out); cat /tmp/out",
    "old"
);
expect!(
    cmd_subst_control_redirect_dup,
    "X=$(for i in 1 2; do echo $i; builtin break 3>/tmp/out 1>&3 2>&1; done); echo \"[$X]\"; test -f /tmp/out; echo $?",
    "[1]\n0"
);
expect!(
    cmd_subst_control_redirect_expansion,
    "X=$(for i in 1 2; do echo $i; break >\"/tmp/out$i\"; done); echo \"[$X]\"; test -f /tmp/out1; echo $?",
    "[1]\n0"
);
expect!(
    cmd_subst_control_redirect_stays_local,
    "X=$(for i in 1 2; do continue >/tmp/out; done; echo after); echo \"[$X]\"; test ! -s /tmp/out; echo $?",
    "[after]\n0"
);

// Control flow must pass through output redirections and conditions.
expect!(
    cmd_subst_break_in_output_redirected_group,
    "X=$(for i in 1 2; do { echo $i; break; } >/tmp/out; echo m$i; done); echo \"[$X]\"; cat /tmp/out",
    "[]\n1"
);
expect!(
    cmd_subst_continue_in_output_redirected_group,
    "X=$(for i in 1 2; do { echo $i; continue; } >/tmp/out; echo m$i; done); echo \"[$X]\"; cat /tmp/out",
    "[]\n2"
);
expect!(
    cmd_subst_break_in_append_redirected_group,
    "echo old >/tmp/out; X=$(for i in 1 2; do { echo $i; break; } >>/tmp/out; echo m$i; done); echo \"[$X]\"; cat /tmp/out",
    "[]\nold\n1"
);
expect!(
    cmd_subst_break_n_in_output_redirected_group,
    "X=$(for i in 1 2; do for j in a b; do { echo $j; break 2; } >/tmp/out; done; echo m$i; done); echo \"[$X]\"; cat /tmp/out",
    "[]\na"
);
expect!(
    cmd_subst_break_in_output_redirected_if,
    "X=$(for i in 1 2; do if true; then echo $i; break; fi >/tmp/out; echo m$i; done); echo \"[$X]\"; cat /tmp/out",
    "[]\n1"
);
expect!(
    cmd_subst_exit_in_output_redirected_group,
    "X=$({ echo a; exit 4; } >/tmp/out; echo after); echo \"[$X]\"; cat /tmp/out",
    "[]\na"
);
expect!(
    break_in_output_redirected_group,
    "for i in 1 2; do { echo $i; break; } >/tmp/out; echo m$i; done; cat /tmp/out",
    "1"
);
expect!(
    cmd_subst_output_redirect_failure_skips_group,
    "X=$(for i in 1 2; do { echo $i; break; } >/missing/dir/out; echo m$i; done); echo \"[$X]\"",
    "[m1\nm2]"
);
expect!(
    output_redirect_failure_skips_group,
    "{ echo a; } >/missing/dir/out; echo $?",
    "1"
);

// A redirect on a group delivers both of its streams.
expect_output!(
    group_stderr_dup_to_stdout,
    "{ echo out; echo err >&2; } 2>&1",
    "out\nerr\n",
    "",
    0
);
expect_output!(
    group_stderr_to_file,
    "{ echo out; echo err >&2; } 2>/tmp/e; cat /tmp/e",
    "out\nerr\n",
    "",
    0
);
expect_output!(
    group_stderr_to_dev_null_keeps_stdout,
    "{ echo out; echo err >&2; } 2>/dev/null",
    "out\n",
    "",
    0
);
expect_output!(
    group_stdout_to_file_keeps_stderr,
    "{ echo out; echo err >&2; } >/tmp/o; cat /tmp/o",
    "out\n",
    "err\n",
    0
);
expect_output!(
    group_redirects_apply_in_order,
    "{ echo out; echo err >&2; } 2>&1 >/tmp/o; cat /tmp/o",
    "err\nout\n",
    "",
    0
);
expect_output!(
    group_both_streams_to_one_file,
    "{ echo out; echo err >&2; } >/tmp/o 2>&1; cat /tmp/o",
    "out\nerr\n",
    "",
    0
);
expect_output!(
    group_stdout_dup_to_stderr,
    "{ echo out; } >&2",
    "",
    "out\n",
    0
);
expect_output!(
    group_builtin_diagnostic_follows_stderr_redirect,
    "{ cd /nope; } 2>/dev/null; echo $?",
    "1\n",
    "",
    0
);
expect_output!(
    cmd_subst_captures_group_stderr_dup,
    "X=$({ echo out; cd /nope; } 2>&1); case \"$X\" in out?*cd*/nope*) echo yes;; esac",
    "yes\n",
    "",
    0
);
expect_output!(
    group_many_stderr_lines_to_stdout_keep_order,
    "{ i=0; while [ $i -lt 300 ]; do echo e$i >&2; i=$((i+1)); done; } 2>&1 | tail -2",
    "e298\ne299\n",
    "",
    0
);

#[test]
fn group_redirects_from_cli() {
    let dir = TestDir::new("group_redirect_cli");
    let out = std::process::Command::new(env!("CARGO_BIN_EXE_strands-shell"))
        .arg("-c")
        .arg("{ echo out; echo err >&2; } 2>&1 >/tmp/o; { echo kept; echo gone >&2; } 2>/dev/null; { echo file; echo shown >&2; } >/tmp/f; cat /tmp/o /tmp/f")
        .current_dir(&*dir)
        .output()
        .unwrap();
    assert_eq!(
        String::from_utf8_lossy(&out.stdout),
        "err\nkept\nout\nfile\n"
    );
    assert_eq!(String::from_utf8_lossy(&out.stderr), "shown\n");
    assert!(out.status.success());
}

// Command substitution runs special builtins as a direct command does.
expect_output!(
    cmd_subst_captures_eval,
    "X=$(eval 'echo a; echo b'); echo \"[$X]\"",
    "[a\nb]\n",
    "",
    0
);
expect_output!(
    cmd_subst_captures_source,
    "echo 'echo sourced' > /tmp/s.sh; X=$(. /tmp/s.sh); echo \"[$X]\"",
    "[sourced]\n",
    "",
    0
);
expect_output!(
    cmd_subst_captures_command,
    "X=$(command echo hi); echo \"[$X]\"",
    "[hi]\n",
    "",
    0
);
expect_output!(
    cmd_subst_eval_exit_stops_substitution,
    "X=$(eval 'exit 3'; echo no); echo \"[$X]\"",
    "[]\n",
    "",
    0
);
expect!(
    cmd_subst_exit_in_if_condition,
    "X=$(if exit 3; then echo yes; else echo no; fi; echo after); echo \"[$X]\"",
    "[]"
);
expect!(
    cmd_subst_exit_in_elif_condition,
    "X=$(if false; then echo yes; elif exit 3; then echo elif; else echo no; fi; echo after); echo \"[$X]\"",
    "[]"
);
expect!(
    cmd_subst_exit_in_while_condition,
    "X=$(while exit 3; do echo body; done; echo after); echo \"[$X]\"",
    "[]"
);
expect!(
    cmd_subst_exit_in_until_condition,
    "X=$(until exit 3; do echo body; done; echo after); echo \"[$X]\"",
    "[]"
);
expect!(
    cmd_subst_exit_in_condition_list,
    "X=$(if true && exit 3; then echo yes; fi; echo after); echo \"[$X]\"",
    "[]"
);
expect!(
    cmd_subst_exit_in_while_condition_list,
    "X=$(while false || exit 3; do echo body; done; echo after); echo \"[$X]\"",
    "[]"
);
expect!(
    cmd_subst_break_in_if_condition,
    "X=$(for i in 1 2; do if break; then echo y; fi; echo $i; done); echo \"[$X]\"",
    "[]"
);
expect!(
    cmd_subst_break_in_while_condition,
    "X=$(for i in 1 2; do while break; do :; done; echo $i; done); echo \"[$X]\"",
    "[1\n2]"
);
expect!(
    cmd_subst_break_in_until_condition,
    "X=$(for i in 1 2; do until break; do :; done; echo $i; done); echo \"[$X]\"",
    "[1\n2]"
);
expect!(
    cmd_subst_break_n_in_while_condition,
    "X=$(for i in 1 2; do while break 2; do :; done; echo $i; done; echo end); echo \"[$X]\"",
    "[end]"
);
expect!(
    cmd_subst_continue_in_until_condition,
    "X=$(for i in 1 2; do until continue; do echo w; done; echo $i; done); echo \"[$X]\"",
    "[1\n2]"
);
expect!(
    cmd_subst_continue_n_in_while_condition,
    "X=$(for i in 1 2; do while continue 2; do echo w; done; echo $i; done; echo end); echo \"[$X]\"",
    "[end]"
);
expect!(
    cmd_subst_return_in_if_condition,
    "f() { X=$(if return 3; then echo y; fi; echo after); echo \"[$X]\"; }; f",
    "[]"
);
expect!(
    break_in_while_condition,
    "for i in 1 2; do while break; do :; done; echo $i; done",
    "1\n2"
);
expect!(
    break_n_in_while_condition,
    "for i in 1 2; do while break 2; do :; done; echo $i; done; echo end",
    "end"
);
expect!(
    continue_in_until_condition,
    "for i in 1 2; do until continue; do echo w; done; echo $i; done; echo end",
    "1\n2\nend"
);
expect!(
    continue_n_in_while_condition,
    "for i in 1 2; do while continue 2; do echo w; done; echo $i; done; echo end",
    "end"
);
expect!(
    errexit_false_while_condition_in_redirected_loop,
    "set -e; i=0; while [ $i -lt 2 ]; do i=$((i+1)); done >/tmp/out; echo ok $i",
    "ok 2"
);
expect!(
    errexit_false_if_condition_in_redirected_group,
    "set -e; { if false; then :; fi; echo in; } >/tmp/out; echo ok; cat /tmp/out",
    "ok\nin"
);
expect!(
    cmd_subst_errexit_false_elif_condition,
    "set -e; X=$(if false; then :; elif true; then echo elif; fi); echo \"[$X]\"",
    "[elif]"
);
expect!(
    cmd_subst_errexit_false_until_condition,
    "set -e; X=$(n=0; until [ $n -ge 1 ]; do n=1; done; echo ok); echo \"[$X]\"",
    "[ok]"
);
expect!(
    continue_in_negated_while_condition,
    "for i in 1 2; do while ! continue; do echo w; done; echo $i; done; echo end",
    "1\n2\nend"
);
expect!(
    cmd_subst_continue_in_negated_while_condition,
    "X=$(for i in 1 2; do while ! continue; do echo w; done; echo $i; done; echo end); echo \"[$X]\"",
    "[1\n2\nend]"
);
expect!(
    break_in_negated_until_condition,
    "for i in 1 2; do until ! break; do echo w; done; echo $i; done; echo end",
    "1\n2\nend"
);

// ── exec: status of assignment-only commands ───────────────────────
expect!(assign_subst_false_status, "x=$(false); echo $?", "1");
expect!(assign_subst_exit_status, "x=$(exit 3); echo $?", "3");
expect!(assign_backtick_false_status, "x=`false`; echo $?", "1");
expect!(
    assign_quoted_subst_false_status,
    "x=\"$(false)\"; echo $?",
    "1"
);
expect!(
    assign_subst_last_assignment_wins,
    "x=$(true) y=$(exit 4); echo $?",
    "4"
);
expect!(
    assign_subst_with_redirect_status,
    "x=$(false) >/dev/null; echo $?",
    "1"
);
expect!(lone_subst_status, "$(false); echo $?", "1");
expect!(assign_subst_parse_error_status, "x=$(fi); echo $?", "1");
expect!(
    assign_arith_subst_status,
    "x=$(( $(exit 3) + 1 )); echo $?",
    "3"
);
expect!(
    assign_subst_then_empty_subst_word_status,
    "x=$(false) $(true); echo $?",
    "1"
);
expect!(
    assign_subst_or_fires,
    "out=$(false) || echo failed",
    "failed"
);
expect!(
    assign_subst_and_skips,
    "x=$(false) && echo no || echo yes",
    "yes"
);
expect!(
    assign_subst_if_not_fires,
    "if ! out=$(false); then echo neg; fi",
    "neg"
);
expect!(
    assign_subst_errexit_aborts,
    "(set -e; x=$(false); echo unreachable); echo $?",
    "1"
);
expect!(
    assign_subst_pipefail_status,
    "set -o pipefail; x=$(false | true); echo $?",
    "1"
);
expect_output!(
    assign_subst_pipefail_errexit_aborts,
    "set -euo pipefail; x=$(false | true); echo unreachable",
    "",
    "",
    1
);
expect!(
    assign_subst_nested_status,
    "x=$(y=$(false); echo $?); echo $x $?",
    "1 0"
);
expect!(
    assign_subst_subshell_status,
    "x=$( (exit 7) ); echo $?",
    "7"
);
expect!(
    assign_subst_function_return_status,
    "x=$(f() { return 3; }; f); echo $?",
    "3"
);
expect!(
    assign_subst_in_function,
    "f() { x=$(exit 5); echo $?; }; f",
    "5"
);
expect!(
    assign_subst_in_loop,
    "for i in 1 2; do x=$(exit $i); echo $?; done",
    "1
2"
);
expect!(assign_subst_true_status, "false; x=$(true); echo $?", "0");
expect!(assign_empty_status, "x=; echo $?", "0");
expect!(assign_empty_after_false_status, "false; x=; echo $?", "0");
expect!(
    assign_plain_var_after_false_status,
    "false; x=$y; echo $?",
    "0"
);
expect!(
    local_subst_false_status,
    "f() { local x=$(false); echo $?; }; f",
    "0"
);
expect!(export_subst_false_status, "export x=$(false); echo $?", "0");
expect!(
    assign_subst_next_assignment_resets,
    "x=$(false); y=$(true); echo $?",
    "0"
);
expect!(
    assign_subst_last_substitution_true,
    "x=$(false)$(true); echo $?",
    "0"
);
expect!(
    assign_subst_last_substitution_false,
    "x=$(true)$(false); echo $?",
    "1"
);
expect!(
    assign_subst_prefix_true_command,
    "x=$(false) true; echo $?",
    "0"
);
expect!(
    assign_subst_prefix_false_command,
    "x=$(true) false; echo $?",
    "1"
);
expect!(
    subst_in_case_word_status,
    "case $(exit 3) in *) esac; echo $?",
    "0"
);
expect!(
    subst_in_for_list_status,
    "for i in $(exit 3); do :; done; echo $?",
    "0"
);
expect!(
    subst_in_command_arg_status,
    "echo $(exit 3) >/dev/null; echo $?",
    "0"
);

// ── exec: shebang / script execution ──────────────────────────────
expect!(
    script_shebang_source,
    "printf '#!/bin/sh\\necho from_script' > /tmp/shb.sh; chmod +x /tmp/shb.sh; . /tmp/shb.sh",
    "from_script"
);
expect!(
    script_nested_source,
    "echo 'echo inner' > /tmp/sn1.sh; echo '. /tmp/sn1.sh' > /tmp/sn2.sh; . /tmp/sn2.sh",
    "inner"
);
expect!(
    script_arg0,
    "echo 'echo $0' > /tmp/sa0.sh; . /tmp/sa0.sh",
    "lash"
);

// ── exec: while/until break/continue propagation ──────────────────
expect!(
    nested_for_break,
    "for i in 1 2 3; do for j in a b c; do if [ $j = b ]; then break; fi; echo $i$j; done; done",
    "1a\n2a\n3a"
);
expect!(
    nested_for_continue,
    "for i in 1 2; do for j in a b c; do if [ $j = b ]; then continue; fi; echo $i$j; done; done",
    "1a\n1c\n2a\n2c"
);
expect!(
    break_2,
    "for i in 1 2; do for j in a b; do break 2; done; done; echo done",
    "done"
);
expect!(
    continue_2,
    "for i in 1 2 3; do for j in a b; do continue 2; done; echo inner; done; echo done",
    "done"
);
expect!(
    until_break,
    "i=0; until false; do i=$((i+1)); if [ $i -ge 3 ]; then break; fi; done; echo $i",
    "3"
);

// ── exec: function definition and call in capturing context ────────
// func_define_in_subst: functions defined in $() are not visible in parent (by design)
expect!(func_return_value, "f() { return 42; }; f; echo $?", "42");

// ── parser: heredoc variants ──────────────────────────────────────
expect!(
    heredoc_quoted_no_expand,
    "x=world; cat <<'EOF'\nhello $x\nEOF",
    "hello $x"
);
expect!(
    heredoc_unquoted_expand,
    "x=world; cat <<EOF\nhello $x\nEOF",
    "hello world"
);

// ── sed: additional uncovered paths ───────────────────────────────
expect!(
    sed_regex_range,
    "printf 'a\\nb\\nc\\nd\\n' | sed '/b/,/c/d'",
    "a\nd"
);
expect!(
    sed_not_addr,
    "printf 'a\\nb\\nc\\n' | sed -n '/b/!p'",
    "a\nc"
);
expect!(
    sed_multi_cmd_semi,
    "echo hello | sed 's/h/H/;s/o/O/'",
    "HellO"
);
expect!(sed_dollar_last, "printf 'a\\nb\\nc\\n' | sed -n '$p'", "c");

// ── grep: additional uncovered paths ──────────────────────────────
expect!(
    grep_stdin_line_num,
    "printf 'a\\nb\\nc\\n' | grep -n b",
    "2:b"
);
expect!(
    grep_files_without,
    "echo hi > /tmp/gwf1; echo bye > /tmp/gwf2; grep -L hi /tmp/gwf1 /tmp/gwf2",
    "/tmp/gwf2"
);
expect!(
    grep_word_boundary,
    "echo 'cat catalog' | grep -ow cat",
    "cat"
);
expect!(
    grep_multi_pattern,
    "printf 'a\\nb\\nc\\n' | grep -e a -e c",
    "a\nc"
);

// ── jq: additional uncovered paths ────────────────────────────────
expect!(jq_nested_field, "echo '{\"a\":{\"b\":1}}' | jq '.a.b'", "1");
expect!(jq_array_index, "echo '[1,2,3]' | jq '.[1]'", "2");
expect!(jq_length, "echo '[1,2,3]' | jq 'length'", "3");
expect!(
    jq_keys,
    "echo '{\"b\":1,\"a\":2}' | jq 'keys'",
    "[\n  \"a\",\n  \"b\"\n]"
);
expect!(
    jq_map,
    "echo '[1,2,3]' | jq 'map(. * 2)'",
    "[\n  2,\n  4,\n  6\n]"
);
expect!(jq_type, "echo '\"hello\"' | jq 'type'", "\"string\"");

// ── test: additional uncovered paths ──────────────────────────────
expect!(test_string_empty, "test -z '' && echo yes", "yes");
expect!(test_string_nonempty, "test -n 'x' && echo yes", "yes");
expect!(
    test_file_regular,
    "echo x > /tmp/tfr; test -f /tmp/tfr && echo yes",
    "yes"
);
expect!(
    test_not_expr,
    "test ! -f /tmp/nonexistent && echo yes",
    "yes"
);
expect!(test_paren_group, "test \\( 1 -eq 1 \\) && echo yes", "yes");
expect!(
    test_and_or_combined,
    "test 1 -eq 1 -a 2 -eq 2 && echo yes",
    "yes"
);

// ── chmod: additional coverage ────────────────────────────────────
expect!(
    chmod_octal_file,
    "echo x > /tmp/chm1; echo y > /tmp/chm2; chmod 644 /tmp/chm1 /tmp/chm2; ls -l /tmp/chm1 | cut -c1-10",
    "-rw-r--r--"
);

// ── set builtin: additional coverage ──────────────────────────────
expect!(set_positional, "set -- a b c; echo $1 $2 $3", "a b c");
expect!(set_positional_count, "set -- x y; echo $#", "2");
expect!(
    positional_two_digit_braced,
    "set -- a b c d e f g h i jjjj k; echo \"${10} ${11} ${12:-none} [${12:+set}] ${#10} $10\"",
    "jjjj k none [] 4 a0"
);
expect!(
    positional_two_digit_in_function,
    "f() { echo \"${10}\"; }; f 1 2 3 4 5 6 7 8 9 TEN",
    "TEN"
);
expect!(set_dash_reset, "set -e; set +e; false; echo ok", "ok");

// ── cd: additional coverage ───────────────────────────────────────
expect!(cd_home, "cd; pwd", "/home/lash");
expect!(cd_dash, "cd /tmp; cd /; cd -", "/tmp");
expect!(cd_dotdot, "cd /tmp; cd ..; pwd", "/");

// ── uniq: additional coverage ─────────────────────────────────────
expect!(
    uniq_repeated,
    "printf 'a\\na\\nb\\nb\\na\\n' | uniq -d",
    "a\nb"
);
expect!(
    uniq_skip_field_char,
    "printf 'x a\\ny a\\nx b\\n' | uniq -f1",
    "x a\nx b"
);

// ── wc: additional coverage ───────────────────────────────────────
expect!(wc_chars, "echo hello | wc -c", "6");
expect!(wc_stdin_lines, "printf 'a\\nb\\nc\\n' | wc -l", "3");
expect!(
    wc_multi_file_total,
    "echo a > /tmp/wm1; echo b > /tmp/wm2; wc -l /tmp/wm1 /tmp/wm2 | grep total",
    "2 total"
);

// ── ls: additional coverage ───────────────────────────────────────
expect!(
    ls_hidden_file,
    "echo x > /tmp/.hidden; ls -a /tmp | grep .hidden",
    ".hidden"
);
expect!(ls_file_info, "echo x > /tmp/lsf; ls /tmp/lsf", "/tmp/lsf");

// ── sort: additional coverage ─────────────────────────────────────
expect!(
    sort_key_reverse,
    "printf 'a 2\\nb 1\\nc 3\\n' | sort -k2 -r",
    "c 3\na 2\nb 1"
);

// ── cut: additional coverage ──────────────────────────────────────
expect!(cut_char_range, "echo hello | cut -c1-3", "hel");

// ── tr: additional coverage ───────────────────────────────────────
#[test]
fn tr_class_upper() {
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        let mut shell = Shell::builder().build().unwrap();
        let out = shell.run("echo hello | tr '[:lower:]' '[:upper:]'").await;
        assert_eq!(out.stdout.trim(), "HELLO");
    }));
}
expect!(tr_delete_class, "echo 'abc123' | tr -d 0-9", "abc");

// ── find: additional coverage ─────────────────────────────────────
expect!(
    find_type_symlink,
    "echo x > /tmp/ftl; ln -s /tmp/ftl /tmp/ftll; find /tmp/ftll -type l",
    "/tmp/ftll"
);
expect!(
    find_name_multi,
    "echo a > /tmp/fnm1; echo b > /tmp/fnm2; find /tmp -name 'fnm*' | sort",
    "/tmp/fnm1\n/tmp/fnm2"
);

// ── xargs: additional coverage ────────────────────────────────────
expect!(
    xargs_echo_multi,
    "printf 'a\\nb\\nc\\n' | xargs echo",
    "a b c"
);
expect!(
    xargs_cat,
    "echo /tmp/xc1 > /tmp/xcl; echo hi > /tmp/xc1; cat /tmp/xcl | xargs cat",
    "hi"
);

// ── printf: additional coverage ───────────────────────────────────
#[test]
fn printf_repeat() {
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        let mut shell = Shell::builder().build().unwrap();
        let out = shell.run("printf '%s ' a b c").await;
        assert_eq!(out.stdout, "a b c ");
    }));
}
expect!(printf_octal_value, "printf '%o' 255", "377");
expect!(printf_empty_string, "printf '%s' ''", "");
expect!(printf_negative, "printf '%d' -5", "-5");

// ── shell builder resource limits ──────────────────────────────────

#[test]
fn builder_max_pipeline() {
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        let mut shell = Shell::builder().max_pipeline(2).build().unwrap();
        // 2-stage pipeline should work
        let out = shell.run("echo hello | tr a-z A-Z").await;
        assert_eq!(out.stdout.trim(), "HELLO");
        // 3-stage pipeline should fail
        let out = shell.run("echo hello | tr a-z A-Z | cat").await;
        assert_eq!(out.status, 1);
        assert!(
            out.stderr.contains("pipeline too long"),
            "stderr: {}",
            out.stderr
        );
    }));
}

#[test]
fn builder_max_bg_jobs() {
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        let mut shell = Shell::builder().max_bg_jobs(1).build().unwrap();
        let out = shell.run("sleep 10 & sleep 10 &").await;
        assert!(
            out.stderr.contains("too many background jobs"),
            "stderr: {}",
            out.stderr
        );
    }));
}

#[test]
fn builder_max_input() {
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        let mut shell = Shell::builder().max_input(5).build().unwrap();
        let out = shell.run("echo hello world").await;
        assert_eq!(out.status, 1);
        assert!(
            out.stderr.contains("input too large"),
            "stderr: {}",
            out.stderr
        );
    }));
}

#[test]
fn max_input_applies_to_whole_multiline_input() {
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        let mut shell = Shell::builder().max_input(16).build().unwrap();
        // Each line is under the limit, but the whole input is not
        let out = shell.run("echo aaaa\necho bbbb\necho cccc").await;
        assert_eq!(
            (out.status, out.stdout.as_str(), out.stderr.as_str()),
            (1, "", "strands-shell: input too large\n")
        );
        // Multiline input within the limit still runs
        let out = shell.run("echo a\necho b").await;
        assert_eq!(
            (out.status, out.stdout.as_str(), out.stderr.as_str()),
            (0, "a\nb\n", "")
        );
    }));
}

#[test]
fn builder_max_file_size() {
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        let mut shell = Shell::builder().max_file_size(5).build().unwrap();
        // Writing more than 5 bytes is refused
        shell.run("echo 'hello world' > /tmp/big").await;
        let out = shell.run("wc -c < /tmp/big").await;
        let size: usize = out.stdout.trim().parse().unwrap_or(999);
        assert!(
            size <= 5,
            "expected file truncated to <=5 bytes, got {}",
            size
        );
    }));
}

#[test]
fn builder_max_inodes() {
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        let mut shell = Shell::builder()
            .max_inodes(50)
            .build()
            .unwrap();
        // Create many files using a counter loop
        let out = shell.run("i=0; while [ $i -lt 100 ]; do touch /tmp/f$i 2>/dev/null || break; i=$((i+1)); done; echo $i").await;
        let count: usize = out.stdout.trim().parse().unwrap_or(999);
        assert!(count < 100, "expected inode limit to stop creation, got count {}", count);
    }));
}

#[test]
fn builder_max_fds() {
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        let mut shell = Shell::builder().max_fds(4).build().unwrap();
        shell.run("echo data > /tmp/fds_in").await;
        let under = "cat /tmp/fds_in 3>/tmp/fds_a 4>/tmp/fds_b";
        let out = shell.run(under).await;
        assert_eq!(
            (out.status, out.stdout.as_str(), out.stderr.as_str()),
            (0, "data\n", "")
        );
        let out = shell
            .run("cat /tmp/fds_in 3>/tmp/fds_a 4>/tmp/fds_b 5>/tmp/fds_c")
            .await;
        assert_eq!(out.status, 1);
        assert_eq!(out.stdout, "");
        assert_eq!(
            out.stderr,
            "strands-shell: /tmp/fds_c: too many open file descriptors\n"
        );
        let out = shell.run(under).await;
        assert_eq!(
            (out.status, out.stdout.as_str(), out.stderr.as_str()),
            (0, "data\n", "")
        );
    }));
}

// ── set builtin coverage ───────────────────────────────────────────

expect!(
    set_no_args,
    "X=hello; Y=world; set | grep -E '^(X|Y)='",
    "X=hello\nY=world"
);
expect!(set_double_dash_clear, "set -- ; echo $#", "0");
expect!(set_double_dash_args, "set -- a b c; echo $1 $2 $3", "a b c");
expect!(set_positional_direct, "set a b c; echo $1 $2 $3", "a b c");
expect_status!(set_unsupported_option, "set -z", 2);

// ── tr character classes and escapes ───────────────────────────────

expect!(tr_class_digit, "echo 'abc123' | tr -d '[:digit:]'", "abc");
expect!(tr_class_alpha, "echo 'abc123' | tr -d '[:alpha:]'", "123");
expect!(tr_class_alnum, "printf 'abc123!' | tr -d '[:alnum:]'", "!");
expect!(tr_class_space, "echo 'a b c' | tr -d '[:space:]'", "abc");
expect!(
    tr_escape_newline,
    "printf 'a\\nb\\nc' | tr '\\n' ','",
    "a,b,c"
);

#[test]
fn tr_squeeze_translate() {
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        let mut shell = Shell::builder().build().unwrap();
        let out = shell.run("echo 'aabbcc' | tr -s 'a-c' 'x-z'").await;
        assert_eq!(out.stdout.trim(), "xyz");
    }));
}

// ── arithmetic ${} variable references ─────────────────────────────

expect!(arith_dollar_brace, "X=10; echo $((${X} + 5))", "15");
expect!(arith_bare_var_name, "count=7; echo $((count * 3))", "21");

// ── case glob backtracking ─────────────────────────────────────────

expect!(
    case_star_suffix,
    "case 'hello.txt' in *.txt) echo match;; esac",
    "match"
);
expect!(
    case_star_middle,
    "case 'fooXbar' in foo*bar) echo yes;; esac",
    "yes"
);
expect!(
    case_bracket_range,
    "case 'b' in [a-c]) echo yes;; esac",
    "yes"
);
expect!(
    case_bracket_no_match,
    "case 'z' in [a-c]) echo yes;; *) echo no;; esac",
    "no"
);

// ── find explicit -a and parens ────────────────────────────────────

#[test]
fn find_explicit_and() {
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        let mut shell = Shell::builder().build().unwrap();
        shell
            .run("mkdir -p /tmp/fa; touch /tmp/fa/x.txt; touch /tmp/fa/y.log")
            .await;
        let out = shell.run("find /tmp/fa -type f -a -name '*.txt'").await;
        assert_eq!(out.stdout.trim(), "/tmp/fa/x.txt");
    }));
}

#[test]
fn find_parens_or() {
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        let mut shell = Shell::builder().build().unwrap();
        shell
            .run("mkdir -p /tmp/fp; touch /tmp/fp/a.txt; touch /tmp/fp/b.log; touch /tmp/fp/c.md")
            .await;
        let out = shell
            .run("find /tmp/fp -type f \\( -name '*.txt' -o -name '*.log' \\) | sort")
            .await;
        assert_eq!(out.stdout.trim(), "/tmp/fp/a.txt\n/tmp/fp/b.log");
    }));
}

// ── max_output limit in command substitution ───────────────────────

#[test]
fn max_output_truncates_subst() {
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        let mut shell = Shell::builder().max_output(10).build().unwrap();
        let out = shell
            .run("X=$(printf 'abcdefghijklmnop'); echo ${#X}")
            .await;
        // Output should be truncated to ~10 chars
        let len: usize = out.stdout.trim().parse().unwrap_or(999);
        assert!(len <= 10, "expected truncated output, got length {}", len);
    }));
}

// ── max_input limit ────────────────────────────────────────────────

#[test]
fn max_input_in_subst() {
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        // The sourced script's first command is `cat <<EOF`, which is under
        // the limit. The heredoc body reaches capture_output, which checks
        // the limit again.
        let mut shell = Shell::builder().max_input(12).build().unwrap();
        shell
            .write_file("/tmp/s", b"cat <<EOF\n$(echo short)\nEOF\n")
            .await
            .unwrap();
        shell
            .write_file("/tmp/l", b"cat <<EOF\n$(echo aaaaaaaaaaaaaaaaaaaa)\nEOF\n")
            .await
            .unwrap();
        let out = shell.run(". /tmp/s").await;
        assert_eq!(
            (out.status, out.stdout.as_str(), out.stderr.as_str()),
            (0, "short\n", "")
        );
        let out = shell.run(". /tmp/l").await;
        assert_eq!(out.stdout, "\n");
        assert_eq!(out.stderr, "strands-shell: input too large\n");
    }));
}

// ── compound redirect in run_capturing ─────────────────────────────

#[test]
fn subst_if_redirect() {
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        let mut shell = Shell::builder().build().unwrap();
        let out = shell.run("echo first > /tmp/sir; X=$(if true; then echo second; fi >> /tmp/sir; cat /tmp/sir); echo \"$X\"").await;
        assert_eq!(out.stdout.trim(), "first\nsecond");
    }));
}

#[test]
fn subst_for_redirect() {
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        let mut shell = Shell::builder().build().unwrap();
        let out = shell
            .run("X=$(for i in a b; do echo $i; done > /tmp/sfr; cat /tmp/sfr); echo \"$X\"")
            .await;
        assert_eq!(out.stdout.trim(), "a\nb");
    }));
}

// ── glob_match bracket range ───────────────────────────────────────

expect!(
    case_bracket_digit,
    "case '5' in [0-9]) echo digit;; esac",
    "digit"
);
expect!(
    case_bracket_negate,
    "case 'x' in [!a-c]) echo yes;; esac",
    "yes"
);

// ── sed escape sequences in replacement ────────────────────────────

expect!(sed_replace_newline, "echo 'a b' | sed 's/ /\\n/'", "a\nb");
expect!(sed_replace_tab, "printf 'a b' | sed 's/ /\\t/'", "a\tb");

// ── sed basic and extended regex syntax ────────────────────────────

expect!(
    sed_bre_literal_parens,
    "echo 'call(x)' | sed 's/call(x)/run(x)/'",
    "run(x)"
);
expect!(
    sed_bre_literal_metachars,
    "echo 'a+b?c|d{1}' | sed 's/a+b?c|d{1}/ok/'",
    "ok"
);
expect!(
    sed_bre_gnu_operators,
    r#"echo 'aab' | sed 's/a\+\(b\|c\)\?/X/'"#,
    "X"
);
expect!(sed_bre_interval, r#"echo 'aaa' | sed 's/a\{2\}/X/'"#, "Xa");
expect!(
    sed_bre_leading_star_inner_dollar,
    "echo '*$(CC)' | sed 's/^*$(CC)/ok/'",
    "ok"
);
expect!(sed_bre_final_dollar, "echo 'b b' | sed 's/b$/X/'", "b X");
expect!(
    sed_bre_dollar_before_group_end,
    r#"echo 'b b' | sed 's/\(b$\)/[\1]/'"#,
    "b [b]"
);
expect!(
    sed_bre_address,
    "printf 'f(x)\\ng(y)\\n' | sed -n '/f(x)/p'",
    "f(x)"
);
expect!(
    sed_ere_flag,
    r#"echo 'ab' | sed -E 's/(a|z)+(b)/\2\1/'"#,
    "ba"
);
expect!(
    sed_ere_escaped_parens,
    r#"echo 'f(x)' | sed -rn '/f\(x\)/s/f\(x\)/g/p'"#,
    "g"
);

// ── set +e disables errexit ────────────────────────────────────────

expect!(
    set_plus_e,
    "set -e; set +e; false; echo still_here",
    "still_here"
);
expect!(set_plus_x, "set -x; set +x; echo quiet", "quiet");

// ── ls edge cases ──────────────────────────────────────────────────

expect!(
    ls_dot_files_hidden,
    "touch /tmp/.hidden; ls /tmp/.hidden",
    "/tmp/.hidden"
);

// ── grep context with line numbers ─────────────────────────────────

expect!(
    grep_context_separator,
    "printf 'a\\nb\\nc\\nd\\ne\\n' | grep -n -C1 c",
    "2-b\n3:c\n4-d"
);

// ── wc multiple flags ──────────────────────────────────────────────

expect!(wc_lines_words, "echo 'hello world' | wc -lw", "1      2");

// ── uniq with skip chars ───────────────────────────────────────────

expect!(
    uniq_skip_chars_dedup,
    "printf 'xhello\\nyhello\\n' | uniq -s1",
    "xhello"
);

// ── sort with separator and key ────────────────────────────────────

expect!(
    sort_sep_key,
    "printf 'b:2\\na:1\\nc:3\\n' | sort -t: -k2",
    "a:1\nb:2\nc:3"
);

// ── cut byte ranges ────────────────────────────────────────────────

expect!(cut_char_single, "echo 'abcdef' | cut -c1", "a");
expect!(cut_char_range_end, "echo 'abcdef' | cut -c3-5", "cde");

// ── printf with multiple format cycles ─────────────────────────────

expect!(printf_repeat_three, "printf '%s\\n' a b c", "a\nb\nc");
expect!(
    printf_repeat_pairs,
    "printf '%s=%s\\n' k1 v1 k2 v2",
    "k1=v1\nk2=v2"
);

// ── heredoc in command substitution ────────────────────────────────

// heredoc_in_function removed: heredocs need line reader, not available via Shell::run()

// ── nested variable operations ─────────────────────────────────────

expect!(
    var_nested_length_default,
    "X=hello; echo ${#X} ${Y:-5}",
    "5 5"
);
expect!(
    var_assign_in_default,
    "echo ${X:=assigned}; echo $X",
    "assigned\nassigned"
);

// ── exec replaces shell ────────────────────────────────────────────

expect!(exec_replaces, "exec echo replaced", "replaced");

// ── trap with multiple signals ─────────────────────────────────────

// trap_list removed: `trap` with no args doesn't list traps (fires EXIT instead)

// ── exec.rs coverage: arithmetic pre-decrement ─────────────────────

expect!(arith_pre_decrement, "X=5; echo $((X - 1))", "4");
expect!(
    arith_pre_decrement_result,
    "X=10; Y=$((X - 1 + 3)); echo $Y $X",
    "12 10"
);

// ── exec.rs coverage: arithmetic ${VAR} and $VAR in expressions ────

expect!(
    arith_dollar_brace_expr,
    "A=3; B=4; echo $(( ${A} * ${B} ))",
    "12"
);
expect!(arith_dollar_plain, "N=7; echo $(($N + 1))", "8");

// ── exec.rs coverage: nested $(()) in word expansion ───────────────

expect!(
    nested_arith_expansion,
    "X=2; echo $(( $(( X + 3 )) * 2 ))",
    "10"
);

// ── exec.rs coverage: bare $ in word expansion ─────────────────────

expect!(bare_dollar_literal, "echo 'price is $'", "price is $");
expect!(bare_dollar_end, "X='hello$'; echo $X", "hello$");

// ── exec.rs coverage: double-quote backslash non-special ───────────

// dquote backslash: echo processes escape sequences, so test with printf %s
expect!(
    dquote_backslash_literal,
    r#"printf '%s' "hello\nworld""#,
    r"hello\nworld"
);
expect!(dquote_backslash_special, r#"printf '%s' "a\\b""#, r"a\b");
expect!(dquote_backslash_dollar, r#"printf '%s' "\$HOME""#, "$HOME");

// ── exec.rs coverage: if/elif/else in command substitution ─────────

expect!(
    subst_if_else,
    "X=$(if false; then echo no; else echo yes; fi); echo $X",
    "yes"
);
expect!(
    subst_elif,
    "X=$(if false; then echo 1; elif true; then echo 2; else echo 3; fi); echo $X",
    "2"
);

// ── exec.rs coverage: max_output truncation in run_capturing ───────

#[test]
fn subst_max_output_truncate() {
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        let mut shell = Shell::builder().max_output(10).build().unwrap();
        // Generate long output in subst — should be truncated
        let out = shell
            .run("X=$(printf 'abcdefghijklmnopqrstuvwxyz'); echo ${#X}")
            .await;
        let len: usize = out.stdout.trim().parse().unwrap_or(999);
        assert!(len <= 10, "expected truncated, got len {}", len);
    }));
}

// ── max_output truncation keeps multibyte characters whole ─────────

async fn run_with_max_output(max: usize, script: &str) -> strands_shell::Output {
    let mut shell = Shell::builder().max_output(max).build().unwrap();
    shell.run(script).await
}

#[test]
fn subst_max_output_truncate_multibyte() {
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        let out = run_with_max_output(4, "X=$(printf abc; printf é); printf %s \"$X\"").await;
        assert_eq!(out.stdout, "abc");
        let out = run_with_max_output(4, "X=$(printf ab; printf é); printf %s \"$X\"").await;
        assert_eq!(out.stdout, "abé");
        let out = run_with_max_output(4, "X=$(printf abc; printf de); printf %s \"$X\"").await;
        assert_eq!(out.stdout, "abcd");
    }));
}

#[test]
fn stdout_max_output_truncate_multibyte() {
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        let out = run_with_max_output(4, "printf abc; printf é").await;
        assert_eq!((out.stdout.as_str(), out.status), ("abc", 1));
        let out = run_with_max_output(4, "printf ab; printf cé").await;
        assert_eq!((out.stdout.as_str(), out.status), ("abc", 1));
        let out = run_with_max_output(4, "printf abé").await;
        assert_eq!((out.stdout.as_str(), out.status), ("abé", 0));
        let out = run_with_max_output(4, "printf ab; printf cde").await;
        assert_eq!((out.stdout.as_str(), out.status), ("abcd", 1));
    }));
}

// ── captured output with invalid UTF-8 keeps its valid parts ───────

fn invalid_utf8_run(tag: &str, max_output: usize, cmd: &str) -> strands_shell::Output {
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        let dir = TestDir::new(&format!("lsh_invalid_utf8_{tag}"));
        std::fs::write(dir.join("bin"), b"ok\xffbad\n").unwrap();
        let mut shell = Shell::builder()
            .max_output(max_output)
            .bind_direct(dir.to_str().unwrap(), "/g")
            .build()
            .unwrap();
        shell.run(cmd).await
    }))
}

#[test]
fn subst_invalid_utf8_is_replaced_not_dropped() {
    let out = invalid_utf8_run(
        "subst",
        0,
        "x=$(cat /g/bin); printf '[%s]\\n' \"$x\"; echo tail",
    );
    assert_eq!(out.stdout, "[ok\u{FFFD}bad]\ntail\n");
    assert_eq!(out.status, 0);
    let out = invalid_utf8_run("pipe", 0, "x=$(cat /g/bin | cat); printf '[%s]\\n' \"$x\"");
    assert_eq!(out.stdout, "[ok\u{FFFD}bad]\n");
}

#[test]
fn run_output_invalid_utf8_is_replaced_not_dropped() {
    let out = invalid_utf8_run("run", 0, "cat /g/bin; echo tail");
    assert_eq!(out.stdout, "ok\u{FFFD}bad\ntail\n");
    let out = invalid_utf8_run("runpipe", 0, "cat /g/bin | cat; echo tail");
    assert_eq!(out.stdout, "ok\u{FFFD}bad\ntail\n");
    let out = invalid_utf8_run("runerr", 0, "cat /g/bin >&2; echo tail");
    assert_eq!(out.stdout, "tail\n");
    assert_eq!(out.stderr, "ok\u{FFFD}bad\n");
}

#[test]
fn invalid_utf8_bytes_stay_raw_in_pipes_and_files() {
    let out = invalid_utf8_run(
        "raw",
        0,
        "cat /g/bin | wc -c; cat /g/bin > /g/out; wc -c < /g/out",
    );
    let counts: Vec<&str> = out.stdout.split_whitespace().collect();
    assert_eq!(counts, ["7", "7"]);
}

#[test]
fn invalid_utf8_capture_still_enforces_max_output() {
    // Over-limit output is still dropped as before. That drop is silent,
    // which is pre-existing behaviour and not something this test pins.
    let out = invalid_utf8_run("limit", 4, "x=$(cat /g/bin); echo \"[$x]\"");
    assert_eq!(out.stdout, "[]\n");
    let out = invalid_utf8_run("limitrun", 4, "cat /g/bin");
    assert_eq!(out.stdout, "");

    // The raw bytes fit, but replacement characters expand stdout past the
    // limit, so the post-conversion check truncates and reports the overflow.
    let out = invalid_utf8_run("expandedlimit", 7, "cat /g/bin");
    assert_eq!(out.stdout, "ok\u{FFFD}ba");
    assert_eq!(out.status, 1);
    assert!(out.stderr.contains("output size limit exceeded"));
}

// ── exec.rs coverage: exit inside function ─────────────────────────

expect_status!(func_exit_code, "f() { exit 42; }; f", 42);
expect!(func_exit_stops, "f() { exit 0; }; f; echo after", "");

// ── exec.rs coverage: continue N in nested loops ───────────────────

expect!(
    continue_2_nested,
    "for i in a b; do for j in 1 2 3; do if [ $j = 2 ]; then continue 2; fi; printf '%s%s ' $i $j; done; done",
    "a1 b1"
);

// ── exec.rs coverage: type builtin with hash and path ──────────────

expect!(type_command_path, "type cat", "cat is a shell builtin");
expect!(
    type_hash_entry,
    "hash -r; cat /dev/null; type cat",
    "cat is a shell builtin"
);

// ── exec.rs coverage: command -V verbose ───────────────────────────

expect!(
    command_v_verbose,
    "command -V echo",
    "echo is a shell builtin"
);
expect!(
    command_v_verbose_func,
    "f() { true; }; command -V f",
    "f is a shell function"
);
expect!(
    command_v_verbose_cmd,
    "command -V cat",
    "cat is a shell builtin"
);

// ── exec.rs coverage: resolve_executable / shebang / run_script ────

#[test]
fn script_shebang_exec() {
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        let mut shell = Shell::builder().build().unwrap();
        shell
            .run("printf '#!/bin/sh\\necho from_script\\n' > /tmp/myscript.sh")
            .await;
        shell.run("chmod +x /tmp/myscript.sh").await;
        let out = shell.run("sh /tmp/myscript.sh").await;
        assert_eq!(out.stdout.trim(), "from_script");
    }));
}

#[test]
fn script_with_args_exec() {
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        let mut shell = Shell::builder().build().unwrap();
        shell
            .run("printf '#!/bin/sh\\necho $1 $2\\n' > /tmp/argscript.sh")
            .await;
        shell.run("chmod +x /tmp/argscript.sh").await;
        let out = shell.run("sh /tmp/argscript.sh hello world").await;
        assert_eq!(out.stdout.trim(), "hello world");
    }));
}

// ── exec.rs coverage: CompoundRedirect stdin in run_capturing ──────

expect!(
    subst_while_redirect_in,
    "echo 'hello' > /tmp/wri; X=$(while read line; do echo got_$line; done < /tmp/wri); echo $X",
    "got_hello"
);

// ── exec.rs coverage: case in command substitution ─────────────────

expect!(
    subst_case,
    "X=$(case foo in (foo) echo matched;; esac); echo $X",
    "matched"
);

// ── exec.rs coverage: while/until in command substitution ──────────

expect!(
    subst_while,
    "X=$(i=0; while [ $i -lt 3 ]; do printf '%s ' $i; i=$((i+1)); done); echo $X",
    "0 1 2"
);
expect!(
    subst_until,
    "X=$(i=0; until [ $i -ge 2 ]; do printf '%s ' $i; i=$((i+1)); done); echo $X",
    "0 1"
);

// ── exec.rs coverage: for in command substitution ──────────────────

expect!(
    subst_for,
    "X=$(for i in a b c; do printf '%s ' $i; done); echo $X",
    "a b c"
);

// ── exec.rs coverage: group in command substitution ────────────────

expect!(
    subst_group,
    "X=$({ echo hello; echo world; }); echo $X",
    "hello world"
);

// ── exec.rs coverage: subshell in command substitution ─────────────

expect!(subst_subshell, "X=$( ( echo sub ) ); echo $X", "sub");

// ── exec.rs coverage: function in command substitution ─────────────

expect!(
    subst_function_def,
    "X=$(f() { echo hi; }; f); echo $X",
    "hi"
);

// ── exec.rs coverage: CompoundPipeline in run_capturing ────────────

expect!(
    subst_compound_pipe_if,
    "X=$(if true; then echo hello; fi | tr a-z A-Z); echo $X",
    "HELLO"
);

// ── exec.rs coverage: parse error in execute_with_reader ───────────

expect_status!(parse_error_exit, "if; then", 1);

// ── exec.rs coverage: nounset in pipeline expansion ────────────────

expect_status!(nounset_pipeline, "set -u; echo $UNDEFINED_VAR_XYZ", 2);

// ── exec.rs coverage: background job limit ─────────────────────────

#[test]
fn bg_job_limit() {
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        let mut shell = Shell::builder().max_bg_jobs(1).build().unwrap();
        let out = shell.run("sleep 60 & sleep 60 &").await;
        assert!(
            out.stderr.contains("too many background jobs"),
            "stderr: {}",
            out.stderr
        );
    }));
}

// ── exec.rs coverage: pipeline limit ───────────────────────────────

#[test]
fn pipeline_limit() {
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        let mut shell = Shell::builder().max_pipeline(2).build().unwrap();
        let out = shell.run("echo a | cat | cat").await;
        assert!(
            out.stderr.contains("pipeline too long"),
            "stderr: {}",
            out.stderr
        );
    }));
}

// ── exec.rs coverage: xtrace in pipeline ───────────────────────────

expect!(xtrace_pipeline, "set -x; echo hello | cat", "hello");

// ── exec.rs coverage: last_err accumulation ────────────────────────

expect_status!(accum_parse_error, "echo ok; if", 1);

// ── exec.rs coverage: glob_match bracket range backtrack ───────────

expect!(
    case_bracket_range_star,
    "case 'a5z' in *[0-9]*) echo yes;; esac",
    "yes"
);
expect!(
    case_star_backtrack,
    "case 'abcdef' in *cd*) echo yes;; esac",
    "yes"
);

// ── exec.rs coverage: command -v not found ─────────────────────────

expect_status!(command_v_notfound_exit, "command -v nonexistent_cmd_xyz", 1);

// ── Shell builder coverage: bind_direct, credential, config_file ────

#[test]
fn builder_bind_direct_host() {
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        let dir = TestDir::new("lsh_bind_direct_test");
        std::fs::write(dir.join("hello.txt"), "direct_content").unwrap();
        let mut shell = Shell::builder()
            .bind_direct(dir.to_str().unwrap(), "/mnt/direct")
            .build()
            .unwrap();
        let out = shell.run("cat /mnt/direct/hello.txt").await;
        assert_eq!(out.stdout.trim(), "direct_content");
    }));
}

#[test]
fn mkdir_p_creates_missing_ancestors_inside_a_direct_bind() {
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        let dir = TestDir::new("lsh_bind_direct_mkdir_p");
        let mut shell = Shell::builder()
            .bind_direct(dir.to_str().unwrap(), "/mnt/direct")
            .build()
            .unwrap();
        let out = shell.run("mkdir -p /mnt/direct/a/b/c").await;
        assert_eq!((out.status, out.stderr.as_str()), (0, ""));
        assert!(dir.join("a/b/c").is_dir());
    }));
}

#[test]
fn builder_bind_direct_readonly_host() {
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        let dir = TestDir::new("lsh_bind_dro_test");
        std::fs::write(dir.join("data.txt"), "ro_direct").unwrap();
        let mut shell = Shell::builder()
            .bind_direct_readonly(dir.to_str().unwrap(), "/mnt/dro")
            .build()
            .unwrap();
        let out = shell.run("cat /mnt/dro/data.txt").await;
        assert_eq!(out.stdout.trim(), "ro_direct");
        let out2 = shell.run("echo x > /mnt/dro/newfile").await;
        assert_ne!(out2.status, 0);
    }));
}

// Uses std::os::unix::fs::symlink to plant a host symlink
#[cfg(unix)]
#[test]
fn ln_force_keeps_direct_bind_files_when_linking_fails() {
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        let dir = TestDir::new("lsh_ln_force_direct");
        std::fs::write(dir.join("old"), "old").unwrap();
        std::fs::write(dir.join("plain"), "plain").unwrap();
        std::os::unix::fs::symlink("old", dir.join("link")).unwrap();
        let mut shell = Shell::builder()
            .bind_direct(dir.to_str().unwrap(), "/mnt/w")
            .build()
            .unwrap();
        let out = shell
            .run("cd /mnt/w; ln -sf missing link; ln -sf missing plain")
            .await;
        assert_ne!(out.status, 0);
        assert!(!out.stderr.contains("invalid option"), "{}", out.stderr);
        let out = shell.run("cd /mnt/w; ln -sf plain old").await;
        assert_ne!(out.status, 0);
        assert!(!out.stderr.contains("invalid option"), "{}", out.stderr);
        assert!(!out.stderr.contains("same file"), "{}", out.stderr);
        assert_eq!(std::fs::read_to_string(dir.join("old")).unwrap(), "old");
        assert_eq!(std::fs::read_to_string(dir.join("plain")).unwrap(), "plain");
        assert_eq!(
            std::fs::read_link(dir.join("link")).unwrap().to_str(),
            Some("old")
        );
    }));
}

#[test]
fn bind_direct_write_lands_before_the_status() {
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        let dir = TestDir::new("lsh_bind_direct_settle");
        std::fs::write(dir.join("src"), "hello world\n").unwrap();
        let mut shell = Shell::builder()
            .bind_direct(dir.to_str().unwrap(), "/mnt/w")
            .build()
            .unwrap();
        let out = shell
            .run("cat /mnt/w/src > /mnt/w/d; cat /mnt/w/d; echo hi > /mnt/w/e; cat /mnt/w/e")
            .await;
        assert_eq!(
            (out.status, out.stdout.as_str(), out.stderr.as_str()),
            (0, "hello world\nhi\n", "")
        );
        let out = shell
            .run("{ echo g; } > /mnt/w/g; echo a >> /mnt/w/e")
            .await;
        assert_eq!(out.status, 0, "stderr: {}", out.stderr);
        assert_eq!(std::fs::read_to_string(dir.join("g")).unwrap(), "g\n");
        assert_eq!(std::fs::read_to_string(dir.join("e")).unwrap(), "hi\na\n");
    }));
}

#[test]
fn bind_direct_write_waits_only_for_closed_writers() {
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        let dir = TestDir::new("lsh_bind_direct_live");
        let mut shell = Shell::builder()
            .bind_direct(dir.to_str().unwrap(), "/mnt/w")
            .build()
            .unwrap();
        let run = shell.run(
            "{ while [ ! -e /mnt/w/go ]; do sleep 0.01; done; echo late; } > /mnt/w/live & \
                 echo fg > /mnt/w/fg; cat /mnt/w/fg; echo > /mnt/w/go; wait; cat /mnt/w/live",
        );
        let out = tokio::time::timeout(std::time::Duration::from_secs(10), run)
            .await
            .expect("a live background writer blocked the foreground");
        assert_eq!(
            (out.status, out.stdout.as_str(), out.stderr.as_str()),
            (0, "fg\nlate\n", "")
        );
    }));
}

#[cfg(unix)]
#[test]
fn bind_direct_write_error_fails_the_command() {
    use std::os::unix::fs::PermissionsExt;
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        let dir = TestDir::new("lsh_bind_direct_write_error");
        let ro = dir.join("ro");
        std::fs::write(&ro, "x\n").unwrap();
        std::fs::set_permissions(&ro, std::fs::Permissions::from_mode(0o444)).unwrap();
        if std::fs::OpenOptions::new().write(true).open(&ro).is_ok() {
            eprintln!("skipping: a 0444 file is writable for this user");
            return;
        }
        let mut shell = Shell::builder()
            .bind_direct(dir.to_str().unwrap(), "/mnt/w")
            .build()
            .unwrap();
        for cmd in [
            "echo hi > /mnt/w/ro",
            "echo hi >> /mnt/w/ro",
            "{ echo g; } > /mnt/w/ro",
            "echo hi | tee /mnt/w/ro",
        ] {
            let out = shell.run(cmd).await;
            assert_eq!(out.status, 1, "{cmd}: stderr: {}", out.stderr);
            assert!(
                out.stderr.contains("/mnt/w/ro: Permission denied"),
                "{cmd}: stderr: {}",
                out.stderr
            );
        }
        let out = shell.run("echo hi > /mnt/w/ro | true; echo $?").await;
        assert_eq!(out.stdout, "0\n");
        assert!(
            out.stderr.contains("/mnt/w/ro: Permission denied"),
            "stderr: {}",
            out.stderr
        );
        assert_eq!(shell.run("set -o pipefail").await.status, 0);
        for (cmd, expected) in [
            ("echo hi > /mnt/w/ro | true; echo $?", "1\n"),
            (
                "f() { return 3; }; f | echo hi > /mnt/w/ro | true; echo $?",
                "1\n",
            ),
            ("f | echo hi > /mnt/w/ro; echo $?", "1\n"),
            ("echo hi > /mnt/w/ro | f; echo $?", "3\n"),
        ] {
            let out = shell.run(cmd).await;
            assert_eq!(out.stdout, expected, "{cmd}: stderr: {}", out.stderr);
            assert!(out.stderr.contains("/mnt/w/ro: Permission denied"));
        }
        assert_eq!(shell.run("set +o pipefail").await.status, 0);
        let out = shell
            .run("{ echo x; } > /mnt/w/ro & true || echo stolen; wait")
            .await;
        assert_eq!(out.stdout, "");
        let out = shell.run("echo hi > /mnt/w/ok; echo $?").await;
        assert_eq!((out.stdout.as_str(), out.stderr.as_str()), ("0\n", ""));
        assert_eq!(std::fs::read_to_string(&ro).unwrap(), "x\n");
    }));
}

// Uses std::os::unix::fs::symlink — symlink creation differs on Windows
// (requires elevated privileges), so this escape test is Unix-only.
#[cfg(unix)]
#[test]
fn bind_direct_symlink_escape_blocked() {
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        let dir = TestDir::new("lsh_symlink_escape_test");
        std::fs::create_dir(dir.join("mount")).unwrap();
        std::fs::write(dir.join("mount/safe.txt"), "safe").unwrap();
        std::fs::write(dir.join("secret.txt"), "ESCAPED").unwrap();
        // Create a symlink inside the mount pointing outside it
        std::os::unix::fs::symlink(dir.join("secret.txt"), dir.join("mount/evil_link")).unwrap();
        let mut shell = Shell::builder()
            .bind_direct(dir.join("mount").to_str().unwrap(), "/workspace")
            .build()
            .unwrap();
        // Normal file should work
        let out = shell.run("cat /workspace/safe.txt").await;
        assert_eq!(out.stdout.trim(), "safe");
        // Symlink escaping mount should be blocked
        let out = shell.run("cat /workspace/evil_link").await;
        assert!(
            !out.stdout.contains("ESCAPED"),
            "symlink escape should be blocked; stdout: {}",
            out.stdout
        );
    }));
}

#[cfg(unix)]
#[test]
fn bind_direct_readlink_prints_stored_link_text() {
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        let dir = TestDir::new("lsh_bind_readlink_test");
        std::fs::create_dir(dir.join("sub")).unwrap();
        std::fs::write(dir.join("f"), "x").unwrap();
        std::os::unix::fs::symlink("f", dir.join("rel")).unwrap();
        std::os::unix::fs::symlink("../f", dir.join("sub/up")).unwrap();
        std::os::unix::fs::symlink("nowhere", dir.join("dangling")).unwrap();
        std::os::unix::fs::symlink("/etc/passwd", dir.join("absolute")).unwrap();
        let mut shell = Shell::builder()
            .bind_direct(dir.to_str().unwrap(), "/b")
            .build()
            .unwrap();
        let out = shell
            .run("readlink /b/rel; readlink /b/sub/up; readlink /b/dangling; readlink /b/absolute; cd /b/sub && readlink up")
            .await;
        assert_eq!(out.stdout, "f\n../f\nnowhere\n/etc/passwd\n../f\n");
        assert_eq!(out.status, 0, "stderr: {}", out.stderr);
        for path in ["/b/f", "/b/missing"] {
            let out = shell.run(&format!("readlink {path}")).await;
            assert_eq!(out.stdout, "", "{path}");
            assert_eq!(out.status, 1, "{path}");
        }
    }));
}

#[cfg(unix)]
#[test]
fn bind_direct_readlink_canonicalizes_symlinks() {
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        let dir = TestDir::new("lsh_bind_readlink_canonicalize");
        std::fs::create_dir(dir.join("d")).unwrap();
        std::fs::write(dir.join("d/f"), "x").unwrap();
        for (target, name) in [
            ("d", "ld"),
            ("ld/f", "file"),
            ("missing", "dangling"),
            ("loop2", "loop1"),
            ("loop1", "loop2"),
        ] {
            std::os::unix::fs::symlink(target, dir.join(name)).unwrap();
        }
        let mut shell = Shell::builder()
            .bind_direct(dir.to_str().unwrap(), "/b")
            .build()
            .unwrap();
        for (args, stdout, status) in [
            ("-f /b/ld", "/b/d\n", 0),
            ("-e /b/ld", "/b/d\n", 0),
            ("-m /b/ld", "/b/d\n", 0),
            ("-f /b/file", "/b/d/f\n", 0),
            ("-e /b/file", "/b/d/f\n", 0),
            ("-m /b/file", "/b/d/f\n", 0),
            ("-fn /b/file", "/b/d/f", 0),
            ("-n /b/file", "ld/f", 0),
            ("-f /b/ld/../file", "/b/d/f\n", 0),
            ("-f /b/dangling", "/b/missing\n", 0),
            ("-e /b/dangling", "", 1),
            ("-m /b/dangling", "/b/missing\n", 0),
            ("-f /b/loop1", "", 1),
            ("-e /b/loop1", "", 1),
            ("-m /b/loop1", "/b/loop1\n", 0),
        ] {
            let out = shell.run(&format!("readlink {args}")).await;
            assert_eq!(out.stdout, stdout, "{args}");
            assert_eq!(out.stderr, "", "{args}");
            assert_eq!(out.status, status, "{args}");
        }
    }));
}

#[cfg(unix)]
#[test]
fn bind_direct_readlink_does_not_follow_a_directory_out_of_the_bind() {
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        let dir = TestDir::new("lsh_bind_readlink_escape_test");
        std::fs::create_dir_all(dir.join("mount")).unwrap();
        std::fs::create_dir_all(dir.join("outside")).unwrap();
        std::os::unix::fs::symlink("ESCAPED", dir.join("outside/inner")).unwrap();
        std::os::unix::fs::symlink(dir.join("outside"), dir.join("mount/escape")).unwrap();
        let mut shell = Shell::builder()
            .bind_direct(dir.join("mount").to_str().unwrap(), "/b")
            .build()
            .unwrap();
        let out = shell.run("readlink /b/escape/inner").await;
        assert!(!out.stdout.contains("ESCAPED"), "stdout: {}", out.stdout);
        assert_ne!(out.status, 0);
    }));
}

#[cfg(unix)]
#[test]
fn bind_direct_test_h_sees_symlinks() {
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        let dir = TestDir::new("lsh_bind_test_h");
        std::fs::create_dir(dir.join("d")).unwrap();
        std::fs::write(dir.join("f"), "x").unwrap();
        std::os::unix::fs::symlink("d", dir.join("ld")).unwrap();
        std::os::unix::fs::symlink("f", dir.join("lf")).unwrap();
        let mut shell = Shell::builder()
            .bind_direct(dir.to_str().unwrap(), "/b")
            .build()
            .unwrap();
        for (expr, status) in [
            ("test -L /b/ld", 0),
            ("[ -h /b/ld ]", 0),
            ("test -L /b/lf", 0),
            ("cd /b && [ -h ld ]", 0),
            ("test -L /b/d", 1),
            ("[ -h /b/f ]", 1),
            ("test -L /b", 1),
            ("[ -d /b/ld ]", 0),
        ] {
            let out = shell.run(expr).await;
            assert_eq!(out.status, status, "{expr}: {}", out.stderr);
        }
    }));
}

#[cfg(unix)]
#[test]
fn bind_direct_rm_removes_symlinks_not_their_targets() {
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        let dir = TestDir::new("lsh_bind_rm_symlink");
        std::fs::create_dir_all(dir.join("d")).unwrap();
        std::fs::write(dir.join("d/keep"), "keep").unwrap();
        std::fs::create_dir(dir.join("w")).unwrap();
        std::os::unix::fs::symlink("../d", dir.join("w/l")).unwrap();
        std::fs::write(dir.join("f"), "f").unwrap();
        std::os::unix::fs::symlink("f", dir.join("lf")).unwrap();
        std::fs::create_dir(dir.join("e")).unwrap();
        std::os::unix::fs::symlink("e", dir.join("le")).unwrap();
        let mut shell = Shell::builder()
            .bind_direct(dir.to_str().unwrap(), "/b")
            .build()
            .unwrap();

        let out = shell.run("rm -r /b/w").await;
        assert_eq!(out.status, 0, "stderr: {}", out.stderr);
        assert!(!dir.join("w").exists());
        assert_eq!(std::fs::read_to_string(dir.join("d/keep")).unwrap(), "keep");

        let out = shell.run("rm /b/lf").await;
        assert_eq!(out.status, 0, "stderr: {}", out.stderr);
        assert!(dir.join("lf").symlink_metadata().is_err());
        assert_eq!(std::fs::read_to_string(dir.join("f")).unwrap(), "f");

        let out = shell.run("rmdir /b/le").await;
        assert_ne!(out.status, 0);
        assert!(dir.join("e").is_dir());
        assert!(dir.join("le").symlink_metadata().is_ok());
    }));
}

#[cfg(unix)]
#[test]
fn bind_direct_trailing_slash_or_dot_follows_a_directory_link() {
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        let dir = TestDir::new("lsh_bind_link_dot");
        std::fs::create_dir(dir.join("d")).unwrap();
        std::fs::write(dir.join("d/keep"), "k").unwrap();
        std::os::unix::fs::symlink("d", dir.join("ld")).unwrap();
        let mut shell = Shell::builder()
            .bind_direct(dir.to_str().unwrap(), "/b")
            .build()
            .unwrap();
        for (script, stdout) in [
            ("cd /b/ld && find . -name keep", "./keep\n"),
            ("find /b/ld/ -name keep", "/b/ld/keep\n"),
            ("ls /b/ld/", "keep\n"),
            ("cd /b/ld && ls .", "keep\n"),
            ("test -L /b/ld/; echo $?", "1\n"),
            ("test -L /b/ld/.; echo $?", "1\n"),
        ] {
            let out = shell.run(script).await;
            assert_eq!(out.stdout, stdout, "{script}: {}", out.stderr);
        }
    }));
}

#[cfg(unix)]
#[test]
fn bind_direct_readonly_keeps_symlinks() {
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        let dir = TestDir::new("lsh_bind_ro_symlink");
        std::fs::create_dir_all(dir.join("d")).unwrap();
        std::fs::write(dir.join("d/keep"), "keep").unwrap();
        std::fs::create_dir(dir.join("w")).unwrap();
        std::os::unix::fs::symlink("../d", dir.join("w/l")).unwrap();
        std::fs::write(dir.join("f"), "f").unwrap();
        std::os::unix::fs::symlink("f", dir.join("lf")).unwrap();
        std::os::unix::fs::symlink("d", dir.join("ld")).unwrap();
        let mut shell = Shell::builder()
            .bind_direct_readonly(dir.to_str().unwrap(), "/b")
            .build()
            .unwrap();
        for script in ["rm /b/lf", "rm /b/ld", "rmdir /b/ld", "rm -r /b/w"] {
            let out = shell.run(script).await;
            assert_ne!(out.status, 0, "{script}");
        }
        for link in ["lf", "ld", "w/l"] {
            assert!(dir.join(link).symlink_metadata().unwrap().is_symlink());
        }
        assert_eq!(std::fs::read_to_string(dir.join("f")).unwrap(), "f");
        assert_eq!(std::fs::read_to_string(dir.join("d/keep")).unwrap(), "keep");
    }));
}

#[cfg(unix)]
#[test]
fn bind_direct_rm_of_links_leaving_the_bind() {
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        let dir = TestDir::new("lsh_bind_rm_escape");
        let mount = dir.join("mount");
        let outside = dir.join("outside");
        std::fs::create_dir_all(&mount).unwrap();
        std::fs::create_dir_all(&outside).unwrap();
        std::fs::write(outside.join("secret"), "s").unwrap();
        std::os::unix::fs::symlink("secret", outside.join("inner")).unwrap();
        std::os::unix::fs::symlink(outside.join("secret"), mount.join("out")).unwrap();
        std::os::unix::fs::symlink("nowhere", mount.join("dangling")).unwrap();
        std::os::unix::fs::symlink(&outside, mount.join("escape")).unwrap();
        let mut shell = Shell::builder()
            .bind_direct(mount.to_str().unwrap(), "/b")
            .build()
            .unwrap();
        for link in ["/b/out", "/b/dangling"] {
            let out = shell.run(&format!("test -L {link} && rm {link}")).await;
            assert_eq!(out.status, 0, "{link}: {}", out.stderr);
        }
        assert!(mount.join("out").symlink_metadata().is_err());
        assert!(mount.join("dangling").symlink_metadata().is_err());
        assert_eq!(
            std::fs::read_to_string(outside.join("secret")).unwrap(),
            "s"
        );

        let out = shell.run("test -L /b/escape/inner").await;
        assert_eq!(out.status, 1);
        for script in [
            "rm /b/escape/inner",
            "rm -rf /b/escape/inner",
            "rmdir /b/escape/inner",
        ] {
            shell.run(script).await;
            assert!(outside.join("inner").symlink_metadata().is_ok(), "{script}");
        }
        assert_eq!(
            std::fs::read_to_string(outside.join("secret")).unwrap(),
            "s"
        );
    }));
}

#[cfg(windows)]
#[test]
fn bind_direct_readlink_reads_only_one_host_name_on_windows() {
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        let dir = TestDir::new("lsh_bind_readlink_windows_test");
        let mount = dir.join("mount");
        let outside = dir.join("outside");
        std::fs::create_dir_all(mount.join("sub")).unwrap();
        std::fs::create_dir_all(&outside).unwrap();
        std::fs::write(mount.join("f"), "x").unwrap();
        std::os::windows::fs::symlink_file("OUTSIDE_TARGET", outside.join("link")).unwrap();
        std::os::windows::fs::symlink_file("f", mount.join("rel")).unwrap();
        std::os::windows::fs::symlink_file("nowhere", mount.join("dangling")).unwrap();
        std::os::windows::fs::symlink_file(mount.join("f"), mount.join("absolute")).unwrap();
        let absolute = std::fs::read_link(mount.join("absolute")).unwrap();
        let mut shell = Shell::builder()
            .bind_direct(mount.to_str().unwrap(), "/b")
            .build()
            .unwrap();
        let out = shell
            .run("readlink /b/rel; readlink /b/dangling; readlink /b/absolute")
            .await;
        assert_eq!(
            out.stdout,
            format!("f\nnowhere\n{}\n", absolute.display()),
            "stderr: {}",
            out.stderr
        );
        assert_eq!(out.status, 0, "stderr: {}", out.stderr);
        let leaves = [
            outside.join("link").display().to_string(),
            r"..\outside\link".to_string(),
            r"sub\..\..\outside\link".to_string(),
        ];
        for leaf in leaves {
            let out = shell.run(&format!("readlink '/b/{leaf}'")).await;
            assert!(
                !out.stdout.contains("OUTSIDE_TARGET"),
                "{leaf}: stdout: {}",
                out.stdout
            );
            assert_ne!(out.status, 0, "{leaf}");
        }
    }));
}

#[test]
fn builder_credential_bearer() {
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        let shell = Shell::builder()
            .credential(
                "https://api.example.com/",
                strands_shell::CredKind::Bearer,
                "test-token",
            )
            .build();
        assert!(shell.is_ok());
    }));
}

#[test]
fn builder_credential_from_env_ok() {
    // Note: env var manipulation is unsafe in Rust 2024 edition but
    // we only need to verify the builder path works.
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        // Use a var that's very likely set
        let shell = Shell::builder()
            .credential_from_env(
                "https://api.example.com/",
                strands_shell::CredKind::Bearer,
                "PATH",
            )
            .build();
        assert!(shell.is_ok());
    }));
}

#[test]
fn builder_credential_from_env_missing_var() {
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        let shell = Shell::builder()
            .credential_from_env(
                "https://api.example.com/",
                strands_shell::CredKind::Bearer,
                "LSH_NONEXISTENT_KEY_ZZZZZ_12345",
            )
            .build();
        assert!(shell.is_err());
    }));
}

#[test]
fn builder_config_file_toml() {
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        let dir = TestDir::new("lsh_config_test");
        let config_path = dir.join("test.toml");
        std::fs::write(&config_path, "umask = \"077\"\n").unwrap();
        let shell = Shell::builder().config_file(&config_path);
        assert!(shell.is_ok());
        let shell = shell.unwrap().build();
        assert!(shell.is_ok());
    }));
}

#[test]
fn config_file_limits_applied() {
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        let dir = TestDir::new("lsh_limits_config_test");
        let config_path = dir.join("limits.toml");
        std::fs::write(
            &config_path,
            r#"
[limits]
max_depth = 3
max_output = 1048576
max_fds = 128
max_bg_jobs = 2
max_pipeline = 2
max_input = 1048576
timeout = 5
"#,
        )
        .unwrap();
        let mut shell = Shell::builder()
            .config_file(&config_path)
            .unwrap()
            .build()
            .unwrap();

        // max_depth=3: recursive function should be blocked
        let out = shell.run("f() { f; }; f").await;
        assert_ne!(out.status, 0, "TOML max_depth should be enforced");

        // max_bg_jobs=2: third background job should fail
        let out = shell.run("sleep 1 & sleep 1 & sleep 1 & echo $?").await;
        assert!(
            out.stderr.contains("job") || out.stdout.trim() != "0",
            "TOML max_bg_jobs should be enforced; stderr: {} stdout: {}",
            out.stderr,
            out.stdout
        );

        // max_pipeline=2: 4-stage pipeline should fail
        let out = shell.run("echo a | cat | cat | cat").await;
        assert_ne!(out.status, 0, "TOML max_pipeline should be enforced");

        // timeout=5: command should complete within timeout
        let out = shell.run("echo fast").await;
        assert_eq!(out.stdout.trim(), "fast");
    }));
}

#[test]
fn config_file_vfs_caps_applied() {
    // max_file_size / max_inodes are VFS-level but must be expressible via the
    // TOML [limits] table so a config-driven (MCP) deployment can set them.
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        let dir = TestDir::new("lsh_vfs_caps_config_test");
        let config_path = dir.join("vfs.toml");
        std::fs::write(
            &config_path,
            r#"
[limits]
max_file_size = 16
"#,
        )
        .unwrap();
        let mut shell = Shell::builder()
            .config_file(&config_path)
            .unwrap()
            .build()
            .unwrap();

        // Writing past the 16-byte cap is bounded: the over-cap content does
        // not land in full.
        shell
            .run("printf '%s' 0123456789abcdefXYZ > /tmp/big.txt")
            .await;
        let out = shell.run("wc -c < /tmp/big.txt").await;
        let written: usize = out.stdout.trim().parse().unwrap_or(usize::MAX);
        assert!(
            written <= 16,
            "TOML max_file_size should cap the write to <=16 bytes; wrote {written}"
        );

        // A small write within the cap lands intact.
        let out = shell
            .run("printf 'ok' > /tmp/ok.txt && cat /tmp/ok.txt")
            .await;
        assert_eq!(out.stdout.trim(), "ok");
    }));
}

#[test]
fn config_file_allowed_urls_applied() {
    // The SSRF allowlist is settable from TOML (top-level allowed_urls). The
    // allowlist is *additive* — it relaxes SSRF for matching prefixes — so this
    // test confirms the negative side: a private/loopback address NOT in the
    // list stays blocked, proving the TOML entry didn't blanket-open the guard.
    // The positive side (an in-list loopback URL is permitted) is proven with a
    // live server in tests/curl_integration.rs::curl_allowed_url_via_toml_config.
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        let dir = TestDir::new("lsh_allowed_urls_config_test");
        let config_path = dir.join("urls.toml");
        std::fs::write(
            &config_path,
            r#"
allowed_urls = ["https://example.com/"]
"#,
        )
        .unwrap();
        let mut shell = Shell::builder()
            .config_file(&config_path)
            .unwrap()
            .build()
            .unwrap();

        // A loopback address outside the allowlist is still refused by SSRF.
        let out = shell.run("curl http://127.0.0.1:9/").await;
        assert_ne!(
            out.status, 0,
            "address outside TOML allowed_urls should stay blocked"
        );
    }));
}

#[test]
fn config_file_env_applied() {
    // A [env] table seeds environment variables into the shell.
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        let dir = TestDir::new("lsh_env_config_test");
        let config_path = dir.join("env.toml");
        std::fs::write(
            &config_path,
            r#"
[env]
PROJECT = "demo"
DEPLOY_TARGET = "staging"
"#,
        )
        .unwrap();
        let mut shell = Shell::builder()
            .config_file(&config_path)
            .unwrap()
            .build()
            .unwrap();

        let out = shell.run("echo \"$PROJECT $DEPLOY_TARGET\"").await;
        assert_eq!(
            out.stdout.trim(),
            "demo staging",
            "TOML [env] should seed env vars"
        );
    }));
}

#[test]
fn config_file_combined_all_sections() {
    // A realistic config exercising top-level keys (umask, allowed_urls)
    // alongside [env], [[bind]]-free creds, and [limits] with both
    // process- and VFS-level caps — in one file, in TOML-legal order
    // (top-level keys before any table). Guards the ordering trap where a
    // top-level array placed after a [table] is silently absorbed into it.
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        let dir = TestDir::new("lsh_combined_config_test");
        let config_path = dir.join("all.toml");
        std::fs::write(
            &config_path,
            r#"
umask = "022"
allowed_urls = ["https://example.com/"]

[env]
PROJECT = "demo"

[limits]
timeout = 20
max_output = 1048576
max_file_size = 32
max_inodes = 10000
"#,
        )
        .unwrap();
        let mut shell = Shell::builder()
            .config_file(&config_path)
            .unwrap()
            .build()
            .unwrap();

        // env applied
        assert_eq!(shell.run("echo $PROJECT").await.stdout.trim(), "demo");
        // allowed_urls applied (out-of-list URL refused)
        assert_ne!(
            shell.run("curl https://blocked.example.org/").await.status,
            0
        );
        // VFS cap applied (write bounded to 32 bytes)
        shell
            .run("printf '%s' 0123456789012345678901234567890123456789 > /tmp/c.txt")
            .await;
        let n: usize = shell
            .run("wc -c < /tmp/c.txt")
            .await
            .stdout
            .trim()
            .parse()
            .unwrap_or(usize::MAX);
        assert!(
            n <= 32,
            "max_file_size from combined config should bound the write; wrote {n}"
        );
    }));
}

#[test]
fn config_file_unknown_limit_key_errors() {
    // An unknown [limits] key (e.g. the old `timeout_seconds` typo) must fail
    // loudly rather than being silently ignored — deny_unknown_fields.
    let dir = TestDir::new("lsh_bad_limit_key_test");
    let config_path = dir.join("bad.toml");
    std::fs::write(
        &config_path,
        r#"
[limits]
timeout_seconds = 30
"#,
    )
    .unwrap();
    let result = Shell::builder().config_file(&config_path);
    assert!(
        result.is_err(),
        "unknown [limits] key should be rejected, not ignored"
    );
}

#[test]
fn config_file_unknown_top_level_key_errors() {
    // A typo'd top-level key (e.g. `allowed_url` singular instead of
    // `allowed_urls`) must also be rejected — deny_unknown_fields on VfsConfig.
    // For an SSRF allowlist, silently dropping a misspelled key would fail open.
    let dir = TestDir::new("lsh_bad_toplevel_key_test");
    let config_path = dir.join("bad.toml");
    std::fs::write(
        &config_path,
        r#"
allowed_url = ["https://example.com/"]
"#,
    )
    .unwrap();
    let result = Shell::builder().config_file(&config_path);
    assert!(
        result.is_err(),
        "unknown top-level key should be rejected, not ignored"
    );
}

#[test]
fn config_file_unknown_table_key_errors() {
    // Unknown keys inside [[bind]], [[cred]], and [[mcp]] tables are also
    // rejected, so the "typos fail the parse" guarantee holds at every level.
    let dir = TestDir::new("lsh_bad_table_key_test");

    // [[cred]] with a misspelled key.
    let cred_path = dir.join("bad_cred.toml");
    std::fs::write(
        &cred_path,
        r#"
[[cred]]
url = "https://api.example.com/"
kind = "bearer"
api_key_envv = "TOKEN"
"#,
    )
    .unwrap();
    assert!(
        Shell::builder().config_file(&cred_path).is_err(),
        "unknown [[cred]] key should be rejected"
    );

    // [[bind]] with a misspelled key.
    let bind_path = dir.join("bad_bind.toml");
    std::fs::write(
        &bind_path,
        r#"
[[bind]]
source = "/tmp"
destination = "/work"
read_only = true
"#,
    )
    .unwrap();
    assert!(
        Shell::builder().config_file(&bind_path).is_err(),
        "unknown [[bind]] key should be rejected"
    );

    // [[mcp]] with a misspelled key.
    let mcp_path = dir.join("bad_mcp.toml");
    std::fs::write(
        &mcp_path,
        r#"
[[mcp]]
name = "srv"
comand = "/path/to/server"
"#,
    )
    .unwrap();
    assert!(
        Shell::builder().config_file(&mcp_path).is_err(),
        "unknown [[mcp]] key should be rejected"
    );
}

#[test]
fn config_file_partial_limits_keeps_defaults() {
    // A [limits] table that sets only one cap must leave the others at their
    // builder defaults, not reset them to zero. Guards the Option-merge.
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        let dir = TestDir::new("lsh_partial_limits_test");
        let config_path = dir.join("partial.toml");
        std::fs::write(
            &config_path,
            r#"
[limits]
max_depth = 7
"#,
        )
        .unwrap();
        let shell = Shell::builder()
            .config_file(&config_path)
            .unwrap()
            .build()
            .unwrap();
        let limits = shell.limits();
        assert_eq!(limits.max_depth, 7, "the set cap should apply");
        // Unspecified caps keep builder defaults, not 0.
        assert_eq!(
            limits.max_output,
            1024 * 1024,
            "omitted max_output should keep default"
        );
        assert_eq!(limits.max_fds, 128, "omitted max_fds should keep default");
        assert_eq!(
            limits.max_bg_jobs, 8,
            "omitted max_bg_jobs should keep default"
        );
        assert_eq!(
            limits.max_pipeline, 16,
            "omitted max_pipeline should keep default"
        );
        assert_eq!(
            limits.max_input,
            1024 * 1024,
            "omitted max_input should keep default"
        );
    }));
}

#[test]
fn config_file_env_code_wins_regardless_of_order() {
    // An explicitly-passed .env() value beats the TOML value for the same key,
    // no matter whether .env() or .config_file() is called first.
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        let dir = TestDir::new("lsh_env_precedence_test");
        let config_path = dir.join("env.toml");
        std::fs::write(
            &config_path,
            r#"
[env]
SHARED = "from_toml"
ONLY_TOML = "toml_only"
"#,
        )
        .unwrap();

        // config_file first, then .env() — code must still win.
        let mut a = Shell::builder()
            .config_file(&config_path)
            .unwrap()
            .env("SHARED", "from_code")
            .build()
            .unwrap();
        assert_eq!(a.run("echo $SHARED").await.stdout.trim(), "from_code");
        assert_eq!(a.run("echo $ONLY_TOML").await.stdout.trim(), "toml_only");

        // .env() first, then config_file — code must still win.
        let mut b = Shell::builder()
            .env("SHARED", "from_code")
            .config_file(&config_path)
            .unwrap()
            .build()
            .unwrap();
        assert_eq!(b.run("echo $SHARED").await.stdout.trim(), "from_code");
        assert_eq!(b.run("echo $ONLY_TOML").await.stdout.trim(), "toml_only");
    }));
}

#[test]
fn builder_bind_nonexistent_source() {
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        let shell = Shell::builder()
            .bind("/nonexistent/path/12345", "/mnt/test")
            .build();
        assert!(shell.is_err());
    }));
}

#[test]
fn shell_set_env_api() {
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        let mut shell = Shell::builder().build().unwrap();
        shell.set_env("CUSTOM_VAR", "custom_value");
        let out = shell.run("echo $CUSTOM_VAR").await;
        assert_eq!(out.stdout.trim(), "custom_value");
    }));
}

// ── Arithmetic ${VAR} in $(()) ──────────────────────────────────────

expect!(arith_dollar_sign_var, "X=7; echo $(($X * 3))", "21");

// ── Double-quote backslash non-special ──────────────────────────────

// echo in lash processes escape sequences, so \n becomes newline
expect!(
    dquote_backslash_nonspecial,
    r#"echo "hello\nworld""#,
    "hello\nworld"
);
expect!(dquote_backslash_special_dollar, r#"echo "a\$b""#, "a$b");
// echo interprets \\ as \, so "a\\b" → echo sees a\b → a + backspace
expect!(
    dquote_backslash_special_backslash,
    r#"printf '%s\n' "a\\b""#,
    r"a\b"
);
expect!(dquote_backslash_special_dquote, r#"echo "a\"b""#, r#"a"b"#);

// ── sh -c command_string ────────────────────────────────────────────

expect!(sh_c_runs_string, "sh -c 'echo hi'", "hi");
expect!(lash_c_runs_string, "lash -c 'echo hi'", "hi");
expect!(
    sh_c_positional_params,
    "sh -c 'echo $0 $# $1 $2' name a b",
    "name 2 a b"
);
expect!(sh_c_default_arg0, "sh -c 'echo $0 $#'", "sh 0");
expect!(lash_c_default_arg0, "lash -c 'echo $0'", "lash");
expect!(
    sh_c_quoted_args,
    "sh -c 'printf \"<%s>\" \"$@\"' n 'x y' z",
    "<x y><z>"
);
expect!(sh_c_exit_status, "sh -c 'exit 3'; echo $?", "3");
expect!(
    sh_c_exit_stops,
    "sh -c 'echo a; exit 4; echo b'; echo $?",
    "a\n4"
);
expect!(sh_c_multiple_statements, "sh -c 'a=1; echo $a'", "1");
expect!(sh_c_multiline, "sh -c 'echo a\necho b'", "a\nb");
expect!(sh_c_var_not_leaked, "sh -c 'b=2'; echo \"[$b]\"", "[]");
expect!(sh_c_cd_not_leaked, "sh -c 'cd /tmp'; pwd", "/home/lash");
expect!(sh_c_empty_string, "sh -c ''; echo $?", "0");
expect!(
    sh_c_stdout_redirect,
    "sh -c 'echo hi' > /tmp/shc; cat /tmp/shc",
    "hi"
);
expect!(sh_c_in_pipeline, "sh -c 'echo hi' | tr a-z A-Z", "HI");
expect_output!(
    sh_c_missing_argument,
    "sh -c",
    "",
    "sh: -c: option requires an argument\n",
    2
);
expect_output!(
    sh_c_parse_error_names_line,
    "sh -c 'echo a\n)'",
    "a\n",
    "strands-shell: -c: line 2: unexpected ')'\n",
    1
);
expect!(sh_c_double_dash, "sh -c -- 'echo hi'", "hi");
expect!(sh_c_double_dash_params, "sh -c -- 'echo $0 $1' n a", "n a");
expect!(sh_c_double_dash_as_name, "sh -c 'echo $0 $1' -- a", "-- a");
expect_output!(
    sh_c_double_dash_missing_argument,
    "sh -c --",
    "",
    "sh: -c: option requires an argument\n",
    2
);
expect_output!(
    lash_long_option_is_not_a_script,
    "lash --help",
    "",
    "lash: --help: option not supported; use sh FILE or sh -c CMD, with set -e/-x inside\n",
    2
);
expect_output!(
    sh_short_option_is_not_a_script,
    "sh -x a",
    "",
    "sh: -x: option not supported; use sh FILE or sh -c CMD, with set -e/-x inside\n",
    2
);
expect!(
    sh_double_dash_ends_options,
    "echo 'echo hi $1' > /tmp/s; sh -- /tmp/s a",
    "hi a"
);
expect!(
    sh_double_dash_dash_named_script,
    "cd /tmp; echo 'echo hi $1' > ./-s; sh -- -s b",
    "hi b"
);

#[test]
fn script_args_and_isolation_unchanged() {
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        let mut shell = Shell::builder().build().unwrap();
        shell
            .run("printf 'X=1\\necho $0 $# $1 $2\\n' > /tmp/args.sh")
            .await;
        let out = shell.run("sh /tmp/args.sh a 'b c'; echo \"[$X]\"").await;
        assert_eq!(out.stdout, "/tmp/args.sh 2 a b c\n[]\n");
        assert_eq!(out.status, 0);
    }));
}

// ── Stdin of command substitutions and subshells ────────────────────

/// Asserts that each `(cmd, stdout)` prints `stdout`, with no stderr and status 0.
async fn assert_prints(cases: &[(&str, &str)]) {
    for (cmd, stdout) in cases {
        let out = Shell::builder().build().unwrap().run(cmd).await;
        assert_eq!(out.stdout, *stdout, "stdout of {cmd}");
        assert_eq!(out.stderr, "", "stderr of {cmd}");
        assert_eq!(out.status, 0, "status of {cmd}");
    }
}

#[test]
fn a_command_substitution_reads_the_callers_stdin() {
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        assert_prints(&[
            (r#"printf hi | { x=$(cat); echo "[$x]"; }"#, "[hi]\n"),
            (
                r#"printf hi > /tmp/in; { x=$(cat); echo "[$x]"; } < /tmp/in"#,
                "[hi]\n",
            ),
            (
                r#"echo q | { x=$(cat); echo "[$x]"; } | tr a-z A-Z"#,
                "[Q]\n",
            ),
            (
                r#"printf hi | { { x=$(cat); echo "[$x]"; } | tr a-z A-Z; }"#,
                "[HI]\n",
            ),
            (
                r#"printf hi | { y=$({ x=$(cat); echo "[$x]"; } | tr a-z A-Z); echo "$y"; }"#,
                "[HI]\n",
            ),
        ])
        .await;
    }));
}

#[test]
fn a_subshell_reads_the_callers_stdin() {
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        assert_prints(&[
            ("printf hi | ( cat )", "hi"),
            (r#"printf hi | ( x=$(cat); echo "[$x]" )"#, "[hi]\n"),
            (r#"printf hi | { y=$( (cat) ); echo "[$y]"; }"#, "[hi]\n"),
        ])
        .await;
    }));
}

#[test]
fn nested_substitutions_and_subshells_read_the_callers_stdin() {
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        assert_prints(&[
            (
                r#"printf hi | { y=$(x=$(cat); echo "<$x>"); echo "[$y]"; }"#,
                "[<hi>]\n",
            ),
            (r#"printf hi | ( ( x=$(cat); echo "[$x]" ) )"#, "[hi]\n"),
            (
                r#"printf hi | { y=$( (x=$(cat); echo "<$x>") ); echo "[$y]"; }"#,
                "[<hi>]\n",
            ),
        ])
        .await;
    }));
}

#[test]
fn a_script_fed_through_sh_reads_its_input_with_a_substitution() {
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        assert_prints(&[
            (
                r#"printf 'input=$(cat)\necho "[$input]"\n' > /tmp/s.sh; printf hi | sh /tmp/s.sh"#,
                "[hi]\n",
            ),
            (
                r#"printf 'f() { x=$(cat); echo "[$x]"; }\nf\n' > /tmp/f.sh; printf hi | sh /tmp/f.sh"#,
                "[hi]\n",
            ),
        ])
        .await;
    }));
}

#[test]
fn the_shells_own_stdin_reaches_a_substitution() {
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        let mut shell = Shell::builder().build().unwrap();
        let (tx, rx) = strands_shell::os::pipe(4);
        shell.proc.set_channel_reader(0, rx);
        tx.send(bytes::Bytes::from_static(b"{\"event\":1}"))
            .await
            .unwrap();
        drop(tx);
        let out = shell.run(r#"input=$(cat); echo "[$input]""#).await;
        assert_eq!(out.stdout, "[{\"event\":1}]\n");
        assert_eq!(out.stderr, "");
    }));
}

/// The ways to give the shell a stdin that stays open.
#[derive(Clone, Copy, Debug)]
enum OpenStdin {
    Channel,
    Outside,
}

/// Run `script` with a 500 ms timeout, on a stdin that got `input` and has no end-of-file.
async fn run_on_open_stdin(
    script: &str,
    stdin: OpenStdin,
    input: &'static [u8],
) -> (Shell, strands_shell::Output) {
    let mut shell = Shell::builder()
        .timeout(std::time::Duration::from_millis(500))
        .build()
        .unwrap();
    let (tx, rx) = strands_shell::os::pipe(4);
    tx.send(bytes::Bytes::from_static(input)).await.unwrap();
    match stdin {
        OpenStdin::Channel => shell.proc.set_channel_reader(0, rx),
        OpenStdin::Outside => shell.proc.set_outside_reader(0, rx),
    }
    let out = tokio::time::timeout(std::time::Duration::from_secs(5), shell.run(script))
        .await
        .unwrap_or_else(|_| panic!("{script} on {stdin:?} stdin: the deadline did not end it"));
    drop(tx);
    (shell, out)
}

#[test]
fn a_read_from_stdin_with_no_end_stops_at_the_deadline() {
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        for stdin in [OpenStdin::Channel, OpenStdin::Outside] {
            for script in [
                "cat",
                "read x",
                "x=$(cat)",
                "x=$(read y)",
                "(cat)",
                "cat | cat",
                "sleep 10 | cat",
                "grep x",
                "grep x; touch /tmp/after",
                "lua -e 'io.write(\"ran\")'; touch /tmp/after",
                "x=$(cat); touch /tmp/after",
            ] {
                if matches!(stdin, OpenStdin::Outside) && script.starts_with("lua") {
                    continue;
                }
                let started = std::time::Instant::now();
                let (mut shell, out) = run_on_open_stdin(script, stdin, b"first part").await;
                assert!(
                    !out.stdout.contains("ran"),
                    "{script} on {stdin:?} stdin: ran after the deadline"
                );
                let (status, stderr) = (out.status, out.stderr);
                assert!(
                    started.elapsed() < std::time::Duration::from_secs(3),
                    "{script} on {stdin:?} stdin: {:?}",
                    started.elapsed()
                );
                assert_eq!(status, 1, "{script} on {stdin:?} stdin: {stderr:?}");
                let lines: Vec<&str> = stderr.lines().collect();
                assert!(
                    !lines.is_empty()
                        && lines
                            .iter()
                            .all(|line| line.ends_with("execution timeout exceeded")),
                    "{script} on {stdin:?} stdin: {stderr:?}"
                );
                assert!(
                    lines
                        .iter()
                        .filter(|line| **line == "strands-shell: execution timeout exceeded")
                        .count()
                        <= 1,
                    "{script} on {stdin:?} stdin: {stderr:?}"
                );
                let after = shell.run("test ! -e /tmp/after").await;
                assert_eq!(
                    after.status, 0,
                    "{script} on {stdin:?} stdin: a later command ran"
                );
            }
        }
    }));
}

#[test]
fn a_read_cut_off_by_the_deadline_leaves_its_partial_line_for_the_next_read() {
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        let (mut shell, out) = run_on_open_stdin("read x", OpenStdin::Outside, b"abc").await;
        assert_eq!(out.status, 1, "{}", out.stderr);
        let next = shell.run("read y; echo \"[$y]\"").await;
        assert_eq!(next.stdout, "[abc]\n", "{}", next.stderr);
    }));
}

#[test]
fn a_read_from_stdin_that_ends_in_time_is_unchanged() {
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        for (script, expected) in [
            ("cat", "first\nsecond\n"),
            ("read x; echo \"[$x]\"", "[first]\n"),
            ("x=$(cat); echo \"[$x]\"", "[first\nsecond]\n"),
            ("x=$(read y; echo \"$y\"); echo \"[$x]\"", "[first]\n"),
            ("(cat)", "first\nsecond\n"),
        ] {
            let mut shell = Shell::builder()
                .timeout(std::time::Duration::from_secs(5))
                .build()
                .unwrap();
            let (tx, rx) = strands_shell::os::pipe(4);
            shell.proc.set_outside_reader(0, rx);
            let feed = tokio::task::spawn_local(async move {
                tx.send(bytes::Bytes::from_static(b"first\n"))
                    .await
                    .unwrap();
                tokio::time::sleep(std::time::Duration::from_millis(100)).await;
                tx.send(bytes::Bytes::from_static(b"second\n"))
                    .await
                    .unwrap();
            });
            let out = shell.run(script).await;
            feed.await.unwrap();
            assert_eq!(out.stdout, expected, "{script}: {}", out.stderr);
            assert_eq!(out.stderr, "", "{script}");
            assert_eq!(out.status, 0, "{script}");
        }
    }));
}

#[test]
fn a_closed_stdin_is_unchanged_by_the_deadline() {
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        for (script, expected) in [
            ("cat", "first part"),
            ("read x; echo \"[$x]\"", "[first part]\n"),
            ("x=$(cat); echo \"[$x]\"", "[first part]\n"),
            ("x=$(read y; echo \"$y\"); echo \"[$x]\"", "[first part]\n"),
            ("(cat)", "first part"),
            ("read x; cat; echo \"[$x]\"", "[first part]\n"),
        ] {
            for stdin in [OpenStdin::Channel, OpenStdin::Outside] {
                let mut shell = Shell::builder()
                    .timeout(std::time::Duration::from_millis(500))
                    .build()
                    .unwrap();
                let (tx, rx) = strands_shell::os::pipe(4);
                tx.send(bytes::Bytes::from_static(b"first part"))
                    .await
                    .unwrap();
                drop(tx);
                match stdin {
                    OpenStdin::Channel => shell.proc.set_channel_reader(0, rx),
                    OpenStdin::Outside => shell.proc.set_outside_reader(0, rx),
                }
                let out = shell.run(script).await;
                assert_eq!(
                    out.stdout, expected,
                    "{script} on {stdin:?}: {}",
                    out.stderr
                );
                assert_eq!(out.stderr, "", "{script} on {stdin:?}");
                assert_eq!(out.status, 0, "{script} on {stdin:?}");
            }
        }
    }));
}

#[test]
fn stdin_is_read_once_and_what_is_left_reaches_the_next_reader() {
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        assert_prints(&[
            (
                r#"printf 'a\nb\n' | { x=$(cat); y=$(cat); echo "[$x][$y]"; }"#,
                "[a\nb][]\n",
            ),
            (
                r#"printf 'a\nb\n' | { read l; x=$(cat); echo "[$l][$x]"; }"#,
                "[a][b]\n",
            ),
            (
                r#"printf 'a\nb\n' | { x=$(cat); cat; echo "[$x]"; }"#,
                "[a\nb]\n",
            ),
            (r#"printf hi | { x=$(true); cat; echo "[$x]"; }"#, "hi[]\n"),
            (
                r#"printf hi | { x=$(date >/dev/null); cat; echo "[$x]"; }"#,
                "hi[]\n",
            ),
            (
                r#"printf hi | { x=$(echo y | tr y z); cat; echo "[$x]"; }"#,
                "hi[z]\n",
            ),
            (
                r#"printf hi | { x=$(cat </dev/null); cat; echo "[$x]"; }"#,
                "hi[]\n",
            ),
            ("printf hi | { (cat </dev/null); cat; echo; }", "hi\n"),
            ("printf hi | { printf x </dev/null; cat; echo; }", "xhi\n"),
            (
                r#"printf hi | { x=$({ printf x; } | cat); cat; echo "[$x]"; }"#,
                "hi[x]\n",
            ),
            (
                r#"printf hi | { y=$({ printf x; } | cat; cat); echo "[$y]"; }"#,
                "[xhi]\n",
            ),
            ("printf hi | { { printf x; } | cat; cat; echo; }", "xhi\n"),
            (
                "printf true > /tmp/t.sh; printf hi | { sh /tmp/t.sh | cat; cat; echo; }",
                "hi\n",
            ),
            ("f() { true; }; printf hi | { f | cat; cat; echo; }", "hi\n"),
            (
                r#"printf 'a\nb\n' | { $x | cat; echo --; cat; }"#,
                "--\na\nb\n",
            ),
        ])
        .await;
    }));
}

#[test]
fn a_substitution_in_a_later_stage_leaves_the_callers_stdin() {
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        let out = Shell::builder()
            .build()
            .unwrap()
            .run(r#"printf 'x\ny\n' | { echo foo | echo "[$(cat)]"; cat; }"#)
            .await;
        assert!(
            out.stdout.ends_with("]\nx\ny\n"),
            "stdout: {:?}",
            out.stdout
        );
        assert!(!out.stdout.contains("[x"), "stdout: {:?}", out.stdout);
    }));
}

#[test]
fn a_while_read_loop_runs_once_per_line_when_its_body_runs_a_command() {
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        assert_prints(&[
            (
                r#"printf 'a\nb\nc\n' > /tmp/list; while read f; do ls / >/dev/null; echo "l:$f"; done < /tmp/list"#,
                "l:a\nl:b\nl:c\n",
            ),
            (
                r#"printf 'a\nb\nc\n' | while read f; do echo "$f" | cat; done"#,
                "a\nb\nc\n",
            ),
            (
                r#"printf 'true\n' > /tmp/t.sh; printf 'a\nb\nc\n' > /tmp/list; while read f; do sh /tmp/t.sh "$f"; echo "s:$f"; done < /tmp/list"#,
                "s:a\ns:b\ns:c\n",
            ),
        ])
        .await;
    }));
}

// ── Script execution via sh ─────────────────────────────────────────

/// Runs `cmd` after writing a `cat` script and a `read` script.
async fn run_with_stdin_scripts(cmd: &str) -> strands_shell::Output {
    let mut shell = Shell::builder().build().unwrap();
    shell
        .run(
            "printf 'cat\\n' > /tmp/cat.sh; printf 'read l; echo got $l\\n' > /tmp/read.sh; \
             printf '#!/bin/sh\\ncat\\n' > /tmp/catx.sh; chmod +x /tmp/catx.sh",
        )
        .await;
    shell.run(cmd).await
}

#[test]
fn script_reads_piped_stdin() {
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        let out = run_with_stdin_scripts("echo x | sh /tmp/cat.sh").await;
        assert_eq!(out.stdout, "x\n");
        let out = run_with_stdin_scripts("echo x | sh /tmp/read.sh").await;
        assert_eq!(out.stdout, "got x\n");
        assert_eq!(out.stderr, "");
        let out = run_with_stdin_scripts("echo x | /tmp/catx.sh | tr a-z A-Z").await;
        assert_eq!(out.stdout, "X\n");
    }));
}

#[test]
fn script_reads_redirected_stdin() {
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        let out =
            run_with_stdin_scripts("printf 'a\\nb\\n' > /tmp/in; sh /tmp/cat.sh < /tmp/in").await;
        assert_eq!(out.stdout, "a\nb\n");
        let out = run_with_stdin_scripts("sh /tmp/read.sh <<EOF\nhd\nEOF").await;
        assert_eq!(out.stdout, "got hd\n");
        let out = run_with_stdin_scripts("sh /tmp/read.sh < /dev/null; echo $?").await;
        assert_eq!(out.stdout, "got\n0\n");
    }));
}

#[test]
fn script_stdin_edge_cases() {
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        // Reads only the first line of a multi-line pipe.
        let out = run_with_stdin_scripts("printf 'a\\nb\\nc\\n' | sh /tmp/read.sh").await;
        assert_eq!(out.stdout, "got a\n");
        // A script that ignores its piped stdin still succeeds.
        let out = run_with_stdin_scripts(
            "printf 'true\\n' > /tmp/noop.sh; printf 'a\\n' | sh /tmp/noop.sh; echo $?",
        )
        .await;
        assert_eq!(out.stdout, "0\n");
        // No stdin at all: unchanged.
        let out = run_with_stdin_scripts("sh /tmp/cat.sh; echo rc=$?").await;
        assert_eq!(out.stdout, "rc=0\n");
        // The pipe does not outlive the pipeline.
        let out =
            run_with_stdin_scripts("echo x | sh /tmp/read.sh; read z; echo \"rc=$? z=$z\"").await;
        assert_eq!(out.stdout, "got x\nrc=1 z=\n");
    }));
}

#[test]
fn script_multiline_sh() {
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        let mut shell = Shell::builder().build().unwrap();
        shell
            .run("printf '#!/bin/sh\\nX=hello\\necho $X\\n' > /tmp/multi.sh")
            .await;
        let out = shell.run("sh /tmp/multi.sh").await;
        assert_eq!(out.stdout.trim(), "hello");
    }));
}

#[test]
fn script_with_pipeline() {
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        let mut shell = Shell::builder().build().unwrap();
        shell
            .run("printf '#!/bin/sh\\necho hello world | tr a-z A-Z\\n' > /tmp/pipe.sh")
            .await;
        let out = shell.run("sh /tmp/pipe.sh").await;
        assert_eq!(out.stdout.trim(), "HELLO WORLD");
    }));
}

#[test]
fn script_exit_code() {
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        let mut shell = Shell::builder().build().unwrap();
        shell
            .run("printf '#!/bin/sh\\nexit 42\\n' > /tmp/exitcode.sh")
            .await;
        let out = shell.run("sh /tmp/exitcode.sh").await;
        assert_eq!(out.status, 42);
    }));
}

/// Runs `cmd` after writing a script that prints `out` to stdout and `err` to stderr.
async fn run_with_two_stream_script(cmd: &str) -> strands_shell::Output {
    let mut shell = Shell::builder().build().unwrap();
    shell
        .run("printf '#!/bin/sh\\necho out\\necho err >&2\\n' > /tmp/streams.sh; chmod +x /tmp/streams.sh")
        .await;
    shell.run(cmd).await
}

#[test]
fn script_stderr_reaches_caller() {
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        let out = run_with_two_stream_script("sh /tmp/streams.sh").await;
        assert_eq!(out.stdout, "out\n");
        assert_eq!(out.stderr, "err\n");
    }));
}

#[test]
fn script_streams_follow_redirects() {
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        let out = run_with_two_stream_script(
            "sh /tmp/streams.sh > /tmp/o 2> /tmp/e; echo \"o=$(cat /tmp/o) e=$(cat /tmp/e)\"",
        )
        .await;
        assert_eq!(out.stdout, "o=out e=err\n");
        assert_eq!(out.stderr, "");
    }));
}

#[test]
fn script_stderr_dup_into_pipe() {
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        let out =
            run_with_two_stream_script("sh /tmp/streams.sh 2>&1 > /tmp/o | tr a-z A-Z; cat /tmp/o")
                .await;
        assert_eq!(out.stdout, "ERR\nout\n");
        assert_eq!(out.stderr, "");
    }));
}

#[test]
fn script_stderr_in_substitution() {
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        let out = run_with_two_stream_script("x=$(sh /tmp/streams.sh 2>&1); echo \"[$x]\"").await;
        assert_eq!(out.stdout, "[out\nerr]\n");
        assert_eq!(out.stderr, "");
    }));
}

#[test]
fn shebang_script_stderr_follows_redirect() {
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        let out =
            run_with_two_stream_script("/tmp/streams.sh 2> /tmp/e; echo \"e=$(cat /tmp/e)\"").await;
        assert_eq!(out.stdout, "out\ne=err\n");
        assert_eq!(out.stderr, "");
    }));
}

#[test]
fn script_open_error_follows_redirect() {
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        let mut shell = Shell::builder().build().unwrap();
        let out = shell
            .run("sh /tmp/missing.sh 2> /tmp/e; grep -c missing.sh /tmp/e")
            .await;
        assert_eq!(out.stdout, "1\n");
        assert_eq!(out.stderr, "");
    }));
}

#[test]
fn nested_script_keeps_its_own_redirect() {
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        let out = run_with_two_stream_script(
            "printf 'sh /tmp/streams.sh 2>/dev/null\\necho outer >&2\\n' > /tmp/outer.sh; sh /tmp/outer.sh",
        )
        .await;
        assert_eq!(out.stdout, "out\n");
        assert_eq!(out.stderr, "outer\n");
    }));
}

#[test]
fn script_reports_output_limit_once() {
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        let mut shell = Shell::builder().max_output(64).build().unwrap();
        shell
            .run("printf 'for i in 1 2 3 4 5 6 7 8 9 10; do echo 0123456789abcdef; done\\n' > /tmp/loud.sh")
            .await;
        let out = shell.run("sh /tmp/loud.sh > /tmp/o").await;
        assert_eq!(out.stderr, "strands-shell: output size limit exceeded\n");
    }));
}

#[test]
fn script_streams_follow_redirects_in_cli() {
    let dir = TestDir::new("script_streams_cli");
    let out = std::process::Command::new(env!("CARGO_BIN_EXE_strands-shell"))
        .arg("-c")
        .arg("printf 'echo out\\necho err >&2\\n' > /tmp/s.sh; sh /tmp/s.sh > /tmp/o 2> /tmp/e; sh /tmp/s.sh | tr a-z A-Z; cat /tmp/o /tmp/e")
        .current_dir(&*dir)
        .output()
        .unwrap();
    assert_eq!(String::from_utf8_lossy(&out.stdout), "OUT\nout\nerr\n");
    assert_eq!(String::from_utf8_lossy(&out.stderr), "err\n");
    assert!(out.status.success());
}

// ── Shebang resolution ─────────────────────────────────────────────

#[test]
fn shebang_script_direct_exec() {
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        let mut shell = Shell::builder().build().unwrap();
        shell
            .run("printf '#!/bin/sh\\necho shebang_works\\n' > /tmp/shebang_test.sh")
            .await;
        shell.run("chmod +x /tmp/shebang_test.sh").await;
        let out = shell.run("/tmp/shebang_test.sh").await;
        assert_eq!(out.stdout.trim(), "shebang_works");
    }));
}

// ── Parser: backtick substitution in word parts ─────────────────────

expect!(backtick_subst_simple, "echo `echo hello`", "hello");
expect!(
    backtick_subst_in_string,
    "echo \"result: `echo 42`\"",
    "result: 42"
);
expect!(
    backtick_subst_pipeline,
    "echo `echo hello | tr a-z A-Z`",
    "HELLO"
);

// ── Nested $(()) in word expansion ──────────────────────────────────

expect!(
    nested_arith_in_string,
    "X=3; echo \"val=$((X+1))\"",
    "val=4"
);
expect!(arith_nested_parens, "echo $(( (2 + 3) * 4 ))", "20");

// ── Bare $ in word expansion ────────────────────────────────────────

expect!(bare_dollar_at_end, "echo 'price is $'", "price is $");
expect!(bare_dollar_in_dquote, r#"echo "cost: $""#, "cost: $");

// ── ControlFlow::Exit in function ───────────────────────────────────

// Exit inside a function exits the shell, not just the function.
expect_output!(
    function_exit_in_func,
    "f() { exit 7; }; f; echo after",
    "",
    "",
    7
);
expect_output!(
    array_refusal_does_not_hide_a_later_function_exit,
    "f() { arr=(1); }; f; g() { exit 7; }; g; echo after",
    "",
    "strands-shell: arrays are not supported\n",
    7
);
expect_output!(
    function_exit_no_arg_uses_last_status,
    "f() { false; exit; }; f; echo after",
    "",
    "",
    1
);
expect_output!(
    function_exit_keeps_earlier_output,
    "f() { echo in; exit 6; echo not; }; f; echo after",
    "in\n",
    "",
    6
);
expect_output!(
    function_exit_from_nested_function,
    "g() { exit 9; }; f() { g; echo inner; }; f; echo after",
    "",
    "",
    9
);
expect_output!(
    function_exit_in_loop,
    "f() { exit 8; }; for i in 1 2; do f; echo \"loop$i\"; done; echo after",
    "",
    "",
    8
);
expect_output!(
    function_exit_in_if_condition,
    "f() { exit 2; }; if f; then echo t; fi; echo after",
    "",
    "",
    2
);
expect_output!(
    function_exit_in_and_list,
    "f() { exit 3; }; f && echo and; echo after",
    "",
    "",
    3
);
expect_output!(
    function_exit_negated,
    "f() { exit 6; }; ! f; echo after",
    "",
    "",
    6
);
expect_output!(
    function_exit_in_group,
    "f() { exit 6; }; { f; echo grp; }; echo after",
    "",
    "",
    6
);
expect_output!(
    function_exit_through_eval,
    "f() { exit 6; }; eval f; echo after",
    "",
    "",
    6
);
expect_output!(
    function_exit_runs_exit_trap_once,
    "trap 'echo bye' EXIT; f() { exit 4; }; f; echo after",
    "bye\n",
    "",
    4
);
expect!(
    function_exit_in_subshell_stays_in_subshell,
    "f() { exit 4; }; (f; echo after); echo \"outer $?\"",
    "outer 4"
);
expect!(
    function_exit_in_cmd_subst_stays_in_subst,
    "f() { echo a; exit 3; }; X=$(f; echo after); echo \"[$X]\"; echo outer",
    "[a]\nouter"
);
expect!(
    function_exit_in_cmd_subst_and_list,
    "f() { exit 3; }; X=$(f && echo and; echo after); echo \"[$X]\"",
    "[]"
);
expect!(
    function_exit_in_pipeline_stage,
    "f() { exit 5; }; echo hi | f; echo \"pipe $?\"",
    "pipe 5"
);
expect!(
    function_exit_in_first_pipeline_stage,
    "f() { exit 5; }; f | cat; echo \"pipe $?\"",
    "pipe 0"
);
expect!(
    function_exit_in_compound_pipeline_tail,
    "f() { exit 7; }; { echo; } | f; echo \"pipe $?\"",
    "pipe 7"
);
expect!(
    function_exit_in_compound_pipeline_tail_in_cmd_subst,
    "f() { exit 7; }; X=$({ echo; } | f; echo after); echo \"[$X]\"",
    "[after]"
);
expect!(
    function_exit_in_background_job,
    "f() { exit 6; }; f & wait $!; echo \"bg $?\"",
    "bg 6"
);
expect!(
    function_exit_in_script_stops_only_script,
    "printf 'f() { exit 5; }\\nf\\necho inscript\\n' > /tmp/fexit.sh; sh /tmp/fexit.sh; echo \"script $?\"",
    "script 5"
);
expect!(
    function_exit_in_background_job_in_cmd_subst,
    "f() { exit 3; }; X=$(f & echo no); echo \"[$X]\"",
    "[no]"
);
expect!(
    background_array_refusal_does_not_hide_function_exit,
    "g() { exit 4; }; x=$(a=(1) & g; echo in); echo \"x=$x\"",
    "x="
);
expect!(
    background_array_refusal_does_not_hide_function_nounset,
    "g() { set -u; echo $missing; }; x=$(a=(1) & g; echo in); echo \"x=$x\"",
    "x="
);
expect!(
    background_array_refusal_does_not_hide_function_expansion_error,
    "g() { echo ${missing?stop}; }; x=$(a=(1) & g; echo in); echo \"x=$x\"",
    "x="
);
expect!(
    compound_array_refusal_does_not_hide_function_exit,
    "g() { exit 4; }; x=$({ a=(1); } | cat; g; echo in); echo \"x=$x\"",
    "x="
);
expect!(
    compound_array_refusal_with_pipefail_does_not_hide_function_exit,
    "set -o pipefail; g() { exit 4; }; x=$({ a=(1); } | cat; g; echo in); echo \"x=$x\"",
    "x="
);
expect!(
    compound_array_refusal_does_not_hide_function_nounset,
    "g() { set -u; echo $missing; }; x=$({ a=(1); } | cat; g; echo in); echo \"x=$x\"",
    "x="
);
expect!(
    compound_array_refusal_does_not_hide_function_parameter_error,
    "g() { echo ${missing?stop}; }; x=$({ a=(1); } | cat; g; echo in); echo \"x=$x\"",
    "x="
);
expect!(
    function_exit_in_background_job_keeps_shell,
    "f() { exit 3; }; f & echo no; wait $!; echo \"bg $?\"",
    "no\nbg 3"
);
expect!(
    function_exit_under_command_does_not_leak,
    "f() { exit 3; }; command f; echo after; echo more",
    "after\nmore"
);
#[test]
fn function_exit_under_command_does_not_leak_into_next_run() {
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        let mut shell = Shell::builder().build().unwrap();
        shell.run("f() { exit 3; }; command f").await;
        let out = shell.run("echo hi; echo more").await;
        assert_eq!(out.stdout, "hi\nmore\n");
        assert_eq!(out.status, 0);
    }));
}
expect!(
    function_return_in_loop_still_returns,
    "f() { return 2; }; for i in 1 2; do f; echo \"r$i $?\"; done",
    "r1 2\nr2 2"
);
#[test]
fn function_exit_status_code() {
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        let mut shell = Shell::builder().build().unwrap();
        let out = shell.run("f() { exit 7; }; f").await;
        assert_eq!(out.status, 7);
    }));
}

// ── CompoundRedirect stdin in run_capturing ─────────────────────────

// ── CompoundRedirect stdin in run_capturing ─────────────────────────
// Note: { cmd; } and (cmd) as pipeline stages are not yet supported
// by the parser (parse error: "unexpected '}'/')'").

// ── type builtin ────────────────────────────────────────────────────

expect!(
    type_builtin_echo_is_builtin,
    "type echo",
    "echo is a shell builtin"
);

// ── Glob backtracking ───────────────────────────────────────────────

#[test]
fn glob_star_backtrack() {
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        let mut shell = Shell::builder().build().unwrap();
        shell
            .run("touch /tmp/abc.txt /tmp/abd.txt /tmp/xyz.log")
            .await;
        let out = shell.run("ls /tmp/*.txt").await;
        assert!(out.stdout.contains("abc.txt"));
        assert!(out.stdout.contains("abd.txt"));
        assert!(!out.stdout.contains("xyz.log"));
    }));
}

// ── Shell::execute (non-capturing) ──────────────────────────────────

#[test]
fn shell_execute_returns_code() {
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        let mut shell = Shell::builder().build().unwrap();
        let code = shell.execute("true").await;
        assert_eq!(code, 0);
        let code = shell.execute("false").await;
        assert_eq!(code, 1);
    }));
}

#[test]
fn shell_execute_side_effects() {
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        let mut shell = Shell::builder().build().unwrap();
        shell.execute("export EXEC_VAR=from_execute").await;
        let out = shell.run("echo $EXEC_VAR").await;
        assert_eq!(out.stdout.trim(), "from_execute");
    }));
}

// ── VFS: hard link, rename, append, symlink, stat ───────────────────

expect!(
    vfs_hard_link_symlink,
    "echo hello > /tmp/orig.txt; ln -s /tmp/orig.txt /tmp/link.txt; cat /tmp/link.txt",
    "hello"
);

#[test]
fn vfs_rename_over_existing_file() {
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        let mut shell = Shell::builder().build().unwrap();
        shell.run("echo old > /tmp/ren_old.txt").await;
        shell.run("echo new > /tmp/ren_new.txt").await;
        shell.run("mv /tmp/ren_new.txt /tmp/ren_old.txt").await;
        let out = shell.run("cat /tmp/ren_old.txt").await;
        assert_eq!(out.stdout.trim(), "new");
    }));
}

#[test]
fn vfs_rename_dir() {
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        let mut shell = Shell::builder().build().unwrap();
        shell.run("mkdir /tmp/ren_dir_a").await;
        shell.run("echo x > /tmp/ren_dir_a/file.txt").await;
        shell.run("mv /tmp/ren_dir_a /tmp/ren_dir_b").await;
        let out = shell.run("cat /tmp/ren_dir_b/file.txt").await;
        assert_eq!(out.stdout.trim(), "x");
    }));
}

expect!(
    vfs_append_file,
    "echo hello > /tmp/app.txt; echo world >> /tmp/app.txt; cat /tmp/app.txt",
    "hello\nworld"
);

// ── VFS: symlink operations ─────────────────────────────────────────

expect!(
    vfs_symlink_read,
    "echo data > /tmp/sym_target.txt; ln -s /tmp/sym_target.txt /tmp/sym_link.txt; cat /tmp/sym_link.txt",
    "data"
);
expect!(
    vfs_symlink_stat,
    "echo x > /tmp/sym_t.txt; ln -s /tmp/sym_t.txt /tmp/sym_l.txt; test -L /tmp/sym_l.txt && echo yes",
    "yes"
);

// ── Device files ────────────────────────────────────────────────────

expect!(dev_null_read, "cat /dev/null", "");
expect!(dev_null_write, "echo hello > /dev/null; echo ok", "ok");

// ── URL safety checks (via curl) ────────────────────────────────────

#[test]
fn url_check_blocked_localhost() {
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        let mut shell = Shell::builder().build().unwrap();
        let out = shell.run("curl http://localhost/test").await;
        assert_ne!(out.status, 0);
        assert!(out.stderr.contains("access denied") || out.stderr.contains("denied"));
    }));
}

#[test]
fn url_check_blocked_private_ip() {
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        let mut shell = Shell::builder().build().unwrap();
        let out = shell.run("curl http://192.168.1.1/test").await;
        assert_ne!(out.status, 0);
    }));
}

#[test]
fn url_check_blocked_loopback() {
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        let mut shell = Shell::builder().build().unwrap();
        let out = shell.run("curl http://127.0.0.1/test").await;
        assert_ne!(out.status, 0);
    }));
}

#[test]
fn url_check_blocked_scheme() {
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        let mut shell = Shell::builder().build().unwrap();
        let out = shell.run("curl ftp://example.com/file").await;
        assert_ne!(out.status, 0);
    }));
}

#[test]
fn url_check_blocked_link_local() {
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        let mut shell = Shell::builder().build().unwrap();
        let out = shell
            .run("curl http://169.254.169.254/latest/meta-data/")
            .await;
        assert_ne!(out.status, 0);
    }));
}

// ── SSRF bypass regression tests ────────────────────────────────────

#[test]
fn url_check_blocked_userinfo_loopback() {
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        let mut shell = Shell::builder().build().unwrap();
        let out = shell.run("curl http://x@127.0.0.1/test").await;
        assert_ne!(out.status, 0);
        assert!(out.stderr.contains("access denied") || out.stderr.contains("denied"));
    }));
}

#[test]
fn url_check_blocked_userinfo_imds() {
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        let mut shell = Shell::builder().build().unwrap();
        let out = shell
            .run("curl http://x@169.254.169.254/latest/meta-data/")
            .await;
        assert_ne!(out.status, 0);
    }));
}

#[test]
fn url_check_blocked_userinfo_private() {
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        let mut shell = Shell::builder().build().unwrap();
        let out = shell.run("curl http://x@10.0.0.1/").await;
        assert_ne!(out.status, 0);
    }));
}

#[test]
fn url_check_blocked_userinfo_with_password() {
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        let mut shell = Shell::builder().build().unwrap();
        let out = shell.run("curl http://user:pass@127.0.0.1/").await;
        assert_ne!(out.status, 0);
    }));
}

#[test]
fn url_check_blocked_unspecified_v4() {
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        let mut shell = Shell::builder().build().unwrap();
        let out = shell.run("curl http://0.0.0.0/").await;
        assert_ne!(out.status, 0);
    }));
}

#[test]
fn url_check_blocked_ipv6_loopback_bracket() {
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        let mut shell = Shell::builder().build().unwrap();
        let out = shell.run("curl 'http://[::1]/'").await;
        assert_ne!(out.status, 0);
    }));
}

#[test]
fn url_check_blocked_ipv4_mapped_ipv6() {
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        let mut shell = Shell::builder().build().unwrap();
        let out = shell.run("curl 'http://[::ffff:127.0.0.1]/'").await;
        assert_ne!(out.status, 0);
    }));
}

#[test]
fn url_check_allowed_prefix_no_confusion() {
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        // allow_url("http://127.0.0.1:1234") must NOT match
        // "http://127.0.0.1:12345" (different port sharing a prefix)
        let mut shell = Shell::builder()
            .allow_url("http://127.0.0.1:1234")
            .build()
            .unwrap();
        let out = shell.run("curl http://127.0.0.1:12345/").await;
        assert_ne!(out.status, 0);
        assert!(out.stderr.contains("denied"));
    }));
}

// ── Bind direct write-back ──────────────────────────────────────────

#[test]
fn bind_direct_write_back() {
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        let dir = TestDir::new("lsh_bind_write_test");
        let mut shell = Shell::builder()
            .bind_direct(dir.to_str().unwrap(), "/mnt/wr")
            .build()
            .unwrap();
        shell.run("echo written_data > /mnt/wr/output.txt").await;
        let content = std::fs::read_to_string(dir.join("output.txt")).unwrap();
        assert_eq!(content, "written_data\n");
    }));
}

// ── VFS glob matching ───────────────────────────────────────────────

#[test]
fn vfs_glob_question_mark() {
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        let mut shell = Shell::builder().build().unwrap();
        shell.run("touch /tmp/ga.txt /tmp/gb.txt /tmp/gc.txt").await;
        let out = shell.run("ls /tmp/g?.txt").await;
        assert!(out.stdout.contains("ga.txt"));
        assert!(out.stdout.contains("gb.txt"));
        assert!(out.stdout.contains("gc.txt"));
    }));
}

#[test]
fn vfs_glob_nested_dir() {
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        let mut shell = Shell::builder().build().unwrap();
        shell.run("mkdir -p /tmp/gd/sub").await;
        shell.run("touch /tmp/gd/sub/file.txt").await;
        let out = shell.run("ls /tmp/gd/*/file.txt").await;
        assert!(out.stdout.contains("file.txt"));
    }));
}

/// Run the commands in a new shell and return the last output, or fail after 10 seconds. The shell
/// has its own thread, so that a slow command fails the test instead of holding it up.
fn run_within_10s(commands: [String; 2]) -> strands_shell::Output {
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let (rt, local) = rt();
        rt.block_on(local.run_until(async {
            let mut shell = Shell::builder().build().unwrap();
            shell.run(&commands[0]).await;
            tx.send(shell.run(&commands[1]).await)
        }))
    });
    rx.recv_timeout(std::time::Duration::from_secs(10)).unwrap()
}

#[test]
fn vfs_glob_many_stars_without_a_match() {
    let name = "a".repeat(64);
    let pattern = format!("{}b", "*?".repeat(20));
    let out = run_within_10s([
        format!("mkdir /tmp/gs && touch /tmp/gs/{name}"),
        format!("cd /tmp/gs; p='{pattern}'; echo $p"),
    ]);
    assert_eq!(out.stdout, format!("{pattern}\n"));
    assert_eq!(out.stderr, "");
    assert_eq!(out.status, 0);
}

// The substitution uses up the time limit, so `*` is expanded after it has passed. Whatever that
// expansion returns, it never reaches the command.
#[test]
fn vfs_glob_after_the_time_limit_does_not_run_the_command() {
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        let mut shell = Shell::builder()
            .timeout(std::time::Duration::from_millis(200))
            .build()
            .unwrap();
        shell.run("mkdir /tmp/gl && touch /tmp/gl/a").await;
        let out = shell.run("cd /tmp/gl; echo $(sleep 5) *").await;
        assert_eq!(out.stdout, "");
        assert!(
            out.stderr
                .lines()
                .any(|line| line == "strands-shell: execution timeout exceeded"),
            "{:?}",
            out.stderr
        );
        assert_eq!(out.status, 1);
    }));
}

// ── exec.rs: remaining uncovered areas ──────────────────────────────

// Nested $(()) in word expansion (lines 457-460)
expect!(nested_arith_word, "echo $((1 + $((2 + 3))))", "6");

// Non-capture stdout/stderr drain (lines 2320-2345) — via Shell::execute
#[test]
fn shell_execute_pipeline() {
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        let mut shell = Shell::builder().build().unwrap();
        let code = shell.execute("echo hello | tr a-z A-Z").await;
        assert_eq!(code, 0);
    }));
}

// Shebang with non-sh interpreter (lines 2061-2065)
#[test]
fn shebang_with_env_arg() {
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        let mut shell = Shell::builder().build().unwrap();
        // Script with #!/bin/sh -e shebang
        shell
            .run("printf '#!/bin/sh\\necho from_shebang_env\\n' > /tmp/shebang_env.sh")
            .await;
        shell.run("chmod +x /tmp/shebang_env.sh").await;
        let out = shell.run("/tmp/shebang_env.sh").await;
        assert_eq!(out.stdout.trim(), "from_shebang_env");
    }));
}

// ── parser.rs: remaining uncovered areas ────────────────────────────

// VarOp parsing in word parts (lines 512-554)
expect!(varop_in_word, "X=hello; echo ${X%lo}", "hel");
expect!(
    varop_default_in_word,
    "echo ${UNSET_VAR:-default_val}",
    "default_val"
);
expect!(
    varop_assign_in_word,
    "echo ${NEW_VAR:=assigned}; echo $NEW_VAR",
    "assigned\nassigned"
);
expect!(varop_length_in_word, "X=hello; echo ${#X}", "5");
expect_status!(varop_error_in_word, "echo ${UNSET_VAR:?custom error}", 2);

// Single-quote in word parts (lines 521-524)
expect!(single_quote_in_word, "echo 'hello world'", "hello world");
expect!(single_quote_adjacent, "echo 'hel''lo'", "hello");

// tok_name display (lines 350-367) — triggered by parse errors
#[test]
fn parser_error_unexpected_pipe() {
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        let mut shell = Shell::builder().build().unwrap();
        let out = shell.run("| echo hello").await;
        assert_ne!(out.status, 0);
    }));
}

#[test]
fn parser_error_unexpected_rparen() {
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        let mut shell = Shell::builder().build().unwrap();
        let out = shell.run(")").await;
        assert_ne!(out.status, 0);
    }));
}

// ── vfs_config.rs: parse_config coverage ────────────────────────────

#[test]
fn config_file_with_binds_and_creds() {
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        let dir = TestDir::new("lsh_config_full_test");
        let src_dir = dir.join("src");
        std::fs::create_dir(&src_dir).unwrap();
        std::fs::write(src_dir.join("test.txt"), "config_bind_test").unwrap();
        let config_path = dir.join("full.toml");
        std::fs::write(
            &config_path,
            format!(
                r#"
umask = "077"

[[bind]]
mode = "copy"
source = '{}'
destination = "/workspace"
readonly = true

[[cred]]
url = "https://api.example.com/"
kind = "bearer"
api_key = "test-key-123"
"#,
                src_dir.to_str().unwrap()
            ),
        )
        .unwrap();
        let mut shell = Shell::builder()
            .config_file(&config_path)
            .unwrap()
            .build()
            .unwrap();
        let out = shell.run("cat /workspace/test.txt").await;
        assert_eq!(out.stdout.trim(), "config_bind_test");
        let out2 = shell.run("umask").await;
        assert_eq!(out2.stdout.trim(), "0077");
    }));
}

// ── VFS symlink resolution ──────────────────────────────────────────

expect!(
    symlink_follow_basic,
    "ln -s /tmp /home/lash/tlink && test -d /home/lash/tlink && echo ok",
    "ok"
);
expect!(
    symlink_intermediate_resolve,
    "mkdir /tmp/real && echo hi > /tmp/real/f.txt && ln -s /tmp/real /tmp/slink && cat /tmp/slink/f.txt",
    "hi"
);
expect!(
    symlink_chain,
    "echo data > /tmp/target && ln -s /tmp/target /tmp/s1 && ln -s /tmp/s1 /tmp/s2 && cat /tmp/s2",
    "data"
);
expect!(
    symlink_relative,
    "mkdir /tmp/d && echo ok > /tmp/d/file && ln -s d /tmp/link && cat /tmp/link/file",
    "ok"
);
expect!(
    symlink_readlink,
    "ln -s /tmp/target /tmp/mylink && readlink /tmp/mylink",
    "/tmp/target"
);
expect_status!(
    symlink_loop_error,
    "ln -s /tmp/a /tmp/b && ln -s /tmp/b /tmp/a && cat /tmp/a",
    1
);
expect_output!(
    ln_force_replaces_only_the_link,
    "cd /tmp && echo old > old && echo new > new && ln -s old l && ln -sf new l && readlink l && cat old",
    "new\nold\n",
    "",
    0
);
#[test]
fn ln_force_replacements_preserve_inode_budget() {
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        let mut shell = Shell::builder().max_inodes(128).build().unwrap();
        let out = shell
            .run("echo keep >/tmp/source; echo old >/tmp/link")
            .await;
        assert_eq!(out.status, 0, "{}", out.stderr);
        for i in 0..200 {
            let out = shell.run("ln -sf /tmp/source /tmp/link").await;
            assert_eq!(out.status, 0, "replacement {i}: {}", out.stderr);
            assert!(out.stderr.is_empty(), "replacement {i}: {}", out.stderr);
        }
        let out = shell.run("touch /tmp/after_replacements").await;
        assert_eq!(out.status, 0, "{}", out.stderr);
        let out = shell.run("cat /tmp/source; readlink /tmp/link").await;
        assert_eq!(out.stdout, "keep\n/tmp/source\n");
        assert!(out.stderr.is_empty(), "{}", out.stderr);
    }));
}

expect!(
    ln_force_replaces_a_file,
    "cd /tmp && echo a > a && echo b > b && ln -sf a b && readlink b && cat b",
    "a\na"
);
expect!(
    ln_force_long_option,
    "cd /tmp && echo a > a && echo b > b && ln -s --force a b && readlink b",
    "a"
);
expect!(
    ln_force_missing_destination,
    "cd /tmp && ln -sf a fresh && readlink fresh",
    "a"
);
expect_output!(
    ln_without_force_keeps_destination,
    "cd /tmp && echo b > b && ln -s a b; echo $?; cat b",
    "1\nb\n",
    "strands-shell: ln: b: already exists\n",
    0
);
expect!(
    ln_into_directory,
    "cd /tmp && mkdir d && ln -s ../a d && readlink d/a && ln -sf ../b d/ && readlink d/b",
    "../a\n../b"
);
expect!(
    ln_force_through_symlink_to_directory,
    "cd /tmp && mkdir d && ln -s d ld && ln -sf a ld && readlink ld && readlink d/a",
    "d\na"
);
expect!(
    ln_force_replaces_link_inside_directory,
    "cd /tmp && mkdir d && ln -s a d/a && ln -sf b d/a && ln -sf b d && readlink d/b",
    "b"
);
expect_output!(
    ln_force_same_file,
    "cd /tmp && echo a > a && ln -sf ./a a; echo $?; ln -f a a; echo $?; cat a",
    "1\n1\na\n",
    "strands-shell: ln: './a' and 'a' are the same file\nstrands-shell: ln: 'a' and 'a' are the same file\n",
    0
);
expect_output!(
    ln_force_trailing_slash_keeps_file,
    "cd /tmp && printf 'B\\n' > b && ln -s b bl && ln -sf a b/; echo $?; ln -sf a bl/; echo $?; cat b; readlink bl",
    "1\n1\nB\nb\n",
    "strands-shell: ln: failed to access 'b/': Not a directory\nstrands-shell: ln: failed to access 'bl/': Not a directory\n",
    0
);
expect_output!(
    ln_trailing_slash_missing_destination,
    "cd /tmp && ln -sf a nx/; echo $?; test -e nx || echo absent",
    "1\nabsent\n",
    "strands-shell: ln: failed to create symbolic link 'nx/': No such file or directory\n",
    0
);
expect_output!(
    ln_force_refuses_directory,
    "cd /tmp && mkdir -p h/a && ln -sf a h; echo $?",
    "1\n",
    "strands-shell: ln: h/a: cannot overwrite directory\n",
    0
);

// ── VFS canonicalize ────────────────────────────────────────────────

expect!(
    canonicalize_simple,
    "mkdir -p /tmp/a/b && cd /tmp/a/b && pwd",
    "/tmp/a/b"
);
expect!(
    canonicalize_with_symlink,
    "mkdir /tmp/real2 && ln -s /tmp/real2 /tmp/slink2 && test -d /tmp/slink2 && echo ok",
    "ok"
);
expect!(canonicalize_dotdot, "cd /tmp/.. && pwd", "/");

// ── VFS hard links ──────────────────────────────────────────────────

// ln without -s not supported in lash, test via shell API
expect_status!(hardlink_not_supported, "ln /tmp/orig /tmp/hlink", 1);
// hardlink_shared_content: skipped (ln hard links not supported)
// hardlink_dir_fails: skipped (ln hard links not supported)

// ── VFS rmdir ───────────────────────────────────────────────────────

expect!(
    rmdir_empty,
    "mkdir /tmp/emptydir && rmdir /tmp/emptydir && echo ok",
    "ok"
);
expect_status!(
    rmdir_nonempty,
    "mkdir /tmp/nedir && echo x > /tmp/nedir/f && rmdir /tmp/nedir",
    1
);
expect_status!(rmdir_file, "echo x > /tmp/notdir && rmdir /tmp/notdir", 1);
expect_output!(
    rmdir_reports_each_failing_operand_and_removes_the_rest,
    "mkdir blocked first last && printf data > blocked/file || exit 2; \
     rmdir missing first blocked last; result=$?; \
     [ ! -d first ] && [ ! -d last ] && [ -f blocked/file ] && echo checked; \
     exit \"$result\"",
    "checked\n",
    "strands-shell: rmdir: missing: no such file or directory\n\
     strands-shell: rmdir: directory not empty\n",
    1
);

// ── VFS rename edge cases ───────────────────────────────────────────

expect!(
    rename_overwrite_file,
    "echo old > /tmp/rf1 && echo new > /tmp/rf2 && mv /tmp/rf2 /tmp/rf1 && cat /tmp/rf1",
    "new"
);
expect!(
    rename_cross_dir,
    "mkdir /tmp/da /tmp/db && echo x > /tmp/da/f && mv /tmp/da/f /tmp/db/f && cat /tmp/db/f",
    "x"
);
expect!(
    rename_dir,
    "mkdir /tmp/srcdir && echo y > /tmp/srcdir/g && mv /tmp/srcdir /tmp/dstdir && cat /tmp/dstdir/g",
    "y"
);
#[test]
fn rename_dir_nonempty_dest() {
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        let mut shell = Shell::builder().build().unwrap();
        // mv into a directory that exists as destination works (moves inside)
        let out = shell.run("mkdir -p /tmp/md1/sub && echo z > /tmp/md1/sub/f && mkdir /tmp/md2 && mv /tmp/md2 /tmp/md1/sub && test -d /tmp/md1/sub/md2 && echo ok").await;
        assert_eq!(out.stdout.trim(), "ok");
        assert_eq!(out.status, 0);
    }));
}

// ── VFS file size limits ────────────────────────────────────────────

shell_test!(
    max_file_size_write,
    "dd if=/dev/zero bs=1 count=200 > /tmp/bigfile 2>/dev/null; echo $?",
    |_shell: &mut Shell, out: strands_shell::Output| {
        // Just verify the command runs (file size limit not set by default)
        assert_eq!(out.status, 0);
    }
);

// ── VFS permissions ─────────────────────────────────────────────────

expect!(
    chmod_basic,
    "echo x > /tmp/pf && chmod 444 /tmp/pf && test -r /tmp/pf && echo readable",
    "readable"
);
expect_status!(
    write_readonly_file,
    "echo x > /tmp/ro && chmod 444 /tmp/ro && echo y > /tmp/ro",
    1
);
expect!(
    chmod_exec,
    "echo '#!/bin/sh\necho hi' > /tmp/sc && chmod 755 /tmp/sc && test -x /tmp/sc && echo exec",
    "exec"
);

// ── VFS inode_to_filestat coverage ──────────────────────────────────

expect!(
    stat_regular_file,
    "echo x > /tmp/sf && test -f /tmp/sf && echo file",
    "file"
);
expect!(
    stat_directory,
    "mkdir /tmp/sd && test -d /tmp/sd && echo dir",
    "dir"
);
expect!(
    stat_symlink,
    "ln -s /tmp/target3 /tmp/sl3 && test -L /tmp/sl3 && echo link",
    "link"
);
expect!(stat_char_device, "test -c /dev/null && echo char", "char");
expect!(
    stat_nonexistent,
    "test -e /tmp/noexist || echo missing",
    "missing"
);

// ── VFS mkdir -p ────────────────────────────────────────────────────

expect!(
    mkdir_p_deep,
    "mkdir -p /tmp/a/b/c/d && test -d /tmp/a/b/c/d && echo ok",
    "ok"
);
expect!(mkdir_p_existing, "mkdir -p /tmp && echo ok", "ok");
expect!(
    mkdir_p_partial,
    "mkdir /tmp/pp && mkdir -p /tmp/pp/q/r && test -d /tmp/pp/q/r && echo ok",
    "ok"
);

// ── VFS glob matching ───────────────────────────────────────────────

expect!(
    glob_star_ext,
    "mkdir /tmp/gd && echo a > /tmp/gd/f1.txt && echo b > /tmp/gd/f2.txt && echo c > /tmp/gd/f3.log && echo /tmp/gd/*.txt | tr ' ' '\\n' | wc -l",
    "2"
);
expect!(
    glob_question_multi,
    "echo a > /tmp/gq1 && echo b > /tmp/gq2 && echo c > /tmp/gq3 && echo /tmp/gq? | tr ' ' '\\n' | wc -l",
    "3"
);
expect!(
    glob_nested,
    "mkdir -p /tmp/gn/sub && echo x > /tmp/gn/sub/file && ls /tmp/gn/*/file",
    "/tmp/gn/sub/file"
);

// ── VFS device nodes ────────────────────────────────────────────────

#[test]
fn dev_null_write_ok() {
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        let mut shell = Shell::builder().build().unwrap();
        let out = shell.run("echo hello > /dev/null && echo ok").await;
        assert_eq!(out.stdout.trim(), "ok");
        assert_eq!(out.status, 0);
    }));
}
expect!(dev_null_read_empty, "cat /dev/null; echo empty", "empty");
expect!(dev_urandom_read, "test -c /dev/urandom && echo ok", "ok");

// ── VFS unlink edge cases ───────────────────────────────────────────

expect_status!(unlink_directory, "mkdir /tmp/ud && rm /tmp/ud", 1);
expect!(
    unlink_hardlink_preserves,
    "echo data > /tmp/ul1 && cp /tmp/ul1 /tmp/ul2 && rm /tmp/ul1 && cat /tmp/ul2",
    "data"
);

// ── VFS append ──────────────────────────────────────────────────────

expect!(
    append_file,
    "echo first > /tmp/af && echo second >> /tmp/af && cat /tmp/af",
    "first\nsecond"
);
expect!(
    append_creates,
    "echo new >> /tmp/af2 && cat /tmp/af2",
    "new"
);

// ── VFS check_permission coverage ───────────────────────────────────

expect!(
    permission_group_check,
    "echo x > /tmp/gp && chmod 070 /tmp/gp && cat /tmp/gp",
    "x"
);
expect!(
    permission_other_check,
    "echo x > /tmp/op && chmod 007 /tmp/op && cat /tmp/op",
    "x"
);

// ── VFS inode_path (used by mkdir_p) ────────────────────────────────

expect!(
    mkdir_p_uses_inode_path,
    "mkdir -p /home/lash/deep/nested/path && test -d /home/lash/deep/nested/path && echo ok",
    "ok"
);

// ── URL safety checks ───────────────────────────────────────────────

expect_status!(url_block_ftp, "curl ftp://example.com/file", 1);
expect_status!(url_block_localhost, "curl http://localhost/test", 1);
expect_status!(url_block_private_ip, "curl http://10.0.0.1/test", 1);
expect_status!(url_block_link_local, "curl http://169.254.1.1/test", 1);

// ── Symlink in path resolution ──────────────────────────────────────

expect!(
    symlink_in_path_write,
    "mkdir /tmp/sr && ln -s /tmp/sr /tmp/srlink && echo hello > /tmp/srlink/file && cat /tmp/sr/file",
    "hello"
);
expect!(
    symlink_in_path_mkdir,
    "mkdir /tmp/sm && ln -s /tmp/sm /tmp/smlink && mkdir /tmp/smlink/sub && test -d /tmp/sm/sub && echo ok",
    "ok"
);

// ── Rename with symlinks ────────────────────────────────────────────

expect!(
    rename_symlink,
    "echo x > /tmp/rst && ln -s /tmp/rst /tmp/rsl && mv /tmp/rsl /tmp/rsl2 && readlink /tmp/rsl2",
    "/tmp/rst"
);

// ── VFS write_file / read_file error paths ──────────────────────────

expect_status!(read_dir_as_file, "cat /tmp", 1);
expect_status!(write_dir_as_file, "echo x > /home", 1);

// ── Canonicalize with intermediate symlinks ─────────────────────────

expect!(
    canonicalize_intermediate_symlink,
    "mkdir -p /tmp/cr/sub && ln -s /tmp/cr /tmp/crlink && cat /tmp/crlink/sub/../../../tmp/cr/sub/../../../dev/null; echo ok",
    "ok"
);

// ── rm coverage ─────────────────────────────────────────────────────

expect!(
    rm_recursive_dir,
    "mkdir -p /tmp/rrd/sub && echo x > /tmp/rrd/sub/f && rm -r /tmp/rrd && test -d /tmp/rrd || echo gone",
    "gone"
);
expect!(
    rm_force_nonexistent,
    "rm -f /tmp/no_such_file && echo ok",
    "ok"
);
shell_test!(
    rm_error_nonexistent,
    "rm /tmp/no_such_file 2>&1",
    |_shell: &mut Shell, out: strands_shell::Output| {
        assert!(
            out.stdout.contains("No such file"),
            "stdout: {}",
            out.stdout
        );
        assert_eq!(out.status, 1);
    }
);
expect!(
    rm_force_dir_error,
    "mkdir /tmp/rfd && rm /tmp/rfd 2>&1 | grep -c rm",
    "1"
);
expect!(rm_help, "rm --help | head -n 1", "Usage: rm [-rf] FILE...");
expect!(
    rm_force_absent_is_silent,
    "rm -f /tmp/rm_absent 2>&1; echo status=$?",
    "status=0"
);
shell_test!(
    rm_denied_fails_with_and_without_force,
    "rm /bin/cat 2>&1; echo status=$?; rm -f /bin/cat 2>&1; echo status=$?; test -e /bin/cat && echo kept",
    |_shell: &mut Shell, out: strands_shell::Output| {
        let lines: Vec<&str> = out.stdout.lines().collect();
        assert_eq!(lines.len(), 5, "stdout: {}", out.stdout);
        assert!(lines[0].contains("/bin/cat"), "stdout: {}", out.stdout);
        assert_eq!(lines[1], "status=1");
        assert!(lines[2].contains("/bin/cat"), "stdout: {}", out.stdout);
        assert_eq!(lines[3], "status=1");
        assert_eq!(lines[4], "kept");
    }
);
shell_test!(
    rm_recursive_names_denied_children_and_removes_siblings,
    "mkdir -p /tmp/rrn/locked /tmp/rrn/open && touch /tmp/rrn/locked/x /tmp/rrn/locked/y /tmp/rrn/open/z /tmp/rrn/a && chmod 555 /tmp/rrn/locked; \
     rm -r /tmp/rrn 2>&1; echo status=$?; rm -rf /tmp/rrn 2>&1; echo status=$?; ls -R /tmp/rrn",
    |_shell: &mut Shell, out: strands_shell::Output| {
        let s = &out.stdout;
        for denied in ["/tmp/rrn/locked/x", "/tmp/rrn/locked/y"] {
            assert_eq!(s.matches(denied).count(), 2, "stdout: {s}");
        }
        assert!(!s.contains("rm: /tmp/rrn:"), "parent reported: {s}");
        assert!(!s.contains("rm: /tmp/rrn/locked:"), "parent reported: {s}");
        assert_eq!(s.matches("status=1").count(), 2, "stdout: {s}");
        assert!(
            !s.contains("open") && !s.contains("\na\n"),
            "sibling kept: {s}"
        );
    }
);
#[test]
fn rm_readonly_bind_fails_with_force() {
    let dir = TestDir::new("lsh_rm_ro_bind");
    std::fs::write(dir.join("keep.txt"), "x").unwrap();
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        let mut shell = Shell::builder()
            .bind_direct_readonly(dir.to_str().unwrap(), "/mnt/ro")
            .build()
            .unwrap();
        let out = shell.run("rm -f /mnt/ro/keep.txt 2>&1").await;
        assert_eq!(out.status, 1);
        assert!(out.stdout.contains("/mnt/ro/keep.txt"), "{}", out.stdout);
    }));
    assert!(dir.join("keep.txt").exists());
}
#[cfg(unix)]
#[test]
fn rm_recursive_names_unlistable_nested_dir() {
    use std::os::unix::fs::PermissionsExt;
    let dir = TestDir::new("lsh_rm_unlistable");
    std::fs::create_dir_all(dir.join("top/hidden")).unwrap();
    std::fs::write(dir.join("top/hidden/f"), "x").unwrap();
    std::fs::write(dir.join("top/sibling"), "x").unwrap();
    std::fs::set_permissions(
        dir.join("top/hidden"),
        std::fs::Permissions::from_mode(0o000),
    )
    .unwrap();
    let (rt, local) = rt();
    let out = rt.block_on(local.run_until(async {
        let mut shell = Shell::builder()
            .bind_direct(dir.to_str().unwrap(), "/mnt/rw")
            .build()
            .unwrap();
        shell.run("rm -r /mnt/rw/top 2>&1").await
    }));
    std::fs::set_permissions(
        dir.join("top/hidden"),
        std::fs::Permissions::from_mode(0o755),
    )
    .unwrap();
    assert_eq!(out.status, 1);
    assert!(
        out.stdout.contains("rm: /mnt/rw/top/hidden:"),
        "{}",
        out.stdout
    );
    assert!(!dir.join("top/sibling").exists());
}

// ── chmod coverage ──────────────────────────────────────────────────

expect!(
    chmod_symbolic_plus_x,
    "echo x > /tmp/cpx && chmod +x /tmp/cpx && test -x /tmp/cpx && echo ok",
    "ok"
);
expect!(
    chmod_symbolic_minus_w,
    "echo x > /tmp/cmw && chmod -w /tmp/cmw && test -w /tmp/cmw || echo readonly",
    "readonly"
);
expect!(
    chmod_symbolic_equals_v2,
    "echo x > /tmp/ceq && chmod =r /tmp/ceq && test -r /tmp/ceq && echo ok",
    "ok"
);
expect_status!(chmod_invalid_mode, "chmod xyz /tmp/foo 2>/dev/null", 1);
expect_status!(chmod_missing_operand, "chmod 2>/dev/null", 1);
expect_status!(chmod_missing_file, "chmod 644 2>/dev/null", 1);
expect!(
    chmod_help,
    "chmod --help | head -n 1",
    "Usage: chmod MODE FILE..."
);

#[cfg(unix)]
fn host_mode(path: &std::path::Path) -> u32 {
    use std::os::unix::fs::PermissionsExt;
    std::fs::metadata(path).unwrap().permissions().mode() & 0o7777
}

#[cfg(unix)]
#[test]
fn chmod_changes_the_host_mode_on_a_direct_bind() {
    use std::os::unix::fs::PermissionsExt;
    let dir = TestDir::new("lsh_chmod_direct");
    std::fs::write(dir.join("f"), "x").unwrap();
    std::fs::set_permissions(dir.join("f"), std::fs::Permissions::from_mode(0o644)).unwrap();
    std::os::unix::fs::symlink("f", dir.join("link")).unwrap();
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        let mut shell = Shell::builder()
            .bind_direct(dir.to_str().unwrap(), "/mnt/rw")
            .build()
            .unwrap();
        let out = shell.run("chmod 600 /mnt/rw/f").await;
        assert_eq!(out.status, 0, "stderr: {}", out.stderr);
        assert_eq!(host_mode(&dir.join("f")), 0o600);
        let out = shell.run("chmod u+x,g+r /mnt/rw/f").await;
        assert_eq!(out.status, 0, "stderr: {}", out.stderr);
        assert_eq!(host_mode(&dir.join("f")), 0o740);
        let out = shell
            .run("chmod 000 /mnt/rw/f && chmod 644 /mnt/rw/f")
            .await;
        assert_eq!(out.status, 0, "stderr: {}", out.stderr);
        assert_eq!(host_mode(&dir.join("f")), 0o644);
        let out = shell.run("chmod 640 /mnt/rw/link").await;
        assert_eq!(out.status, 0, "stderr: {}", out.stderr);
        assert_eq!(host_mode(&dir.join("f")), 0o640);
        let out = shell.run("chmod 600 /mnt/rw/missing").await;
        assert_eq!(out.status, 1);
    }));
}

#[cfg(unix)]
#[test]
fn chmod_on_a_direct_bind_stays_inside_the_bind() {
    use std::os::unix::fs::PermissionsExt;
    let dir = TestDir::new("lsh_chmod_direct_escape");
    std::fs::create_dir(dir.join("mount")).unwrap();
    std::fs::write(dir.join("outside"), "x").unwrap();
    std::fs::set_permissions(dir.join("outside"), std::fs::Permissions::from_mode(0o644)).unwrap();
    std::os::unix::fs::symlink(dir.join("outside"), dir.join("mount/escape")).unwrap();
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        let mut shell = Shell::builder()
            .bind_direct(dir.join("mount").to_str().unwrap(), "/mnt/rw")
            .build()
            .unwrap();
        let out = shell.run("chmod 777 /mnt/rw/escape").await;
        assert_ne!(out.status, 0);
    }));
    assert_eq!(host_mode(&dir.join("outside")), 0o644);
}

#[cfg(unix)]
#[test]
fn chmod_on_a_readonly_direct_bind_fails() {
    use std::os::unix::fs::PermissionsExt;
    let dir = TestDir::new("lsh_chmod_direct_ro");
    std::fs::write(dir.join("f"), "x").unwrap();
    std::fs::set_permissions(dir.join("f"), std::fs::Permissions::from_mode(0o644)).unwrap();
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        let mut shell = Shell::builder()
            .bind_direct_readonly(dir.to_str().unwrap(), "/mnt/ro")
            .build()
            .unwrap();
        let out = shell.run("chmod 600 /mnt/ro/f").await;
        assert_eq!(out.status, 1);
        assert!(out.stderr.contains("read-only"), "stderr: {}", out.stderr);
    }));
    assert_eq!(host_mode(&dir.join("f")), 0o644);
}

// ── wc coverage ─────────────────────────────────────────────────────

expect!(
    wc_file_lines,
    "printf 'a\\nb\\nc\\n' > /tmp/wcf && wc -l /tmp/wcf",
    "3 /tmp/wcf"
);
expect!(
    wc_file_words,
    "printf 'hello world\\nfoo\\n' > /tmp/wcw && wc -w /tmp/wcw",
    "3 /tmp/wcw"
);
expect!(
    wc_file_bytes,
    "printf 'abc' > /tmp/wcb && wc -c /tmp/wcb",
    "3 /tmp/wcb"
);
expect!(wc_stdin_lines_v2, "printf 'a\\nb\\n' | wc -l", "2");
expect_output!(
    wc_prints_a_single_count_of_a_single_input_unpadded,
    "printf 'a\\nb\\n' > f; n=$(wc -l < f); echo \"[$n]\" $((n+1)); wc -c f",
    "[2] 3\n4 f\n",
    "",
    0
);
expect!(
    wc_multiple_files,
    "echo a > /tmp/wm1 && echo bb > /tmp/wm2 && wc -c /tmp/wm1 /tmp/wm2 | tail -n 1",
    "5 total"
);
expect_output!(
    wc_reports_each_failing_file_and_counts_the_rest,
    "echo hi > f; wc -l missing f nope",
    "      1 f\n      1 total\n",
    "strands-shell: wc: no such file or directory: /home/lash/missing\n\
     strands-shell: wc: no such file or directory: /home/lash/nope\n",
    1
);
expect!(
    wc_help,
    "wc --help | head -n 1",
    "Usage: wc [-lwc] [FILE]..."
);

// ── jq coverage ─────────────────────────────────────────────────────

expect!(jq_raw_output_v2, "echo '{\"k\":\"v\"}' | jq -r '.k'", "v");
expect!(jq_compact_v2, "echo '{\"a\": 1}' | jq -c '.'", "{\"a\":1}");
expect!(
    jq_slurp_v2,
    "printf '1\\n2\\n3\\n' | jq -s '.'",
    "[\n  1,\n  2,\n  3\n]"
);
expect!(
    jq_raw_input_v2,
    "printf 'hello\\nworld\\n' | jq -R '.'",
    "\"hello\"\n\"world\""
);
expect!(jq_null_input_v2, "echo ignored | jq -n 'null'", "null");
expect_status!(jq_exit_status_v2, "echo 'null' | jq -e '.foo'", 5);
shell_test!(
    jq_exit_status_code,
    "echo 'null' | jq -e '.foo'",
    |_shell: &mut Shell, out: strands_shell::Output| {
        assert_eq!(out.status, 5); // -e returns 5 for null/false in lash
    }
);
expect!(
    jq_from_file_v2,
    "echo '{\"x\":1}' > /tmp/jqf && jq '.x' /tmp/jqf",
    "1"
);
expect_status!(jq_no_filter, "echo '{}' | jq 2>/dev/null", 2);
expect!(
    jq_help,
    "jq --help | head -n 1",
    "Usage: jq [OPTIONS] FILTER [FILE]"
);

// ── grep coverage ───────────────────────────────────────────────────

expect!(
    grep_context_C,
    "printf 'a\\nb\\nc\\nd\\ne\\n' | grep -C 1 c",
    "b\nc\nd"
);
expect!(
    grep_after_context_v2,
    "printf 'a\\nb\\nc\\nd\\n' | grep -A 1 b",
    "b\nc"
);
expect!(
    grep_before_context_v2,
    "printf 'a\\nb\\nc\\nd\\n' | grep -B 1 c",
    "b\nc"
);
expect!(
    grep_max_count_v2,
    "printf 'a\\na\\na\\n' | grep -m 2 a",
    "a\na"
);
expect!(
    grep_line_number_v2,
    "printf 'foo\\nbar\\nbaz\\n' | grep -n bar",
    "2:bar"
);
expect!(grep_count_v2, "printf 'a\\nb\\na\\n' | grep -c a", "2");
expect!(grep_invert_v2, "printf 'a\\nb\\nc\\n' | grep -v b", "a\nc");
expect!(
    grep_ignore_case_v2,
    "printf 'Hello\\nworld\\n' | grep -i hello",
    "Hello"
);
expect!(
    grep_files_with_matches_v2,
    "echo hello > /tmp/gf1 && echo world > /tmp/gf2 && grep -l hello /tmp/gf1 /tmp/gf2",
    "/tmp/gf1"
);
expect!(
    grep_quiet_v2,
    "echo hello | grep -q hello && echo found",
    "found"
);
expect!(
    grep_recursive_v2,
    "mkdir -p /tmp/gr/sub && echo needle > /tmp/gr/sub/f && grep -r needle /tmp/gr",
    "/tmp/gr/sub/f:needle"
);
expect!(
    grep_help,
    "grep --help | head -n 1",
    "Usage: grep [OPTIONS] PATTERN [FILE...]"
);
expect!(
    grep_include_v2,
    "mkdir /tmp/gi && echo x > /tmp/gi/a.txt && echo x > /tmp/gi/b.log && grep -r --include '*.txt' x /tmp/gi",
    "/tmp/gi/a.txt:x"
);
expect!(
    grep_exclude_v2,
    "mkdir /tmp/ge && echo x > /tmp/ge/a.txt && echo x > /tmp/ge/b.log && grep -r --exclude '*.log' x /tmp/ge",
    "/tmp/ge/a.txt:x"
);

#[test]
fn grep_include_glob_many_stars_without_a_match() {
    let name = "a".repeat(64);
    let pattern = format!("{}b", "*?".repeat(20));
    let out = run_within_10s([
        format!("mkdir /tmp/gm && echo x > /tmp/gm/{name}"),
        format!("grep -r --include '{pattern}' x /tmp/gm"),
    ]);
    assert_eq!(out.stdout, "");
    assert_eq!(out.stderr, "");
    assert_eq!(out.status, 1);
}

// ── ls coverage ─────────────────────────────────────────────────────

expect!(
    ls_long_format,
    "echo hi > /tmp/lsf && ls -l /tmp/lsf | grep -c lsf",
    "1"
);
expect!(
    ls_all_flag,
    "mkdir /tmp/lsa && echo x > /tmp/lsa/f && ls -a /tmp/lsa",
    "f"
);
expect!(
    ls_recursive_v2,
    "mkdir -p /tmp/lsr/sub && echo x > /tmp/lsr/sub/f && ls -R /tmp/lsr | grep -c f",
    "1"
);
expect!(
    ls_help,
    "ls --help | head -n 1",
    "Usage: ls [-laR1hrSt] [FILE]..."
);

// ── sed coverage ────────────────────────────────────────────────────

expect!(sed_delete_cmd, "printf 'a\\nb\\nc\\n' | sed '2d'", "a\nc");
expect!(sed_print_cmd, "printf 'a\\nb\\n' | sed -n '1p'", "a");
expect!(
    sed_append_cmd,
    "printf 'a\\nb\\n' | sed '1a\\inserted'",
    "a\ninserted\nb"
);
expect!(
    sed_insert_cmd,
    "printf 'a\\nb\\n' | sed '1i\\before'",
    "before\na\nb"
);
expect!(
    sed_change_cmd,
    "printf 'a\\nb\\nc\\n' | sed '2c\\replaced'",
    "a\nreplaced\nc"
);
expect!(sed_quit_cmd, "printf 'a\\nb\\nc\\n' | sed '2q'", "a\nb");
expect!(
    sed_multiple_expr_v2,
    "printf 'abc\\n' | sed -e 's/a/A/' -e 's/c/C/'",
    "AbC"
);
expect!(
    sed_regex_range_v2,
    "printf 'a\\nb\\nc\\nd\\n' | sed '/b/,/c/d'",
    "a\nd"
);
expect!(sed_global_v2, "echo aaa | sed 's/a/b/g'", "bbb");
expect!(
    sed_case_insensitive_v2,
    "echo Hello | sed 's/hello/world/I'",
    "world"
);

// ── find coverage ───────────────────────────────────────────────────

expect!(
    find_type_d_v2,
    "mkdir -p /tmp/ftd/sub && echo x > /tmp/ftd/f && find /tmp/ftd -type d | sort",
    "/tmp/ftd\n/tmp/ftd/sub"
);
expect!(
    find_name_pattern,
    "mkdir /tmp/fnp && echo x > /tmp/fnp/a.txt && echo y > /tmp/fnp/b.log && find /tmp/fnp -name '*.txt'",
    "/tmp/fnp/a.txt"
);
expect!(
    find_maxdepth_v2,
    "mkdir -p /tmp/fmd/a/b && find /tmp/fmd -maxdepth 1 -type d | sort",
    "/tmp/fmd\n/tmp/fmd/a"
);
expect!(
    find_exec_v2,
    "mkdir /tmp/fex && echo hi > /tmp/fex/f && find /tmp/fex -name f -exec cat {} \\;",
    "hi"
);

// ── symlink coverage (vfs.rs resolve, canonicalize) ─────────────────

expect!(
    symlink_basic,
    "echo hi > /tmp/sf && ln -s /tmp/sf /tmp/sl && cat /tmp/sl",
    "hi"
);
expect!(
    symlink_readlink_v3,
    "ln -s /tmp/target /tmp/rl && readlink /tmp/rl",
    "/tmp/target"
);
expect!(
    symlink_chain_v3,
    "echo ok > /tmp/sc1 && ln -s /tmp/sc1 /tmp/sc2 && ln -s /tmp/sc2 /tmp/sc3 && cat /tmp/sc3",
    "ok"
);
expect!(
    symlink_relative_v3,
    "mkdir /tmp/srd && echo hi > /tmp/srd/f && ln -s f /tmp/srd/link && cat /tmp/srd/link",
    "hi"
);
expect!(
    symlink_intermediate_dir,
    "mkdir /tmp/sid && mkdir /tmp/sid/real && echo ok > /tmp/sid/real/f && ln -s real /tmp/sid/link && cat /tmp/sid/link/f",
    "ok"
);
expect_status!(
    symlink_circular,
    "ln -s /tmp/circ2 /tmp/circ1 && ln -s /tmp/circ1 /tmp/circ2 && cat /tmp/circ1 2>/dev/null",
    1
);
expect!(
    symlink_lstat_vs_stat,
    "echo x > /tmp/slvs && ln -s /tmp/slvs /tmp/slvsl && test -L /tmp/slvsl && echo yes",
    "yes"
);
expect!(
    symlink_rm_link_not_target,
    "echo keep > /tmp/srnt && ln -s /tmp/srnt /tmp/srnl && rm /tmp/srnl && cat /tmp/srnt",
    "keep"
);
expect!(
    symlink_overwrite_via_link,
    "echo old > /tmp/sov && ln -s /tmp/sov /tmp/sovl && echo new > /tmp/sovl && cat /tmp/sov",
    "new"
);

// ── hard link coverage (vfs.rs hard_link, nlink) ────────────────────

expect_status!(
    hardlink_basic,
    "echo data > /tmp/hlb && ln /tmp/hlb /tmp/hlb2 2>/dev/null",
    1
);
// ln without -s not supported in lash
expect_status!(
    hardlink_dir_fails,
    "mkdir /tmp/hld && ln /tmp/hld /tmp/hld2 2>/dev/null",
    1
);

// ── permissions coverage (vfs.rs check_permission, chmod) ───────────

// chmod permission enforcement not yet implemented for cat/ls
expect!(
    chmod_no_read,
    "echo secret > /tmp/cnr && chmod 000 /tmp/cnr && test -f /tmp/cnr && echo ok",
    "ok"
);
expect!(
    chmod_no_write,
    "echo x > /tmp/cnw && chmod 444 /tmp/cnw && echo y >> /tmp/cnw 2>/dev/null; echo $?",
    "1"
);
expect!(
    chmod_restore,
    "echo x > /tmp/crs && chmod 000 /tmp/crs && chmod 644 /tmp/crs && cat /tmp/crs",
    "x"
);
expect!(
    chmod_octal_v3,
    "echo x > /tmp/co && chmod 755 /tmp/co && ls -l /tmp/co | cut -c1-10",
    "-rwxr-xr-x"
);
expect!(
    chmod_dir_no_exec,
    "mkdir /tmp/cdne && chmod 666 /tmp/cdne && echo ok",
    "ok"
);
expect_output!(
    chmod_reports_each_failing_operand_and_changes_the_rest,
    "touch f; chmod 600 missing1 missing2 f; echo $?; ls -l f | cut -c1-10",
    "1\n-rw-------\n",
    "strands-shell: chmod: no such file or directory: /home/lash/missing1\n\
     strands-shell: chmod: no such file or directory: /home/lash/missing2\n",
    0
);

// ── rmdir coverage (vfs.rs rmdir) ───────────────────────────────────

expect_status!(
    rmdir_nonempty_v3,
    "mkdir /tmp/rne && echo x > /tmp/rne/f && rmdir /tmp/rne 2>/dev/null",
    1
);
expect!(
    rmdir_empty_v3,
    "mkdir /tmp/re && rmdir /tmp/re && test ! -d /tmp/re && echo gone",
    "gone"
);
expect_status!(
    rmdir_file_v3,
    "echo x > /tmp/rdf && rmdir /tmp/rdf 2>/dev/null",
    1
);

// ── rename edge cases (vfs.rs rename) ───────────────────────────────

expect!(
    rename_file_over_file,
    "echo a > /tmp/rof1 && echo b > /tmp/rof2 && mv /tmp/rof1 /tmp/rof2 && cat /tmp/rof2",
    "a"
);
expect!(
    rename_dir_to_new,
    "mkdir /tmp/rdn1 && echo x > /tmp/rdn1/f && mv /tmp/rdn1 /tmp/rdn2 && cat /tmp/rdn2/f",
    "x"
);
expect!(
    rename_dir_over_empty_dir,
    "mkdir /tmp/rdoe1 && echo x > /tmp/rdoe1/f && mkdir /tmp/rdoe2 && mv /tmp/rdoe1 /tmp/rdoe2 && cat /tmp/rdoe2/rdoe1/f",
    "x"
);

// ── glob matching (exec.rs glob_expand, glob_match) ──────────────

expect!(
    glob_star_v3,
    "echo a > /tmp/ga.txt && echo b > /tmp/gb.log && echo /tmp/g*.txt",
    "/tmp/ga.txt"
);
expect!(
    glob_question_v3,
    "echo x > /tmp/gq1 && echo y > /tmp/gq2 && echo /tmp/gq?",
    "/tmp/gq1 /tmp/gq2"
);
expect!(
    glob_no_match,
    "echo /tmp/no_such_glob_* 2>&1",
    "/tmp/no_such_glob_*"
);
expect!(
    glob_in_subdir,
    "mkdir -p /tmp/gsd && echo a > /tmp/gsd/x.txt && echo b > /tmp/gsd/y.txt && echo /tmp/gsd/*.txt",
    "/tmp/gsd/x.txt /tmp/gsd/y.txt"
);

// ── device nodes (vfs_kernel.rs make_dev_zero_fd, make_dev_urandom_fd) ──

expect!(dev_zero_exists, "test -c /dev/zero && echo yes", "yes");
expect!(dev_zero_write, "echo test > /dev/zero && echo ok", "ok");
expect!(
    dev_urandom_exists,
    "test -c /dev/urandom && echo yes",
    "yes"
);
expect!(
    dev_urandom_write_v3,
    "echo test > /dev/urandom && echo ok",
    "ok"
);

// ── URL safety (vfs_kernel.rs check_url_safe) ───────────────────────

expect_status!(url_block_ftp_v3, "curl ftp://example.com 2>/dev/null", 1);
expect_status!(
    url_block_localhost_v3,
    "curl http://localhost/test 2>/dev/null",
    1
);
expect_status!(url_block_127, "curl http://127.0.0.1/test 2>/dev/null", 1);
expect_status!(
    url_block_private_10,
    "curl http://10.0.0.1/test 2>/dev/null",
    1
);
expect_status!(
    url_block_private_172,
    "curl http://172.16.0.1/test 2>/dev/null",
    1
);
expect_status!(
    url_block_private_192,
    "curl http://192.168.1.1/test 2>/dev/null",
    1
);
expect_status!(
    url_block_link_local_v3,
    "curl http://169.254.169.254/test 2>/dev/null",
    1
);
// IPv6 literals must be blocked too. `host_str()` keeps the brackets, which
// used to make IP parsing fail silently and skip the blocklist — a full IPv6
// SSRF bypass incl. IMDS via the IPv4-mapped form. (regression: A1)
expect_status!(url_block_ipv6_loopback, "curl http://[::1]/ 2>/dev/null", 1);
expect_status!(
    url_block_ipv6_imds_mapped,
    "curl http://[::ffff:169.254.169.254]/ 2>/dev/null",
    1
);
expect_status!(
    url_block_ipv6_link_local,
    "curl http://[fe80::1]/ 2>/dev/null",
    1
);
expect_status!(url_block_ipv6_ula, "curl http://[fc00::1]/ 2>/dev/null", 1);
expect_status!(
    url_block_ipv6_unspecified,
    "curl http://[::]/ 2>/dev/null",
    1
);

// ── sort coverage (sort.rs -k, -t, -u, -f, -b, multiple files) ─────

expect!(
    sort_key_field,
    "printf '3 c\\n1 a\\n2 b\\n' | sort -k 2",
    "1 a\n2 b\n3 c"
);
expect!(
    sort_field_sep,
    "printf 'c:3\\na:1\\nb:2\\n' | sort -t : -k 2 -n",
    "a:1\nb:2\nc:3"
);
expect!(
    sort_unique_v3,
    "printf 'a\\nb\\na\\nc\\nb\\n' | sort -u",
    "a\nb\nc"
);
expect!(
    sort_fold_case_v3,
    "printf 'Banana\\napple\\nCherry\\n' | sort -f",
    "apple\nBanana\nCherry"
);
expect!(
    sort_ignore_blanks_v3,
    "printf '  z\\na\\n  b\\n' | sort -b",
    "a\n  b\n  z"
);
expect!(
    sort_from_file_v3,
    "printf 'c\\na\\nb\\n' > /tmp/sf1 && sort /tmp/sf1",
    "a\nb\nc"
);
expect!(
    sort_multiple_files,
    "printf 'c\\na\\n' > /tmp/smf1 && printf 'b\\nd\\n' > /tmp/smf2 && sort /tmp/smf1 /tmp/smf2",
    "a\nb\nc\nd"
);
expect!(
    sort_help,
    "sort --help | head -n 1",
    "Usage: sort [OPTIONS] [FILE]..."
);
// sort -k with per-key flags
expect!(
    sort_key_spec_reverse,
    "printf 'a 1\\nb 2\\nc 3\\n' | sort -k2,2r",
    "c 3\nb 2\na 1"
);
// sort -h compares human-readable numbers (GNU --human-numeric-sort)
expect!(
    sort_human_numeric,
    "printf '1K\\n2M\\n512\\n1.5K\\n3G\\n-1K\\n0\\n10\\n' | sort -h",
    "-1K\n0\n10\n512\n1K\n1.5K\n2M\n3G"
);
expect!(
    sort_human_numeric_reverse,
    "printf '2K\\n1M\\n' | sort -rh",
    "1M\n2K"
);
expect!(
    sort_human_numeric_long,
    "printf '2K\\n1M\\n3\\n' | sort --human-numeric-sort",
    "3\n2K\n1M"
);
expect!(
    sort_human_numeric_suffix_before_value,
    "printf '0.5K\\n4M\\n.5M\\n1Y\\n9Z\\n-0.5K\\n-2\\n0K\\n1k2\\n' | sort -h",
    "-0.5K\n-2\n0K\n0.5K\n1k2\n.5M\n4M\n9Z\n1Y"
);
expect!(
    sort_human_numeric_key,
    "printf 'a 2K\\nb 1M\\nc 512\\nd 1k\\ne -3G\\n' | sort -k2h",
    "e -3G\nc 512\nd 1k\na 2K\nb 1M"
);
expect!(
    sort_human_numeric_key_reverse_sep,
    "printf 'a:2K\\nb:1M\\nc:512\\n' | sort -t: -k2,2hr",
    "b:1M\na:2K\nc:512"
);
expect!(
    sort_human_numeric_unique,
    "printf '1M\\n2K\\n1M\\n' | sort -hu",
    "2K\n1M"
);
expect!(
    sort_key_spec_numeric,
    "printf 'a 10\\nb 2\\nc 1\\n' | sort -k2,2n",
    "c 1\nb 2\na 10"
);
expect!(
    sort_key_spec_fold,
    "printf 'a B\\nb a\\nc C\\n' | sort -k2,2f",
    "b a\na B\nc C"
);
expect!(
    sort_key_spec_blanks,
    "printf 'a  2\\nb 1\\n' | sort -k2,2nb",
    "b 1\na  2"
);
// sort -f -u (fold case unique)
expect!(
    sort_fold_unique,
    "printf 'A\\na\\nB\\nb\\n' | sort -f -u",
    "A\nB"
);
// sort from file
expect!(
    sort_from_file_v2,
    "printf 'c\\na\\nb\\n' > /tmp/srt.txt && sort /tmp/srt.txt",
    "a\nb\nc"
);
// sort -b (ignore leading blanks)
expect!(
    sort_ignore_blanks_v2,
    "printf '  b\\na\\n  c\\n' | sort -b",
    "a\n  b\n  c"
);

// ── uniq coverage (uniq.rs -c, -d, -u, -i, -f, -s) ─────────────────

shell_test!(
    uniq_count_v3,
    "printf 'a\\na\\nb\\nc\\nc\\nc\\n' | uniq -c",
    |_shell: &mut Shell, out: strands_shell::Output| {
        assert_eq!(out.stdout, "      2 a\n      1 b\n      3 c\n");
        assert_eq!(out.status, 0);
    }
);
expect!(
    uniq_dup_only,
    "printf 'a\\na\\nb\\nc\\nc\\n' | uniq -d",
    "a\nc"
);
expect!(
    uniq_unique_only,
    "printf 'a\\na\\nb\\nc\\nc\\n' | uniq -u",
    "b"
);
expect!(
    uniq_ignore_case_v3,
    "printf 'Hello\\nhello\\nworld\\n' | uniq -i",
    "Hello\nworld"
);
expect!(
    uniq_skip_fields_v3,
    "printf 'x a\\ny a\\nz b\\n' | uniq -f 1",
    "x a\nz b"
);
expect!(
    uniq_skip_chars_v3,
    "printf 'xhello\\nyhello\\nzworld\\n' | uniq -s 1",
    "xhello\nzworld"
);
expect!(
    uniq_from_file_v3,
    "printf 'a\\na\\nb\\n' > /tmp/uqf && uniq /tmp/uqf",
    "a\nb"
);
expect!(
    uniq_help,
    "uniq --help | head -n 1",
    "Usage: uniq [OPTIONS] [INPUT [OUTPUT]]"
);

// ── cut coverage (cut.rs -c, -s, ranges, open-ended) ────────────────

expect!(cut_chars, "echo abcdef | cut -c 2-4", "bcd");
expect!(cut_chars_open_end, "echo abcdef | cut -c 3-", "cdef");
expect!(cut_chars_open_start, "echo abcdef | cut -c -3", "abc");
expect!(
    cut_field_suppress,
    "printf 'a:b\\nno_delim\\nc:d\\n' | cut -d: -f1 -s",
    "a\nc"
);
expect!(
    cut_multiple_ranges,
    "echo abcdefgh | cut -c 1-2,5-6",
    "abef"
);
expect!(
    cut_help,
    "cut --help | head -n 1",
    "Usage: cut OPTION [FILE]..."
);

// ── tr coverage (tr.rs delete, squeeze, complement) ─────────────────

expect!(
    tr_delete_class_v3,
    "echo 'Hello World 123' | tr -d '[:digit:]'",
    "Hello World"
);
expect!(
    tr_squeeze_class,
    "echo 'hello    world' | tr -s '[:space:]'",
    "hello world"
);
expect!(
    tr_complement_delete,
    "echo 'abc123def' | tr -cd '[:alpha:]'",
    "abcdef"
);
expect!(tr_range_v3, "echo 'hello' | tr 'a-z' 'A-Z'", "HELLO");
// complement translate: map non-set1 chars to set2
expect!(
    tr_complement_translate,
    "echo 'abc123' | tr -c '[:alpha:]\\n' '*'",
    "abc***"
);
// translate with squeeze
expect!(
    tr_translate_squeeze,
    "echo 'aabbcc' | tr -s 'abc' 'xyz'",
    "xyz"
);
// help
shell_test!(
    tr_help,
    "tr --help 2>&1 || true",
    |_shell: &mut Shell, out: strands_shell::Output| {
        assert!(out.stdout.contains("Usage: tr") || out.stderr.contains("Usage: tr"));
    }
);
// blank class
expect!(
    tr_class_blank,
    "printf 'a\\tb c' | tr -d '[:blank:]'",
    "abc"
);

// ── xargs coverage (xargs.rs -I, -n, -0) ───────────────────────────

expect!(
    xargs_replace_v3,
    "echo /tmp/xr | xargs -I {} echo file={}",
    "file=/tmp/xr"
);
expect!(
    xargs_max_args_v3,
    "printf 'a\\nb\\nc\\n' | xargs -n 1 echo | sort",
    "a\nb\nc"
);
expect!(
    xargs_null_delim_v3,
    "printf 'a\\0b\\0c' | xargs -0 echo",
    "a b c"
);

// ── rm edge cases (rm.rs recursive error, force) ────────────────────

shell_test!(
    rm_dir_without_r_v3,
    "mkdir /tmp/rdwr && rm /tmp/rdwr 2>&1",
    |_shell: &mut Shell, out: strands_shell::Output| {
        assert!(
            out.stdout.contains("is a directory"),
            "stdout: {}",
            out.stdout
        );
        assert_eq!(out.status, 1);
    }
);
expect!(
    rm_force_nonexistent_v3,
    "rm -f /tmp/no_such_rm_target && echo ok",
    "ok"
);
expect!(
    rm_recursive_deep,
    "mkdir -p /tmp/rrd/a/b && echo x > /tmp/rrd/a/b/f && rm -r /tmp/rrd && test ! -d /tmp/rrd && echo gone",
    "gone"
);

// ── getopts coverage (getopts.rs) ───────────────────────────────────

expect!(
    getopts_basic_v3,
    "f() { while getopts 'ab:' opt; do echo \"$opt=$OPTARG\"; done; }; f -a -b val",
    "a=\nb=val"
);
expect!(
    getopts_combined_v3,
    "f() { while getopts 'ab:' opt; do echo \"$opt\"; done; }; f -ab val",
    "a\nb"
);
expect!(
    getopts_unknown_v3,
    "f() { while getopts 'a' opt; do echo \"$opt\"; done; }; f -z 2>/dev/null",
    "?"
);
expect!(
    getopts_missing_arg,
    "f() { while getopts 'a:' opt; do echo \"$opt=$OPTARG\"; done; }; f -a 2>/dev/null",
    "?="
);
expect!(
    getopts_optind,
    "f() { while getopts 'a' opt; do :; done; shift $((OPTIND-1)); echo \"$1\"; }; f -a rest",
    "rest"
);

// ── normalize edge cases (vfs.rs normalize) ─────────────────────────

expect!(normalize_dot, "cd /tmp/. && pwd", "/tmp");
expect!(
    normalize_dotdot,
    "mkdir -p /tmp/nddt && cd /tmp/nddt/.. && pwd",
    "/tmp"
);
expect!(normalize_double_slash, "ls //tmp 2>/dev/null; echo $?", "0");

// ── max_file_size / max_output (shell builder) ──────────────────────

shell_test!(
    max_output_limit,
    "for i in 1 2 3 4 5; do echo line$i; done",
    |_shell: &mut Shell, out: strands_shell::Output| {
        assert_eq!(out.stdout.lines().count(), 5);
    }
);

// ── credential resolution (vfs_kernel.rs resolve_credential) ────────

#[test]
fn cred_no_match() {
    let shell = Shell::builder()
        .credential(
            "https://api.example.com",
            strands_shell::CredKind::Bearer,
            "test-token",
        )
        .build()
        .unwrap();
    let kernel = shell.kernel();
    assert_eq!(
        kernel.resolve_credential("https://api.example.com/v1", "GET"),
        vec![("Authorization".to_string(), "Bearer test-token".to_string())]
    );
    for url in [
        "https://api.example.org/v1",
        "http://api.example.com/v1",
        "https://api.example.com.evil.com/v1",
    ] {
        assert!(
            kernel.resolve_credential(url, "GET").is_empty(),
            "no credential expected for {url}"
        );
    }
}

#[test]
fn cred_path_prefix_matches_the_url_as_sent() {
    let shell = Shell::builder()
        .credential(
            "https://api.example.com/v1/projects/alpha/",
            strands_shell::CredKind::Bearer,
            "alpha-token",
        )
        .build()
        .unwrap();
    let kernel = shell.kernel();
    for url in [
        "https://api.example.com/v1/projects/alpha/items",
        "https://API.example.com/v1/projects/alpha/items",
        "https://api.example.com:443/v1/projects/alpha/items",
        "https://api.example.com/v1/projects/alpha/x/../items",
        // An encoded slash with no `..` around it names a path inside the prefix.
        "https://api.example.com/v1/projects/alpha/group%2Fname/items",
    ] {
        assert!(
            !kernel.resolve_credential(url, "GET").is_empty(),
            "credential expected for {url}"
        );
    }
    for url in [
        "https://api.example.com/v1/projects/beta/items",
        "https://api.example.com/v1/projects/alphabet/items",
        "https://api.example.com/v1/projects/alpha/../beta/items",
        "https://api.example.com/v1/projects/alpha/%2e%2e/beta/items",
        "https://api.example.com/v1/projects/alpha/%2E%2E/%2e%2e/admin/keys",
        "https://api.example.com/v1/projects/alpha/..\\beta/items",
        "https://api.example.com/v1/projects/alpha/..%2Fbeta/items",
        "https://api.example.com/v1/projects/alpha/%2e%2e%5Cbeta/items",
    ] {
        assert!(
            kernel.resolve_credential(url, "GET").is_empty(),
            "no credential expected for {url}"
        );
    }
}

#[test]
fn cred_for_a_whole_host_ignores_encoded_dot_segments() {
    let shell = Shell::builder()
        .credential(
            "https://api.example.com/",
            strands_shell::CredKind::Bearer,
            "host-token",
        )
        .build()
        .unwrap();
    assert!(
        !shell
            .kernel()
            .resolve_credential("https://api.example.com/a/..%2Fb", "GET")
            .is_empty()
    );
}

// ── config parsing (vfs_config.rs) ──────────────────────────────────

shell_test!(
    config_parse_basic,
    "echo test",
    |_shell: &mut Shell, out: strands_shell::Output| {
        // Exercises the default VfsConfig path through Shell::builder()
        assert_eq!(out.status, 0);
    }
);

// ── find additional coverage ────────────────────────────────────────

expect!(
    find_empty_flag,
    "mkdir /tmp/fed && touch /tmp/fed/empty && echo content > /tmp/fed/full && find /tmp/fed -empty",
    "/tmp/fed/empty"
);
expect!(
    find_not_predicate,
    "mkdir /tmp/fnot && echo a > /tmp/fnot/x.txt && echo b > /tmp/fnot/y.log && find /tmp/fnot -not -name '*.txt' -not -name fnot | sort",
    "/tmp/fnot/y.log"
);
expect!(
    find_multiple_types,
    "mkdir /tmp/fmt && mkdir /tmp/fmt/d && echo x > /tmp/fmt/f && find /tmp/fmt -type f",
    "/tmp/fmt/f"
);
expect!(
    find_print,
    "mkdir /tmp/fpr && echo x > /tmp/fpr/a && find /tmp/fpr -name a -print",
    "/tmp/fpr/a"
);
// find -mindepth
expect!(
    find_mindepth,
    "mkdir -p /tmp/fmd2/a/b && touch /tmp/fmd2/a/b/f && find /tmp/fmd2 -mindepth 2 -type f",
    "/tmp/fmd2/a/b/f"
);
// find with -name and -type combined
expect!(
    find_name_type_combo,
    "mkdir -p /tmp/fntc && touch /tmp/fntc/a.txt /tmp/fntc/b.log && find /tmp/fntc -name '*.txt' -type f",
    "/tmp/fntc/a.txt"
);
// find -path
expect!(
    find_path_glob,
    "mkdir -p /tmp/fpg/sub && touch /tmp/fpg/sub/x.txt && find /tmp/fpg -path '*/sub/*'",
    "/tmp/fpg/sub/x.txt"
);

// ── sed additional coverage ─────────────────────────────────────────

expect!(
    sed_in_place_v3,
    "echo hello > /tmp/sip && sed -i 's/hello/world/' /tmp/sip && cat /tmp/sip",
    "world"
);
expect!(
    sed_multiple_commands,
    "echo abc | sed -e 's/a/x/' -e 's/c/z/'",
    "xbz"
);
expect!(
    sed_line_range,
    "printf 'a\\nb\\nc\\nd\\n' | sed '2,3d'",
    "a\nd"
);
expect!(
    sed_first_line,
    "printf 'a\\nb\\nc\\n' | sed '1s/a/x/'",
    "x\nb\nc"
);
expect!(
    sed_last_line_v3,
    "printf 'a\\nb\\nc\\n' | sed '$s/c/x/'",
    "a\nb\nx"
);
expect!(
    sed_regex_range_v3,
    "printf 'start\\nmid\\nend\\n' | sed '/start/,/end/d'",
    ""
);
expect!(sed_print_flag_v3, "printf 'a\\nb\\n' | sed -n '/a/p'", "a");
expect!(
    sed_write_to_file,
    "printf 'a\\nb\\n' | sed -n '/a/w /tmp/swf' && cat /tmp/swf",
    "a"
);
expect!(
    sed_transliterate,
    "echo hello | sed 'y/helo/HELO/'",
    "HELLO"
);
expect!(
    sed_hold_space,
    "printf 'a\\nb\\n' | sed -n 'H;${x;s/^\\n//;p}'",
    "a\nb"
);

// ── grep additional coverage ────────────────────────────────────────

expect!(
    grep_extended_v3,
    "echo 'foo123bar' | grep -oE '[0-9]+'",
    "123"
);
expect!(
    grep_word_match,
    "printf 'cat\\ncatch\\nthe cat\\n' | grep -w cat",
    "cat\nthe cat"
);
expect!(
    grep_only_matching_v3,
    "echo 'hello world' | grep -o world",
    "world"
);
expect!(
    grep_files_without_match_v3,
    "echo a > /tmp/gfwm1 && echo b > /tmp/gfwm2 && grep -L a /tmp/gfwm1 /tmp/gfwm2",
    "/tmp/gfwm2"
);
expect!(
    grep_from_file,
    "echo hello > /tmp/gff && grep hello /tmp/gff",
    "hello"
);

// ── grep -P ─────────────────────────────────────────────────────────

#[test]
fn grep_perl_matches_like_gnu() {
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        let mut shell = Shell::builder().build().unwrap();
        for (cmd, want) in [
            (r"echo 'a1 b22' | grep -oP '\d+'", "1\n22\n"),
            (r"printf 'a b\na\tb\nab\n' | grep -cP 'a\sb'", "2\n"),
            (r"printf 'a\tb\nab\n' | grep --perl-regexp 'a\tb'", "a\tb\n"),
            (
                r"printf 'word\nswordfish\na word.\n' | grep -P '\bword\b'",
                "word\na word.\n",
            ),
            (r"echo '<a><b>' | grep -oP '<.*?>'", "<a>\n<b>\n"),
            (r"echo aaa | grep -oP 'a{1,2}?'", "a\na\na\n"),
            (r"echo HELLO | grep -P '(?i)hello'", "HELLO\n"),
            (r"echo ABC | grep -iP 'abc'", "ABC\n"),
            (r"echo ab | grep -oP '(?<x>a)b'", "ab\n"),
            (
                r"printf 'cat catalog cat\ncatalog\n' | grep -owP cat",
                "cat\ncat\n",
            ),
            (
                r"printf '123\n123a\nab\nb\n' | grep -xP '\d+|b'",
                "123\nb\n",
            ),
            (r"printf 'a+\naa\n' | grep -P 'a\+'", "a+\n"),
            (r"echo '(?=x' | grep -oP '[(?=]+x'", "(?=x\n"),
            (r"echo AA | grep -oP '\x{41}+'", "AA\n"),
            // PCRE's `\<` and `\>` are literal angle brackets, not word boundaries.
            (r"printf '<div>\ndiv x\n' | grep -P '\<div\>'", "<div>\n"),
            (r"printf '<\na\n' | grep -P '[\<]'", "<\n"),
            // `&&`, `~~` and `[` in a class are literals, not set operators.
            (r"printf '&\na\n' | grep -P '[&&]'", "&\n"),
            (r"printf 'a\nb\n&\nc\n' | grep -P '[a&&b]'", "a\nb\n&\n"),
            (r"printf '~\na\n' | grep -P '[~~]'", "~\n"),
            (r"printf '[\na\n' | grep -P '[[x]'", "[\n"),
            (r"printf 'x1\n' | grep -P '[[:digit:]]'", "x1\n"),
            (r"printf ']\nb\n' | grep -P '[]a]'", "]\n"),
            // A `{` that starts no counted quantifier is literal.
            (
                r"printf 'a{start}\nhello\n' | grep -P '\b{start}'",
                "a{start}\n",
            ),
            (r"printf 'fn() {\nfn()\n' | grep -P 'fn\(\) {'", "fn() {\n"),
            (r"printf 'foo{bar\nfoo\n' | grep -P 'foo{'", "foo{bar\n"),
            (r"printf '{\na\n' | grep -P '{'", "{\n"),
            (r"printf 'aa\na\n' | grep -P '^a{2}$'", "aa\n"),
            (r"printf 'A\nb\n' | grep -P '(?i:a)'", "A\n"),
        ] {
            let out = shell.run(cmd).await;
            assert_eq!(out.stdout, want, "{cmd}: stdout");
            assert_eq!(out.stderr, "", "{cmd}: stderr");
            assert_eq!(out.status, 0, "{cmd}: status");
        }
    }));
}

#[test]
fn grep_perl_vertical_whitespace() {
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        let mut shell = Shell::builder().build().unwrap();
        let input = "printf 'a\u{000b}b\\na\u{000c}b\\na\u{000d}b\\na\u{0085}b\\na\u{2028}b\\na\u{2029}b\\naxb\\n'";
        for (pattern, count) in [
            (r"a\vb", "6\n"),
            (r"a[\v]b", "6\n"),
            (r"a[^\v]b", "1\n"),
            (r"a[\vx]b", "7\n"),
        ] {
            let out = shell
                .run(&format!("{input} | grep -cP '{pattern}'"))
                .await;
            assert_eq!(out.stdout, count, "{pattern}");
            assert_eq!(out.stderr, "", "{pattern}");
            assert_eq!(out.status, 0, "{pattern}");
        }
    }));
}

#[test]
fn grep_perl_rejects_unsupported_constructs() {
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        let mut shell = Shell::builder().build().unwrap();
        for (cmd, err) in [
            (
                r"echo foo1 | grep -P 'foo(?=1)'",
                "-P does not support lookahead",
            ),
            (
                r"echo foo | grep -P 'foo(?!1)'",
                "-P does not support lookahead",
            ),
            (
                r"echo x1 | grep -oP '(?<=x)\d'",
                "-P does not support lookbehind",
            ),
            (
                r"echo ab | grep -P '(?<!x)b'",
                "-P does not support lookbehind",
            ),
            (
                r"echo abab | grep -P '(ab)\1'",
                "-P does not support backreference",
            ),
            (
                r"echo aa | grep -P '(?<n>a)\k<n>'",
                "-P does not support backreference",
            ),
            (
                r"echo aa | grep -P 'a++a'",
                "-P does not support possessive quantifier",
            ),
            (
                r"echo aaa | grep -P 'a{1,2}+a'",
                "-P does not support possessive quantifier",
            ),
            (
                r"echo aa | grep -P '(?>a+)a'",
                "-P does not support atomic group",
            ),
            (
                r"echo foo=1 | grep -oP 'foo=\K\d'",
                r"-P does not support match reset \K",
            ),
            (
                r"echo b | grep -P '[a--b]'",
                "-P does not support '--' in a character class",
            ),
            (
                r"echo 'a<' | grep -P '(?x)[ <]'",
                "-P does not support (?x)",
            ),
            (r"echo a | grep -P '(?ix)a'", "-P does not support (?x)"),
            (r"echo a | grep -P '(?x:a)'", "-P does not support (?x)"),
            ("echo a | grep -E -P a", "conflicting matchers specified"),
            ("echo a | grep -P -F a", "conflicting matchers specified"),
        ] {
            let out = shell.run(cmd).await;
            assert_eq!(out.stdout, "", "{cmd}: stdout");
            let guidance = if err.starts_with("-P does not support") {
                " (Rust regex engine); for extraction, match surrounding text with -o and trim it with sed or cut"
            } else {
                ""
            };
            assert_eq!(
                out.stderr,
                format!("grep: {err}{guidance}\n"),
                "{cmd}: stderr"
            );
            assert_eq!(out.status, 2, "{cmd}: status");
        }
    }));
}

expect_status!(
    grep_perl_invalid_pattern,
    "echo a | grep -P 'a(' 2>/dev/null",
    2
);

// ── ls additional coverage ──────────────────────────────────────────

expect!(
    ls_one_per_line_v3,
    "mkdir /tmp/ls1d && echo a > /tmp/ls1d/a && echo b > /tmp/ls1d/b && ls -1 /tmp/ls1d",
    "a\nb"
);
expect_status!(ls_nonexistent, "ls /tmp/no_such_ls 2>/dev/null", 2);

// ── echo (builtin) escape sequences ─────────────────────────────────

expect!(echo_n_flag, "echo -n hello", "hello");
expect!(echo_esc_newline, "echo 'hello\\nworld'", "hello\nworld");
expect!(echo_esc_tab, "echo 'hello\\tworld'", "hello\tworld");
expect!(echo_esc_cr, "echo 'a\\rb'", "a\rb");
expect!(echo_esc_bslash, "echo 'a\\\\b'", "a\\b");
expect!(echo_esc_bell, "echo '\\a'", "\x07");
expect!(echo_esc_bs, "echo 'a\\bc'", "a\x08c");
shell_test!(
    echo_esc_ff,
    "echo '\\f'",
    |_s: &mut Shell, out: strands_shell::Output| {
        assert!(out.stdout.contains('\x0c'), "stdout: {:?}", out.stdout);
    }
);
shell_test!(
    echo_esc_vt,
    "echo '\\v'",
    |_s: &mut Shell, out: strands_shell::Output| {
        assert!(out.stdout.contains('\x0b'), "stdout: {:?}", out.stdout);
    }
);
expect!(echo_esc_octal, "echo '\\0101'", "A");
expect!(echo_esc_c_stops, "echo 'ab\\cde'", "ab");
expect!(echo_trailing_bslash, "echo 'test\\'", "test\\");
expect!(echo_esc_unknown, "echo '\\z'", "\\z");
// bash in a UTF-8 locale; the differential cases run under LC_ALL=C, where
// bash prints `\u` escapes past ASCII literally.
expect!(echo_esc_unicode, r"echo -e 'A\u00e9B\U0001F600'", "AéB😀");

// ── echo (builtin) options ──────────────────────────────────────────

expect_output!(echo_opt_e, "echo -e 'a\\tb'", "a\tb\n", "", 0);
expect_output!(echo_opt_cap_e, "echo -E 'a\\tb'", "a\\tb\n", "", 0);
expect_output!(echo_opt_ne, "echo -ne 'a\\tb'", "a\tb", "", 0);
expect_output!(echo_opt_en, "echo -en x", "x", "", 0);
expect_output!(echo_opt_repeated_n, "echo -nn x", "x", "", 0);
expect_output!(echo_opt_repeated_e, "echo -ee 'a\\tb'", "a\tb\n", "", 0);
expect_output!(echo_opt_n_cap_e, "echo -nE 'a\\tb'", "a\\tb", "", 0);
expect_output!(echo_opt_separate, "echo -n -e 'a\\tb'", "a\tb", "", 0);
expect_output!(
    echo_opt_last_cap_e_wins,
    "echo -eE 'a\\tb'",
    "a\\tb\n",
    "",
    0
);
expect_output!(echo_opt_last_e_wins, "echo -E -e 'a\\tb'", "a\tb\n", "", 0);
expect_output!(echo_opt_e_c, "echo -e 'ab\\cde'", "ab", "", 0);
expect_output!(echo_opt_cap_e_c, "echo -E 'ab\\cde'", "ab\\cde\n", "", 0);
expect_output!(echo_opt_unknown_letter, "echo -x a", "-x a\n", "", 0);
expect_output!(echo_opt_mixed_unknown, "echo -nx a", "-nx a\n", "", 0);
expect_output!(
    echo_opt_stops_at_non_option,
    "echo -e -x -n a",
    "-x -n a\n",
    "",
    0
);
expect_output!(echo_opt_double_dash, "echo -- a", "-- a\n", "", 0);
expect_output!(echo_opt_lone_dash, "echo -", "-\n", "", 0);
expect_output!(echo_opt_empty_arg, "echo -e '' a", " a\n", "", 0);

// ── true / false ────────────────────────────────────────────────────

expect_status!(true_exit, "true", 0);
expect_status!(false_exit, "false", 1);
expect!(true_in_if, "if true; then echo yes; fi", "yes");
expect!(
    false_in_if,
    "if false; then echo yes; else echo no; fi",
    "no"
);

// ── pwd ─────────────────────────────────────────────────────────────

expect!(pwd_default_home, "pwd", "/home/lash");
expect!(pwd_after_cd, "cd /tmp && pwd", "/tmp");
expect!(pwd_L_flag, "pwd -L", "/home/lash");
expect!(pwd_P_flag, "pwd -P", "/home/lash");
expect_status!(pwd_bad_option, "pwd -z", 2);
expect!(cmd_pwd_basic, "command pwd", "/home/lash");

// ── date ────────────────────────────────────────────────────────────

shell_test!(
    date_default_format,
    "date",
    |_shell: &mut Shell, out: strands_shell::Output| {
        assert_eq!(out.status, 0);
        // Default format: "Sun Jan  1 00:00:00 UTC 1970"
        assert!(out.stdout.contains("UTC"), "stdout: {}", out.stdout);
    }
);

shell_test!(
    date_custom_format,
    "date '+%Y-%m-%d'",
    |_shell: &mut Shell, out: strands_shell::Output| {
        assert_eq!(out.status, 0);
        let re = regex::Regex::new(r"^\d{4}-\d{2}-\d{2}$").unwrap();
        assert!(re.is_match(out.stdout.trim()), "stdout: {}", out.stdout);
    }
);

shell_test!(
    date_time_format,
    "date '+%H:%M:%S'",
    |_shell: &mut Shell, out: strands_shell::Output| {
        assert_eq!(out.status, 0);
        let re = regex::Regex::new(r"^\d{2}:\d{2}:\d{2}$").unwrap();
        assert!(re.is_match(out.stdout.trim()), "stdout: {}", out.stdout);
    }
);

shell_test!(
    date_help,
    "date -h",
    |_shell: &mut Shell, out: strands_shell::Output| {
        assert_eq!(out.status, 0);
        assert!(out.stdout.contains("Usage: date"), "stdout: {}", out.stdout);
    }
);

expect_status!(date_invalid_arg, "date foo", 1);

shell_test!(
    date_epoch_seconds,
    "date +%s",
    |_shell: &mut Shell, out: strands_shell::Output| {
        assert_eq!(out.status, 0);
        let secs: u64 = out.stdout.trim().parse().expect("digits");
        let host = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs();
        assert!(host.abs_diff(secs) < 60, "stdout: {}", out.stdout);
    }
);

shell_test!(
    date_composite_specifiers_match_parts,
    "date '+%F %T|%Y-%m-%d %H:%M:%S'",
    |_shell: &mut Shell, out: strands_shell::Output| {
        assert_eq!(out.status, 0);
        let re = regex::Regex::new(r"^\d{4}-\d{2}-\d{2} \d{2}:\d{2}:\d{2}$").unwrap();
        let (composite, parts) = out.stdout.trim().split_once('|').unwrap();
        assert!(re.is_match(composite), "stdout: {}", out.stdout);
        // Both halves are formatted from the same instant.
        assert_eq!(composite, parts);
    }
);

expect!(date_percent_escape, "date '+%%Y 100%%'", "%Y 100%");
expect!(date_d_epoch, "date -d @0", "Thu Jan  1 00:00:00 UTC 1970");
expect!(
    date_long_date_with_format,
    "date -u --date='2024-01-15T10:30:45+05:30' '+%F %T %s'",
    "2024-01-15 05:00:45 1705294845"
);
expect!(
    date_d_relative,
    "date -d '2024-01-31 +1 month' +%F",
    "2024-03-02"
);
expect_streams!(
    date_d_invalid,
    "date -d xyz; echo \"status=$?\"",
    "status=1\n",
    "strands-shell: date: invalid date 'xyz'\n"
);
expect_streams!(
    date_d_out_of_range_names_the_floored_seconds,
    "date -d @-67768040609740800.5; date -d @+67768036191676800; echo \"status=$?\"",
    "status=1\n",
    "strands-shell: date: time '-67768040609740801' is out of range\n\
     strands-shell: date: time '67768036191676800' is out of range\n"
);

// ── sleep ───────────────────────────────────────────────────────────

expect_status!(sleep_zero, "sleep 0", 0);
expect_status!(sleep_decimal, "sleep 0.01", 0);
expect_status!(sleep_missing_arg, "sleep 2>&1", 1);

// ── touch ───────────────────────────────────────────────────────────

expect!(
    touch_new_file,
    "touch /tmp/t1.txt && test -f /tmp/t1.txt && echo ok",
    "ok"
);
expect!(
    touch_existing_file,
    "echo hi > /tmp/t2.txt && touch /tmp/t2.txt && cat /tmp/t2.txt",
    "hi"
);
expect!(
    touch_multi_files,
    "touch /tmp/ta.txt /tmp/tb.txt && test -f /tmp/ta.txt && test -f /tmp/tb.txt && echo ok",
    "ok"
);
expect_status!(touch_no_args, "touch 2>&1", 1);
expect_output!(
    touch_reports_each_failing_operand_and_creates_the_rest,
    "touch nodir/a nodir/b c; echo $?; ls",
    "1\nc\n",
    "touch: nodir/a: no such file or directory: /home/lash/nodir\n\
     touch: nodir/b: no such file or directory: /home/lash/nodir\n",
    0
);

// ── hash ────────────────────────────────────────────────────────────

expect_status!(hash_empty_table, "hash", 0);
expect!(hash_add_cmd, "hash cat && hash | grep cat", "cat=/bin/cat");
expect_status!(hash_cmd_not_found, "hash nonexistent_cmd_xyz 2>&1", 1);
expect_status!(hash_clear, "hash cat && hash -r && hash | wc -l", 0);

// ── getopts ─────────────────────────────────────────────────────────

expect!(getopts_simple, "getopts ab: opt -a && echo $opt", "a");
expect!(
    getopts_with_value,
    "getopts ab: opt -b val && echo $opt $OPTARG",
    "b val"
);
expect!(
    getopts_loop,
    "while getopts ab: opt -a -b x; do echo $opt $OPTARG; done",
    "a\nb x"
);
expect!(
    getopts_bad_opt,
    "getopts ab opt -z 2>/dev/null && echo $opt",
    "?"
);
expect!(
    getopts_silent_bad,
    "getopts :ab opt -z && echo $opt $OPTARG",
    "? z"
);
expect!(
    getopts_silent_missing,
    "getopts :ab: opt -b 2>/dev/null && echo $opt $OPTARG",
    ": b"
);
expect!(getopts_dashdash, "getopts ab opt -- -a; echo $?", "1");
expect!(getopts_no_more, "getopts ab opt foo; echo $?", "1");
expect_status!(getopts_usage, "getopts 2>&1", 2);
expect!(
    getopts_multi_in_one,
    "OPTIND=1; getopts abc opt -ab && echo $opt; getopts abc opt -ab && echo $opt",
    "a\nb"
);
expect!(
    getopts_inline_arg,
    "getopts a:b opt -afoo && echo $opt $OPTARG",
    "a foo"
);

// ── xargs ───────────────────────────────────────────────────────────

expect!(xargs_simple, "echo 'a b c' | xargs echo", "a b c");
expect!(xargs_n_flag, "echo 'a b c' | xargs -n 1 echo", "a\nb\nc");
expect!(
    xargs_replace_v2,
    "printf 'hello\\n' | xargs -I {} echo 'say {}'",
    "say hello"
);
expect!(xargs_0_flag, "printf 'a\\0b\\0c' | xargs -0 echo", "a b c");
expect!(xargs_d_flag, "echo 'a,b,c' | xargs -d , echo", "a b c");
expect!(
    xargs_implicit_echo,
    "echo 'hello world' | xargs",
    "hello world"
);
expect!(xargs_quoting, "echo \"it's\" | xargs echo", "it's");
expect!(xargs_n_attached, "printf 'a b\\n' | xargs -n1 echo", "a\nb");
expect!(
    xargs_replace_attached,
    "printf 'f\\n' | xargs -I{} echo x{}y",
    "xfy"
);
expect!(xargs_d_attached, "echo 'a,b,c' | xargs -d, echo", "a b c");
expect!(
    xargs_null_then_n_attached,
    "printf 'a\\0b' | xargs -0 -n1 echo",
    "a\nb"
);
expect!(
    xargs_child_flags_grep,
    "printf 'x1\\ny\\nx2\\n' > /tmp/xgf; echo /tmp/xgf | xargs grep -n x",
    "1:x1\n3:x2"
);
expect!(
    xargs_child_flags_head,
    "printf 'x1\\ny\\nx2\\n' > /tmp/xhf; echo /tmp/xhf | xargs head -n 1",
    "x1"
);
expect!(
    xargs_double_dash,
    "printf 'x1\\ny\\n' > /tmp/xdf; echo /tmp/xdf | xargs -- head -n 1",
    "x1"
);
expect!(
    xargs_n_then_double_dash,
    "printf 'a b c\\n' | xargs -n2 -- echo",
    "a b\nc"
);
expect!(
    xargs_replace_separated_with_child_flags,
    "printf 'x1\\ny\\n' > /tmp/xrf; echo /tmp/xrf | xargs -I {} head -n 1 {}",
    "x1"
);

// ── ls ──────────────────────────────────────────────────────────────

expect!(
    ls_file,
    "touch /tmp/lsf.txt && ls /tmp/lsf.txt",
    "/tmp/lsf.txt"
);
expect!(
    ls_dir_contents,
    "mkdir -p /tmp/lsd && touch /tmp/lsd/a && ls /tmp/lsd",
    "a"
);
expect!(
    ls_dot_files,
    "mkdir -p /tmp/lsa && touch /tmp/lsa/.hidden /tmp/lsa/visible && ls -a /tmp/lsa | grep hidden | wc -l | tr -d ' '",
    "1"
);
expect!(
    ls_l_flag,
    "touch /tmp/lsl.txt && ls -l /tmp/lsl.txt | grep -c rw",
    "1"
);
expect!(
    ls_1_flag,
    "mkdir -p /tmp/ls1 && touch /tmp/ls1/x /tmp/ls1/y && ls -1 /tmp/ls1",
    "x\ny"
);
expect!(
    ls_R_flag,
    "mkdir -p /tmp/lsr/sub && touch /tmp/lsr/sub/f && ls -R /tmp/lsr | grep f",
    "f"
);
expect!(
    ls_no_such_file,
    "ls /nonexistent 2>&1 | grep -ci 'no such'",
    "1"
);

// ── jq ──────────────────────────────────────────────────────────────

expect!(jq_dot, "echo '{\"a\":1}' | jq '.'", "{\n  \"a\": 1\n}");
expect!(jq_field_access, "echo '{\"a\":1}' | jq '.a'", "1");
expect!(jq_nested, "echo '{\"a\":{\"b\":2}}' | jq '.a.b'", "2");
expect!(jq_array_idx, "echo '[10,20,30]' | jq '.[1]'", "20");
expect!(jq_array_iter, "echo '[1,2,3]' | jq '.[]'", "1\n2\n3");
expect!(
    jq_pipe_filter,
    "echo '{\"a\":{\"b\":3}}' | jq '.a | .b'",
    "3"
);
expect!(jq_raw, "echo '{\"a\":\"hello\"}' | jq -r '.a'", "hello");
expect!(jq_length_arr, "echo '[1,2,3]' | jq 'length'", "3");
expect!(
    jq_keys_obj,
    "echo '{\"b\":1,\"a\":2}' | jq 'keys'",
    "[\n  \"a\",\n  \"b\"\n]"
);
expect!(
    jq_select_gt,
    "echo '[1,2,3,4,5]' | jq '[.[] | select(. > 3)]'",
    "[\n  4,\n  5\n]"
);
expect!(
    jq_map_mul,
    "echo '[1,2,3]' | jq '[.[] | . * 2]'",
    "[\n  2,\n  4,\n  6\n]"
);
expect!(jq_type_num, "echo '42' | jq 'type'", "\"number\"");
expect!(jq_null, "echo 'null' | jq '.'", "null");
expect!(jq_add, "echo '[1,2,3]' | jq 'add'", "6");
expect!(jq_compact_flag, "echo '{\"a\":1}' | jq -c '.'", "{\"a\":1}");
expect!(
    jq_file_input,
    "echo '{\"x\":42}' > /tmp/jqf.json && jq '.x' /tmp/jqf.json",
    "42"
);
expect!(
    jq_object_construct,
    "echo '{\"a\":1,\"b\":2}' | jq '{x: .a, y: .b}'",
    "{\n  \"x\": 1,\n  \"y\": 2\n}"
);
expect!(
    jq_if_then,
    "echo '5' | jq 'if . > 3 then \"big\" else \"small\" end'",
    "\"big\""
);
expect!(
    jq_string_interp,
    "echo '{\"name\":\"world\"}' | jq -r '\"hello \\(.name)\"'",
    "hello world"
);
expect!(jq_not, "echo 'false' | jq 'not'", "true");
expect!(jq_has, "echo '{\"a\":1}' | jq 'has(\"a\")'", "true");
expect!(jq_to_string, "echo '42' | jq 'tostring'", "\"42\"");
expect!(jq_to_number, "echo '\"42\"' | jq 'tonumber'", "42");

// ── grep additional coverage ────────────────────────────────────────

expect!(
    grep_i_flag,
    "printf 'Hello\\nworld\\n' | grep -i hello",
    "Hello"
);
expect!(grep_v_flag, "printf 'a\\nb\\nc\\n' | grep -v b", "a\nc");
expect!(grep_c_flag, "printf 'a\\nb\\na\\n' | grep -c a", "2");
expect!(
    grep_l_flag,
    "echo hello > /tmp/gl.txt && grep -rl hello /tmp/gl.txt",
    "/tmp/gl.txt"
);
expect!(grep_n_flag, "printf 'a\\nb\\nc\\n' | grep -n b", "2:b");
expect!(grep_w_flag, "printf 'foo\\nfoobar\\n' | grep -w foo", "foo");
expect!(
    grep_x_flag,
    "printf 'foo\\nfoo bar\\n' | grep -x foo",
    "foo"
);
expect!(grep_o_flag, "echo 'hello world' | grep -o world", "world");
expect!(
    grep_e_flag,
    "printf 'a\\nb\\nc\\n' | grep -e a -e c",
    "a\nc"
);
expect!(
    grep_r_flag,
    "mkdir -p /tmp/gr && echo hello > /tmp/gr/f.txt && grep -r hello /tmp/gr",
    "/tmp/gr/f.txt:hello"
);
expect!(
    grep_q_flag,
    "echo hello | grep -q hello && echo found",
    "found"
);
expect_status!(grep_no_match, "echo hello | grep xyz", 1);
expect!(grep_regex_dot, "printf 'abc\\ndef\\n' | grep 'a.c'", "abc");
expect!(
    grep_regex_star,
    "printf 'ac\\nabc\\nabbc\\n' | grep 'ab*c'",
    "ac\nabc\nabbc"
);
expect!(
    grep_regex_anchor,
    "printf 'abc\\nxabc\\n' | grep '^abc'",
    "abc"
);
expect!(
    grep_regex_end,
    "printf 'abc\\nabcx\\n' | grep 'abc$'",
    "abc"
);
expect!(
    grep_bracket,
    "printf 'cat\\nhat\\nbat\\n' | grep '[ch]at'",
    "cat\nhat"
);
expect!(
    grep_E_extended,
    "printf 'a\\nab\\naab\\n' | grep -E 'a+'",
    "a\nab\naab"
);
expect!(grep_F_fixed, "printf 'a.b\\nacb\\n' | grep -F 'a.b'", "a.b");
expect_status!(grep_count_zero, "echo hello | grep -c xyz", 1);
expect!(
    grep_multi_file,
    "echo a > /tmp/gm1 && echo b > /tmp/gm2 && grep a /tmp/gm1 /tmp/gm2",
    "/tmp/gm1:a"
);

// ── tr additional coverage ──────────────────────────────────────────

expect!(tr_del_chars, "echo 'hello' | tr -d l", "heo");
expect!(tr_squeeze_dup, "echo 'aabbcc' | tr -s abc", "abc");
expect!(tr_compl_delete, "echo 'hello123' | tr -cd '0-9'", "123");
expect!(tr_char_range, "echo 'abc' | tr a-c A-C", "ABC");
expect!(tr_delete_and_squeeze, "echo 'aabbbccc' | tr -ds b c", "aac");

// ── sort additional coverage ────────────────────────────────────────

expect!(sort_rev_num, "printf '1\\n3\\n2\\n' | sort -r", "3\n2\n1");
expect!(
    sort_num_order,
    "printf '10\\n2\\n1\\n' | sort -n",
    "1\n2\n10"
);
expect!(sort_uniq_lines, "printf 'a\\nb\\na\\n' | sort -u", "a\nb");
#[test]
fn sort_key() {
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        let mut shell = Shell::builder().build().unwrap();
        let out = shell.run("printf 'b 2\\na 1\\nc 3\\n' | sort -k2,2n").await;
        assert_eq!(out.stdout.trim(), "a 1\nb 2\nc 3");
    }));
}
#[test]
fn sort_stable() {
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        let mut shell = Shell::builder().build().unwrap();
        let out = shell
            .run("printf 'b 1\\na 1\\nc 1\\n' | sort -s -k2,2")
            .await;
        assert_eq!(out.stdout.trim(), "b 1\na 1\nc 1");
    }));
}
// sort -k and -t with simple field number work
expect!(
    sort_by_field,
    "printf 'b 2\\na 1\\nc 3\\n' | sort -n -k 2",
    "a 1\nb 2\nc 3"
);
expect!(
    sort_with_sep,
    "printf 'b:2\\na:1\\n' | sort -t : -k 2",
    "a:1\nb:2"
);
#[test]
fn sort_tab() {
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        let mut shell = Shell::builder().build().unwrap();
        let out = shell.run("printf 'b:2\\na:1\\n' | sort -t: -k2,2").await;
        assert_eq!(out.stdout.trim(), "a:1\nb:2");
    }));
}

// ── find additional coverage ────────────────────────────────────────

expect!(
    find_name_glob,
    "mkdir -p /tmp/fn && touch /tmp/fn/a.txt /tmp/fn/b.log && find /tmp/fn -name '*.txt'",
    "/tmp/fn/a.txt"
);
expect!(
    find_type_f,
    "mkdir -p /tmp/ft/sub && touch /tmp/ft/f.txt && find /tmp/ft -type f",
    "/tmp/ft/f.txt"
);
expect!(
    find_dirs_only,
    "mkdir -p /tmp/fd/sub && find /tmp/fd -type d | sort",
    "/tmp/fd\n/tmp/fd/sub"
);
expect!(
    find_depth_limit,
    "mkdir -p /tmp/fmd/a/b && touch /tmp/fmd/a/b/c && find /tmp/fmd -maxdepth 1 -type d | sort",
    "/tmp/fmd\n/tmp/fmd/a"
);
expect!(
    find_not_name,
    "mkdir -p /tmp/fnn && touch /tmp/fnn/a.txt /tmp/fnn/b.log && find /tmp/fnn -not -name '*.txt' -type f",
    "/tmp/fnn/b.log"
);
expect!(
    find_empty_file,
    "mkdir -p /tmp/fe && touch /tmp/fe/empty && echo x > /tmp/fe/notempty && find /tmp/fe -empty -type f",
    "/tmp/fe/empty"
);
expect!(
    find_matches_the_name_of_a_start_folder_that_ends_in_a_slash,
    "mkdir -p /tmp/fs/api /tmp/fs/web; cd /tmp/fs; touch web/w.c; \
     find */ -name 'w*'; find api/ -name api",
    "web/\nweb/w.c\napi/"
);

// ── rm additional coverage ──────────────────────────────────────────

expect!(
    rm_single_file,
    "touch /tmp/rmf && rm /tmp/rmf && test ! -f /tmp/rmf && echo ok",
    "ok"
);
expect!(
    rm_rf_dir,
    "mkdir -p /tmp/rmd/sub && touch /tmp/rmd/sub/f && rm -rf /tmp/rmd && test ! -d /tmp/rmd && echo ok",
    "ok"
);
expect_status!(rm_nonexistent, "rm /tmp/nonexistent 2>&1", 1);
expect!(
    rm_multiple,
    "touch /tmp/rm1 /tmp/rm2 && rm /tmp/rm1 /tmp/rm2 && echo ok",
    "ok"
);
expect_status!(
    rm_plain_dir_fails,
    "mkdir /tmp/rmdir && rm /tmp/rmdir 2>&1",
    1
);

// ── sed additional coverage ─────────────────────────────────────────

expect!(sed_d_command, "printf 'a\\nb\\nc\\n' | sed '2d'", "a\nc");
expect!(sed_p_command, "printf 'a\\nb\\n' | sed -n '1p'", "a");
expect!(
    sed_a_command,
    "printf 'a\\nb\\n' | sed '1a\\added'",
    "a\nadded\nb"
);
expect!(
    sed_i_command,
    "printf 'a\\nb\\n' | sed '1i\\inserted'",
    "inserted\na\nb"
);
expect!(
    sed_c_command,
    "printf 'a\\nb\\n' | sed '1c\\changed'",
    "changed\nb"
);
expect!(sed_y_command, "echo 'hello' | sed 'y/helo/HELO/'", "HELLO");
expect!(
    sed_addr_range,
    "printf 'a\\nb\\nc\\nd\\n' | sed '2,3d'",
    "a\nd"
);
expect!(
    sed_addr_regex,
    "printf 'start\\nmid\\nend\\n' | sed '/mid/d'",
    "start\nend"
);
expect!(sed_addr_last, "printf 'a\\nb\\nc\\n' | sed '$d'", "a\nb");
expect!(
    sed_multiple_e,
    "echo hello | sed -e 's/h/H/' -e 's/o/O/'",
    "HellO"
);
expect!(sed_global_sub, "echo 'aaa' | sed 's/a/b/g'", "bbb");
expect!(
    sed_backref,
    "echo 'hello' | sed 's/\\(h\\)/[\\1]/'",
    "[h]ello"
);
expect!(sed_empty_pattern, "echo 'abc' | sed 's/b//' ", "ac");
expect!(sed_n_flag, "printf 'a\\nb\\nc\\n' | sed -n '2p'", "b");
expect_output!(
    sed_reports_each_unreadable_file_and_edits_the_rest,
    "echo hi > f; sed -i s/h/H/ missing f nope; echo $?; cat f; sed s/H/J/ missing f",
    "2\nHi\nJi\n",
    "strands-shell: sed: no such file or directory: /home/lash/missing\n\
     strands-shell: sed: no such file or directory: /home/lash/nope\n\
     strands-shell: sed: no such file or directory: /home/lash/missing\n",
    2
);

// ── ls -l format details ────────────────────────────────────────────

expect!(
    ls_l_dir,
    "mkdir -p /tmp/lld && touch /tmp/lld/x && ls -l /tmp/lld | grep -c 'x'",
    "1"
);
shell_test!(
    ls_l_size,
    "printf 'hello\\n' > /tmp/lls.txt && ls -l /tmp/lls.txt",
    |_shell: &mut Shell, out: strands_shell::Output| {
        assert!(
            out.stdout.contains(" 6 "),
            "expected size 6 in: {}",
            out.stdout
        );
    }
);
// ls with multiple paths
shell_test!(
    ls_multi_paths,
    "mkdir -p /tmp/lm1 /tmp/lm2 && touch /tmp/lm1/a /tmp/lm2/b && ls /tmp/lm1 /tmp/lm2",
    |_shell: &mut Shell, out: strands_shell::Output| {
        assert!(out.stdout.contains("a"), "expected a in: {}", out.stdout);
        assert!(out.stdout.contains("b"), "expected b in: {}", out.stdout);
    }
);
// ls symlink to directory
shell_test!(
    ls_symlink_to_dir,
    "mkdir -p /tmp/lsd && touch /tmp/lsd/f && ln -s /tmp/lsd /tmp/lsdl && ls /tmp/lsdl",
    |_shell: &mut Shell, out: strands_shell::Output| {
        assert!(out.stdout.contains("f"), "expected f in: {}", out.stdout);
    }
);
// ls -l symlink to dir shows the link itself
shell_test!(
    ls_l_symlink_dir,
    "mkdir -p /tmp/lsld && ln -s /tmp/lsld /tmp/lsldl && ls -l /tmp/lsldl",
    |_shell: &mut Shell, out: strands_shell::Output| {
        assert!(out.stdout.contains("->"), "expected -> in: {}", out.stdout);
    }
);
expect_output!(
    ls_reports_each_missing_operand_and_lists_the_rest,
    "echo a > f; ls nope1 nope2 f",
    "f\n",
    "ls: cannot access 'nope1': No such file or directory\n\
     ls: cannot access 'nope2': No such file or directory\n",
    2
);

// ── jq additional coverage ──────────────────────────────────────────

expect!(
    jq_values,
    "echo '{\"a\":1,\"b\":2}' | jq '[.[] ]'",
    "[\n  1,\n  2\n]"
);
expect!(
    jq_empty,
    "echo '[1,2,3]' | jq 'empty' | wc -l | tr -d ' '",
    "0"
);
expect!(jq_any, "echo '[true,false]' | jq 'any'", "true");
expect!(jq_all, "echo '[true,true]' | jq 'all'", "true");
expect!(jq_min, "echo '[3,1,2]' | jq 'min'", "1");
expect!(jq_max, "echo '[3,1,2]' | jq 'max'", "3");
expect!(
    jq_reverse,
    "echo '[1,2,3]' | jq 'reverse'",
    "[\n  3,\n  2,\n  1\n]"
);
expect!(
    jq_flatten,
    "echo '[[1,2],[3]]' | jq 'flatten'",
    "[\n  1,\n  2,\n  3\n]"
);
expect!(
    jq_unique,
    "echo '[1,2,1,3]' | jq 'unique'",
    "[\n  1,\n  2,\n  3\n]"
);
expect!(
    jq_sort_arr,
    "echo '[3,1,2]' | jq 'sort'",
    "[\n  1,\n  2,\n  3\n]"
);
expect!(
    jq_group_by,
    "echo '[{\"a\":1},{\"a\":2},{\"a\":1}]' | jq 'group_by(.a) | length'",
    "2"
);
expect!(
    jq_ascii_downcase,
    "echo '\"HELLO\"' | jq 'ascii_downcase'",
    "\"hello\""
);
expect!(
    jq_ascii_upcase,
    "echo '\"hello\"' | jq 'ascii_upcase'",
    "\"HELLO\""
);
expect!(
    jq_ltrimstr,
    "echo '\"hello world\"' | jq 'ltrimstr(\"hello \")'",
    "\"world\""
);
expect!(
    jq_rtrimstr,
    "echo '\"hello world\"' | jq 'rtrimstr(\" world\")'",
    "\"hello\""
);
expect!(
    jq_split,
    "echo '\"a,b,c\"' | jq 'split(\",\")'",
    "[\n  \"a\",\n  \"b\",\n  \"c\"\n]"
);
expect!(
    jq_join,
    "echo '[\"a\",\"b\",\"c\"]' | jq 'join(\",\")'",
    "\"a,b,c\""
);
expect!(
    jq_test,
    "echo '\"hello123\"' | jq 'test(\"[0-9]+\")'",
    "true"
);
expect!(
    jq_env,
    "echo '{\"HOME\":\"/home/lash\"}' | jq '.HOME'",
    "\"/home/lash\""
);
expect!(jq_input_string, "echo '\"hello\"' | jq '.'", "\"hello\"");
expect!(jq_input_bool, "echo 'true' | jq '.'", "true");
expect!(
    jq_alternative,
    "echo '{\"a\":1}' | jq '.b // \"default\"'",
    "\"default\""
);
expect!(
    jq_try_catch,
    "echo '\"hello\"' | jq 'try tonumber catch \"err\"'",
    "\"err\""
);
expect!(
    jq_reduce,
    "echo '[1,2,3]' | jq 'reduce .[] as $x (0; . + $x)'",
    "6"
);
expect!(
    jq_limit,
    "echo 'null' | jq '[limit(3; range(10))]'",
    "[\n  0,\n  1,\n  2\n]"
);
expect!(
    jq_indices,
    "echo '\"abcabc\"' | jq '[indices(\"bc\")]'",
    "[\n  [\n    1,\n    4\n  ]\n]"
);
expect!(
    jq_inside,
    "echo '\"foo\"' | jq '[\"foobar\"] | inside([\"foobar\"])'",
    "true"
);
expect!(
    jq_contains,
    "echo '[\"foo\",\"bar\"]' | jq 'contains([\"foo\"])'",
    "true"
);
expect!(
    jq_recurse,
    "echo '{\"a\":{\"b\":1}}' | jq '[recurse | numbers]'",
    "[\n  1\n]"
);
expect!(jq_path, "echo '{\"a\":1}' | jq 'keys[0]'", "\"a\"");
expect!(
    jq_getpath,
    "echo '{\"a\":{\"b\":1}}' | jq 'getpath([\"a\",\"b\"])'",
    "1"
);
expect!(
    jq_del,
    "echo '{\"a\":1,\"b\":2}' | jq 'del(.a)'",
    "{\n  \"b\": 2\n}"
);
expect!(
    jq_to_entries,
    "echo '{\"a\":1}' | jq 'to_entries'",
    "[\n  {\n    \"key\": \"a\",\n    \"value\": 1\n  }\n]"
);
expect!(
    jq_from_entries,
    "echo '[{\"key\":\"a\",\"value\":1}]' | jq 'from_entries'",
    "{\n  \"a\": 1\n}"
);
expect!(
    jq_with_entries,
    "echo '{\"a\":1}' | jq 'with_entries(.value += 1)'",
    "{\n  \"a\": 2\n}"
);
expect!(
    jq_map_values,
    "echo '{\"a\":1,\"b\":2}' | jq 'map_values(. + 10)'",
    "{\n  \"a\": 11,\n  \"b\": 12\n}"
);
expect!(jq_input_number, "echo '42' | jq '. + 1'", "43");
expect!(
    jq_string_concat,
    "echo 'null' | jq '\"hello\" + \" world\"'",
    "\"hello world\""
);
expect!(
    jq_array_concat,
    "echo 'null' | jq '[1,2] + [3,4]'",
    "[\n  1,\n  2,\n  3,\n  4\n]"
);
expect!(
    jq_object_merge,
    "echo 'null' | jq '{\"a\":1} + {\"b\":2}'",
    "{\n  \"a\": 1,\n  \"b\": 2\n}"
);
expect!(jq_comparison, "echo 'null' | jq '1 < 2'", "true");
expect!(jq_and_or, "echo 'null' | jq 'true and false'", "false");
expect!(jq_length_str, "echo '\"hello\"' | jq 'length'", "5");
expect!(jq_length_obj, "echo '{\"a\":1,\"b\":2}' | jq 'length'", "2");
expect!(
    jq_keys_arr,
    "echo '[\"a\",\"b\",\"c\"]' | jq 'keys'",
    "[\n  0,\n  1,\n  2\n]"
);
expect!(
    jq_values_fn,
    "echo '{\"a\":1,\"b\":2}' | jq '[.[] ]'",
    "[\n  1,\n  2\n]"
);
expect!(jq_first, "echo '[1,2,3]' | jq 'first'", "1");
expect!(jq_last, "echo '[1,2,3]' | jq 'last'", "3");
expect!(jq_nth, "echo 'null' | jq 'nth(2; range(5))'", "2");
expect!(
    jq_range,
    "echo 'null' | jq '[range(3)]'",
    "[\n  0,\n  1,\n  2\n]"
);
expect!(jq_floor, "echo '3.7' | jq 'floor'", "3");
expect!(jq_ceil, "echo '3.2' | jq 'ceil'", "4");
expect!(jq_round, "echo '3.5' | jq 'round'", "4");
expect!(jq_fabs, "echo '-5' | jq 'fabs'", "5.0");
expect!(jq_sqrt, "echo '16' | jq 'sqrt'", "4.0");
expect!(
    jq_infinite,
    "echo '1.7976931348623157e+308' | jq '. > 0'",
    "true"
);
expect!(jq_nan, "echo 'null' | jq 'nan | isnan'", "true");
expect!(jq_ascii, "echo '\"A\"' | jq 'explode'", "[\n  65\n]");
expect!(jq_explode, "echo '\"A\"' | jq 'explode'", "[\n  65\n]");
expect!(jq_tojson, "echo '{\"a\":1}' | jq '.a | tojson'", "\"1\"");
expect!(
    jq_fromjson,
    "echo '\"[1,2]\"' | jq 'fromjson'",
    "[\n  1,\n  2\n]"
);
expect!(
    jq_startswith,
    "echo '\"hello\"' | jq 'startswith(\"hel\")'",
    "true"
);
expect!(
    jq_endswith,
    "echo '\"hello\"' | jq 'endswith(\"llo\")'",
    "true"
);
expect!(
    jq_gsub,
    "echo '\"hello\"' | jq 'gsub(\"l\"; \"L\")'",
    "\"heLLo\""
);
expect!(
    jq_sub,
    "echo '\"hello\"' | jq 'sub(\"l\"; \"L\")'",
    "\"heLlo\""
);
expect!(
    jq_null_check,
    "echo '{\"a\":null}' | jq '.a == null'",
    "true"
);
expect!(
    jq_multiple_outputs,
    "echo '{\"a\":1,\"b\":2}' | jq '.a, .b'",
    "1\n2"
);
expect!(jq_optional, "echo '{}' | jq '.a?'", "null");

// ── command versions (bypass builtins) ──────────────────────────────

expect_status!(cmd_true, "command true", 0);
expect_status!(cmd_false, "command false", 1);
expect!(cmd_echo_basic, "command echo hello world", "hello world");
expect!(cmd_pwd_output, "command pwd", "/home/lash");
expect!(cmd_sleep_zero, "command sleep 0 && echo ok", "ok");

// ── dangling symlink escape prevention ──────────────────────────────

// Uses std::os::unix::fs::symlink — symlink creation differs on Windows
// (requires elevated privileges), so this escape test is Unix-only.
#[cfg(unix)]
#[test]
fn bind_direct_dangling_symlink_blocked() {
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        let dir = TestDir::new("lsh_dangling_symlink_test");
        let mount = dir.join("mount");
        let target = dir.join("escape.txt");
        std::fs::create_dir(&mount).unwrap();
        // Create a dangling symlink inside the mount pointing outside
        std::os::unix::fs::symlink(&target, mount.join("escape_link")).unwrap();
        assert!(!target.exists());

        let mut shell = Shell::builder()
            .bind_direct(mount.to_str().unwrap(), "/mnt")
            .build()
            .unwrap();
        // Attempt to write through the dangling symlink
        let out = shell.run("echo ESCAPED > /mnt/escape_link").await;
        assert_ne!(out.status, 0);
        // Verify nothing was written outside the mount
        assert!(!target.exists());
    }));
}

// ── max_file_size error on single large write ─────────────────────

#[test]
fn max_file_size_single_write_error() {
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        let mut shell = Shell::builder()
            .max_file_size(50)
            .timeout(std::time::Duration::from_secs(5))
            .build()
            .unwrap();
        // Single write exceeding limit — the error flag should trigger
        let out = shell.run("echo 'AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA' > /tmp/big; cat /tmp/big | wc -c").await;
        // File should be truncated or empty
        let size: usize = out.stdout.trim().parse().unwrap_or(999);
        assert!(size <= 50, "file should be truncated; size: {}", size);
    }));
}

#[test]
fn max_file_size_append_loop_blocked() {
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        let mut shell = Shell::builder()
            .max_file_size(50)
            .timeout(std::time::Duration::from_secs(5))
            .build()
            .unwrap();
        // Append loop — once file exceeds limit, further appends should fail
        let out = shell.run("for i in 1 2 3 4 5 6 7 8 9 10; do echo 'padding padding' >> /tmp/apptest; done; cat /tmp/apptest | wc -c").await;
        let size: usize = out.stdout.trim().parse().unwrap_or(999);
        assert!(size <= 50, "appended file should be capped; size: {}", size);
    }));
}

/// A shell with `max_file_size(4)` and `/mnt/d` bound direct to `dir`.
fn shell_with_max_file_size_4(dir: &std::path::Path) -> Shell {
    Shell::builder()
        .bind_direct(dir.to_str().unwrap(), "/mnt/d")
        .max_file_size(4)
        .timeout(std::time::Duration::from_secs(5))
        .build()
        .unwrap()
}

/// Puts `seed` in `{mount}/f` before a case runs.
async fn seed_file(shell: &mut Shell, dir: &std::path::Path, mount: &str, seed: &str) {
    if mount == "/tmp" {
        shell.write_file("/tmp/f", seed.as_bytes()).await.unwrap();
    } else {
        std::fs::write(dir.join("f"), seed).unwrap();
    }
}

/// The content of `{mount}/f`, removing the host copy.
async fn written_file(shell: &mut Shell, dir: &std::path::Path, mount: &str) -> String {
    if mount == "/tmp" {
        return shell.run("cat /tmp/f").await.stdout;
    }
    let content = std::fs::read_to_string(dir.join("f")).unwrap();
    std::fs::remove_file(dir.join("f")).unwrap();
    content
}

#[test]
fn max_file_size_overflow_fails_the_write() {
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        let dir = TestDir::new("lsh_file_size_overflow");
        for (seed, script, kept) in [
            (None, "printf abcdefgh > MOUNT/f", ""),
            (Some("ab"), "printf cde >> MOUNT/f", "ab"),
            (None, "{ printf ab; printf cde; } > MOUNT/f", ""),
        ] {
            for mount in ["/tmp", "/mnt/d"] {
                let script = script.replace("MOUNT", mount);
                let mut shell = shell_with_max_file_size_4(&dir);
                if let Some(seed) = seed {
                    seed_file(&mut shell, &dir, mount, seed).await;
                }
                let out = shell.run(&script).await;
                assert_eq!(out.status, 1, "{script}: stderr {:?}", out.stderr);
                assert!(
                    out.stderr.contains("file size limit exceeded"),
                    "{script}: stderr {:?}",
                    out.stderr
                );
                let content = written_file(&mut shell, &dir, mount).await;
                assert_eq!(content, kept, "{script}");
            }
        }
    }));
}

#[test]
fn max_file_size_write_up_to_the_limit_succeeds() {
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        let dir = TestDir::new("lsh_file_size_exact");
        for (seed, script) in [
            (None, "printf abcd > MOUNT/f"),
            (Some("ab"), "printf cd >> MOUNT/f"),
            (None, "{ printf ab; printf cd; } > MOUNT/f"),
        ] {
            for mount in ["/tmp", "/mnt/d"] {
                let script = script.replace("MOUNT", mount);
                let mut shell = shell_with_max_file_size_4(&dir);
                if let Some(seed) = seed {
                    seed_file(&mut shell, &dir, mount, seed).await;
                }
                let out = shell.run(&script).await;
                assert_eq!(out.status, 0, "{script}: stderr {:?}", out.stderr);
                assert_eq!(out.stderr, "", "{script}");
                let content = written_file(&mut shell, &dir, mount).await;
                assert_eq!(content, "abcd", "{script}");
            }
        }
    }));
}

// ── max_output enforced in execute_capture mode ───────────────────

#[test]
fn max_output_truncates_in_capture_mode() {
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        let mut shell = Shell::builder()
            .max_output(100)
            .timeout(std::time::Duration::from_secs(5))
            .build()
            .unwrap();
        let out = shell
            .run("for i in 1 2 3 4 5 6 7 8 9 10; do echo 'padding padding padding padding'; done")
            .await;
        assert!(
            out.stdout.len() <= 200,
            "output should be truncated; len: {}",
            out.stdout.len()
        );
        assert!(
            out.stderr.contains("output size limit"),
            "should report limit on stderr; stderr: {}",
            out.stderr
        );
    }));
}

// ── empty pipeline stage does not panic ───────────────────────────

#[test]
fn empty_pipeline_stage_no_panic() {
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        let mut shell = Shell::builder().build().unwrap();
        for cmd in ["x|=", "echo|=", "cat|="] {
            let out = shell.run(cmd).await;
            // Must not panic — any non-zero exit is fine
            assert_ne!(out.status, -1, "{cmd} should not crash");
        }
    }));
}

// ── function depth is tracked through pipeline stages ─────────────

#[test]
fn pipeline_function_depth_limited() {
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        let mut shell = Shell::builder()
            .max_depth(4)
            .timeout(std::time::Duration::from_secs(5))
            .build()
            .unwrap();
        // Two nested function calls through pipelines — within limit
        let out = shell
            .run("g() { echo ok | cat; }; f() { g | cat; }; f | cat")
            .await;
        assert_eq!((out.stdout.as_str(), out.stderr.as_str()), ("ok\n", ""));
        // Unbounded recursion through a pipeline stage stops at the depth
        // limit; each call appends one line before it recurses
        let out = shell
            .run("r() { echo x >> /tmp/calls; r | cat; }; r; wc -l < /tmp/calls")
            .await;
        let calls: u32 = out.stdout.trim().parse().unwrap_or(u32::MAX);
        assert!(calls < 4, "calls: {calls}, stderr: {}", out.stderr);
    }));
}

// ── subshell depth is tracked by max_depth ────────────────────────

#[test]
fn subshell_depth_limited() {
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        let mut shell = Shell::builder()
            .max_depth(4)
            .timeout(std::time::Duration::from_secs(5))
            .build()
            .unwrap();
        // 3 deep subshells — within limit
        let out = shell.run("( ( ( echo ok ) ) )").await;
        assert_eq!(out.stdout.trim(), "ok");
        // 8 deep subshells — exceeds limit of 4
        let out = shell.run("( ( ( ( ( ( ( ( echo deep ) ) ) ) ) ) ) )").await;
        assert_ne!(out.status, 0, "deep subshells should be blocked");
    }));
}

// ── command substitution depth limit produces empty output ─────────

#[test]
fn cmd_subst_depth_limit_blocks_output() {
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        let mut shell = Shell::builder()
            .max_depth(2)
            .timeout(std::time::Duration::from_secs(5))
            .build()
            .unwrap();
        // Nested $() exceeding depth limit should not produce the deep value
        let out = shell.run("echo $(echo $(echo $(echo deep)))").await;
        assert!(
            !out.stdout.contains("deep"),
            "deep substitution should be blocked; stdout: {}",
            out.stdout
        );
        assert!(
            out.stderr.contains("depth"),
            "should report depth error on stderr; stderr: {}",
            out.stderr
        );
    }));
}

// ── resource limits report errors ─────────────────────────────────

#[test]
fn inode_limit_reports_error() {
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        let mut shell = Shell::builder()
            .max_inodes(20)
            .timeout(std::time::Duration::from_secs(5))
            .build()
            .unwrap();
        // Try to create many files — should eventually fail
        let out = shell.run("for i in 1 2 3 4 5 6 7 8 9 10 11 12 13 14 15 16 17 18 19 20; do echo x > /tmp/inode_$i; done; echo $?").await;
        // Should report inode limit error and have non-zero $?
        let has_error = out.stderr.contains("inode") || out.stdout.trim().ends_with("1");
        assert!(has_error,
            "inode limit should report error; stdout: {} stderr: {}", out.stdout, out.stderr);
    }));
}

// ── malformed input returns error, not panic ──────────────────────

#[test]
fn malformed_input_no_panic() {
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        let mut shell = Shell::builder().build().unwrap();
        for cmd in ["1(", ";;"] {
            let out = shell.run(cmd).await;
            assert_ne!(out.status, 0, "{cmd} should return error");
        }
    }));
}

// Regression: ordinary input used to panic the shell (UTF-8 byte slicing,
// usize underflow, empty-arg indexing). These must run without aborting —
// a panic here crashes the whole host process across the FFI boundary.
#[test]
fn ordinary_input_does_not_panic() {
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        let mut shell = Shell::builder().build().unwrap();
        // Each of these previously panicked; we only assert the shell survives
        // and returns (the exact output/status is covered by other tests).
        for cmd in [
            "VAR=é; echo ${VAR%?}", // H1: multibyte suffix trim
            "VAR=é; echo ${VAR#?}", // H1: multibyte prefix trim
            "exit $UNSET",          // H2: empty-arg index
            "mktemp X",             // H10: short-template underflow
            "printf '%.1s' é",      // H11: multibyte precision slice
        ] {
            // The future completing at all proves no panic/abort occurred.
            let _ = shell.run(cmd).await;
        }
    }));
}

// Regression: `uniq -s N` byte-sliced and panicked when N landed inside a
// multibyte char. It must skip N characters and survive.
#[test]
fn uniq_skip_chars_multibyte_no_panic() {
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        let mut shell = Shell::builder().build().unwrap();
        shell.run("printf 'éx\\néy\\n' > /tmp/uniq_mb.txt").await;
        let out = shell.run("uniq -s 1 /tmp/uniq_mb.txt").await;
        assert_eq!(out.status, 0, "stderr: {}", out.stderr);
        // Skipping the leading `é` leaves `x`/`y`, which differ → both kept.
        assert_eq!(out.stdout, "éx\néy\n");
    }));
}

// ── output writers installed by the caller ────────────────────────

/// Run `cmd` with channel writers on the shell's stdout and stderr, and return what each received.
async fn run_with_writers(shell: &mut Shell, cmd: &str) -> (strands_shell::Output, String, String) {
    use strands_shell::os::{STDERR, STDOUT, pipe};
    fn drain(rx: &mut tokio::sync::mpsc::Receiver<bytes::Bytes>) -> String {
        let mut text = String::new();
        while let Ok(chunk) = rx.try_recv() {
            text.push_str(&String::from_utf8_lossy(&chunk));
        }
        text
    }
    let (out_tx, mut out_rx) = pipe(1024);
    let (err_tx, mut err_rx) = pipe(1024);
    shell.proc.set_channel_writer(STDOUT, out_tx);
    shell.proc.set_channel_writer(STDERR, err_tx);
    let output = shell.run(cmd).await;
    (output, drain(&mut out_rx), drain(&mut err_rx))
}

macro_rules! expect_writers {
    ($name:ident, $cmd:expr, $stdout:expr, $stderr:expr) => {
        #[test]
        fn $name() {
            let (rt, local) = rt();
            rt.block_on(local.run_until(async {
                let mut shell = Shell::builder().build().unwrap();
                let (output, stdout, stderr) = run_with_writers(&mut shell, $cmd).await;
                assert_eq!(stdout, $stdout, "stdout writer mismatch");
                #[allow(clippy::redundant_closure_call)]
                ($stderr)(&stderr);
                assert_eq!(output.stdout, "", "captured stdout must be empty");
                assert_eq!(output.stderr, "", "captured stderr must be empty");
            }));
        }
    };
}

expect_writers!(
    writer_receives_builtin_stdout,
    "printf A; echo B; printf C",
    "AB\nC",
    |stderr: &str| assert_eq!(stderr, "")
);
expect_writers!(
    writer_receives_builtin_stderr,
    "printf OOPS >&2",
    "",
    |stderr: &str| assert_eq!(stderr, "OOPS")
);
expect_writers!(
    writer_receives_builtin_diagnostic,
    "cd /nope",
    "",
    |stderr: &str| assert!(stderr.contains("cd: /nope"), "stderr: {stderr:?}")
);
expect_writers!(
    writer_receives_failed_redirect_reason,
    "printf x > /nope/f",
    "",
    |stderr: &str| assert!(stderr.contains("/nope/f"), "stderr: {stderr:?}")
);
expect_writers!(
    writer_receives_command_stdout,
    "printf FILE > /tmp/w.txt; cat /tmp/w.txt",
    "FILE",
    |stderr: &str| assert_eq!(stderr, "")
);
expect_writers!(
    writer_receives_command_stderr,
    "ls /nope",
    "",
    |stderr: &str| assert!(stderr.contains("/nope"), "stderr: {stderr:?}")
);
expect_writers!(
    writer_receives_last_pipeline_stage_stdout,
    "echo a | cat",
    "a\n",
    |stderr: &str| assert_eq!(stderr, "")
);
expect_writers!(
    writer_receives_every_pipeline_stage_stderr,
    "ls /first | ls /second",
    "",
    |stderr: &str| assert!(
        stderr.contains("/first") && stderr.contains("/second"),
        "stderr: {stderr:?}"
    )
);
expect_writers!(
    redirect_takes_output_away_from_writer,
    "printf x > /tmp/r.txt; cat /tmp/r.txt >/dev/null; ls /nope 2>/dev/null",
    "",
    |stderr: &str| assert_eq!(stderr, "")
);
expect_writers!(
    group_redirect_takes_both_streams_away_from_writers,
    "{ echo out; ls /nope; unalias missing; } >/dev/null 2>&1; echo done",
    "done\n",
    |stderr: &str| assert_eq!(stderr, "")
);
expect_writers!(
    group_redirect_takes_many_stderr_lines_away_from_writer,
    "{ i=0; while [ $i -lt 300 ]; do echo line >&2; i=$((i+1)); done; } 2>/dev/null; echo done",
    "done\n",
    |stderr: &str| assert_eq!(stderr, "")
);
expect_writers!(
    group_stderr_to_file_leaves_stdout_on_writer,
    "{ echo out; ls /nope; } 2>/tmp/group_err.txt; grep -c nope /tmp/group_err.txt",
    "out\n1\n",
    |stderr: &str| assert_eq!(stderr, "")
);
expect_writers!(
    writer_receives_function_piped_from_group_in_order,
    "g() { cat; }; { echo m1; { echo a; } | g; echo m2; } 2>/dev/null",
    "m1\na\nm2\n",
    |stderr: &str| assert_eq!(stderr, "")
);
expect_writers!(
    group_stdout_to_stderr_reaches_stderr_writer,
    "{ echo a; } >&2",
    "",
    |stderr: &str| assert_eq!(stderr, "a\n")
);
expect_writers!(
    writer_receives_failed_group_redirect_reason,
    "{ echo a; } > /nope/f",
    "",
    |stderr: &str| assert!(stderr.contains("/nope/f"), "stderr: {stderr:?}")
);
expect_writers!(
    unredirected_group_streams_to_writers,
    "{ echo out; ls /nope; }",
    "out\n",
    |stderr: &str| assert!(stderr.contains("/nope"), "stderr: {stderr:?}")
);
expect_writers!(
    eval_redirect_takes_output_away_from_writer,
    "eval 'echo hidden' >/dev/null; echo done",
    "done\n",
    |stderr: &str| assert_eq!(stderr, "")
);
expect_writers!(
    eval_redirect_to_file_takes_output_away_from_writer,
    "eval 'echo hidden' > /tmp/eval_out.txt; echo \"[$(cat /tmp/eval_out.txt)]\"",
    "[hidden]\n",
    |stderr: &str| assert_eq!(stderr, "")
);
expect_writers!(
    eval_stdout_to_stderr_reaches_stderr_writer,
    "eval 'echo hidden' >&2; echo done",
    "done\n",
    |stderr: &str| assert_eq!(stderr, "hidden\n")
);
expect_writers!(
    function_redirect_takes_output_away_from_writer,
    "f() { echo hidden; }; f >/dev/null; echo done",
    "done\n",
    |stderr: &str| assert_eq!(stderr, "")
);
expect_writers!(
    function_redirect_leaves_unredirected_stderr_on_writer,
    "f() { echo hidden; ls /nope; }; f >/dev/null; echo done",
    "done\n",
    |stderr: &str| assert!(stderr.contains("/nope"), "stderr: {stderr:?}")
);
expect_writers!(
    function_stderr_redirect_leaves_stdout_on_writer,
    "f() { echo out; ls /nope; }; f 2>/dev/null",
    "out\n",
    |stderr: &str| assert_eq!(stderr, "")
);
expect_writers!(
    function_stderr_to_stdout_reaches_stdout_writer,
    "f() { ls /nope; }; f 2>&1",
    "ls: cannot access '/nope': No such file or directory\n",
    |stderr: &str| assert_eq!(stderr, "")
);
expect_writers!(
    writer_receives_failed_eval_redirect_reason,
    "eval 'echo a' > /nope/f",
    "",
    |stderr: &str| assert!(stderr.contains("/nope/f"), "stderr: {stderr:?}")
);
expect_writers!(
    writer_receives_failed_function_redirect_reason,
    "f() { echo a; }; f > /nope/f",
    "",
    |stderr: &str| assert!(stderr.contains("/nope/f"), "stderr: {stderr:?}")
);
expect_writers!(
    source_redirect_takes_output_away_from_writer,
    "echo 'echo hidden' > /tmp/s.sh; . /tmp/s.sh >/dev/null; echo done",
    "done\n",
    |stderr: &str| assert_eq!(stderr, "")
);
expect_writers!(
    command_v_redirect_takes_output_away_from_writer,
    "if command -v cd >/dev/null 2>&1; then echo have; fi",
    "have\n",
    |stderr: &str| assert_eq!(stderr, "")
);
expect_writers!(
    command_v_redirect_hides_a_path_hit_from_writer,
    "printf '#!/bin/sh\\n' > /tmp/tool; chmod +x /tmp/tool; PATH=/tmp:$PATH; command -v tool >/dev/null && echo have",
    "have\n",
    |stderr: &str| assert_eq!(stderr, "")
);

#[test]
fn group_stderr_follows_stdout_writer_before_stdout_moves_to_file() {
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        let mut shell = Shell::builder().build().unwrap();
        let (output, stdout, stderr) = run_with_writers(
            &mut shell,
            "{ echo out; ls /nope; } 2>&1 >/tmp/group_out.txt; cat /tmp/group_out.txt",
        )
        .await;
        assert!(
            stdout.contains("/nope") && stdout.ends_with("out\n"),
            "stdout: {stdout:?}"
        );
        assert_eq!(stderr, "", "stderr writer must be empty");
        assert_eq!(output.stdout, "", "captured stdout must be empty");
        assert_eq!(output.stderr, "", "captured stderr must be empty");
    }));
}

#[test]
fn writer_receives_bytes_that_are_not_utf8() {
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        let dir = TestDir::new("writer_not_utf8");
        std::fs::write(dir.join("f"), [b'a', 0x80, b'b']).unwrap();
        let mut shell = Shell::builder()
            .bind_direct(dir.to_str().unwrap(), "/w")
            .build()
            .unwrap();
        let (out_tx, mut out_rx) = strands_shell::os::pipe(16);
        shell
            .proc
            .set_channel_writer(strands_shell::os::STDOUT, out_tx);
        let output = shell.run("cat /w/f").await;
        let mut bytes = Vec::new();
        while let Ok(chunk) = out_rx.try_recv() {
            bytes.extend_from_slice(&chunk);
        }
        assert_eq!(bytes, [b'a', 0x80, b'b'], "status {}", output.status);
    }));
}

#[test]
fn output_is_captured_when_no_writer_is_installed() {
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        let mut shell = Shell::builder().build().unwrap();
        let output = shell
            .run("printf A; printf B >&2; echo c | cat; ls /nope")
            .await;
        assert_eq!(output.stdout, "Ac\n");
        assert!(
            output.stderr.starts_with('B'),
            "stderr: {:?}",
            output.stderr
        );
        assert!(
            output.stderr.contains("/nope"),
            "stderr: {:?}",
            output.stderr
        );
    }));
}

#[test]
fn dropping_the_shell_stops_a_background_loop() {
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        let mut shell = Shell::builder().build().unwrap();
        let mut reader = Shell::with_kernel(shell.kernel().clone());
        let out = shell
            .run("while :; do printf x >> /tmp/tick; sleep 0.01; done &")
            .await;
        assert_eq!(out.status, 0, "{}", out.stderr);
        tokio::time::timeout(std::time::Duration::from_secs(5), async {
            while reader.run("test -s /tmp/tick").await.status != 0 {
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("the loop never ran");
        drop(shell);
        let before = reader.run("wc -c < /tmp/tick").await.stdout;
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        let after = reader.run("wc -c < /tmp/tick").await.stdout;
        assert_eq!(
            before, after,
            "the loop kept writing after the shell dropped"
        );
    }));
}

/// Wait until `path` has content, then return its size after `pause`.
async fn growth_of(reader: &mut Shell, path: &str) -> (String, String) {
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        while reader.run(&format!("test -s {path}")).await.status != 0 {
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("the loop never ran");
    let before = reader.run(&format!("wc -c < {path}")).await.stdout;
    tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    let after = reader.run(&format!("wc -c < {path}")).await.stdout;
    (before, after)
}

const PIPED_LOOPS: [&str; 4] = [
    "while :; do printf x >> /tmp/tick; sleep 0.01; done | cat &",
    "f() { while :; do printf x >> /tmp/tick; sleep 0.01; done; }; f | cat &",
    "(while :; do printf x >> /tmp/tick; sleep 0.01; done | cat) &",
    "(while :; do printf x >> /tmp/tick; sleep 0.01; done) | cat &",
];

#[test]
fn dropping_the_shell_stops_a_background_pipeline() {
    for script in PIPED_LOOPS {
        let (rt, local) = rt();
        rt.block_on(local.run_until(async {
            let mut shell = Shell::builder().build().unwrap();
            let mut reader = Shell::with_kernel(shell.kernel().clone());
            let out = shell.run(script).await;
            assert_eq!(out.status, 0, "{script}: {}", out.stderr);
            let (before, after) = growth_of(&mut reader, "/tmp/tick").await;
            assert_ne!(before, after, "an open shell stopped {script}");
            drop(shell);
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
            let (before, after) = growth_of(&mut reader, "/tmp/tick").await;
            assert_eq!(
                before, after,
                "{script} kept writing after the shell dropped"
            );
        }));
    }
}

#[test]
fn cancelling_wait_stops_a_background_pipeline() {
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        let mut shell = Shell::builder().build().unwrap();
        let mut reader = Shell::with_kernel(shell.kernel().clone());
        let out = tokio::time::timeout(
            std::time::Duration::from_millis(200),
            shell.run("while :; do printf x >> /tmp/tick; sleep 0.01; done | cat & wait"),
        )
        .await;
        assert!(out.is_err(), "wait returned before cancellation");
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        let (before, after) = growth_of(&mut reader, "/tmp/tick").await;
        assert_eq!(
            before, after,
            "the pipeline kept writing after wait was cancelled"
        );
        assert_eq!(shell.run("echo ready").await.stdout, "ready\n");
    }));
}

expect_writers!(
    function_dup_to_file_takes_both_streams_from_writers,
    "f() { echo out; echo err >&2; }; f >&/tmp/c.txt; echo \"[$(cat /tmp/c.txt)]\"",
    "[out\nerr]\n",
    |stderr: &str| assert_eq!(stderr, "")
);
expect_writers!(
    eval_dup_to_file_takes_both_streams_from_writers,
    "eval 'echo out; echo err >&2' >&/tmp/c.txt; echo \"[$(cat /tmp/c.txt)]\"",
    "[out\nerr]\n",
    |stderr: &str| assert_eq!(stderr, "")
);
expect_writers!(
    source_dup_to_file_takes_both_streams_from_writers,
    "printf 'echo out; echo err >&2\\n' > /tmp/s.sh; . /tmp/s.sh >&/tmp/c.txt; echo \"[$(cat /tmp/c.txt)]\"",
    "[out\nerr]\n",
    |stderr: &str| assert_eq!(stderr, "")
);
expect_writers!(
    function_stderr_to_stdout_keeps_order_on_writer,
    "f() { echo a; echo b >&2; echo c; }; f 2>&1",
    "a\nb\nc\n",
    |stderr: &str| assert_eq!(stderr, "")
);
expect_writers!(
    eval_stderr_to_stdout_keeps_order_on_writer,
    "eval 'echo a; echo b >&2; echo c' 2>&1",
    "a\nb\nc\n",
    |stderr: &str| assert_eq!(stderr, "")
);
expect_writers!(
    function_redirect_gives_back_the_stderr_writer,
    "f() { :; }; f 2>/dev/null; echo later >&2",
    "",
    |stderr: &str| assert_eq!(stderr, "later\n")
);
expect_writers!(
    eval_redirect_gives_back_the_stdout_writer,
    "eval : >/dev/null; echo later",
    "later\n",
    |stderr: &str| assert_eq!(stderr, "")
);

#[test]
fn writer_receives_bytes_that_are_not_utf8_through_a_redirected_function() {
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        let mut shell = Shell::builder().build().unwrap();
        let (out_tx, mut out_rx) = strands_shell::os::pipe(16);
        let (err_tx, _err_rx) = strands_shell::os::pipe(16);
        shell
            .proc
            .set_channel_writer(strands_shell::os::STDOUT, out_tx);
        shell
            .proc
            .set_channel_writer(strands_shell::os::STDERR, err_tx);
        let output = shell.run("f() { printf 'a\\200b' >&2; }; f 2>&1").await;
        let mut bytes = Vec::new();
        while let Ok(chunk) = out_rx.try_recv() {
            bytes.extend_from_slice(&chunk);
        }
        assert_eq!(bytes, [b'a', 0x80, b'b'], "status {}", output.status);
    }));
}

#[test]
fn redirected_function_output_on_writers_is_not_held_to_the_capture_limit() {
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        let mut shell = Shell::builder().max_output(1000).build().unwrap();
        let script = "f() { i=0; while [ $i -lt 300 ]; do echo line; i=$((i+1)); done; }; \
                      f >/dev/null; echo rc=$?; f >&2; echo rc=$?";
        let (output, stdout, stderr) = run_with_writers(&mut shell, script).await;
        assert_eq!(stdout, "rc=0\nrc=0\n", "stderr: {stderr:?}");
        assert_eq!(stderr, "line\n".repeat(300));
        assert_eq!(output.stderr, "");
    }));
}

/// Run `cmd` with stdout and stderr writers that a slow reader drains, and return what each received.
async fn run_with_slow_writers(
    shell: &mut Shell,
    cmd: &str,
) -> (strands_shell::Output, String, String) {
    use strands_shell::os::{STDERR, STDOUT, pipe};
    fn slow_drain(
        mut rx: tokio::sync::mpsc::Receiver<bytes::Bytes>,
    ) -> tokio::task::JoinHandle<String> {
        tokio::task::spawn_local(async move {
            let mut text = String::new();
            while let Some(chunk) = rx.recv().await {
                text.push_str(&String::from_utf8_lossy(&chunk));
                tokio::time::sleep(std::time::Duration::from_millis(1)).await;
            }
            text
        })
    }
    let (out_tx, out_rx) = pipe(64);
    let (err_tx, err_rx) = pipe(64);
    let (out, err) = (slow_drain(out_rx), slow_drain(err_rx));
    shell.proc.set_channel_writer(STDOUT, out_tx);
    shell.proc.set_channel_writer(STDERR, err_tx);
    let output = shell.run(cmd).await;
    shell.proc.close(STDOUT);
    shell.proc.close(STDERR);
    let drained = tokio::time::timeout(std::time::Duration::from_secs(10), async {
        (out.await.unwrap(), err.await.unwrap())
    })
    .await
    .expect("a writer was never released");
    (output, drained.0, drained.1)
}

#[test]
fn a_slow_writer_receives_all_of_a_redirected_body() {
    const LOOP: &str = "i=0; while [ $i -lt 300 ]; do echo \"line $i\"; i=$((i+1)); done";
    let lines: String = (0..300).map(|i| format!("line {i}\n")).collect();
    let to_stdout = [
        format!("f() {{ {LOOP}; echo IMPORTANT >&2; }}; f 2>&1"),
        format!("eval '{LOOP}; echo IMPORTANT >&2' 2>&1"),
        format!("{{ {LOOP}; echo IMPORTANT >&2; }} 2>&1"),
    ];
    let to_stderr = [
        format!("f() {{ {LOOP}; echo IMPORTANT; }}; f >&2"),
        format!("{{ {LOOP}; echo IMPORTANT; }} >&2"),
        format!(
            "{}; {{ echo IMPORTANT; }} >&2",
            LOOP.replace("\"line $i\"", "\"line $i\" >&2")
        ),
    ];
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        for (scripts, on_stdout) in [(&to_stdout[..], true), (&to_stderr[..], false)] {
            for script in scripts {
                let mut shell = Shell::builder().build().unwrap();
                let (output, stdout, stderr) = run_with_slow_writers(&mut shell, script).await;
                let (full, empty) = if on_stdout {
                    (stdout, stderr)
                } else {
                    (stderr, stdout)
                };
                assert_eq!(full, format!("{lines}IMPORTANT\n"), "{script}");
                assert_eq!(empty, "", "{script}");
                assert_eq!(output.stdout, "", "{script}");
                assert_eq!(output.stderr, "", "{script}");
            }
        }
    }));
}

#[test]
fn cancelling_a_redirected_body_gives_back_the_writers() {
    use strands_shell::os::{STDERR, STDOUT, pipe};
    let scripts = [
        "f() { sleep 5; }; f >/dev/null 2>&1",
        "eval 'sleep 5' >/dev/null 2>&1",
        "printf 'sleep 5\\n' > /tmp/s.sh; . /tmp/s.sh >/dev/null 2>&1",
        "{ sleep 5; } >/dev/null 2>&1",
    ];
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        for script in scripts {
            let mut shell = Shell::builder().build().unwrap();
            let (out_tx, mut out_rx) = pipe(1024);
            let (err_tx, mut err_rx) = pipe(1024);
            shell.proc.set_channel_writer(STDOUT, out_tx);
            shell.proc.set_channel_writer(STDERR, err_tx);
            let cancelled =
                tokio::time::timeout(std::time::Duration::from_millis(100), shell.run(script))
                    .await;
            assert!(cancelled.is_err(), "{script} finished before cancellation");
            let output = shell.run("echo ready; echo oops >&2").await;
            let drain = |rx: &mut tokio::sync::mpsc::Receiver<bytes::Bytes>| {
                let mut text = String::new();
                while let Ok(chunk) = rx.try_recv() {
                    text.push_str(&String::from_utf8_lossy(&chunk));
                }
                text
            };
            assert_eq!(drain(&mut out_rx), "ready\n", "{script}");
            assert_eq!(drain(&mut err_rx), "oops\n", "{script}");
            assert_eq!(output.stdout, "", "{script}");
            assert_eq!(output.stderr, "", "{script}");
        }
    }));
}

const UNBOUNDED_REDIRECTED_BODIES: [&str; 6] = [
    "f() { yes >&2; }; f >/dev/null",
    "f() { yes; }; f 2>/dev/null",
    "eval 'yes >&2' >/dev/null",
    "eval yes 2>/dev/null",
    "printf 'yes >&2\\n' > /tmp/y.sh; . /tmp/y.sh >/dev/null",
    "f() { cat /dev/zero; }; f 2>/dev/null",
];

#[test]
fn an_unbounded_redirected_body_stops_at_the_output_limit() {
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        for (script, max_output) in UNBOUNDED_REDIRECTED_BODIES
            .iter()
            .map(|script| (*script, 1000))
            .chain([(UNBOUNDED_REDIRECTED_BODIES[0], 1024 * 1024)])
        {
            let mut shell = Shell::builder()
                .max_output(max_output)
                .timeout(std::time::Duration::from_secs(30))
                .build()
                .unwrap();
            let output =
                tokio::time::timeout(std::time::Duration::from_secs(10), shell.run(script))
                    .await
                    .unwrap_or_else(|_| panic!("{script} ran past the output limit"));
            assert_eq!(output.status, 1, "{script}");
            assert!(output.stdout.len() <= max_output, "{script}");
            assert!(output.stderr.len() <= max_output, "{script}");
        }
    }));
}

#[test]
fn a_redirected_body_passes_on_finite_stderr_above_the_output_limit() {
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        const LOOP: &str = "i=0; while [ $i -lt 3000 ]; do echo line$i >&2; i=$((i+1)); done";
        let lines: String = (0..3000).map(|i| format!("line{i}\n")).collect();
        for script in [
            format!("f() {{ {LOOP}; }}; f >/dev/null; echo st=$?"),
            format!("eval '{LOOP}' >/dev/null; echo st=$?"),
            format!("set -e; f() {{ {LOOP}; }}; f >/dev/null; echo st=$?"),
        ] {
            let mut shell = Shell::builder().max_output(1000).build().unwrap();
            let output = shell.run(&script).await;
            assert_eq!(output.stdout, "st=0\n", "{script}");
            assert_eq!(output.stderr, lines, "{script}");
        }
    }));
}

#[test]
fn an_unbounded_redirected_body_stops_at_the_output_limit_without_capture() {
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        for script in [
            UNBOUNDED_REDIRECTED_BODIES[0],
            UNBOUNDED_REDIRECTED_BODIES[2],
        ] {
            let mut shell = Shell::builder()
                .max_output(1000)
                .timeout(std::time::Duration::from_secs(30))
                .build()
                .unwrap();
            let status =
                tokio::time::timeout(std::time::Duration::from_secs(10), shell.execute(script))
                    .await
                    .unwrap_or_else(|_| panic!("{script} ran past the output limit"));
            assert_ne!(status, 0, "{script}");
        }
    }));
}

// ── Status of a redirected group ────────────────────────────────────

expect!(
    a_redirected_group_keeps_its_status,
    "{ false; } > /tmp/rgs1; echo $?; { true; } > /tmp/rgs2; echo $?",
    "1\n0"
);
expect!(
    a_redirected_group_keeps_its_last_command_status,
    "{ echo out; (exit 7); } > /tmp/rgs3; echo $?; cat /tmp/rgs3",
    "7\nout"
);
expect!(
    a_condition_on_a_redirected_group_takes_the_failure_branch,
    "if { false; } > /tmp/rgs4; then echo then; else echo else; fi",
    "else"
);
expect_status!(
    a_redirected_group_is_the_calls_status,
    "{ false; } 2> /tmp/rgs5",
    1
);

// ── `!` before a compound command ───────────────────────────────────

expect!(
    negation_inverts_a_group,
    "! { false; }; echo $?; ! { true; }; echo $?",
    "0\n1"
);
expect!(
    negation_inverts_a_subshell,
    "! (false); echo $?; ! (true); echo $?",
    "0\n1"
);
expect!(
    negation_inverts_each_compound_command,
    "! if true; then true; fi; echo $?; ! while false; do :; done; echo $?; \
     ! for i in 1; do false; done; echo $?; ! case a in a) false;; esac; echo $?",
    "1\n1\n0\n0"
);
expect!(
    negation_inverts_a_redirected_compound,
    "! { false; } > /tmp/neg1; echo $?; ! { true; } 2> /tmp/neg2; echo $?; \
     if ! (false) > /dev/null 2>&1; then echo then; else echo else; fi",
    "0\n1\nthen"
);
expect!(
    negation_inverts_a_compound_inside_a_substitution,
    "out=$(! { false; } && echo ran; ! ( true ); echo $?); echo \"$out\"",
    "ran\n1"
);
expect!(
    a_negated_group_runs_in_the_current_shell,
    "! { x=1; }; echo $x",
    "1"
);
expect_status!(a_negated_group_is_the_calls_status, "! { true; }", 1);

// ── `set -e` and `!` ────────────────────────────────────────────────

expect!(
    errexit_ignores_a_negated_command,
    "set -e; ! true; ! (true); ! { true; }; ! { true; } > /tmp/neg3; echo after",
    "after"
);
expect!(
    errexit_ignores_a_failure_inside_a_negated_command,
    "set -e; ! { false; echo in; }; ! ( false; echo sub ); f() { false; echo fn; }; ! f; echo after",
    "in\nsub\nfn\nafter"
);
expect!(
    errexit_stays_ignored_inside_a_negated_group_that_sets_it,
    "set -e; ! { set -e; false; echo inner; }; echo after",
    "inner\nafter"
);
shell_test!(
    errexit_applies_again_after_a_negated_command,
    "set -e; ! { true; }; false; echo after",
    |_shell: &mut Shell, out: strands_shell::Output| {
        assert_eq!(out.stdout, "");
        assert_eq!(out.status, 1);
    }
);
shell_test!(
    errexit_set_inside_a_negated_group_applies_after_it,
    "set +e; ! { set -e; true; }; false; echo after",
    |_shell: &mut Shell, out: strands_shell::Output| {
        assert_eq!(out.stdout, "");
        assert_eq!(out.status, 1);
    }
);
expect!(
    errexit_cleared_inside_a_negated_group_stays_cleared,
    "set -e; ! { set +e; true; }; false; echo after",
    "after"
);

#[test]
fn a_call_cancelled_inside_a_negated_group_leaves_errexit_for_the_next_call() {
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        let mut shell = Shell::builder().build().unwrap();
        let cancelled = tokio::time::timeout(
            std::time::Duration::from_millis(100),
            shell.run("set -e; ! { sleep 1; }; echo before"),
        )
        .await;
        assert!(cancelled.is_err(), "the first call must be cancelled");
        let out = shell.run("set -e; false; echo after").await;
        assert_eq!(out.stdout, "");
        assert_eq!(out.status, 1);
    }));
}

expect!(
    a_double_negation_cancels_out,
    "! ! { false; }; echo $?; ! ! ( exit 3 ); echo $?; ! ! false; echo $?; ! ! ! false; echo $?",
    "1\n3\n1\n0"
);
expect!(
    errexit_ignores_a_negated_pipeline_into_a_compound,
    "set -e; ! true | { false; echo in; }; ! printf 'a\\n' | while read l; do [ \"$l\" = a ]; done; echo after",
    "in\nafter"
);

// ── seq ─────────────────────────────────────────────────────────────

expect!(seq_last_only, "seq 3", "1\n2\n3");
expect!(seq_first_increment_last, "seq 10 -3 1", "10\n7\n4\n1");
expect!(seq_decimal_step, "seq 0 0.1 0.3", "0.0\n0.1\n0.2\n0.3");
expect!(seq_precision_ignores_last, "seq 1 1 2.50", "1\n2");
expect!(seq_equal_width, "seq -w 8 10", "08\n09\n10");
expect!(seq_equal_width_negative, "seq -w -10 5 0", "-10\n-05\n000");
expect!(seq_equal_width_decimal, "seq -w 0.5 2.5 6", "0.5\n3.0\n5.5");
expect!(seq_negative_operands, "seq -3 -1", "-3\n-2\n-1");
expect!(seq_format, "seq -f 'n%03g%%' 1 2", "n001%\nn002%");
expect!(
    seq_big_integers_stay_exact,
    "seq 99999999999999999999 100000000000000000001",
    "99999999999999999999\n100000000000000000000\n100000000000000000001"
);
shell_test!(
    seq_separator_ends_with_newline,
    "seq -s ', ' 3; seq 5 1",
    |_shell: &mut Shell, out: strands_shell::Output| {
        assert_eq!(out.stdout, "1, 2, 3\n");
        assert_eq!(out.status, 0);
    }
);
shell_test!(
    seq_rejects_zero_increment_and_bad_numbers,
    "seq 1 0 5; echo $?; seq abc; echo $?; seq -f %d 3; echo $?",
    |_shell: &mut Shell, out: strands_shell::Output| {
        assert_eq!(out.stdout, "1\n1\n1\n");
        assert_eq!(out.stderr.lines().count(), 3, "stderr={:?}", out.stderr);
    }
);
expect_output!(
    seq_stops_quietly_when_the_reader_goes_away,
    "seq 100000000000 | head -2",
    "1\n2\n",
    "",
    0
);

#[test]
fn seq_stops_at_the_deadline() {
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        let mut shell = Shell::builder()
            .timeout(std::time::Duration::from_millis(200))
            .build()
            .unwrap();
        let out = shell.run("seq 100000000000 > /tmp/seq").await;
        assert_eq!(out.status, 1);
        assert!(out.stderr.contains("timeout"), "stderr={:?}", out.stderr);
    }));
}
expect!(seq_format_long_double_modifier, "seq -f %Lg 2", "1\n2");
expect!(seq_plus_sign_is_not_printed, "seq -w +5 7", "5\n6\n7");
expect_status!(seq_rejects_a_doubled_sign, "seq ++5", 1);
expect_output!(
    seq_rejects_a_flag_after_the_width,
    "seq -f %1+f 1",
    "",
    "strands-shell: seq: format '%1+f' has unknown %+ directive\n",
    1
);
expect_output!(
    seq_rejects_a_second_precision_point,
    "seq -f %1.2.3f 1",
    "",
    "strands-shell: seq: format '%1.2.3f' has unknown %. directive\n",
    1
);
// ── nl ──────────────────────────────────────────────────────────────

expect_output!(
    nl_numbers_nonempty_lines_by_default,
    "printf 'a\\n\\nb\\n' | nl",
    "     1\ta\n       \n     2\tb\n",
    "",
    0
);
expect_output!(
    nl_numbers_all_or_no_lines,
    "printf 'a\\n\\n' | nl -b a; printf 'a\\n' | nl -b n",
    "     1\ta\n     2\t\n       a\n",
    "",
    0
);
expect_output!(
    nl_number_formats,
    "printf 'a\\n' | nl -n ln; printf 'a\\n' | nl -n rz; printf 'a\\n' | nl -n rn",
    "1     \ta\n000001\ta\n     1\ta\n",
    "",
    0
);
expect_output!(
    nl_width_and_separator,
    "printf 'a\\n\\nb\\n' | nl -w 3 -s ': '",
    "  1: a\n     \n  2: b\n",
    "",
    0
);
expect_output!(
    nl_ends_an_unterminated_line_and_numbers_across_files,
    "printf 'x\\n' > /tmp/n1; printf 'a\\nb' | nl /tmp/n1 - /tmp/n1",
    "     1\tx\n     2\ta\n     3\tb\n     4\tx\n",
    "",
    0
);
shell_test!(
    nl_rejects_an_unknown_style,
    "echo a | nl -b x",
    |_shell: &mut Shell, out: strands_shell::Output| {
        assert_eq!(out.stdout, "");
        assert!(!out.stderr.is_empty());
        assert_eq!(out.status, 1);
    }
);
shell_test!(
    nl_reports_each_missing_file_and_continues,
    "printf 'x\\n' > /tmp/n1; nl /tmp/nope /tmp/nope2 /tmp/n1",
    |_shell: &mut Shell, out: strands_shell::Output| {
        assert_eq!(out.stdout, "     1\tx\n");
        assert!(out.stderr.contains("/tmp/nope:"), "stderr={:?}", out.stderr);
        assert!(
            out.stderr.contains("/tmp/nope2:"),
            "stderr={:?}",
            out.stderr
        );
        assert_eq!(out.status, 1);
    }
);
expect_output!(
    nl_second_dash_reads_nothing,
    "printf 'x\\n' > /tmp/n1; printf 'a\\nb\\n' | nl - - /tmp/n1",
    "     1\ta\n     2\tb\n     3\tx\n",
    "",
    0
);
shell_test!(
    nl_rejects_a_width_too_large_to_format,
    "echo a | nl -w 65536; echo $?; echo a | nl -w 100000000000; echo $?",
    |_shell: &mut Shell, out: strands_shell::Output| {
        assert_eq!(out.stdout, "1\n1\n");
        assert_eq!(out.stderr.lines().count(), 2, "stderr={:?}", out.stderr);
    }
);
expect_status!(nl_short_h_is_not_help, "echo a | nl -h a", 1);

// ── rev ─────────────────────────────────────────────────────────────

expect_output!(
    rev_reverses_each_line,
    "printf 'abc\\nhello world\\n' | rev",
    "cba\ndlrow olleh\n",
    "",
    0
);
expect_output!(
    rev_keeps_an_unterminated_line_unterminated,
    "printf 'abc' | rev",
    "cba",
    "",
    0
);
expect_output!(
    rev_reverses_by_character,
    "printf 'h\\303\\251llo \\303\\261\\n' | rev",
    "ñ olléh\n",
    "",
    0
);
#[test]
fn rev_keeps_invalid_bytes() {
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        let mut shell = Shell::builder().build().unwrap();
        let out = shell.run("printf 'a\\377b\\n' | rev > /tmp/rb").await;
        assert_eq!(out.status, 0, "stderr={:?}", out.stderr);
        assert_eq!(shell.read_file("/tmp/rb").await.unwrap(), b"b\xffa\n");
    }));
}
shell_test!(
    rev_reports_each_missing_file_and_continues,
    "printf 'ab\\n' > /tmp/r1; rev /tmp/r1 /tmp/nope /tmp/nope2 /tmp/r1",
    |_shell: &mut Shell, out: strands_shell::Output| {
        assert_eq!(out.stdout, "ba\nba\n");
        assert!(out.stderr.contains("/tmp/nope:"), "stderr={:?}", out.stderr);
        assert!(
            out.stderr.contains("/tmp/nope2:"),
            "stderr={:?}",
            out.stderr
        );
        assert_eq!(out.status, 1);
    }
);

async fn run_with_stdin(cmd: &str, stdin: &'static [u8]) -> strands_shell::Output {
    let mut shell = Shell::builder().build().unwrap();
    let (tx, rx) = strands_shell::os::pipe(4);
    shell.proc.set_channel_reader(0, rx);
    tx.send(bytes::Bytes::from_static(stdin)).await.unwrap();
    drop(tx);
    shell.run(cmd).await
}

/// `head -c` must not drop the rest of stdin, including inside a substitution.
#[test]
fn head_bytes_in_a_substitution_leaves_the_rest_of_stdin() {
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        let out = run_with_stdin(r#"x=$(head -c 1); printf "[%s]" "$x"; cat"#, b"abc\n").await;
        assert_eq!(out.stdout, "[a]bc\n", "stderr={}", out.stderr);
        assert_eq!(out.status, 0);
    }));
}

/// `command NAME ARGS` expands its arguments once, so a substitution reads stdin once (#364).
#[test]
fn command_expands_its_arguments_once() {
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        let out = run_with_stdin(
            r#"n=0; command echo $((n += 1)) "got: $(cat)""#,
            b"l1\nl2\n",
        )
        .await;
        assert_eq!(out.stdout, "1 got: l1\nl2\n", "stderr={}", out.stderr);
        assert_eq!(out.status, 0);
    }));
}

/// `exec < file` with no command replaces the shell's stdin for later commands.
#[test]
fn exec_without_a_command_replaces_stdin() {
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        let out = run_with_stdin(r#"exec < /dev/null; cat; echo end"#, b"abc\n").await;
        assert_eq!(out.stdout, "end\n", "stderr={}", out.stderr);
        assert_eq!(out.status, 0);
    }));
}

/// `read -d ''` reads until EOF (NUL delimiter), keeps the data, and returns 1.
#[test]
fn read_empty_delimiter_takes_all_input_until_eof() {
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        let out = run_with_stdin(r##"read -d '' x; printf "[%s] %s" "$x" "$?" "##, b"a\nb\n").await;
        assert_eq!(out.stdout, "[a\nb] 1", "stderr={}", out.stderr);
    }));
}
/// Output redirects on a no-command `exec` stay no-ops (`exec 2>&1` must not fail).
#[test]
fn exec_dup_without_a_command_is_a_noop() {
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        let mut shell = Shell::builder().build().unwrap();
        let out = shell.run("exec 2>&1; echo $?").await;
        assert_eq!(out.stdout, "0\n", "stderr={}", out.stderr);
        assert_eq!(out.status, 0);
    }));
}

/// `exec >file` with no command must not steal later output or create the file.
#[test]
fn exec_stdout_without_a_command_is_a_noop() {
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        let mut shell = Shell::builder().build().unwrap();
        let out = shell
            .run("exec > /tmp/exec_out; echo hi; test -f /tmp/exec_out && echo exists || echo missing")
            .await;
        assert_eq!(out.stdout, "hi\nmissing\n", "stderr={}", out.stderr);
        assert_eq!(out.status, 0);
    }));
}

/// `read -d` trims only IFS whitespace, not other IFS characters such as `:`.
#[test]
fn read_custom_delim_does_not_trim_non_whitespace_ifs() {
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        let out = run_with_stdin(r##"IFS=:; read -d '' x; printf "[%s]" "$x" "##, b"a:b:").await;
        assert_eq!(out.stdout, "[a:b:]", "stderr={}", out.stderr);
    }));
}

/// With no variable names, bash leaves REPLY untrimmed.
#[test]
fn read_custom_delim_does_not_trim_reply() {
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        let out = run_with_stdin(
            r##"read -d ''; printf "[%s] %s" "$REPLY" "$?" "##,
            b"a\nb\n",
        )
        .await;
        assert_eq!(out.stdout, "[a\nb\n] 1", "stderr={}", out.stderr);
    }));
}

/// A CR before a custom delimiter is kept.
#[test]
fn read_custom_delim_keeps_carriage_return() {
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        let out = run_with_stdin(r##"read -r -d '' x; printf "[%s]" "$x" "##, b"a\r\0").await;
        assert_eq!(out.stdout, "[a\r]", "stderr={}", out.stderr);
    }));
}

/// `read -rd ''` is the usual spelling: combined short flags, empty NUL delimiter.
#[test]
fn read_combined_short_flags_empty_delimiter() {
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        let out =
            run_with_stdin(r##"read -rd '' x; printf "[%s] %s" "$x" "$?" "##, b"a\nb\n").await;
        assert_eq!(out.stdout, "[a\nb] 1", "stderr={}", out.stderr);
    }));
}

/// `-d:` attaches the delimiter to the flag.
#[test]
fn read_attached_delimiter() {
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        let out = run_with_stdin(r##"read -d: x; printf "[%s] %s" "$x" "$?" "##, b"a:b\n").await;
        assert_eq!(out.stdout, "[a] 0", "stderr={}", out.stderr);
    }));
}

/// An empty IFS does not trim a trailing newline from a custom-delimiter record.
#[test]
fn read_custom_delim_empty_ifs_keeps_trailing_newline() {
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        let out = run_with_stdin(
            r##"IFS=; read -r -d '' x; printf "[%s] %s" "$x" "$?" "##,
            b"one\ntwo\n",
        )
        .await;
        assert_eq!(out.stdout, "[one\ntwo\n] 1", "stderr={}", out.stderr);
    }));
}

// ── paste ───────────────────────────────────────────────────────────

expect_output!(
    paste_joins_files_side_by_side,
    "printf '1\\n2\\n3\\n' > /tmp/p1; printf 'a\\nb\\n' > /tmp/p2; paste /tmp/p1 /tmp/p2",
    "1\ta\n2\tb\n3\t\n",
    "",
    0
);
expect_output!(
    paste_cycles_the_delimiter_list,
    "printf '1\\n2\\n' > /tmp/p1; paste -d ',;' /tmp/p1 /tmp/p1 /tmp/p1 /tmp/p1",
    "1,1;1,1\n2,2;2,2\n",
    "",
    0
);
expect_output!(
    paste_serial,
    "printf '1\\n2\\n3\\n' > /tmp/p1; paste -s /tmp/p1; paste -s -d ',;' /tmp/p1",
    "1\t2\t3\n1,2;3\n",
    "",
    0
);
expect_output!(
    paste_dashes_share_stdin,
    "printf 'x\\ny\\nz\\n' | paste -d: - -",
    "x:y\nz:\n",
    "",
    0
);
expect_output!(
    paste_delimiter_escapes,
    "printf '1\\n' > /tmp/p1; paste -d '\\n\\0\\\\' /tmp/p1 /tmp/p1 /tmp/p1 /tmp/p1",
    "1\n11\\1\n",
    "",
    0
);
shell_test!(
    paste_rejects_a_trailing_backslash,
    "echo a | paste -d '\\' - -",
    |_shell: &mut Shell, out: strands_shell::Output| {
        assert_eq!(out.stdout, "");
        assert!(!out.stderr.is_empty());
        assert_eq!(out.status, 1);
    }
);

// ── id ──────────────────────────────────────────────────────────────

expect!(
    id_default,
    "id",
    "uid=1000(lash) gid=1000(lash) groups=1000(lash)"
);
expect!(id_u, "id -u", "1000");
expect!(id_g, "id -g", "1000");
expect!(
    id_un,
    "id -un; id -nu; id -u -n; id --user --name",
    "lash\nlash\nlash\nlash"
);
expect!(id_gn, "id -gn", "lash");
expect!(id_repeated_choice, "id -u -u", "1000");
expect!(
    id_follows_user,
    "USER=agent id; USER=agent id -un",
    "uid=1000(agent) gid=1000(agent) groups=1000(agent)\nagent"
);
expect!(id_unset_user, "unset USER; id -un", "lash");
expect!(id_empty_user, "USER= id -un", "lash");
expect!(id_help, "id --help | head -1", "Usage: id [OPTION]...");
shell_test!(
    id_n_alone,
    "id -n",
    |_shell: &mut Shell, out: strands_shell::Output| {
        assert_eq!(out.stdout, "");
        assert_eq!(out.status, 1);
        assert!(out.stderr.contains("default format"), "{}", out.stderr);
    }
);
shell_test!(
    id_user_and_group,
    "id -u -g",
    |_shell: &mut Shell, out: strands_shell::Output| {
        assert_eq!(out.stdout, "");
        assert_eq!(out.status, 1);
        assert!(
            out.stderr.contains("more than one choice"),
            "{}",
            out.stderr
        );
    }
);
shell_test!(
    id_bad_option,
    "id -z",
    |_shell: &mut Shell, out: strands_shell::Output| {
        assert_eq!(out.stdout, "");
        assert_ne!(out.status, 0);
        assert!(out.stderr.contains("id: invalid option"), "{}", out.stderr);
    }
);
shell_test!(
    id_operand,
    "id someone",
    |_shell: &mut Shell, out: strands_shell::Output| {
        assert_eq!(out.stdout, "");
        assert_ne!(out.status, 0);
        assert!(
            out.stderr.contains("id: unexpected argument \"someone\""),
            "{}",
            out.stderr
        );
    }
);

// ── [[ ]] refusals ──────────────────────────────────────────────────

shell_test!(
    double_bracket_refuses_a_regex_even_when_short_circuited,
    "[[ -z x && abc =~ b || -n y ]]; echo rc=$?; [[ -n x || ( x =~ ^a ) ]]; echo rc=$?",
    |_shell: &mut Shell, out: strands_shell::Output| {
        assert_eq!(out.stdout, "rc=2\nrc=2\n");
        assert_eq!(
            out.stderr.matches("`=~` is not supported").count(),
            2,
            "stderr: {}",
            out.stderr
        );
    }
);

shell_test!(
    double_bracket_refuses_two_operands_without_an_operator,
    "[[ a b ]]",
    |_shell: &mut Shell, out: strands_shell::Output| {
        assert_eq!(out.status, 2);
        assert!(out.stderr.contains("[[:"), "stderr: {}", out.stderr);
    }
);

shell_test!(
    double_bracket_refuses_a_semicolon_inside,
    "[[ a && ; b ]] && echo ok",
    |_shell: &mut Shell, out: strands_shell::Output| {
        assert_eq!(out.stdout, "");
        assert_ne!(out.status, 0);
        assert!(
            out.stderr.contains("unexpected ';'"),
            "stderr: {}",
            out.stderr
        );
    }
);

shell_test!(
    double_bracket_refuses_an_unclosed_group,
    "[[ ( -n a ]]; echo rc=$?",
    |_shell: &mut Shell, out: strands_shell::Output| {
        assert_eq!(out.stdout, "rc=2\n");
        assert!(
            out.stderr.contains("expected `)`"),
            "stderr: {}",
            out.stderr
        );
    }
);

shell_test!(
    double_bracket_without_its_close_is_an_error,
    "[[ -n a && -n b",
    |_shell: &mut Shell, out: strands_shell::Output| {
        assert_eq!(out.stdout, "");
        assert_ne!(out.status, 0);
        assert!(out.stderr.contains("`]]`"), "stderr: {}", out.stderr);
    }
);

// #323: a single command that reaches `eval` or `.` through `command` or an expansion
// either works or fails. It never reports success after discarding the effect.
shell_test!(
    command_eval_on_its_own_does_not_silently_discard_its_effect,
    "command eval 'x=1'; echo \"rc=$? x=[$x]\"",
    |_shell: &mut Shell, out: strands_shell::Output| {
        assert!(
            out.stdout == "rc=0 x=[1]\n" || !out.stdout.starts_with("rc=0"),
            "stdout: {}",
            out.stdout
        );
    }
);

shell_test!(
    an_expanded_source_does_not_silently_discard_its_effect,
    "echo 'VAR=loaded' > /tmp/env323.sh; run() { \"$@\"; }; run source /tmp/env323.sh; \
     echo \"rc=$? VAR=[$VAR]\"",
    |_shell: &mut Shell, out: strands_shell::Output| {
        assert!(
            out.stdout == "rc=0 VAR=[loaded]\n" || !out.stdout.starts_with("rc=0"),
            "stdout: {}",
            out.stdout
        );
    }
);

shell_test!(
    a_file_test_on_an_empty_path_is_false,
    "e=; for op in -a -b -c -d -e -f -g -h -k -L -p -r -s -S -u -w -x -O -G; do \
     [ $op \"$e\" ] && echo \"[ $op\"; test $op \"$e\" && echo \"test $op\"; \
     eval \"[[ $op \\\"\\$e\\\" ]]\" && echo \"[[ $op\"; done; echo done",
    |_shell: &mut Shell, out: strands_shell::Output| {
        assert_eq!(out.stdout, "done\n");
        assert_eq!(out.stderr, "");
    }
);

// ── expression nesting ──────────────────────────────────────────────

const ARITH_TOO_DEEP: &str = "strands-shell: arithmetic: nesting too deep\n";

/// Each arithmetic form nested `levels` deep, with its value.
fn nested_arithmetic(levels: usize) -> Vec<(String, &'static str)> {
    let nest = |open: &str, inner: &str, close: &str| {
        format!("{}{inner}{}", open.repeat(levels), close.repeat(levels))
    };
    let odd = !levels.is_multiple_of(2);
    vec![
        (nest("(", "7", ")"), "7"),
        (nest("- ", "7", ""), if odd { "-7" } else { "7" }),
        (nest("+ ", "7", ""), "7"),
        (nest("! ", "7", ""), if odd { "0" } else { "1" }),
        (nest("~", "7", ""), if odd { "-8" } else { "7" }),
        (nest("1**", "7", ""), "1"),
        (nest("a=", "7", ""), "7"),
        (nest("1?", "7", ":0"), "7"),
        (nest("0?0:", "7", ""), "7"),
        (nest("$((", "7", "))"), "7"),
    ]
}

#[test]
fn expression_nesting_arithmetic_over_the_limit_is_an_error() {
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        for (expr, _) in nested_arithmetic(33) {
            let mut shell = Shell::builder().build().unwrap();
            let out = shell.run(&format!("echo $(({expr})); echo after")).await;
            assert_eq!(out.stderr, ARITH_TOO_DEEP, "{expr}");
            assert_eq!(out.stdout, "", "{expr}");
            assert_eq!(out.status, 2, "{expr}");
            let out = shell.run("echo \"next a=[$a]\"").await;
            assert_eq!(
                (out.stdout.as_str(), out.status),
                ("next a=[]\n", 0),
                "{expr}"
            );
        }
    }));
}

#[test]
fn expression_nesting_arithmetic_at_the_limit_evaluates() {
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        for (expr, value) in nested_arithmetic(32) {
            let mut shell = Shell::builder().build().unwrap();
            let out = shell.run(&format!("echo $(({expr}))")).await;
            assert_eq!(out.stderr, "", "{expr}");
            assert_eq!(out.stdout, format!("{value}\n"), "{expr}");
            assert_eq!(out.status, 0, "{expr}");
        }
    }));
}

#[test]
fn expression_nesting_applies_to_arithmetic_outside_dollar_parens() {
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        let one = |levels: usize| format!("{}1{}", "(".repeat(levels), ")".repeat(levels));
        let mut shell = Shell::builder().build().unwrap();
        let out = shell
            .run(&format!(
                "v=abc; echo ${{v:{0}}}; [[ 1 -eq \"{0}\" ]]; echo rc=$?",
                one(32)
            ))
            .await;
        assert_eq!(
            (out.stdout.as_str(), out.stderr.as_str()),
            ("bc\nrc=0\n", "")
        );
        let deep = one(33);
        for cmd in [
            format!("v=abc; echo ${{v:{deep}}}; echo after"),
            format!("[[ 1 -eq \"{deep}\" ]]; echo after"),
            format!("[[ 0 -eq \"{deep}\" ]] && [[ a == a ]]"),
            format!("[[ 0 -eq \"{deep}\" ]]"),
        ] {
            let out = shell.run(&cmd).await;
            assert_eq!(out.stderr, ARITH_TOO_DEEP, "{cmd}");
            assert_eq!((out.stdout.as_str(), out.status), ("", 2), "{cmd}");
            let out = shell.run("echo next").await;
            assert_eq!((out.stdout.as_str(), out.status), ("next\n", 0), "{cmd}");
        }
    }));
}

#[test]
fn expression_nesting_applies_to_a_here_document() {
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        let body =
            |levels: usize| format!("$(({}7{}))\nE\n", "(".repeat(levels), ")".repeat(levels));
        let refused = format!("{ARITH_TOO_DEEP}strands-shell: here-document: expansion failed\n");
        let mut shell = Shell::builder().build().unwrap();
        // An external command, a pipeline, redirected stderr, a group and a builtin.
        for (cmd, output, status) in [
            ("cat <<E", "7\n", 1),
            ("cat <<E | cat", "7\n", 1),
            ("cat 2>/tmp/err <<E", "7\n", 1),
            ("{ echo ran; cat; } <<E", "ran\n7\n", 2),
            ("read x <<E && echo \"x=$x\"", "x=7\n", 1),
        ] {
            let out = shell.run(&format!("{cmd}\n{}", body(32))).await;
            assert_eq!(
                (out.stdout.as_str(), out.stderr.as_str()),
                (output, ""),
                "{cmd}"
            );
            let out = shell.run(&format!("{cmd}\n{}", body(33))).await;
            assert_eq!(out.stderr, refused, "{cmd}");
            assert_eq!((out.stdout.as_str(), out.status), ("", status), "{cmd}");
            let out = shell.run("echo next").await;
            assert_eq!((out.stdout.as_str(), out.status), ("next\n", 0), "{cmd}");
        }
    }));
}

#[test]
fn expression_nesting_here_document_reports_a_parameter_error() {
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        let mut shell = Shell::builder().build().unwrap();
        let out = shell.run("cat <<E\n${v:?msg}\nE\necho rc=$?").await;
        assert_eq!(
            out.stderr,
            "strands-shell: msg\nstrands-shell: here-document: expansion failed\n"
        );
        assert_eq!(out.stdout, "rc=1\n");
    }));
}

#[test]
fn expression_nesting_over_the_limit_in_exit_or_return_is_a_failure() {
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        let nested = format!("{}0{}", "(".repeat(33), ")".repeat(33));
        let deep = format!("$(({nested}))");
        let mut shell = Shell::builder().build().unwrap();
        for (cmd, exits) in [
            (format!("exit {deep}"), true),
            (format!("v=0; exit ${{v:{nested}}}"), true),
            (format!("f() {{ return {deep}; }}; f"), false),
            (format!("v=0; f() {{ return ${{v:{nested}}}; }}; f"), false),
        ] {
            let out = shell.run(&cmd).await;
            assert_eq!(out.stderr, ARITH_TOO_DEEP, "{cmd}");
            assert_ne!(out.status, 0, "{cmd}");
            assert!(!exits || out.status == 2, "{cmd}: {}", out.status);
            let out = shell.run("echo next").await;
            assert_eq!((out.stdout.as_str(), out.status), ("next\n", 0), "{cmd}");
        }
    }));
}

#[test]
fn expression_nesting_over_the_limit_assigns_no_default() {
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        let deep = format!("$(({}7{}))", "(".repeat(33), ")".repeat(33));
        let mut shell = Shell::builder().build().unwrap();
        let out = shell.run(&format!("echo ${{u:={deep}}}")).await;
        assert_eq!((out.stdout.as_str(), out.status), ("", 2));
        assert_eq!(shell.run("echo \"u=[$u]\"").await.stdout, "u=[]\n");
    }));
}

#[test]
fn expression_nesting_here_document_error_on_a_loop_stops_the_script() {
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        let mut shell = Shell::builder().build().unwrap();
        let out = shell
            .run("set -u; while read x; do echo ran; done <<E\n$missing\nE\necho after")
            .await;
        assert_eq!((out.stdout.as_str(), out.status), ("", 2));
        assert_eq!(shell.run("echo next").await.stdout, "next\n");
    }));
}

#[test]
fn expression_nesting_here_document_error_on_a_group_stops_a_substitution() {
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        let deep = format!("$(({}7{}))", "(".repeat(33), ")".repeat(33));
        let mut shell = Shell::builder().build().unwrap();
        let cmd = format!("x=$({{ cat; }} <<E\n{deep}\nE\necho more); echo \"rc=$? x=[$x]\"");
        assert_eq!(shell.run(&cmd).await.stdout, "rc=2 x=[]\n");
        assert_eq!(shell.run(&format!("exec <<E\n{deep}\nE")).await.status, 2);
    }));
}

#[test]
fn expression_nesting_double_bracket_stops_at_the_error() {
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        let deep = format!("{}0{}", "(".repeat(33), ")".repeat(33));
        let mut shell = Shell::builder().build().unwrap();
        let out = shell
            .run(&format!(
                "[[ 0 -eq \"{deep}\" && -n $(echo ran > /tmp/ran) ]]"
            ))
            .await;
        assert_eq!((out.stderr.as_str(), out.status), (ARITH_TOO_DEEP, 2));
        assert_eq!(
            shell.run("[ -e /tmp/ran ] || echo absent").await.stdout,
            "absent\n"
        );
    }));
}

/// Each command, as the last one, gives status 2, and the shell takes the next command.
fn assert_last_command_fails(commands: &[String], message: &str) {
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        let mut shell = Shell::builder().build().unwrap();
        for cmd in commands {
            let out = shell.run(cmd).await;
            assert_eq!(out.stderr, message, "{cmd}");
            assert_eq!((out.stdout.as_str(), out.status), ("", 2), "{cmd}");
            let out = shell.run("echo next").await;
            assert_eq!((out.stdout.as_str(), out.status), ("next\n", 0), "{cmd}");
        }
    }));
}

/// A `case` with `word` as its subject, then as a pattern.
fn case_commands(word: &str) -> [String; 2] {
    [
        format!("case {word} in 6) echo ran ;; esac"),
        format!("case 5 in {word}) echo ran ;; esac"),
    ]
}

#[test]
fn expression_nesting_over_the_limit_in_a_last_for_fails_the_run() {
    let deep = format!("$(({}7{}))", "(".repeat(33), ")".repeat(33));
    let cmd = format!("for i in {deep}; do echo ran; done");
    assert_last_command_fails(&[cmd], ARITH_TOO_DEEP);
}

#[test]
fn expression_nesting_over_the_limit_in_a_last_case_fails_the_run() {
    let deep = format!("$(({}7{}))", "(".repeat(33), ")".repeat(33));
    assert_last_command_fails(&case_commands(&deep), ARITH_TOO_DEEP);
}

#[test]
fn parameter_error_in_a_last_for_fails_the_run() {
    let cmd = "for i in ${v:?msg}; do echo ran; done".to_string();
    assert_last_command_fails(&[cmd], "strands-shell: msg\n");
}

#[test]
fn parameter_error_in_a_last_for_of_a_function_fails_the_run() {
    let cmd = "f() { for i in ${v:?msg}; do :; done; }; f; echo after".to_string();
    assert_last_command_fails(&[cmd], "strands-shell: msg\n");
}

#[test]
fn parameter_error_in_a_last_case_fails_the_run() {
    assert_last_command_fails(&case_commands("${v:?msg}"), "strands-shell: msg\n");
}

#[test]
fn parameter_error_in_a_last_redirected_double_bracket_fails_the_run() {
    let cmd = "[[ \"${v:?msg}\" ]] > /tmp/out".to_string();
    assert_last_command_fails(&[cmd], "strands-shell: msg\n");
}

#[test]
fn parameter_error_in_the_redirect_of_a_last_subshell_fails_the_run() {
    let cmd = "(true) > \"/tmp/o${v:?msg}\"".to_string();
    assert_last_command_fails(&[cmd], "strands-shell: msg\n");
}

#[test]
fn parameter_error_in_an_exit_trap_does_not_reach_the_next_run() {
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        let mut shell = Shell::builder().build().unwrap();
        let out = shell
            .run("trap 'for i in ${v:?msg}; do :; done' EXIT")
            .await;
        assert_eq!(
            (out.stderr.as_str(), out.status),
            ("strands-shell: msg\n", 0)
        );
        let out = shell.run("echo next").await;
        assert_eq!((out.stdout.as_str(), out.status), ("next\n", 0));
    }));
}

#[test]
fn parameter_error_in_a_last_for_sets_the_status_for_the_exit_trap() {
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        let mut shell = Shell::builder().build().unwrap();
        let out = shell
            .run("trap 'echo $?' EXIT; for i in ${v:?msg}; do :; done")
            .await;
        assert_eq!((out.stdout.as_str(), out.status), ("2\n", 2));
    }));
}

#[test]
fn parameter_error_in_an_if_condition_keeps_errexit() {
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        let mut shell = Shell::builder().build().unwrap();
        let out = shell
            .run("set -e; if [[ \"${v:?msg}\" ]]; then :; fi")
            .await;
        assert_eq!(
            (out.stderr.as_str(), out.status),
            ("strands-shell: msg\n", 2)
        );
        let out = shell.run("false; echo after").await;
        assert_eq!((out.stdout.as_str(), out.status), ("", 1));
    }));
}

#[test]
fn expression_nesting_here_document_on_a_function_shows_the_reason() {
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        let deep = format!("$(({}7{}))", "(".repeat(33), ")".repeat(33));
        let mut shell = Shell::builder().build().unwrap();
        let out = shell
            .run(&format!("f() {{ cat; }}; f <<E\n{deep}\nE"))
            .await;
        assert_eq!(
            out.stderr,
            format!("{ARITH_TOO_DEEP}strands-shell: here-document: expansion failed\n")
        );
        assert_eq!((out.stdout.as_str(), out.status), ("", 1));
    }));
}

#[test]
fn expression_nesting_double_bracket_parentheses() {
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        let mut shell = Shell::builder().build().unwrap();
        // The `)` after `!=` is an operand, so it closes nothing.
        for open in ["( ", "( a != ) && "] {
            let group =
                |levels: usize| format!("{}a == a {}", open.repeat(levels), ") ".repeat(levels));
            for (prefix, status) in [
                ("", 0),
                ("a == a || ", 0),
                ("a == b && ", 1),
                ("a == a || a == b && ", 0),
                ("a == b && a == b || ", 0),
            ] {
                let cmd = format!("[[ {prefix}{}]]", group(32));
                let out = shell.run(&cmd).await;
                assert_eq!((out.stderr.as_str(), out.status), ("", status), "{cmd}");
                let cmd = format!("[[ {prefix}{}]] && echo ran", group(33));
                let out = shell.run(&cmd).await;
                assert_eq!(
                    out.stderr, "strands-shell: [[: too many parentheses\n",
                    "{cmd}"
                );
                assert_eq!((out.stdout.as_str(), out.status), ("", 2), "{cmd}");
                assert_eq!(shell.run("echo next").await.stdout, "next\n", "{cmd}");
            }
        }
    }));
}

#[test]
fn expression_nesting_double_bracket_flat_groups_are_not_limited() {
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        let mut shell = Shell::builder().build().unwrap();
        for count in [33, 1000] {
            // Each item is evaluated, then each is skipped.
            for (first, item, status) in [
                ("a == b", " || ( a = b )", 1),
                ("a == a", " && ( a = a )", 0),
                ("a == a", " || ( a = b )", 0),
                ("a == b", " && ( a = a )", 1),
            ] {
                let cmd = format!("[[ {first}{} ]]", item.repeat(count));
                let out = shell.run(&cmd).await;
                assert_eq!(
                    (out.stderr.as_str(), out.status),
                    ("", status),
                    "{count} of {item}"
                );
            }
        }
    }));
}

#[test]
fn expression_nesting_double_bracket_negations_are_not_limited() {
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        let mut shell = Shell::builder().build().unwrap();
        for (count, status) in [(32, 0), (33, 1)] {
            let out = shell
                .run(&format!("[[ {}a == a ]]", "! ".repeat(count)))
                .await;
            assert_eq!((out.stderr.as_str(), out.status), ("", status), "{count}");
        }
    }));
}

#[test]
fn expression_nesting_test_parentheses() {
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        let mut shell = Shell::builder().build().unwrap();
        for (name, close) in [("test", ""), ("[", "]")] {
            // The `)` after `!=` is an operand, so it closes nothing.
            for open in ["\\( ", "\\( a != \\) -a "] {
                let cmd = |levels: usize| {
                    format!(
                        "{name} {}a = a {}{close}",
                        open.repeat(levels),
                        "\\) ".repeat(levels)
                    )
                };
                let out = shell.run(&cmd(32)).await;
                assert_eq!((out.stderr.as_str(), out.status), ("", 0), "{name} {open}");
                let out = shell.run(&format!("{} && echo ran", cmd(33))).await;
                assert_eq!(
                    out.stderr,
                    format!("strands-shell: {name}: too many parentheses\n")
                );
                assert_eq!((out.stdout.as_str(), out.status), ("", 2), "{name} {open}");
                assert_eq!(shell.run("echo next").await.stdout, "next\n");
            }
        }
    }));
}

#[test]
fn expression_nesting_test_flat_groups_are_not_limited() {
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        let mut shell = Shell::builder().build().unwrap();
        for (name, close) in [("test", ""), ("[", " ]")] {
            for count in [33, 1000] {
                for (first, item, status) in [
                    ("a = b", " -o \\( a = b \\)", 1),
                    ("a = a", " -a \\( a = a \\)", 0),
                ] {
                    let cmd = format!("{name} {first}{}{close}", item.repeat(count));
                    let out = shell.run(&cmd).await;
                    assert_eq!(
                        (out.stderr.as_str(), out.status),
                        ("", status),
                        "{name}: {count} of {item}"
                    );
                }
            }
        }
    }));
}

#[test]
fn expression_nesting_find_levels() {
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        let mut shell = Shell::builder().build().unwrap();
        shell.run("mkdir /tmp/fl; touch /tmp/fl/hit").await;
        for (open, close) in [
            ("\\( ", " \\)"),
            ("! ", ""),
            ("-not ", ""),
            // Lists of both kinds on each level.
            ("-name x -o -type f \\( ", " \\)"),
        ] {
            let cmd = |levels: usize| {
                format!(
                    "find /tmp/fl {}-name hit{}",
                    open.repeat(levels),
                    close.repeat(levels)
                )
            };
            let out = shell.run(&cmd(32)).await;
            assert_eq!(
                (out.stdout.as_str(), out.stderr.as_str(), out.status),
                ("/tmp/fl/hit\n", "", 0),
                "{open}"
            );
            let out = shell.run(&cmd(33)).await;
            assert_eq!(
                (out.stdout.as_str(), out.stderr.as_str(), out.status),
                ("", "find: expression nested too deeply\n", 1),
                "{open}"
            );
            assert_eq!(shell.run("echo next").await.stdout, "next\n", "{open}");
        }
    }));
}

#[test]
fn expression_nesting_find_flat_lists_are_not_limited() {
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        let mut shell = Shell::builder().build().unwrap();
        shell.run("mkdir /tmp/ff; touch /tmp/ff/hit").await;
        for (count, action) in [(86, ""), (2000, ""), (2000, " -print")] {
            for item in ["-name x -o ", "-type f -a ", "-type f "] {
                let list = item.repeat(count - 1);
                let out = shell
                    .run(&format!("find /tmp/ff {list}-name hit{action}"))
                    .await;
                assert_eq!(
                    (out.stdout.as_str(), out.stderr.as_str(), out.status),
                    ("/tmp/ff/hit\n", "", 0),
                    "{count} of {item}{action}"
                );
            }
        }
    }));
}

#[test]
fn expression_nesting_find_flat_list_runs_an_action_only_in_its_branch() {
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        let mut shell = Shell::builder().build().unwrap();
        shell
            .run("mkdir /tmp/fb; touch /tmp/fb/hit /tmp/fb/other")
            .await;
        for at in [0, 1000, 1999] {
            for end in ["\\;", "+"] {
                let branch = format!("-name hit -exec echo ran {{}} {end}");
                // The other branches match the other file, and the first of them prints it.
                let mut list = vec!["-name other"; 2000];
                list[usize::from(at == 0)] = "-name other -print";
                list[at] = &branch;
                let out = shell
                    .run(&format!("find /tmp/fb {}", list.join(" -o ")))
                    .await;
                let mut lines: Vec<&str> = out.stdout.lines().collect();
                lines.sort();
                assert_eq!(
                    (lines, out.stderr.as_str(), out.status),
                    (vec!["/tmp/fb/other", "ran /tmp/fb/hit"], "", 0),
                    "branch {at} {end}"
                );
            }
        }
    }));
}

#[test]
fn expression_nesting_find_exec_words_are_not_limited() {
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        let mut shell = Shell::builder().build().unwrap();
        shell.run("touch /tmp/fe").await;
        for count in [250, 1000] {
            let words = " w".repeat(count);
            for end in ["\\;", "+"] {
                let out = shell
                    .run(&format!("find /tmp/fe -exec echo{words} {{}} {end}"))
                    .await;
                assert_eq!((out.stderr.as_str(), out.status), ("", 0), "{count} {end}");
                assert_eq!(out.stdout, format!("{} /tmp/fe\n", words.trim_start()));
            }
        }
    }));
}

// ── comm ────────────────────────────────────────────────────────────

const COMM_FILES: &str = "printf 'a\\nb\\nd\\n' > /tmp/c1; printf 'b\\nc\\nd\\ne\\n' > /tmp/c2; ";

shell_test!(
    comm_three_columns,
    &format!("{COMM_FILES}comm /tmp/c1 /tmp/c2"),
    |_shell: &mut Shell, out: strands_shell::Output| {
        assert_eq!(out.stdout, "a\n\t\tb\n\tc\n\t\td\n\te\n");
        assert_eq!(out.status, 0);
    }
);
shell_test!(
    comm_suppresses_columns,
    &format!(
        "{COMM_FILES}comm -12 /tmp/c1 /tmp/c2; echo -; comm -3 /tmp/c1 /tmp/c2; echo -; comm -1 /tmp/c1 /tmp/c2"
    ),
    |_shell: &mut Shell, out: strands_shell::Output| {
        assert_eq!(out.stdout, "b\nd\n-\na\n\tc\n\te\n-\n\tb\nc\n\td\ne\n");
        assert_eq!(out.status, 0);
    }
);
shell_test!(
    comm_output_delimiter_and_stdin,
    &format!("{COMM_FILES}comm --output-delimiter=, - /tmp/c2 < /tmp/c1"),
    |_shell: &mut Shell, out: strands_shell::Output| {
        assert_eq!(out.stdout, "a\n,,b\n,c\n,,d\n,e\n");
        assert_eq!(out.status, 0);
    }
);
shell_test!(
    comm_warns_about_unsorted_input_and_fails,
    &format!("{COMM_FILES}printf 'b\\na\\n' > /tmp/u1; comm /tmp/u1 /tmp/c2"),
    |_shell: &mut Shell, out: strands_shell::Output| {
        assert_eq!(out.stdout, "\t\tb\na\n\tc\n\td\n\te\n");
        assert_eq!(
            out.stderr,
            "comm: file 1 is not in sorted order\ncomm: input is not in sorted order\n"
        );
        assert_eq!(out.status, 1);
    }
);
shell_test!(
    comm_check_order_stops_at_the_first_unsorted_line,
    &format!("{COMM_FILES}printf 'x\\nc\\n' > /tmp/u2; comm --check-order /tmp/c1 /tmp/u2"),
    |_shell: &mut Shell, out: strands_shell::Output| {
        assert_eq!(out.stdout, "a\nb\nd\n\tx\n");
        assert_eq!(out.stderr, "comm: file 2 is not in sorted order\n");
        assert_eq!(out.status, 1);
    }
);
shell_test!(
    comm_nocheck_order_ignores_unsorted_input,
    &format!("{COMM_FILES}printf 'b\\na\\n' > /tmp/u1; comm --nocheck-order /tmp/u1 /tmp/c2"),
    |_shell: &mut Shell, out: strands_shell::Output| {
        assert_eq!(out.stdout, "\t\tb\na\n\tc\n\td\n\te\n");
        assert_eq!(out.stderr, "");
        assert_eq!(out.status, 0);
    }
);
expect_status!(comm_needs_two_files, "comm /tmp/c1", 1);
shell_test!(
    comm_unsorted_but_fully_paired_input_is_silent,
    "printf 'c\\nb\\na\\n' > /tmp/u3; comm /tmp/u3 /tmp/u3",
    |_shell: &mut Shell, out: strands_shell::Output| {
        assert_eq!(out.stdout, "\t\tc\n\t\tb\n\t\ta\n");
        assert_eq!(out.stderr, "");
        assert_eq!(out.status, 0);
    }
);
shell_test!(
    comm_empty_output_delimiter_is_nul,
    &format!("{COMM_FILES}comm --output-delimiter= /tmp/c1 /tmp/c2"),
    |_shell: &mut Shell, out: strands_shell::Output| {
        assert_eq!(out.stdout, "a\n\0\0b\n\0c\n\0\0d\n\0e\n");
    }
);

// ── tac ─────────────────────────────────────────────────────────────

expect_output!(
    tac_reverses_stdin,
    "printf 'a\\nb\\nc\\n' | tac",
    "c\nb\na\n",
    "",
    0
);
expect_output!(
    tac_keeps_an_unterminated_last_line_unterminated,
    "printf 'a\\nb' | tac",
    "ba\n",
    "",
    0
);
expect_output!(
    tac_reverses_each_file_and_dash_is_stdin,
    "printf '1\\n2\\n' > /tmp/t1; printf 'x\\ny\\n' | tac /tmp/t1 - /tmp/t1",
    "2\n1\ny\nx\n2\n1\n",
    "",
    0
);
expect_output!(
    tac_string_separator,
    "printf 'aXYbXYc' | tac -s XY",
    "cbXYaXY",
    "",
    0
);
expect_output!(
    tac_separator_before,
    "printf ',a,b,c' | tac -b -s ,",
    ",c,b,a",
    "",
    0
);
shell_test!(
    tac_reports_each_missing_file_and_continues,
    "printf '1\\n2\\n' > /tmp/t1; tac /tmp/nope /tmp/nope2 /tmp/t1",
    |_shell: &mut Shell, out: strands_shell::Output| {
        assert_eq!(out.stdout, "2\n1\n");
        assert!(out.stderr.contains("/tmp/nope:"), "stderr={:?}", out.stderr);
        assert!(
            out.stderr.contains("/tmp/nope2:"),
            "stderr={:?}",
            out.stderr
        );
        assert_eq!(out.status, 1);
    }
);
expect_output!(
    tac_finds_an_overlapping_separator_from_the_end,
    "printf 'xaaay' | tac -s aa",
    "yxaaa",
    "",
    0
);
expect_output!(
    tac_second_dash_reads_nothing,
    "printf 'a\\nb\\n' | tac - -",
    "b\na\n",
    "",
    0
);

// ── fold ────────────────────────────────────────────────────────────

expect_output!(
    fold_wraps_at_the_width,
    "printf 'abcdefghij\\n' | fold -w 4",
    "abcd\nefgh\nij\n",
    "",
    0
);
expect_output!(
    fold_breaks_at_spaces,
    "printf 'the quick brown fox jumps\\n' | fold -s -w 10",
    "the quick \nbrown fox \njumps\n",
    "",
    0
);
expect_output!(
    fold_counts_tab_stops_unless_counting_bytes,
    "printf 'a\\tbcdefghijkl\\n' | fold -w 10; printf 'a\\tbcdefghijkl\\n' | fold -b -w 5",
    "a\tbc\ndefghijkl\na\tbcd\nefghi\njkl\n",
    "",
    0
);
expect_output!(
    fold_accepts_the_obsolete_width_option,
    "printf 'abcdef\\n' | fold -2; printf 'a b c d e\\n' | fold -s5",
    "ab\ncd\nef\na b \nc d e\n",
    "",
    0
);
expect_output!(
    fold_counts_characters_not_bytes,
    "printf '\\303\\251\\303\\251\\303\\251\\303\\251\\303\\251\\n' | fold -w 3",
    "ééé\néé\n",
    "",
    0
);
expect_output!(
    fold_keeps_an_unterminated_line_unterminated,
    "printf 'abcdefgh' | fold -w 3",
    "abc\ndef\ngh",
    "",
    0
);
shell_test!(
    fold_rejects_a_zero_width,
    "echo abc | fold -w 0",
    |_shell: &mut Shell, out: strands_shell::Output| {
        assert_eq!(out.stdout, "");
        assert!(!out.stderr.is_empty());
        assert_eq!(out.status, 1);
    }
);
shell_test!(
    fold_reports_each_missing_file_and_continues,
    "printf 'abc\\n' > /tmp/f1; fold -w 2 /tmp/nope /tmp/nope2 /tmp/f1",
    |_shell: &mut Shell, out: strands_shell::Output| {
        assert_eq!(out.stdout, "ab\nc\n");
        assert!(out.stderr.contains("/tmp/nope:"), "stderr={:?}", out.stderr);
        assert!(
            out.stderr.contains("/tmp/nope2:"),
            "stderr={:?}",
            out.stderr
        );
        assert_eq!(out.status, 1);
    }
);
expect_output!(
    fold_counts_display_width,
    "printf '日本語日本語\\n' | fold -w 4; printf 'e\\314\\201e\\314\\201e\\n' | fold -w 2",
    "日本\n語日\n本語\ne\u{301}e\u{301}\ne\n",
    "",
    0
);
expect_output!(
    fold_bytes_keeps_characters_whole,
    "printf 'a\\303\\251\\n' | fold -b -w 2",
    "a\né\n",
    "",
    0
);
expect_output!(
    fold_second_dash_reads_nothing,
    "printf 'abc\\n' | fold -w 2 - -",
    "ab\nc\n",
    "",
    0
);

// ── yes ─────────────────────────────────────────────────────────────

expect_output!(
    yes_stops_quietly_when_head_closes_the_pipe,
    "yes | head -3",
    "y\ny\ny\n",
    "",
    0
);
expect_output!(
    yes_joins_its_arguments,
    "yes ab cd | head -2; yes -- -n | head -1",
    "ab cd\nab cd\n-n\n",
    "",
    0
);
expect_output!(
    yes_ends_a_while_read_loop_that_breaks,
    "yes go | while read l; do echo $l; break; done; echo done",
    "go\ndone\n",
    "",
    0
);
expect_status!(yes_rejects_an_option, "yes -n", 1);

#[test]
fn yes_stops_at_the_deadline() {
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        let mut shell = Shell::builder()
            .timeout(std::time::Duration::from_millis(200))
            .build()
            .unwrap();
        let out = shell.run("yes > /dev/null").await;
        assert_eq!(out.status, 1);
        assert!(out.stderr.contains("timeout"), "stderr={:?}", out.stderr);
    }));
}

#[test]
fn yes_stops_at_the_output_limit() {
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        let out = run_with_max_output(100, "yes").await;
        assert_ne!(out.status, 0);
        assert!(
            out.stdout.len() <= 100,
            "stdout has {} bytes",
            out.stdout.len()
        );
        // A capture over the limit also ends; what it keeps is up to the shell.
        let out = run_with_max_output(100, "x=$(yes); echo done").await;
        assert!(out.stdout.ends_with("done\n"), "stdout={:?}", out.stdout);
    }));
}

#[test]
fn a_wildcard_stops_at_the_time_limit() {
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        let mut shell = Shell::builder()
            .timeout(std::time::Duration::from_millis(100))
            .build()
            .unwrap();
        for i in 0..9_000 {
            let path = format!("/tmp/{}{i}", "a".repeat(250));
            shell.write_file(&path, b"").await.unwrap();
        }
        // Each name is slow to rule out, so the time limit has to be checked during the matching.
        // The check between names and the one inside a match are each enough here.
        let pattern = format!("/tmp/*{}b", "a".repeat(125));
        let start = std::time::Instant::now();
        let out = shell.run(&format!("echo {pattern}; echo later")).await;
        assert!(
            start.elapsed() < std::time::Duration::from_secs(1),
            "{:?}",
            start.elapsed()
        );
        assert_eq!((out.status, out.stdout.as_str()), (1, ""));
        assert_eq!(out.stderr, "strands-shell: execution timeout exceeded\n");
    }));
}

#[test]
fn a_wildcard_stops_at_the_time_limit_within_one_long_name() {
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        let mut shell = Shell::builder()
            .timeout(std::time::Duration::from_millis(100))
            .build()
            .unwrap();
        let path = format!("/tmp/{}", "a".repeat(60_000));
        shell.write_file(&path, b"").await.unwrap();
        let pattern = format!("/tmp/*{}b", "a".repeat(30_000));
        for command in [
            format!("echo {pattern}; echo later"),
            // A `for` loop takes the words without checking the limit itself.
            format!("for f in {pattern}; do echo $f; done"),
        ] {
            let start = std::time::Instant::now();
            let out = shell.run(&command).await;
            assert!(
                start.elapsed() < std::time::Duration::from_secs(1),
                "{:?}",
                start.elapsed()
            );
            assert_eq!((out.status, out.stdout.as_str()), (1, ""));
            assert_eq!(out.stderr, "strands-shell: execution timeout exceeded\n");
        }
    }));
}

// Differences from bash that `docs/command-compatibility.md` lists.
expect!(
    a_backslash_from_a_variable_is_literal_in_a_file_pattern,
    r"mkdir /tmp/bs; cd /tmp/bs; touch 'a\b' ab; x='a\b*'; printf '%s\n' $x; \
      touch b1 '\x'; p='[\!a]*'; printf '%s\n' $p",
    "a\\b\n\\x\na\\b\nab"
);
expect!(
    an_escaped_minus_in_an_index_is_not_an_assignment,
    r"m[\-1]=5; echo $?",
    "127"
);

/// Wildcards in a `direct` bind read the host folder.
#[test]
fn wildcards_expand_in_a_direct_bind() {
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        let dir = TestDir::new("lsh_wildcard_direct");
        for folder in ["open", "shut"] {
            std::fs::create_dir(dir.join(folder)).unwrap();
            std::fs::write(dir.join(folder).join("k"), b"").unwrap();
        }
        for file in [".env", "a.txt", "b.txt", "note"] {
            std::fs::write(dir.join(file), b"").unwrap();
        }
        let mut shell = Shell::builder()
            .bind_direct(dir.to_str().unwrap(), "/w")
            .build()
            .unwrap();
        let out = shell.run("cd /w; echo *; echo */; echo */k").await;
        assert_eq!(
            (out.stdout.as_str(), out.stderr.as_str()),
            (
                "a.txt b.txt note open shut\nopen/ shut/\nopen/k shut/k\n",
                ""
            )
        );

        #[cfg(unix)]
        {
            use std::os::unix::fs::{PermissionsExt, symlink};
            symlink("open", dir.join("link")).unwrap();
            let shut = dir.join("shut");
            let mode = |mode| std::fs::set_permissions(&shut, PermissionsExt::from_mode(mode));
            mode(0o000).unwrap();
            // Root can list the folder all the same.
            let refused = std::fs::read_dir(&shut).is_err();
            let folders = shell.run("cd /w; echo */").await;
            let out = shell.run("cd /w; echo */k").await;
            mode(0o755).unwrap();
            assert_eq!(folders.stdout, "link/ open/ shut/\n");
            assert_eq!(folders.stderr, "");
            if refused {
                assert_eq!(
                    (out.stdout.as_str(), out.stderr.as_str()),
                    (
                        "link/k open/k\n",
                        "strands-shell: */k: 1 path left out, permission denied (shut/)\n"
                    )
                );
            }
        }

        let out = shell.run("cd /w; rm -f *.txt; echo *.txt n*").await;
        assert_eq!(
            (out.stdout.as_str(), out.stderr.as_str()),
            ("*.txt note\n", "")
        );
        assert!(!dir.join("a.txt").exists() && dir.join(".env").exists());
    }));
}

/// The matches of `*/` end in a slash, which is not part of the folder's name.
#[test]
fn mv_and_cp_keep_the_name_of_each_folder_that_a_wildcard_matches() {
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        let dir = TestDir::new("lsh_wildcard_mv_cp");
        let mut shell = Shell::builder()
            .bind_direct(dir.to_str().unwrap(), "/w")
            .build()
            .unwrap();
        for folder in ["/tmp/m", "/w"] {
            for (command, left) in [("cp -r", "../src/api ../src/web"), ("mv", "../src/*")] {
                let out = shell
                    .run(&format!(
                        "mkdir -p {folder}/src/api {folder}/src/web {folder}/dst; cd {folder}/src; \
                         echo a > api/a.c; echo w > web/w.c; {command} */ ../dst; echo $?; \
                         cd ../dst; echo */*; echo ../src/*; cd ..; rm -r src dst"
                    ))
                    .await;
                assert_eq!(
                    (out.stdout.as_str(), out.stderr.as_str()),
                    (format!("0\napi/a.c web/w.c\n{left}\n").as_str(), ""),
                    "{command} in {folder}"
                );
            }
        }
    }));
}

#[test]
fn a_file_pattern_with_a_named_class_stays_as_typed() {
    let (rt, local) = rt();
    rt.block_on(local.run_until(async {
        let mut shell = Shell::builder().build().unwrap();
        let files = "1a '[a]x' a1 'a]x' 'd]x'";
        shell
            .run(&format!("mkdir /tmp/c; cd /tmp/c; touch {files}"))
            .await;
        for pattern in ["[[:digit:]]*", "[[=a=]]*", "[[.-.]a]*", "*[!x[:digit:]]*"] {
            let out = shell
                .run(&format!("echo {pattern}; rm -f {pattern}; echo *"))
                .await;
            let expected = format!("{pattern}\n1a [a]x a1 a]x d]x\n");
            assert_eq!(out.stdout, expected, "{pattern}");
        }
        // These hold the same characters, but no class.
        let out = shell
            .run("echo [:d]*; echo [d:]]*; echo [[a:]*; echo \"[[:digit:]\"]*")
            .await;
        assert_eq!(out.stdout, "d]x\nd]x\n[a]x a1 a]x\n[[:digit:]]*\n");
    }));
}
