use std::{
    env,
    io::Write,
    process::{Command, Output, Stdio},
};

fn run(input: &[u8], arguments: &[&str]) -> Output {
    let mut command = if let Some(wasm) = env::var_os("MONTE_CARLO_WASM") {
        let mut command = Command::new("wasmtime");
        command.arg("run").arg(wasm);
        command
    } else {
        Command::new(env!("CARGO_BIN_EXE_monte-carlo"))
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
fn seeded_estimate_is_reproducible_and_close_to_pi() {
    let output = run(b"100000 42\n", &[]);
    assert!(output.status.success());
    assert!(output.stderr.is_empty());
    assert_eq!(output.stdout, b"3.140640000000\n");
    assert_eq!(output.stdout, run(b"100000 42", &[]).stdout);
    let estimate: f64 = String::from_utf8(output.stdout)
        .unwrap()
        .trim()
        .parse()
        .unwrap();
    assert!((estimate - std::f64::consts::PI).abs() < 0.02);
}

#[test]
fn supports_zero_and_maximum_seed() {
    for input in ["1 0", "1 18446744073709551615"] {
        let output = run(input.as_bytes(), &[]);
        assert!(output.status.success());
        assert!(output.stderr.is_empty());
        assert!(
            output.stdout == b"0.000000000000\n"
                || output.stdout == b"4.000000000000\n"
        );
    }
}

#[test]
fn rejects_invalid_input_without_results() {
    for input in [
        "",
        "10",
        "0 42",
        "1000000001 42",
        "-1 42",
        "10 -1",
        "a 42",
        "10 18446744073709551616",
        "10 42 1",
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
