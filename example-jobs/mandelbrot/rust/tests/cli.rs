use std::{
    env,
    io::Write,
    process::{Command, Output, Stdio},
};

fn run(input: &[u8], arguments: &[&str]) -> Output {
    let mut command = if let Some(wasm) = env::var_os("MANDELBROT_WASM") {
        let mut command = Command::new("wasmtime");
        command.arg("run").arg(wasm);
        command
    } else {
        Command::new(env!("CARGO_BIN_EXE_mandelbrot"))
    };
    let mut child = command
        .args(arguments)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child.stdin.take().unwrap().write_all(input).unwrap();
    child.wait_with_output().unwrap()
}

#[test]
fn renders_known_pixels_and_pgm_header() {
    let output = run(b"3 1 10\n", &[]);
    assert!(output.status.success());
    assert!(output.stderr.is_empty());
    assert_eq!(output.stdout, b"P5\n3 1\n255\n\x00\x00\x80");

    let output = run(b"3 3 10", &[]);
    assert!(output.status.success());
    let pixels = output.stdout.strip_prefix(b"P5\n3 3\n255\n").unwrap();
    assert_eq!(pixels.len(), 9);
    assert_eq!(&pixels[..3], &pixels[6..]);
    assert_eq!(pixels[4], 0);
}

#[test]
fn rejects_invalid_input_without_image_output() {
    for input in [
        "",
        "3",
        "3 3",
        "0 3 10",
        "3 0 10",
        "4097 1 10",
        "1 4097 10",
        "3 3 0",
        "3 3 1000001",
        "-1 3 10",
        "a 3 10",
        "3 3 10 1",
    ] {
        let output = run(input.as_bytes(), &[]);
        assert!(!output.status.success(), "{input}");
        assert!(output.stdout.is_empty());
        assert!(!output.stderr.is_empty());
    }
    let output = run(&[b' '; 129], &[]);
    assert!(!output.status.success());
    assert!(output.stdout.is_empty());
}

#[test]
fn help_and_unknown_arguments_keep_stdout_empty() {
    let output = run(&[], &["--help"]);
    assert!(output.status.success());
    assert!(output.stdout.is_empty());
    assert!(String::from_utf8_lossy(&output.stderr).contains("Usage:"));

    let output = run(&[], &["--unknown"]);
    assert!(!output.status.success());
    assert!(output.stdout.is_empty());
    assert!(!output.stderr.is_empty());
}
