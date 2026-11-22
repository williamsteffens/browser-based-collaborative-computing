//! A command-line tool to add two signed 32-bit integers
//!
//! Reads two whitespace-separated i32 values from stdin and writes their wrapping sum to stdout

use std::{
    env,
    error::Error,
    io::{self, Read, Write},
    process::ExitCode,
};

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("add: {error}");
            ExitCode::FAILURE
        }
    }
}

fn run() -> Result<(), Box<dyn Error>> {
    if let Some(argument) = env::args().nth(1) {
        if argument == "--help" {
            eprintln!("Usage: echo '10 23' | add");
            eprintln!("Read two signed 32-bit integers from stdin.");
            eprintln!("Write their wrapping sum to stdout.");
            return Ok(());
        }
        return Err(format!("Unknown argument: {argument}").into());
    }

    let mut input = String::new();
    io::stdin().lock().take(129).read_to_string(&mut input)?;
    if input.len() > 128 {
        return Err("Input exceeds the 128-byte limit".into());
    }

    let mut values = input.split_whitespace();
    let left: i32 = values.next().ok_or("Expected two integers")?.parse()?;
    let right: i32 = values.next().ok_or("Expected two integers")?.parse()?;
    if values.next().is_some() {
        return Err("Expected exactly two integers".into());
    }

    // Use signed 32-bit wraparound for overflowing sums.
    writeln!(io::stdout().lock(), "{}", left.wrapping_add(right))?;
    Ok(())
}
