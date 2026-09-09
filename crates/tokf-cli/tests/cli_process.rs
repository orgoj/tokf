#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use std::io::Write;
use std::process::{Output, Stdio};

use common::TestHome;
use tempfile::TempDir;

const PROTOCOL_ARGS: &[&str] = &[
    "process",
    "--protocol",
    "cca-v1",
    "--return-processor-status",
];

fn run(home: &TestHome, cwd: &std::path::Path, args: &[&str], input: &[u8]) -> Output {
    let mut child = home
        .cmd()
        .current_dir(cwd)
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn tokf process");
    child
        .stdin
        .take()
        .unwrap()
        .write_all(input)
        .expect("write captured input");
    child.wait_with_output().expect("wait for tokf process")
}

fn protocol_args<'a>(command: &'a str, exit_code: &'a str) -> Vec<&'a str> {
    let mut args = PROTOCOL_ARGS.to_vec();
    args.extend(["--command", command, "--exit-code", exit_code]);
    args
}

fn setup_filter(run_override: bool) -> TempDir {
    let dir = TempDir::new().unwrap();
    let filters = dir.path().join(".tokf/filters");
    std::fs::create_dir_all(&filters).unwrap();
    let run = if run_override {
        "run = \"touch tokf-must-not-execute\"\n"
    } else {
        ""
    };
    std::fs::write(
        filters.join("echo.toml"),
        format!("command = \"echo\"\n{run}[on_success]\noutput = \"filtered\""),
    )
    .unwrap();
    dir
}

fn long_output() -> String {
    (0..80)
        .map(|i| format!("ordinary output line {i}"))
        .collect::<Vec<_>>()
        .join("\n")
        + "\n"
}

#[test]
fn protocol_probe_is_exact_and_nonexecuting() {
    let home = TestHome::new();
    let supported = home
        .cmd()
        .args(["process", "--supports-protocol", "cca-v1"])
        .output()
        .unwrap();
    assert!(supported.status.success());
    assert!(supported.stdout.is_empty());
    assert!(supported.stderr.is_empty());

    let unsupported = home
        .cmd()
        .args(["process", "--supports-protocol", "cca-v2"])
        .output()
        .unwrap();
    assert_eq!(unsupported.status.code(), Some(1));

    let bad_protocol = run(
        &home,
        home.path(),
        &[
            "process",
            "--protocol",
            "cca-v2",
            "--return-processor-status",
            "--command",
            "unknown",
            "--exit-code",
            "0",
        ],
        b"payload\n",
    );
    assert_eq!(bad_protocol.status.code(), Some(70));
    assert!(bad_protocol.stdout.is_empty());
}

#[test]
fn processor_status_is_independent_from_payload_status_127() {
    let home = TestHome::new();
    let input = b"command could not be found\n";
    let out = run(&home, home.path(), &protocol_args("unknown", "127"), input);
    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(stdout.contains("exit code 127"));
    assert!(stdout.contains("command could not be found"));
    assert!(!stdout.contains("Error: Exit code 127"));
}

#[test]
fn standalone_no_mask_returns_the_supplied_status() {
    let home = TestHome::new();
    let out = run(
        &home,
        home.path(),
        &[
            "--no-mask-exit-code",
            "process",
            "--command",
            "unknown",
            "--exit-code",
            "23",
        ],
        b"failed without a recognized pattern\n",
    );
    assert_eq!(out.status.code(), Some(23));
}

#[test]
fn complete_raw_payload_is_written_and_flushed() {
    let home = TestHome::new();
    let mut input = vec![b'x'; 1024 * 1024];
    input.extend_from_slice(b"\n\nfinal\n");
    let mut args = protocol_args("unknown", "0");
    args.insert(0, "--no-filter");
    let out = run(&home, home.path(), &args, &input);
    assert!(out.status.success());
    assert_eq!(out.stdout, input);
}

#[cfg(unix)]
#[test]
fn stdout_failure_returns_fixed_processor_status() {
    let home = TestHome::new();
    let full = std::fs::OpenOptions::new()
        .write(true)
        .open("/dev/full")
        .unwrap();
    let mut child = home
        .cmd()
        .args(protocol_args("unknown", "0"))
        .stdin(Stdio::piped())
        .stdout(Stdio::from(full))
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child.stdin.take().unwrap().write_all(b"payload\n").unwrap();
    let out = child.wait_with_output().unwrap();
    assert_eq!(out.status.code(), Some(70));
}

