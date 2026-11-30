use clap::Parser;
use maclua::cli::{run_cli, Cli};
use tracing_subscriber::EnvFilter;

#[tokio::main]
async fn main() {
    let filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("warn"));
    let _ = tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_target(false)
        .try_init();

    let cli = Cli::parse();
    let is_json = cli.json;
    if let Err(e) = run_cli(cli).await {
        if is_json {
            println!("{}", serde_json::json!({ "error": e.to_string() }));
        }
        eprintln!("error: {e}");
        std::process::exit(1);
    }
}
