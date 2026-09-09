use super::static_command::{is_parseable, static_simple_words};

#[test]
fn accepts_plain_static_argv() {
    assert_eq!(
        static_simple_words("cargo test --workspace"),
        Some(vec!["cargo".into(), "test".into(), "--workspace".into()])
    );
}

#[test]
fn accepts_whole_quoted_literal_argument() {
    assert_eq!(
        static_simple_words("git commit -m 'plain message'"),
        Some(vec![
            "git".into(),
            "commit".into(),
            "-m".into(),
            "plain message".into()
        ])
    );
}

#[test]
fn rejects_every_non_simple_shell_shape() {
    for source in [
        "cargo test; echo done",
        "cargo test && echo done",
        "cargo test || echo failed",
        "cargo test | tail -5",
        "cargo test > out.log",
        "cargo test < input.txt",
        "cargo test $(printf dynamic)",
        "cargo test $FLAGS",
        "cargo test\necho done",
        "cargo test <<EOF\nbody\nEOF",
        "FOO=bar cargo test",
        "bash -c 'cargo test'",
        "sh script.sh",
        "cargo test *.rs",
        "cargo test foo\\ bar",
        "cargo test \"unfinished",
    ] {
        assert_eq!(static_simple_words(source), None, "source: {source:?}");
    }
}

#[test]
fn distinguishes_parse_failure_from_generic_shape() {
    assert!(is_parseable("cargo test && echo done"));
    assert!(!is_parseable("cargo test ("));
}
