mod cli;

use broker::{server, state::AppState};
use clap::Parser;
use cli::{Cli, Command};

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let cli = Cli::parse();
    match cli.command {
        Command::Start {
            host,
            port
        } => {
            server::run(
                (host, port).into(),
                AppState::default()
            ).await
        }
    }
}
