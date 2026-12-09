use broker::server::Compression;
use clap::{Parser, Subcommand};
use std::net::IpAddr;

#[derive(Parser)]
#[command(name = "broker", about = "BBCC Broker")]
pub struct Cli {
    #[command(subcommand)]
    pub command: Command,
}

#[derive(Subcommand, Debug)]
pub enum Command {
    /// Start the HTTP server.
    Start {
        #[arg(long, default_value = "127.0.0.1")]
        host: IpAddr,
        #[arg(long, default_value_t = 42069)]
        port: u16,
        #[arg(long, default_value = "http-polling")]
        transport: transport::TransportKind,
        /// Compress module and blob downloads for clients that accept it.
        #[arg(long, value_enum, default_value_t = Compression::None)]
        compression: Compression,
    },
    /// Start the HTTP server with detailed activity logs.
    Debug {
        #[arg(long, default_value = "127.0.0.1")]
        host: IpAddr,
        #[arg(long, default_value_t = 42069)]
        port: u16,
        #[arg(long, default_value = "http-polling")]
        transport: transport::TransportKind,
        /// Compress module and blob downloads for clients that accept it.
        #[arg(long, value_enum, default_value_t = Compression::None)]
        compression: Compression,
    },
}
