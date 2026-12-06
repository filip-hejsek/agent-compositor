//! The `tessera` CLI, which controls a running agent-compositor from a shell. See
//! `agent_compositor::control`.

fn main() -> std::process::ExitCode {
    agent_compositor::control::cli::main()
}
