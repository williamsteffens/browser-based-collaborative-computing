use std::{
    env,
    io::Write,
    process::{Command, Output, Stdio},
    thread,
};

fn run(input: &[u8], arguments: &[&str]) -> Output {
    let mut command = if let Some(wasm) = env::var_os("BYTE_INVERSION_WASM") {
        let mut command = Command::new("wasmtime");
        command.arg("run").arg(wasm);
        command
    } else {
        Command::new(env!("CARGO_BIN_EXE_byte-inversion"))
    };
    let mut child = command
        .args(arguments)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut stdin = child.stdin.take().unwrap();
    let input = input.to_vec();
    // Drain stdout while feeding stdin so large binary tests cannot deadlock.
    let writer = thread::spawn(move || stdin.write_all(&input));
    let output = child.wait_with_output().unwrap();
    writer.join().unwrap().unwrap();
    output
}

#[test]
fn binary_input_survives_chunk_boundaries_and_repeated_passes() {
    let input: Vec<u8> = (0..=255).cycle().take(150_001).collect();
    for count in [0, 1, 2, 3, 8] {
        let output = run(&input, &[&count.to_string()]);
        assert!(output.status.success(), "{:?}", output.stderr);
        assert!(output.stderr.is_empty());
        let expected: Vec<u8> = input
            .iter()
            .map(|byte| if count % 2 == 0 { *byte } else { !*byte })
            .collect();
        assert_eq!(output.stdout, expected);
    }
}

#[test]
fn empty_input_and_maximum_count_produce_empty_output() {
    let output = run(&[], &["4294967295"]);
    assert!(output.status.success());
    assert!(output.stdout.is_empty());
    assert!(output.stderr.is_empty());
}

#[test]
fn invalid_counts_fail_before_writing_stdout() {
    for args in [
        vec![],
        vec!["-1"],
        vec!["1.5"],
        vec!["abc"],
        vec![""],
        vec!["4294967296"],
        vec!["1", "2"],
    ] {
        let output = run(&[], &args);
        assert!(!output.status.success(), "{args:?}");
        assert!(output.stdout.is_empty());
        assert!(!output.stderr.is_empty());
    }
    let help = run(&[], &["--help"]);
    assert!(help.status.success());
    assert!(help.stdout.is_empty());
    assert!(String::from_utf8_lossy(&help.stderr).contains("Usage:"));
}
