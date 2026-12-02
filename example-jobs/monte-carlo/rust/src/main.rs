//! Estimate pi with seeded Monte Carlo sampling of a unit square.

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
            eprintln!("monte-carlo: {error}");
            ExitCode::FAILURE
        }
    }
}

fn run() -> Result<(), Box<dyn Error>> {
    if let Some(argument) = env::args().nth(1) {
        if argument == "--help" {
            eprintln!("Usage: echo '1000000 42' | monte-carlo");
            eprintln!("Stdin: SAMPLES SEED (unsigned integers).");
            eprintln!("Samples: 1..1000000000; seed: any u64, including zero.");
            eprintln!("Stdout: pi estimate with 12 decimal places.");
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
    let samples: u64 = values.next().ok_or("Expected samples")?.parse()?;
    let mut seed: u64 = values.next().ok_or("Expected seed")?.parse()?;
    if values.next().is_some() {
        return Err("Expected exactly two integers".into());
    }
    if !(1..=1_000_000_000).contains(&samples) {
        return Err("Samples must be in 1..1000000000".into());
    }

    let mut inside = 0_u64;
    for _ in 0..samples {
        let x = random_unit(&mut seed);
        let y = random_unit(&mut seed);
        if x * x + y * y <= 1.0 {
            inside += 1;
        }
    }
    let pi = 4.0 * inside as f64 / samples as f64;
    writeln!(io::stdout().lock(), "{pi:.12}")?;
    Ok(())
}

fn random_unit(state: &mut u64) -> f64 {
    // SplitMix64 gives reproducible samples without OS randomness.
    *state = state.wrapping_add(0x9e3779b97f4a7c15);
    let mut bits = *state;
    bits = (bits ^ (bits >> 30)).wrapping_mul(0xbf58476d1ce4e5b9);
    bits = (bits ^ (bits >> 27)).wrapping_mul(0x94d049bb133111eb);
    bits ^= bits >> 31;
    (bits >> 11) as f64 / (1_u64 << 53) as f64
}

#[cfg(test)]
mod tests {
    use super::random_unit;

    #[test]
    fn splitmix64_reference_sequence_from_zero() {
        let mut state = 0;
        for bits in [0xe220a8397b1dcdaf_u64, 0x6e789e6aa1b965f4] {
            let expected = (bits >> 11) as f64 / (1_u64 << 53) as f64;
            assert_eq!(random_unit(&mut state), expected);
            assert!((0.0..1.0).contains(&expected));
        }
    }
}
