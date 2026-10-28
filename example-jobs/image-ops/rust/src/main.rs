//! A WASI command: encoded image on stdin, processed PNG on stdout.

use image::{
    DynamicImage, ExtendedColorType, ImageDecoder, ImageEncoder, ImageReader,
    Limits, codecs::png::PngEncoder,
};
use image_ops::{Image, MAX_IMAGE_BYTES, MAX_OPERATIONS, Operation, process};
use std::{
    env,
    error::Error,
    io::{self, Cursor, Read, Write},
    process::ExitCode,
};

const MAX_INPUT_BYTES: u64 = 64 * 1024 * 1024;
const HELP: &str = "Usage: image-ops [OPERATIONS] < input > output.png

Input: PNG or JPEG on stdin. Output: PNG on stdout.
Operations run left to right and may be repeated:
    --grayscale          Convert RGB to grayscale
    --invert             Invert RGB channels
    --brightness AMOUNT  Add -32768..32767 to RGB, clamped to 0..255
    --flip-horizontal    Mirror each image row
    --help               Show this help on stderr

With no operations, decode the image and re-encode it as PNG.
Errors and help go to stderr; stdout contains only image bytes.";

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("image-ops: {error}");
            ExitCode::FAILURE
        }
    }
}

fn run() -> Result<(), Box<dyn Error>> {
    let mut arguments = env::args().skip(1);
    let mut operations = Vec::new();

    while let Some(argument) = arguments.next() {
        let operation = match argument.as_str() {
            "--help" => {
                eprintln!("{HELP}");
                return Ok(());
            }
            "--grayscale" => Operation::Grayscale,
            "--invert" => Operation::Invert,
            "--flip-horizontal" => Operation::FlipHorizontal,
            "--brightness" => {
                let amount = arguments
                    .next()
                    .ok_or("--brightness requires a signed integer")?
                    .parse::<i16>()
                    .map_err(
                        |_| "--brightness must be an integer in -32768..32767",
                    )?;
                Operation::Brightness(amount)
            }
            _ => return Err(format!("Unknown argument: {argument}").into()),
        };
        operations.push(operation);
        if operations.len() > MAX_OPERATIONS {
            return Err("At most 64 operations are supported".into());
        }
    }

    // Read one extra byte to detect oversized input without reading it all.
    let mut encoded = Vec::new();
    io::stdin()
        .lock()
        .take(MAX_INPUT_BYTES + 1)
        .read_to_end(&mut encoded)?;
    if encoded.len() as u64 > MAX_INPUT_BYTES {
        return Err("Encoded input exceeds the 64 MiB limit".into());
    }

    let mut limits = Limits::default();
    limits.max_image_width = Some(MAX_IMAGE_BYTES as u32 / 4);
    limits.max_image_height = Some(MAX_IMAGE_BYTES as u32 / 4);
    limits.max_alloc = Some(128 * 1024 * 1024);

    let mut reader =
        ImageReader::new(Cursor::new(&encoded)).with_guessed_format()?;
    reader.limits(limits);
    let decoder = reader.into_decoder()?;
    let (width, height) = decoder.dimensions();
    let pixel_bytes = u64::from(width) * u64::from(height);
    if pixel_bytes == 0 || pixel_bytes > MAX_IMAGE_BYTES as u64 / 4 {
        return Err("Decoded RGBA image must fit within 64 MiB".into());
    }

    let pixels = DynamicImage::from_decoder(decoder)?.into_rgba8();
    drop(encoded);
    let output = process(
        Image {
            width,
            height,
            pixels: pixels.into_raw(),
        },
        operations,
    )?;

    let mut stdout = io::stdout().lock();
    PngEncoder::new(&mut stdout).write_image(
        &output.pixels,
        output.width,
        output.height,
        ExtendedColorType::Rgba8,
    )?;
    stdout.flush()?;
    Ok(())
}
