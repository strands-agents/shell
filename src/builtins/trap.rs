use std::future::Future;
use std::pin::Pin;

use crate::commands::CommandResult;
use crate::os::{Kernel, Process};

pub fn builtin_trap<'a>(
    _os: &'a dyn Kernel,
    proc: &'a mut Process,
    args: &'a [String],
) -> Pin<Box<dyn Future<Output = CommandResult> + 'a>> {
    Box::pin(async move {
        if args.len() < 2 {
            return Ok(0);
        }
        let action = &args[0];
        for sig in &args[1..] {
            let event = match sig.as_str() {
                "0" => "EXIT".to_string(),
                name => name.to_uppercase(),
            };
            if action == "-" {
                proc.traps.remove(&event);
            } else {
                proc.traps.insert(event, action.clone());
            }
        }
        Ok(0)
    })
}
