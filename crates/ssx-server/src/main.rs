use clap::Parser;

mod native_search;
#[derive(Parser)]
#[command(about = "SlopSearX native HTTP server")]
struct Args {
    #[arg(long, default_value = "127.0.0.1:0")]
    listen: std::net::SocketAddr,
    /// Serve native search using the configured Valkey store and selected adapters.
    #[arg(long, requires = "engine")]
    native_search: bool,
    /// Enable an adapter for the native search runtime. Repeat to select several.
    #[arg(long, requires = "native_search")]
    engine: Vec<String>,
}
#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    let args = Args::parse();
    if args.native_search {
        return native_search::serve(args.listen, args.engine).await;
    }
    if !args.listen.ip().is_loopback() {
        return Err("foundation listener must be loopback".into());
    }
    let listener = tokio::net::TcpListener::bind(args.listen).await?;
    println!(
        "{}",
        serde_json::json!({"address": listener.local_addr()?.to_string(), "mode": "foundation"})
    );
    axum_serve(listener).await?;
    Ok(())
}
async fn axum_serve(listener: tokio::net::TcpListener) -> Result<(), std::io::Error> {
    ssx_http::serve(listener, ssx_infra::foundation_runtime()).await
}
