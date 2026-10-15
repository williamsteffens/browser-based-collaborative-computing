use clap::Parser;
use std::num::NonZeroU64;

#[derive(Parser)]
#[command(about = "Native CPU vector-add provider")]
pub struct Cli {
    #[arg(long, default_value = "http-polling")]
    pub transport: transport::TransportKind,
    #[arg(long, default_value = "http://127.0.0.1:42069")]
    pub broker: String,
    #[arg(long, default_value = "1000")]
    pub poll_interval_ms: NonZeroU64,
}
