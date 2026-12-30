use std::collections::HashMap;

use crate::io;
use crate::os::{FileStat, Kernel};
use crate::prelude::*;
use crate::vfs::absolute;

/// The last operand of `cp` and `mv`, where every other operand goes.
pub(super) struct Destination<'a> {
    path: &'a str,
    is_dir: bool,
    /// Whether a source is moved there, not copied.
    moves: bool,
    /// Each file made so far, and the operand it came from.
    created: HashMap<String, String>,
}

impl<'a> Destination<'a> {
    /// Take the destination off `paths`, and return it with the sources.
    pub(super) async fn split(
        os: &dyn Kernel,
        paths: &'a [String],
        moves: bool,
    ) -> Result<(Self, &'a [String]), &'static str> {
        let Some((path, sources @ [_, ..])) = paths.split_last() else {
            return Err("missing operand");
        };
        let is_dir = io::stat(os, path).await.is_dir;
        if sources.len() > 1 && !is_dir {
            return Err("target is not a directory");
        }
        let created = HashMap::new();
        Ok((
            Self {
                path,
                is_dir,
                moves,
                created,
            },
            sources,
        ))
    }

    /// The path that `source` goes to.
    pub(super) async fn target(
        &mut self,
        os: &dyn Kernel,
        source: &str,
        stat: &FileStat,
    ) -> std::io::Result<String> {
        let path = self.path;
        let target = if self.is_dir {
            let name = source.trim_end_matches('/').rsplit('/').next();
            match name.expect("a split has a first part") {
                // `dir/..` would be beside `dir`
                ".." => path.to_string(),
                name => format!("{}/{name}", path.trim_end_matches('/')),
            }
        } else {
            path.to_string()
        };
        let refuse = |reason| Err(std::io::Error::other(reason));
        if stat.exists && !stat.is_dir {
            // Without this, a second file sent to a missing `dir/` would replace the first
            if target.ends_with('/') {
                return refuse(format!("'{target}': Not a directory"));
            }
            let earlier = self.created.insert(target.clone(), source.to_string());
            if earlier.is_some_and(|earlier| earlier != source) {
                return refuse(format!(
                    "will not overwrite just-created '{target}' with '{source}'"
                ));
            }
        }
        let replaces = self.moves && renames(os, source, &target).await;
        if !replaces && same_file(os, source, &target).await {
            return refuse(format!("'{source}' and '{target}' are the same file"));
        }
        Ok(target)
    }
}

/// Whether a move of `source` to `target` is safe although both can lead to one file.
async fn renames(os: &dyn Kernel, source: &str, target: &str) -> bool {
    let (from, to) = (io::lstat(os, source).await, io::lstat(os, target).await);
    // It replaces a link, not the file that the link leads to
    if to.is_symlink {
        return true;
    }
    // `mv readme README` on a disk that ignores case, where both names are one entry
    let name = |path: &str| path.rsplit('/').next().unwrap_or_default().to_lowercase();
    from.ino != 0 && (from.dev, from.ino) == (to.dev, to.ino) && {
        source != target && name(source) == name(target)
    }
}

/// Whether both paths lead to one file.
pub(super) async fn same_file(os: &dyn Kernel, a: &str, b: &str) -> bool {
    let (a_stat, b_stat) = (io::stat(os, a).await, io::stat(os, b).await);
    if !a_stat.exists || !b_stat.exists {
        return false;
    }
    if a_stat.ino != 0 || b_stat.ino != 0 {
        return (a_stat.dev, a_stat.ino) == (b_stat.dev, b_stat.ino);
    }
    // The files of a Windows host have no inode numbers
    let cwd = io::with_process(|p| p.cwd.clone());
    matches!((absolute(&cwd, a), absolute(&cwd, b)), (Ok(a), Ok(b)) if a == b)
}

/// Print each error of `command`, and return its status.
pub(super) async fn report(command: &str, errors: &[std::io::Error]) -> CommandResult {
    if errors.is_empty() {
        return Ok(0);
    }
    let mut ew = io::stderr()?;
    for error in errors {
        wprintln!(ew, "strands-shell: {command}: {error}")?;
    }
    Ok(1)
}
