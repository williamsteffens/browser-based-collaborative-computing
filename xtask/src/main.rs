use std::process::{self, Command};

fn main() {
    match std::env::args().nth(1).as_deref() {
        Some("ci") => {
            run(&["fmt", "--all", "--", "--check"]);
            run(&[
                "clippy",
                "--workspace",
                "--all-targets",
                "--locked",
                "--",
                "-D",
                "warnings",
            ]);
            run(&["test", "--workspace", "--locked"]);
        }
        _ => {
            eprintln!("Usage: cargo xtask ci");
            process::exit(1);
        }
    }
}

fn run(args: &[&str]) {
    let cargo = std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into());

    let status = Command::new(cargo)
        .args(args)
        .status()
        .unwrap_or_else(|error| {
            eprintln!("Failed to run cargo {}: {error}", args.join(" "));
            process::exit(1);
        });

    if !status.success() {
        process::exit(status.code().unwrap_or(1));
    }
}
