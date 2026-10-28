//! The same stdin/stdout checks run against native and WASI executables.

use image::{
    ExtendedColorType, ImageEncoder, ImageFormat, codecs::png::PngEncoder,
};
use std::{
    env,
    io::{Cursor, Write},
    process::{Command, Output, Stdio},
};

fn run(input: &[u8], arguments: &[&str]) -> Output {
    let mut command = if let Some(wasm) = env::var_os("IMAGE_OPS_WASM") {
        let mut command = Command::new("wasmtime");
        command.arg("run").arg(wasm);
        command
    } else {
        Command::new(env!("CARGO_BIN_EXE_image-ops"))
    };
    let mut child = command
        .args(arguments)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("Could not start image command");

    // Closing stdin signals EOF to the command before collecting its output.
    child.stdin.take().unwrap().write_all(input).unwrap();
    child.wait_with_output().unwrap()
}

fn png() -> Vec<u8> {
    let mut encoded = Vec::new();
    PngEncoder::new(&mut encoded)
        .write_image(
            &[255, 0, 0, 77, 0, 255, 0, 99],
            2,
            1,
            ExtendedColorType::Rgba8,
        )
        .unwrap();
    encoded
}

#[test]
fn four_operations_round_trip_through_stdin_and_stdout() {
    let output = run(
        &png(),
        &[
            "--grayscale",
            "--invert",
            "--brightness",
            "20",
            "--flip-horizontal",
        ],
    );
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr),
    );
    assert!(output.stderr.is_empty());
    assert_eq!(
        image::guess_format(&output.stdout).unwrap(),
        ImageFormat::Png
    );
    let image = image::load_from_memory(&output.stdout)
        .unwrap()
        .into_rgba8();
    assert_eq!(image.dimensions(), (2, 1));
    assert_eq!(image.into_raw(), [125, 125, 125, 99, 199, 199, 199, 77]);
}

#[test]
fn no_operations_preserve_decoded_pixels() {
    let input = png();
    let output = run(&input, &[]);
    assert!(output.status.success());
    assert_eq!(
        image::load_from_memory(&output.stdout)
            .unwrap()
            .into_rgba8(),
        image::load_from_memory(&input).unwrap().into_rgba8(),
    );
}

#[test]
fn jpeg_input_is_returned_as_png() {
    let pixels = image::RgbImage::from_pixel(2, 2, image::Rgb([80, 120, 160]));
    let mut input = Cursor::new(Vec::new());
    pixels.write_to(&mut input, ImageFormat::Jpeg).unwrap();
    let output = run(input.get_ref(), &[]);
    assert!(output.status.success());
    assert_eq!(
        image::guess_format(&output.stdout).unwrap(),
        ImageFormat::Png
    );
    let decoded = image::load_from_memory(&output.stdout).unwrap();
    assert_eq!((decoded.width(), decoded.height()), (2, 2));
}

#[test]
fn bad_input_and_arguments_fail_without_stdout_image_data() {
    for (input, arguments) in [
        (b"not an image".as_slice(), vec![]),
        (b"".as_slice(), vec![]),
        (b"".as_slice(), vec!["--unknown"]),
        (b"".as_slice(), vec!["--brightness"]),
        (b"".as_slice(), vec!["--brightness", "32768"]),
        (b"".as_slice(), vec!["--brightness", "abc"]),
    ] {
        let output = run(input, &arguments);
        assert!(!output.status.success());
        assert!(output.stdout.is_empty());
        let error = String::from_utf8_lossy(&output.stderr);
        assert!(error.contains("image-ops:"));
    }
}

#[test]
fn help_uses_stderr_and_does_not_require_an_image() {
    let output = run(&[], &["--help"]);
    assert!(output.status.success());
    assert!(output.stdout.is_empty());
    assert!(String::from_utf8_lossy(&output.stderr).contains("Usage:"));
}
