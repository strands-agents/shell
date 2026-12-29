mod base64;
mod basename;
mod cat;
mod checksum;
mod chmod;
mod comm;
mod cp;
mod curl;
mod cut;
mod date;
mod diff;
mod dirname;
mod du;
mod echo;
mod env;
mod r#false;
mod fold;
mod grep;
mod head;
mod hostname;
mod id;
mod jq;
mod ln;
mod ls;
mod md5sum;
mod mkdir;
mod mktemp;
mod mv;
mod nl;
mod paste;
mod pwd;
mod readlink;
mod realpath;
mod rev;
mod rm;
mod rmdir;
mod sed;
mod seq;
mod sha256sum;
mod sleep;
mod sort;
mod stat;
mod tac;
mod tail;
mod tee;
mod touch;
mod tr;
mod tree;
mod r#true;
mod uname;
mod uniq;
mod wc;
mod whoami;
mod yes;

use std::future::Future;
use std::pin::Pin;

use tokio::io::AsyncWriteExt;

use crate::os::Kernel;

/// The result type for shell commands.
/// Ok(code) = clean exit, Err = abnormal termination.
pub type CommandResult = Result<i32, Box<dyn std::error::Error + Send + Sync>>;

/// The function signature for a shell command.
pub type CommandFn = for<'a> fn(
    &'a dyn Kernel,
    &'a [String],
) -> Pin<Box<dyn Future<Output = CommandResult> + Send + 'a>>;

/// A registered command entry.
pub struct CommandEntry {
    pub name: &'static str,
    pub func: CommandFn,
}

#[cfg(not(target_arch = "wasm32"))]
inventory::collect!(CommandEntry);

/// Look up a command by name.
pub fn lookup(name: &str) -> Option<CommandFn> {
    #[cfg(not(target_arch = "wasm32"))]
    {
        for entry in inventory::iter::<CommandEntry> {
            if entry.name == name {
                return Some(entry.func);
            }
        }
        None
    }

    #[cfg(target_arch = "wasm32")]
    {
        // Static lookup table for WASM (inventory crate not available)
        let func: CommandFn = match name {
            "base64" => |os, args| Box::pin(base64::cmd_base64(os, args)),
            "basename" => |os, args| Box::pin(basename::cmd_basename(os, args)),
            "cat" => |os, args| Box::pin(cat::cmd_cat(os, args)),
            "chmod" => |os, args| Box::pin(chmod::cmd_chmod(os, args)),
            "comm" => |os, args| Box::pin(comm::cmd_comm(os, args)),
            "cp" => |os, args| Box::pin(cp::cmd_cp(os, args)),
            "curl" => |os, args| Box::pin(curl::cmd_curl(os, args)),
            "cut" => |os, args| Box::pin(cut::cmd_cut(os, args)),
            "date" => |os, args| Box::pin(date::cmd_date(os, args)),
            "diff" => |os, args| Box::pin(diff::cmd_diff(os, args)),
            "dirname" => |os, args| Box::pin(dirname::cmd_dirname(os, args)),
            "du" => |os, args| Box::pin(du::cmd_du(os, args)),
            "echo" => |os, args| Box::pin(echo::cmd_echo(os, args)),
            "egrep" => |os, args| Box::pin(grep::cmd_egrep(os, args)),
            "env" => |os, args| Box::pin(env::cmd_env(os, args)),
            "false" => |os, args| Box::pin(r#false::cmd_false(os, args)),
            "fold" => |os, args| Box::pin(fold::cmd_fold(os, args)),
            "grep" => |os, args| Box::pin(grep::cmd_grep(os, args)),
            "head" => |os, args| Box::pin(head::cmd_head(os, args)),
            "hostname" => |os, args| Box::pin(hostname::cmd_hostname(os, args)),
            "id" => |os, args| Box::pin(id::cmd_id(os, args)),
            "jq" => |os, args| Box::pin(jq::cmd_jq(os, args)),
            "ln" => |os, args| Box::pin(ln::cmd_ln(os, args)),
            "ls" => |os, args| Box::pin(ls::cmd_ls(os, args)),
            "md5sum" => |os, args| Box::pin(md5sum::cmd_md5sum(os, args)),
            "mkdir" => |os, args| Box::pin(mkdir::cmd_mkdir(os, args)),
            "mktemp" => |os, args| Box::pin(mktemp::cmd_mktemp(os, args)),
            "mv" => |os, args| Box::pin(mv::cmd_mv(os, args)),
            "nl" => |os, args| Box::pin(nl::cmd_nl(os, args)),
            "paste" => |os, args| Box::pin(paste::cmd_paste(os, args)),
            "pwd" => |os, args| Box::pin(pwd::cmd_pwd(os, args)),
            "readlink" => |os, args| Box::pin(readlink::cmd_readlink(os, args)),
            "realpath" => |os, args| Box::pin(realpath::cmd_realpath(os, args)),
            "rev" => |os, args| Box::pin(rev::cmd_rev(os, args)),
            "rm" => |os, args| Box::pin(rm::cmd_rm(os, args)),
            "rmdir" => |os, args| Box::pin(rmdir::cmd_rmdir(os, args)),
            "sed" => |os, args| Box::pin(sed::cmd_sed(os, args)),
            "seq" => |os, args| Box::pin(seq::cmd_seq(os, args)),
            "sha256sum" => |os, args| Box::pin(sha256sum::cmd_sha256sum(os, args)),
            "sleep" => |os, args| Box::pin(sleep::cmd_sleep(os, args)),
            "sort" => |os, args| Box::pin(sort::cmd_sort(os, args)),
            "stat" => |os, args| Box::pin(stat::cmd_stat(os, args)),
            "tac" => |os, args| Box::pin(tac::cmd_tac(os, args)),
            "tail" => |os, args| Box::pin(tail::cmd_tail(os, args)),
            "tee" => |os, args| Box::pin(tee::cmd_tee(os, args)),
            "touch" => |os, args| Box::pin(touch::cmd_touch(os, args)),
            "tr" => |os, args| Box::pin(tr::cmd_tr(os, args)),
            "tree" => |os, args| Box::pin(tree::cmd_tree(os, args)),
            "true" => |os, args| Box::pin(r#true::cmd_true(os, args)),
            "uname" => |os, args| Box::pin(uname::cmd_uname(os, args)),
            "uniq" => |os, args| Box::pin(uniq::cmd_uniq(os, args)),
            "wc" => |os, args| Box::pin(wc::cmd_wc(os, args)),
            "whoami" => |os, args| Box::pin(whoami::cmd_whoami(os, args)),
            "yes" => |os, args| Box::pin(yes::cmd_yes(os, args)),
            _ => return None,
        };
        Some(func)
    }
}

/// Iterate over all registered commands.
#[cfg(not(target_arch = "wasm32"))]
pub fn iter() -> inventory::iter<CommandEntry> {
    inventory::iter::<CommandEntry>
}

/// Names of all registered commands, sorted.
#[cfg(not(target_arch = "wasm32"))]
pub fn names() -> Vec<&'static str> {
    let mut names: Vec<&'static str> = iter().into_iter().map(|c| c.name).collect();
    names.sort_unstable();
    names
}

/// Print the text of `--help` and succeed.
async fn print_help(text: &str) -> CommandResult {
    let mut w = crate::io::stdout()?;
    crate::wprintln!(w, "{}", text)?;
    Ok(0)
}
