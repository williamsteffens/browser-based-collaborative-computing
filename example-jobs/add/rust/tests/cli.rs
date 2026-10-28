use std::{
    env,
    io::Write,
    process::{Command, Output, Stdio},
};

fn run(input: &[u8], arguments: &[&str]) -> Output {
    let mut command = if let Some(wasm) = env::var_os("ADD_WASM") {
        let mut command = Command::new("wasmtime");
        command.arg("run").arg(wasm);
        command
    } else {
        Command::new(env!("CARGO_BIN_EXE_add"))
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
fn sums_signed_values_and_wraps_on_overflow() {
    for (input, expected) in [
        ("10 23\n", "33\n"),
        ("-10\n23\t", "13\n"),
        ("2147483647 1", "-2147483648\n"),
        ("-2147483648 -1", "2147483647\n"),
    ] {
        let output = run(input.as_bytes(), &[]);
        assert!(output.status.success());
        assert_eq!(output.stdout, expected.as_bytes());
        assert!(output.stderr.is_empty());
    }
}

#[test]
fn invalid_input_returns_nonzero_status_and_stderr() {
    for input in ["", "10", "1 2 3", "abc 2", "2147483648 0"] {
        let output = run(input.as_bytes(), &[]);
        assert!(!output.status.success());
        assert!(output.stdout.is_empty());
        assert!(String::from_utf8_lossy(&output.stderr).contains("add:"));
    }
    let output = run(&[b' '; 129], &[]);
    assert!(!output.status.success());
    assert!(output.stdout.is_empty());
}

#[test]
fn help_and_unknown_arguments_do_not_produce_results() {
    let help = run(&[], &["--help"]);
    assert!(help.status.success());
    assert!(help.stdout.is_empty());
    assert!(String::from_utf8_lossy(&help.stderr).contains("Usage:"));

    let unknown = run(&[], &["--unknown"]);
    assert!(!unknown.status.success());
    assert!(unknown.stdout.is_empty());
    assert!(!unknown.stderr.is_empty());
}
