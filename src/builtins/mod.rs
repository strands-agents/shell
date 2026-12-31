mod alias;
mod builtin;
mod cd;
mod colon;
mod echo;
mod export;
mod find;
mod getopts;
mod hash;
mod help;
mod local;
pub mod lua;
mod lua_pattern;
pub(crate) mod printf;
mod pwd;
mod read;
pub(crate) mod set;
mod shift;
mod shopt;
mod test;
mod trap;
mod type_cmd;
mod umask;
mod unset;
mod wait;
mod which;
mod xargs;

use crate::commands::CommandResult;
use crate::os::{Kernel, Process};

pub(crate) use find::glob_match;

/// Builtin function signature: operates directly on the shell process.
pub type BuiltinFn =
    for<'a> fn(
        &'a dyn Kernel,
        &'a mut Process,
        &'a [String],
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = CommandResult> + 'a>>;

/// Whether `word` is a unary or binary operator of `test`.
pub(crate) fn is_test_operator(word: &str) -> bool {
    test::is_unary_op(word) || test::is_binary_op(word)
}

pub(crate) use test::{eval_binary, eval_unary, is_binary_op, is_unary_op};

/// Look up a builtin by name.
pub fn lookup(name: &str) -> Option<BuiltinFn> {
    match name {
        ":" | "true" => Some(colon::builtin_colon),
        "alias" => Some(alias::builtin_alias),
        "builtin" => Some(builtin::builtin_builtin),
        "cd" => Some(cd::builtin_cd),
        "echo" => Some(echo::builtin_echo),
        "export" => Some(export::builtin_export),
        "false" => Some(colon::builtin_false),
        "find" => Some(find::builtin_find),
        "getopts" => Some(getopts::builtin_getopts),
        "hash" => Some(hash::builtin_hash),
        "help" => Some(help::builtin_help),
        "local" => Some(local::builtin_local),
        "lua" => Some(lua::builtin_lua),
        "printf" => Some(printf::builtin_printf),
        "pwd" => Some(pwd::builtin_pwd),
        "read" => Some(read::builtin_read),
        "readonly" => Some(export::builtin_readonly),
        "set" => Some(set::builtin_set),
        "shift" => Some(shift::builtin_shift),
        "shopt" => Some(shopt::builtin_shopt),
        "test" => Some(test::builtin_test),
        "[" => Some(test::builtin_bracket),
        "trap" => Some(trap::builtin_trap),
        "type" => Some(type_cmd::builtin_type),
        "umask" => Some(umask::builtin_umask),
        "unalias" => Some(alias::builtin_unalias),
        "unset" => Some(unset::builtin_unset),
        "wait" => Some(wait::builtin_wait),
        "which" => Some(which::builtin_which),
        "xargs" => Some(xargs::builtin_xargs),
        _ => None,
    }
}
