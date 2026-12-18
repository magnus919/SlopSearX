use clap::Parser;

mod native_search;
mod workflow_console;

#[derive(Parser)]
#[command(version, about = "SlopSearX native HTTP server")]
struct Args {
    #[arg(long, default_value = "127.0.0.1:0")]
    listen: std::net::SocketAddr,
    /// Allow a non-loopback address supplied with --listen.
    #[arg(long)]
    allow_non_loopback: bool,
    // Preserve invocations from the initial opt-in server.
    #[arg(long = "native-search", hide = true)]
    _native_search: bool,
    /// Select an enabled adapter. Repeat to narrow the configured set.
    #[arg(long)]
    engine: Vec<String>,
    /// Serve the opt-in saved-workflow TLS listener instead of public HTTP.
    #[arg(long, conflicts_with = "engine")]
    workflow_console: bool,
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    let args = Args::parse();
    if args.workflow_console {
        workflow_console::serve(args.listen, args.allow_non_loopback).await
    } else {
        native_search::serve(args.listen, args.engine, args.allow_non_loopback).await
    }
}
