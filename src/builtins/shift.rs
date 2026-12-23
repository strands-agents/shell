use std::future::Future;
use std::pin::Pin;

use crate::commands::CommandResult;
use crate::os::{Kernel, Process};

pub fn builtin_shift<'a>(
    _os: &'a dyn Kernel,
    proc: &'a mut Process,
    args: &'a [String],
) -> Pin<Box<dyn Future<Output = CommandResult> + 'a>> {
    Box::pin(async move {
        let arg = match args {
            [dashes, rest @ ..] if dashes == "--" => rest.first(),
            _ => args.first(),
        };
        let n = match arg {
            None => 1,
            // Like bash (strtoimax, then blanks): any C whitespace before the
            // number, a sign, and only spaces and tabs after it.
            Some(a) => match a
                .trim_start_matches(|c| matches!(c, ' ' | '\t'..='\r'))
                .trim_end_matches([' ', '\t'])
                .parse::<i64>()
            {
                Ok(n) if n >= 0 => usize::try_from(n).unwrap_or(usize::MAX),
                Ok(_) => {
                    proc.err_msg(&format!(
                        "strands-shell: shift: {a}: shift count out of range"
                    ));
                    return Ok(1);
                }
                Err(_) => {
                    proc.err_msg(&format!(
                        "strands-shell: shift: {a}: numeric argument required"
                    ));
                    return Ok(1);
                }
            },
        };
        if n > proc.args.len() {
            return Ok(1);
        }
        proc.args.drain(..n);
        Ok(0)
    })
}