#[test]
fn invalid_utf8_passes_through_byte_for_byte() {
    let home = TestHome::new();
    let input = b"valid\n\xff\xfe\0tail\n";
    let out = run(&home, home.path(), &protocol_args("unknown", "0"), input);
    assert!(out.status.success());
    assert_eq!(out.stdout, input);
}

#[test]
fn dedicated_filter_records_exact_raw_history() {
    let home = TestHome::new();
    let work = setup_filter(false);
    let input = b"raw output with final newline\n";
    let out = run(&home, work.path(), &protocol_args("echo hello", "0"), input);
    assert!(out.status.success());
    assert!(String::from_utf8_lossy(&out.stdout).contains("filtered"));

    let raw = home
        .cmd()
        .current_dir(work.path())
        .args(["raw", "last"])
        .output()
        .unwrap();
    assert!(raw.status.success());
    assert_eq!(raw.stdout, input);
}

#[test]
fn compound_and_multiline_commands_use_generic_summary() {
    let home = TestHome::new();
    let input = long_output();
    for command in ["unknown; echo done", "unknown\necho done"] {
        let out = run(
            &home,
            home.path(),
            &protocol_args(command, "0"),
            input.as_bytes(),
        );
        assert!(out.status.success());
        let stdout = String::from_utf8_lossy(&out.stdout);
        assert!(stdout.contains("[tokf summary]"), "stdout: {stdout}");
        assert!(out.stdout.len() < input.len());
    }
}

#[test]
fn generic_routing_keeps_false_green_errors_and_test_failures_visible() {
    let home = TestHome::new();
    let mut warning = long_output();
    warning.push_str("warning: wrapper hid a problem\n");
    let error_out = run(
        &home,
        home.path(),
        &protocol_args("unknown && other", "0"),
        warning.as_bytes(),
    );
    let error_stdout = String::from_utf8_lossy(&error_out.stdout);
    assert!(error_stdout.contains("[tokf err]"));
    assert!(error_stdout.contains("warning: wrapper hid a problem"));

    let mut failure = long_output();
    failure.push_str("not ok 1 - hidden test failure\n");
    let test_out = run(
        &home,
        home.path(),
        &protocol_args("unknown && other", "0"),
        failure.as_bytes(),
    );
    let test_stdout = String::from_utf8_lossy(&test_out.stdout);
    assert!(test_stdout.contains("[tokf test]"));
    assert!(test_stdout.contains("not ok 1 - hidden test failure"));
}

#[test]
fn supplied_source_and_filter_run_override_are_never_executed() {
    let home = TestHome::new();
    let work = setup_filter(true);
    let input = long_output();
    let source = "echo $(touch source-must-not-execute)";
    let dynamic = run(
        &home,
        work.path(),
        &protocol_args(source, "0"),
        input.as_bytes(),
    );
    assert!(dynamic.status.success());
    assert!(!work.path().join("source-must-not-execute").exists());

    let overridden = run(
        &home,
        work.path(),
        &protocol_args("echo hello", "0"),
        input.as_bytes(),
    );
    assert!(overridden.status.success());
    assert!(!work.path().join("tokf-must-not-execute").exists());
}

#[test]
fn parser_and_history_failures_return_raw_with_processor_failure() {
    let home = TestHome::new();
    let input = b"raw must survive\n";
    let parse = run(&home, home.path(), &protocol_args("unknown (", "0"), input);
    assert_eq!(parse.status.code(), Some(70));
    assert_eq!(parse.stdout, input);

    let work = setup_filter(false);
    let mut cmd = home.cmd();
    cmd.env("TOKF_DB_PATH", "/dev/null/tokf/tracking.db");
    let mut child = cmd
        .current_dir(work.path())
        .args(protocol_args("echo hello", "0"))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child.stdin.take().unwrap().write_all(input).unwrap();
    let history = child.wait_with_output().unwrap();
    assert_eq!(history.status.code(), Some(70));
    assert_eq!(history.stdout, input);
}
