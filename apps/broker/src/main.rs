mod cli;

use broker::{server, state::AppState};
use clap::Parser;
use cli::{Cli, Command};
use std::io::{self, IsTerminal};

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let cli = Cli::parse();
    let (host, port, transport, level) = match cli.command {
        Command::Start {
            host,
            port,
            transport,
        } => (host, port, transport, tracing::Level::INFO),
        Command::Debug {
            host,
            port,
            transport,
        } => (host, port, transport, tracing::Level::DEBUG),
    };

    let (color, reset) = if io::stdout().is_terminal()
        && std::env::var_os("NO_COLOR").is_none()
    {
        ("\x1b[1;96m", "\x1b[0m")
    } else {
        ("", "")
    };

    println!(
        r"{color}
 ███████████  ███████████    █████████    █████████                            
░░███░░░░░███░░███░░░░░███  ███░░░░░███  ███░░░░░███                           
 ░███    ░███ ░███    ░███ ███     ░░░  ███     ░░░                            
 ░██████████  ░██████████ ░███         ░███                                    
 ░███░░░░░███ ░███░░░░░███░███         ░███                                    
 ░███    ░███ ░███    ░███░░███     ███░░███     ███                           
 ███████████  ███████████  ░░█████████  ░░█████████                            
░░░░░░░░░░░  ░░░░░░░░░░░    ░░░░░░░░░    ░░░░░░░░░                             
                                                                               
 ███████████  ███████████      ███████    █████   ████ ██████████ ███████████  
░░███░░░░░███░░███░░░░░███   ███░░░░░███ ░░███   ███░ ░░███░░░░░█░░███░░░░░███ 
 ░███    ░███ ░███    ░███  ███     ░░███ ░███  ███    ░███    ░  ░███    ░███ 
 ░██████████  ░██████████  ░███      ░███ ░███████     ░██████    ░██████████  
 ░███░░░░░███ ░███░░░░░███ ░███      ░███ ░███░░███    ░███░░     ░███░░░░░███ 
 ░███    ░███ ░███    ░███ ░░███     ███  ░███ ░░███   ░███     █ ░███    ░███ 
 ███████████  █████   █████ ░░░███████░   █████ ░░████ ██████████ █████   █████
░░░░░░░░░░░  ░░░░░   ░░░░░    ░░░░░░░    ░░░░░   ░░░░ ░░░░░░░░░░ ░░░░░   ░░░░░ 
{reset}",
    );

    // Keep dependency logs quiet while enabling the broker's own debug events.
    let filter = tracing_subscriber::filter::Targets::new()
        .with_default(tracing::Level::WARN)
        .with_target("broker", level);

    use tracing_subscriber::prelude::*;

    tracing_subscriber::registry()
        .with(filter)
        .with(tracing_subscriber::fmt::layer().with_target(false))
        .init();

    tracing::debug!("debug activity logging enabled");

    server::run((host, port).into(), AppState::default(), transport).await
}
