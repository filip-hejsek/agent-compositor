//! The `tessera` CLI: sends one request to a running compositor's control socket and
//! prints the events and result.
//!
//! The compositor is, in this order: the one given with `--socket`; the one in
//! `$TESSERA_SOCKET` (apps started in a compositor get it); the one whose parent
//! process is an ancestor of the CLI, which is the MCP host that also runs the
//! agent's shell (Claude Code is the parent of both), or the shell that started
//! `agent-compositor serve`; or the only one running.

use std::{
    fs,
    io::{BufRead, BufReader, Read, Write},
    os::unix::net::UnixStream,
    path::{Path, PathBuf},
    process::ExitCode,
};

use clap::{Parser, Subcommand};

use super::{
    SOCKET_ENV,
    protocol::{
        ClipboardRequest, ClipboardResult, ClipboardSetArgs, ImeRequest, LogsResult, Request,
        Response, TextArgs, format_event, format_result,
    },
    socket_dir,
};

#[derive(Parser)]
#[command(
    name = "tessera",
    version,
    about = "Controls a running agent-compositor from a shell: the same compositor and \
             windows as its MCP tools",
    after_help = "Prints results as text, or as JSON with --json; errors go to stderr, \
                  with exit status 1. Run `tessera help <command>` for details."
)]
struct Cli {
    /// Print results and events as JSON, one value per line
    #[arg(long, global = true)]
    json: bool,
    /// The compositor's control socket, instead of finding it
    #[arg(long, global = true, value_name = "PATH")]
    socket: Option<PathBuf>,
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    #[command(flatten)]
    Request(Request),
    /// List the running compositors, marking the one this command would use
    Instances,
}

/// Runs the CLI with the process's arguments.
pub fn main() -> ExitCode {
    let cli = Cli::parse();
    match run(cli) {
        Ok(()) => ExitCode::SUCCESS,
        Err(Error::Message(message)) => {
            eprintln!("tessera: {message}");
            ExitCode::FAILURE
        }
        // Such as `tessera events | head -1`; nobody is listening
        Err(Error::Output) => ExitCode::FAILURE,
    }
}

enum Error {
    Message(String),
    /// stdout is closed.
    Output,
}

impl From<String> for Error {
    fn from(message: String) -> Self {
        Self::Message(message)
    }
}

fn print(line: &str) -> Result<(), Error> {
    writeln!(std::io::stdout(), "{line}").map_err(|_| Error::Output)
}

fn run(cli: Cli) -> Result<(), Error> {
    let request = match cli.command {
        Command::Instances => return print_instances(cli.socket),
        Command::Request(request) => prepare(request)?,
    };
    let path = match cli.socket {
        Some(path) => path,
        None => find_socket()?,
    };
    let stream = UnixStream::connect(&path)
        .map_err(|err| format!("cannot connect to {}: {err}", path.display()))?;
    let mut line = serde_json::to_string(&request).map_err(|err| err.to_string())?;
    line.push('\n');
    (&stream)
        .write_all(line.as_bytes())
        .map_err(|err| format!("cannot send the request: {err}"))?;
    for line in BufReader::new(&stream).lines() {
        let line = line.map_err(|err| format!("cannot read the response: {err}"))?;
        let response: Response = serde_json::from_str(&line)
            .map_err(|err| format!("bad response from the compositor: {err}"))?;
        match response {
            Response::Event(event) if cli.json => print(&to_json(&event)?)?,
            Response::Event(event) => print(&format_event(&event))?,
            Response::Output(output) if cli.json => print(&to_json(&output)?)?,
            // Exactly as written, at once, even without a newline
            Response::Output(output) => {
                let mut stdout = std::io::stdout();
                (stdout.write_all(output.text.as_bytes()))
                    .and_then(|()| stdout.flush())
                    .map_err(|_| Error::Output)?;
            }
            Response::Ok(value) if cli.json => {
                if !value.is_null() {
                    print(&to_json(&value)?)?;
                }
                return Ok(());
            }
            Response::Ok(value) => {
                let bad =
                    |err: serde_json::Error| format!("bad response from the compositor: {err}");
                if let Request::Clipboard(ClipboardRequest::Get(_)) = request {
                    let clipboard: ClipboardResult = serde_json::from_value(value).map_err(bad)?;
                    if clipboard.truncated {
                        eprintln!("tessera: the text was cut at 64 MiB");
                    }
                    if clipboard.lossy {
                        eprintln!(
                            "tessera: the text wasn't valid UTF-8; invalid bytes became U+FFFD"
                        );
                    }
                    // Exactly as it is
                    return (std::io::stdout().write_all(clipboard.text.as_bytes()))
                        .map_err(|_| Error::Output);
                }
                if let Request::Logs(_) = request {
                    let logs: LogsResult = serde_json::from_value(value).map_err(bad)?;
                    if logs.dropped > 0 {
                        eprintln!(
                            "tessera: the first {} bytes of output are gone; only the last \
                             MiB is kept",
                            logs.dropped
                        );
                    }
                    return Ok(());
                }
                let text = format_result(&request, value).map_err(bad)?;
                if !text.is_empty() {
                    print(&text)?;
                }
                return Ok(());
            }
            Response::Error(message) => return Err(message.into()),
        }
    }
    Err("the compositor closed the connection (has it stopped?)"
        .to_owned()
        .into())
}

