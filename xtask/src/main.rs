use std::process::{self, Command};

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let fix = match args.as_slice() {
        [command] if command == "ci" => false,
        [command, flag] if command == "ci" && flag == "--fix" => true,
        _ => {
            eprintln!("Usage: cargo ci [--fix]");
            process::exit(1);
        }
    };

    if fix {
        run(&["fmt", "--all"]);
        run(&[
            "clippy",
            "--fix",
            "--allow-dirty",
            "--allow-staged",
            "--workspace",
            "--all-targets",
            "--locked",
        ]);
        // Clippy suggestions may need formatting before the checks run.
        run(&["fmt", "--all"]);
    }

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

fn run(args: &[&str]) {
    let cargo = std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into());

    let status =
        Command::new(cargo)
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
