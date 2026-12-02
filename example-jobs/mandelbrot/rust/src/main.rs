//! Render the Mandelbrot set as a binary grayscale PGM on stdout.

use std::{
    env,
    error::Error,
    io::{self, BufWriter, Read, Write},
    process::ExitCode,
};

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("mandelbrot: {error}");
            ExitCode::FAILURE
        }
    }
}

fn run() -> Result<(), Box<dyn Error>> {
    if let Some(argument) = env::args().nth(1) {
        if argument == "--help" {
            eprintln!("Usage: echo '800 800 1000' | mandelbrot > output.pgm");
            eprintln!("Stdin: WIDTH HEIGHT ITERATIONS (positive integers).");
            eprintln!("Dimensions <= 4096; iterations <= 1000000.");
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
    let width: u32 = values.next().ok_or("Expected width")?.parse()?;
    let height: u32 = values.next().ok_or("Expected height")?.parse()?;
    let limit: u32 = values.next().ok_or("Expected iterations")?.parse()?;
    if values.next().is_some() {
        return Err("Expected exactly three integers".into());
    }
    if !(1..=4096).contains(&width) || !(1..=4096).contains(&height) {
        return Err("Width and height must be in 1..4096".into());
    }
    if !(1..=1_000_000).contains(&limit) {
        return Err("Iterations must be in 1..1000000".into());
    }

    let mut output = BufWriter::new(io::stdout().lock());
    write!(output, "P5\n{width} {height}\n255\n")?;
    let mut row = vec![0; width as usize];
    for y in 0..height {
        let imaginary = (f64::from(y) + 0.5) * 3.0 / f64::from(height) - 1.5;
        for x in 0..width {
            let real = (f64::from(x) + 0.5) * 3.0 / f64::from(width) - 2.0;
            let iterations = escape_iterations(real, imaginary, limit);
            row[x as usize] = if iterations == limit {
                0
            } else {
                (255 - iterations * 255 / limit) as u8
            };
        }
        output.write_all(&row)?;
    }
    output.flush()?;
    Ok(())
}

fn escape_iterations(real: f64, imaginary: f64, limit: u32) -> u32 {
    let (mut zr, mut zi) = (0.0, 0.0);
    let mut iterations = 0;
    while zr * zr + zi * zi <= 4.0 && iterations < limit {
        let next_real = zr * zr - zi * zi + real;
        zi = 2.0 * zr * zi + imaginary;
        zr = next_real;
        iterations += 1;
    }
    iterations
}

#[cfg(test)]
mod tests {
    use super::escape_iterations;

    #[test]
    fn known_points_and_iteration_limit() {
        assert_eq!(escape_iterations(0.0, 0.0, 100), 100);
        assert_eq!(escape_iterations(-1.0, 0.0, 100), 100);
        assert_eq!(escape_iterations(1.0, 0.0, 100), 3);
        assert_eq!(escape_iterations(2.0, 2.0, 100), 1);
        assert_eq!(escape_iterations(1.0, 0.0, 2), 2);
    }
}