fn to_json(value: &impl serde::Serialize) -> Result<String, Error> {
    serde_json::to_string(value).map_err(|err| Error::Message(err.to_string()))
}

/// Makes the request's paths absolute, since the compositor has another working
/// directory, gives `run` this one, and reads omitted text from stdin.
fn prepare(mut request: Request) -> Result<Request, String> {
    let cwd = std::env::current_dir()
        .map_err(|err| format!("cannot get the current directory: {err}"))?;
    match &mut request {
        Request::Run(args) => {
            // A program named with a path is relative to here; a bare name is looked up
            // in PATH
            if args.program.contains('/') {
                args.program = cwd.join(&args.program).to_string_lossy().into_owned();
            }
            args.cwd = Some(cwd);
        }
        Request::Screenshot(args) => args.output = cwd.join(&args.output),
        Request::Type(TextArgs { text, .. })
        | Request::Ime(ImeRequest::Insert(TextArgs { text, .. }))
        | Request::Clipboard(ClipboardRequest::Set(ClipboardSetArgs { text, .. }))
            if text.is_none() =>
        {
            let mut stdin = String::new();
            std::io::stdin()
                .read_to_string(&mut stdin)
                .map_err(|err| format!("cannot read the text from stdin: {err}"))?;
            *text = Some(stdin);
        }
        _ => {}
    }
    Ok(request)
}

/// A running compositor, found by its socket.
#[derive(Debug, Clone, PartialEq)]
struct Instance {
    pid: u32,
    socket: PathBuf,
    /// The process that started it: usually the MCP host.
    parent: Option<u32>,
}

/// The socket of the compositor to use, when none was given.
fn find_socket() -> Result<PathBuf, String> {
    if let Some(path) = std::env::var_os(SOCKET_ENV).filter(|path| !path.is_empty()) {
        return Ok(path.into());
    }
    let instances = instances()?;
    Ok(choose(&instances, &ancestors())?.socket.clone())
}

/// The running compositors, oldest process ID first. Removes sockets that their
/// processes left behind.
fn instances() -> Result<Vec<Instance>, String> {
    let dir = socket_dir()?;
    let entries = match fs::read_dir(&dir) {
        Ok(entries) => entries,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(err) => return Err(format!("cannot read {}: {err}", dir.display())),
    };
    let mut instances = Vec::new();
    for entry in entries.flatten() {
        let socket = entry.path();
        let pid = (socket.file_name().and_then(|name| name.to_str()))
            .and_then(|name| name.strip_suffix(".sock"))
            .and_then(|pid| pid.parse().ok());
        let Some(pid) = pid else { continue };
        if !Path::new(&format!("/proc/{pid}")).exists() {
            let _ = fs::remove_file(&socket);
            continue;
        }
        let parent = parent_pid(pid);
        instances.push(Instance {
            pid,
            socket,
            parent,
        });
    }
    instances.sort_by_key(|instance| instance.pid);
    Ok(instances)
}

/// This process's ancestors, its parent first.
fn ancestors() -> Vec<u32> {
    let mut ancestors = Vec::new();
    let mut pid = std::process::id();
    while let Some(parent) = parent_pid(pid).filter(|&parent| parent != 0) {
        if ancestors.contains(&parent) {
            break;
        }
        ancestors.push(parent);
        pid = parent;
    }
    ancestors
}

/// A process's parent, from `/proc/<pid>/stat`.
fn parent_pid(pid: u32) -> Option<u32> {
    let stat = fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    // The name, in parentheses, may contain spaces and parentheses itself
    let (_, rest) = stat.rsplit_once(')')?;
    rest.split_whitespace().nth(1)?.parse().ok()
}

/// The compositor whose parent is an ancestor of this process (the MCP host that
/// runs this shell, or a shell that ran `agent-compositor serve`), or else the only
/// one.
fn choose<'a>(instances: &'a [Instance], ancestors: &[u32]) -> Result<&'a Instance, String> {
    let ours: Vec<&Instance> = (instances.iter())
        .filter(|instance| {
            instance
                .parent
                .is_some_and(|parent| ancestors.contains(&parent))
        })
        .collect();
    let list = |instances: &[&Instance]| {
        let pids: Vec<String> = instances.iter().map(|i| i.pid.to_string()).collect();
        pids.join(", ")
    };
    match (ours.as_slice(), instances) {
        ([instance], _) => Ok(instance),
        ([], [instance]) => Ok(instance),
        ([], []) => Err("no compositor is running".to_owned()),
        ([], _) => Err(format!(
            "several compositors are running (pids {}), and none was started by this \
             shell or its MCP host; pass --socket or set {SOCKET_ENV} (see `tessera instances`)",
            list(&instances.iter().collect::<Vec<_>>())
        )),
        (_, _) => Err(format!(
            "this shell or its MCP host started several compositors (pids {}); pass --socket \
             or set {SOCKET_ENV} (see `tessera instances`)",
            list(&ours)
        )),
    }
}

