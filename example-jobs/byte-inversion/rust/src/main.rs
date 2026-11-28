//! Invert binary stdin repeatedly and write equally sized binary stdout.

use std::{
    env,
    error::Error,
    hint::black_box,
    io::{self, Read, Write},
    process::ExitCode,
};

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("byte-inversion: {error}");
            ExitCode::FAILURE
        }
    }
}

fn run() -> Result<(), Box<dyn Error>> {
    let mut args = env::args().skip(1);
    let count = args.next().ok_or("Expected INVERSION_COUNT")?;
    if args.next().is_some() {
        return Err("Expected exactly one argument: INVERSION_COUNT".into());
    }
    if count == "--help" {
        eprintln!("Usage: byte-inversion INVERSION_COUNT < input > output");
        eprintln!("Invert every input byte INVERSION_COUNT times.");
        eprintln!("Count: 0..4294967295; zero copies stdin unchanged.");
        return Ok(());
    }
    let count: u32 = count
        .parse()
        .map_err(|_| "INVERSION_COUNT must be an integer in 0..4294967295")?;

    let mut input = io::stdin().lock();
    let mut output = io::stdout().lock();
    let mut buffer = [0_u8; 64 * 1024];
    loop {
        let length = input.read(&mut buffer)?;
        if length == 0 {
            break;
        }
        let chunk = &mut buffer[..length];
        for _ in 0..count {
            for byte in chunk.iter_mut() {
                *byte = !*byte;
            }
            // Keep every pass observable instead of reducing it to parity.
            black_box(&mut *chunk);
        }
        output.write_all(chunk)?;
    }
    output.flush()?;
    Ok(())
}
