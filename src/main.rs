//! Runs the compositor as an MCP server on stdin and stdout. Logs go to stderr.

use std::process::ExitCode;

use agent_compositor::{Config, agent::ImageLimits};

const USAGE: &str = "\
Usage: agent-compositor [OPTIONS]

A Wayland compositor for AI agents, with an MCP server on stdin and stdout. The
`tessera` command controls a running instance from a shell.

Options:
  --output-size WxH            Output size in logical pixels [default: 1280x720]
  --scale N                    Output scale, an integer from 1 to 4 [default: 1]
  --max-screenshot N           Longest edge of screenshots in pixels; larger ones
                               are scaled down [default: 1568]
  --max-screenshot-tokens N    Most image tokens per screenshot, counted as
                               ceil(w/28) * ceil(h/28) [default: 1450]
  --server-side-decorations    Offer to draw windows' title bars, as KDE does, so
                               apps that support it leave theirs out (none are
                               drawn); `tessera decorations` sets it per window
  -h, --help                   Print this help
";

/// The largest output, in pixels per side, to keep buffers reasonable.
const MAX_OUTPUT_PIXELS: i32 = 16384;

fn main() -> ExitCode {
    // This program is also the shim that supervises each app's processes
    agent_compositor::run_shim_if_requested();
    let options = match parse_args(std::env::args().skip(1)) {
        Ok(Some(options)) => options,
        Ok(None) => {
            print!("{USAGE}");
            return ExitCode::SUCCESS;
        }
        Err(message) => {
            eprintln!("agent-compositor: {message}\n\n{USAGE}");
            return ExitCode::from(2);
        }
    };

    // stdout is for the MCP connection only
    let builder = tracing_subscriber::fmt().with_writer(std::io::stderr);
    if let Ok(env_filter) = tracing_subscriber::EnvFilter::try_from_default_env() {
        builder.with_env_filter(env_filter).init();
    } else {
        builder.init();
    }

    match agent_compositor::mcp::run_stdio(options.config, options.image_limits) {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("agent-compositor: {err}");
            ExitCode::FAILURE
        }
    }
}

/// The settings from the command line.
#[derive(Debug, Default, PartialEq, Eq)]
struct Options {
    config: Config,
    image_limits: ImageLimits,
}

/// The settings from command-line arguments, or `None` for `--help`.
fn parse_args(args: impl IntoIterator<Item = String>) -> Result<Option<Options>, String> {
    let mut config = Config::default();
    let mut image_limits = ImageLimits::default();
    let mut args = args.into_iter();
    while let Some(arg) = args.next() {
        let (name, inline) = match arg.split_once('=') {
            Some((name, value)) => (name.to_owned(), Some(value.to_owned())),
            None => (arg, None),
        };
        if name == "-h" || name == "--help" {
            return Ok(None);
        }
        let mut value = || {
            inline
                .clone()
                .or_else(|| args.next())
                .ok_or_else(|| format!("{name} needs a value"))
        };
        match name.as_str() {
            "--output-size" => {
                let value = value()?;
                let (w, h) = value
                    .split_once(['x', '×'])
                    .ok_or_else(|| format!("--output-size: expected WxH, got {value:?}"))?;
                config.output_size = (number(&name, w)?, number(&name, h)?).into();
            }
            "--scale" => {
                config.scale = number(&name, &value()?)?;
                if config.scale > 4 {
                    return Err("--scale: at most 4".into());
                }
            }
            "--server-side-decorations" => {
                if inline.is_some() {
                    return Err(format!("{name} takes no value"));
                }
                config.server_side_decorations = true;
            }
            "--max-screenshot" => image_limits.max_edge = number(&name, &value()?)?,
            "--max-screenshot-tokens" => {
                image_limits.max_tokens = number(&name, &value()?)?;
            }
            _ => return Err(format!("unknown option {name:?}")),
        }
    }
    let pixels = config.pixel_size();
    if pixels.w > MAX_OUTPUT_PIXELS || pixels.h > MAX_OUTPUT_PIXELS {
        return Err(format!(
            "the output is at most {MAX_OUTPUT_PIXELS} pixels per side, times the scale"
        ));
    }
    Ok(Some(Options {
        config,
        image_limits,
    }))
}

/// A whole number of at least 1.
fn number<T: TryFrom<u32>>(option: &str, text: &str) -> Result<T, String> {
    text.trim()
        .parse::<u32>()
        .ok()
        .filter(|&n| n >= 1)
        .and_then(|n| T::try_from(n).ok())
        .ok_or_else(|| format!("{option}: expected a whole number of at least 1, got {text:?}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(args: &[&str]) -> Result<Option<Options>, String> {
        parse_args(args.iter().map(|arg| arg.to_string()))
    }

    #[test]
    fn options() {
        assert_eq!(parse(&[]), Ok(Some(Options::default())));
        assert_eq!(parse(&["--help"]), Ok(None));
        let options = parse(&[
            "--output-size",
            "1920x1080",
            "--scale=2",
            "--max-screenshot",
            "2576",
            "--max-screenshot-tokens=4784",
        ])
        .unwrap()
        .unwrap();
        assert_eq!(options.config.output_size, (1920, 1080).into());
        assert_eq!(options.config.scale, 2);
        assert!(!options.config.server_side_decorations);
        assert_eq!(
            options.image_limits,
            ImageLimits {
                max_edge: 2576,
                max_tokens: 4784
            }
        );
        assert!(parse(&["--scale", "0"]).is_err());
        assert!(parse(&["--scale", "5"]).is_err());
        assert!(parse(&["--scale", "1.5"]).is_err());
        assert!(parse(&["--scale"]).is_err());
        assert!(parse(&["--output-size", "1920"]).is_err());
        assert!(parse(&["--output-size", "20000x100"]).is_err());
        assert!(parse(&["--bogus"]).is_err());
        let options = parse(&["--server-side-decorations"]).unwrap().unwrap();
        assert!(options.config.server_side_decorations);
        assert!(parse(&["--server-side-decorations=yes"]).is_err());
    }
}
