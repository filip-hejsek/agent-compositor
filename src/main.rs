//! Runs the compositor as an MCP server on stdin and stdout. Logs go to stderr.

fn main() -> Result<(), Box<dyn std::error::Error>> {
    // stdout is for the MCP connection only
    let builder = tracing_subscriber::fmt().with_writer(std::io::stderr);
    if let Ok(env_filter) = tracing_subscriber::EnvFilter::try_from_default_env() {
        builder.with_env_filter(env_filter).init();
    } else {
        builder.init();
    }

    agent_compositor::mcp::run_stdio()
}
