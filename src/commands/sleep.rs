use crate::prelude::*;

const HELP: &str = "Usage: sleep SECONDS
Pause for SECONDS (accepts decimals).";

#[command("sleep")]
async fn cmd_sleep(_os: &dyn Kernel, args: &[String]) -> CommandResult {
    let mut parser = lexopt::Parser::from_args(args);
    let mut secs = None;
    while let Some(arg) = parser.next()? {
        match arg {
            Short('h') | Long("help") => {
                let mut w = io::stdout()?;
                wprintln!(w, "{}", HELP)?;
                return Ok(0);
            }
            Value(val) if secs.is_none() => {
                let val = val.string()?;
                let n = val.parse::<f64>()?;
                if n.is_nan() || n < 0.0 {
                    return Err(format!("invalid time interval '{val}'").into());
                }
                secs = Some(n);
            }
            _ => return Err(arg.unexpected().into()),
        }
    }
    let secs = secs.ok_or("sleep: missing operand")?;
    // Like GNU sleep, an interval too long for a Duration (inf, 1e300) waits forever.
    let sleep_dur =
        std::time::Duration::try_from_secs_f64(secs).unwrap_or(std::time::Duration::MAX);

    #[cfg(target_arch = "wasm32")]
    {
        // WASI supports std::thread::sleep via poll_oneoff
        std::thread::sleep(sleep_dur);
    }

    #[cfg(not(target_arch = "wasm32"))]
    {
        let deadline = io::with_process(|p| p.deadline);
        if let Some(dl) = deadline {
            tokio::select! {
                _ = tokio::time::sleep(sleep_dur) => {}
                _ = tokio::time::sleep_until(dl) => {
                    return Err("execution timeout exceeded".into());
                }
            }
        } else {
            tokio::time::sleep(sleep_dur).await;
        }
    }

    Ok(0)
}
