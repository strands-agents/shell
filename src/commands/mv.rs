use super::destination::{Destination, report};
use crate::prelude::*;

const HELP: &str = "Usage: mv [-f] SOURCE... DEST
Move (rename) files and directories.

Options:
  -f, --force  do not prompt before overwriting (the default)";

#[command("mv")]
async fn cmd_mv(os: &dyn Kernel, args: &[String]) -> CommandResult {
    let mut parser = lexopt::Parser::from_args(args);
    let mut paths = Vec::new();
    while let Some(arg) = parser.next()? {
        match arg {
            Short('f') | Long("force") => {}
            Long("help") => {
                let mut w = io::stdout()?;
                wprintln!(w, "{}", HELP)?;
                return Ok(0);
            }
            Value(val) => paths.push(val.string()?),
            _ => return Err(arg.unexpected().into()),
        }
    }
    let (mut destination, sources) = Destination::split(os, &paths, true).await?;
    let mut errors = Vec::new();
    for src in sources {
        let stat = io::stat(os, src).await;
        let result = match destination.target(os, src, &stat).await {
            Ok(target) => io::rename(os, src, &target).await,
            Err(error) => Err(error),
        };
        errors.extend(result.err());
    }
    report("mv", &errors).await
}
