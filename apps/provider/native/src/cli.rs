use clap::Parser;
use runtime::RuntimeKind;
use std::num::NonZeroU64;

#[derive(Parser)]
#[command(about = "Native compute provider")]
pub struct Cli {
    #[arg(long, default_value = "http://127.0.0.1:42069")]
    pub broker: String,
    #[arg(long, default_value = "http-polling")]
    pub transport: transport::TransportKind,
    #[arg(long, default_value = "1000")]
    pub poll_interval_ms: NonZeroU64,
    #[arg(long, value_enum, default_value = "cpu")]
    pub runtime: RuntimeKind,
    /// Keep up to 16 downloaded modules instead of downloading per job.
    #[arg(long)]
    pub module_cache: bool,
}
