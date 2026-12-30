use super::destination::{Destination, report, same_file};
use crate::prelude::*;

const HELP: &str = "Usage: cp [-r] SOURCE... DEST
Copy files and directories.

Options:
  -r, -R  copy directories recursively";

async fn copy_file(os: &dyn Kernel, src: &str, dst: &str) -> std::io::Result<()> {
    let sfd = io::open(os, src, OpenFlags::read()).await?;
    let dfd = io::open(os, dst, OpenFlags::write()).await?;
    let mut reader = io::take_reader(sfd)?;
    let mut writer = io::take_writer(dfd)?;
    tokio::io::copy(&mut reader, &mut writer).await?;
    Ok(())
}

/// Copy `src` to `dst`, a part of the copy that starts at `top`. When the copy reaches `top` it leaves
/// that out, and returns true.
async fn copy_recursive(os: &dyn Kernel, src: &str, dst: &str, top: &str) -> std::io::Result<bool> {
    if !io::stat(os, src).await.is_dir {
        // A link in the destination can lead back to the source, which the copy would empty
        if same_file(os, src, dst).await {
            let message = format!("'{src}' and '{dst}' are the same file");
            return Err(std::io::Error::other(message));
        }
        copy_file(os, src, dst).await?;
        return Ok(false);
    }
    if same_file(os, src, top).await {
        return Ok(true);
    }
    if !io::stat(os, dst).await.is_dir {
        io::create_dir(os, dst).await?;
    }
    let mut met_itself = false;
    // Stops at the first error: `cp` follows links, and links that form a loop have endless paths
    for entry in io::list_dir(os, src).await? {
        let s = format!("{}/{}", src, entry.name);
        let d = format!("{}/{}", dst, entry.name);
        met_itself |= Box::pin(copy_recursive(os, &s, &d, top)).await?;
    }
    Ok(met_itself)
}

#[command("cp")]
async fn cmd_cp(os: &dyn Kernel, args: &[String]) -> CommandResult {
    let mut parser = lexopt::Parser::from_args(args);
    let mut recursive = false;
    let mut paths = Vec::new();
    while let Some(arg) = parser.next()? {
        match arg {
            Short('r') | Short('R') => recursive = true,
            Long("help") => {
                let mut w = io::stdout()?;
                wprintln!(w, "{}", HELP)?;
                return Ok(0);
            }
            Value(val) => paths.push(val.string()?),
            _ => return Err(arg.unexpected().into()),
        }
    }
    let (mut destination, sources) = Destination::split(os, &paths, false).await?;
    let mut errors = Vec::new();
    for src in sources {
        let st = io::stat(os, src).await;
        if st.is_dir && !recursive {
            let message = format!("-r not specified; omitting directory '{src}'");
            errors.push(std::io::Error::other(message));
            continue;
        }
        let result = match destination.target(os, src, &st).await {
            Ok(target) => copy_recursive(os, src, &target, &target).await,
            Err(error) => Err(error),
        };
        errors.extend(match result {
            Ok(false) => None,
            Ok(true) => {
                let message = format!("cannot copy a directory, '{src}', into itself");
                Some(std::io::Error::other(message))
            }
            Err(error) => Some(error),
        });
    }
    report("cp", &errors).await
}