fn print_instances(socket: Option<PathBuf>) -> Result<(), Error> {
    let instances = instances()?;
    let chosen = match socket {
        Some(socket) => Some(socket),
        None => find_socket().ok(),
    };
    for instance in &instances {
        let mut line = format!("pid={} socket={}", instance.pid, instance.socket.display());
        if let Some(parent) = instance.parent {
            line += &format!(" parent={parent}");
            if let Ok(name) = fs::read_to_string(format!("/proc/{parent}/comm")) {
                line += &format!(" parent_name={:?}", name.trim_end());
            }
        }
        if chosen.as_ref() == Some(&instance.socket) {
            line += " selected";
        }
        print(&line)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use clap::CommandFactory;

    use super::*;
    use crate::control::protocol::{PointerGestureRequest, TouchRequest, WindowRequest};

    fn instance(pid: u32, parent: u32) -> Instance {
        Instance {
            pid,
            socket: format!("/run/{pid}.sock").into(),
            parent: Some(parent),
        }
    }

    #[test]
    fn chooses_the_hosts_compositor() {
        let instances = [instance(10, 2), instance(11, 3)];
        assert_eq!(choose(&instances, &[5, 3, 1]).unwrap().pid, 11);
        // Not ours, and not alone
        assert!(choose(&instances, &[5, 1]).is_err());
        // Two of ours
        assert!(choose(&[instance(10, 3), instance(11, 3)], &[3]).is_err());
        // The only one
        assert_eq!(choose(&[instance(10, 2)], &[5]).unwrap().pid, 10);
        assert!(choose(&[], &[5]).is_err());
    }

    #[test]
    fn finds_ancestors() {
        let ancestors = ancestors();
        assert_eq!(
            ancestors.first().copied(),
            Some(std::os::unix::process::parent_id())
        );
    }

    #[test]
    fn parses_cli() {
        let cli = Cli::try_parse_from(["tessera", "--json", "run", "-e", "A=b", "app", "--flag"])
            .unwrap();
        assert!(cli.json);
        let Command::Request(Request::Run(args)) = cli.command else {
            panic!("not run");
        };
        assert_eq!(args.env, [("A".to_owned(), "b".to_owned())]);
        assert_eq!(
            (args.program.as_str(), args.args.as_slice()),
            ("app", &["--flag".to_owned()][..])
        );
        assert!(Cli::try_parse_from(["tessera", "wait", "idle", "3", "--timeout", "2"]).is_ok());
        // Negative distances and angles
        let cli = Cli::try_parse_from([
            "tessera",
            "pointer-gesture",
            "pinch",
            "3",
            "--by",
            "-10,5",
            "--rotate",
            "-45",
            "--no-end",
        ])
        .unwrap();
        let Command::Request(Request::PointerGesture(PointerGestureRequest::Pinch(args))) =
            cli.command
        else {
            panic!("not pinch");
        };
        assert_eq!(
            (args.by, args.rotate, args.scale),
            (Some([-10.0, 5.0]), -45.0, 1.0)
        );
        assert!(args.gesture.no_end);
        let json =
            serde_json::to_value(Request::PointerGesture(PointerGestureRequest::Pinch(args)))
                .unwrap();
        assert_eq!(json["args"]["gesture"], "pinch");
        assert_eq!(json["args"]["window"], 3);
        // Ending cancelled and not ending are exclusive
        assert!(
            Cli::try_parse_from([
                "tessera",
                "pointer-gesture",
                "hold",
                "3",
                "--cancel",
                "--no-end"
            ])
            .is_err()
        );
        // Groups
        let cli = Cli::try_parse_from(["tessera", "touch", "tap", "3", "--at", "1,2"]).unwrap();
        assert!(matches!(
            cli.command,
            Command::Request(Request::Touch(TouchRequest::Tap(_)))
        ));
        let cli = Cli::try_parse_from(["tessera", "window", "close", "3"]).unwrap();
        assert!(matches!(
            cli.command,
            Command::Request(Request::Window(WindowRequest::Close(_)))
        ));
        let cli = Cli::try_parse_from(["tessera", "key", "3", "shift", "--hold", "1"]).unwrap();
        let Command::Request(Request::Key(args)) = cli.command else {
            panic!("not key");
        };
        assert_eq!(
            (args.keys.as_slice(), args.hold),
            (&["shift".to_owned()][..], Some(1.0))
        );
        assert!(
            Cli::try_parse_from(["tessera", "key", "3", "a", "--hold", "1", "--repeat", "2"])
                .is_err()
        );
        Cli::command().debug_assert();
    }
}
