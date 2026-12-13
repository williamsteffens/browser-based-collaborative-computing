use clap::{Parser, Subcommand, ValueEnum};
use std::net::IpAddr;

#[derive(Parser)]
#[command(name = "broker", about = "BBCC Broker")]
pub struct Cli {
    #[command(subcommand)]
    pub command: Command,
}

#[derive(Clone, Copy, Debug, ValueEnum)]
pub enum SchedulerKind {
    Heft,
    Fifo,
}

impl SchedulerKind {
    pub fn into_scheduler(self) -> scheduler::Scheduler {
        match self {
            Self::Heft => scheduler::Scheduler::default(),
            Self::Fifo => scheduler::Scheduler::Fifo(Default::default()),
        }
    }
}

#[derive(Subcommand, Debug)]
pub enum Command {
    /// Start the HTTP server
    Start {
        #[arg(long, default_value = "127.0.0.1")]
        host: IpAddr,
        #[arg(long, default_value_t = 42069)]
        port: u16,
        #[arg(long, default_value = "http-polling")]
        transport: transport::TransportKind,
        #[arg(long, value_enum, default_value = "heft")]
        scheduler: SchedulerKind,
    },
    /// Start the HTTP server with detailed activity logs
    Debug {
        #[arg(long, default_value = "127.0.0.1")]
        host: IpAddr,
        #[arg(long, default_value_t = 42069)]
        port: u16,
        #[arg(long, default_value = "http-polling")]
        transport: transport::TransportKind,
        #[arg(long, value_enum, default_value = "heft")]
        scheduler: SchedulerKind,
    },
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn selects_scheduler_for_start_and_debug() {
        for command in ["start", "debug"] {
            for args in [
                vec!["broker", command],
                vec!["broker", command, "--scheduler", "heft"],
                vec!["broker", command, "--scheduler", "fifo"],
            ] {
                let expected = if args.last() == Some(&"fifo") {
                    "fifo"
                } else {
                    "heft"
                };
                let cli = Cli::try_parse_from(args).unwrap();
                let scheduler = match cli.command {
                    Command::Start { scheduler, .. }
                    | Command::Debug { scheduler, .. } => scheduler,
                };
                assert_eq!(scheduler.into_scheduler().strategy(), expected);
            }
            assert!(
                Cli::try_parse_from([
                    "broker",
                    command,
                    "--scheduler",
                    "unknown",
                ])
                .is_err()
            );
        }
    }
}
