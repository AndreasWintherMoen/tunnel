use std::process::Command;

#[test]
fn version_flags_report_the_same_build_without_a_port() {
    let expected = format!(
        "tunnel {} (commit {}, protocol {})\n",
        env!("CARGO_PKG_VERSION"),
        protocol::BUILD_REVISION,
        protocol::PROTOCOL_VERSION
    );
    for flag in ["--version", "-v"] {
        let output = Command::new(env!("CARGO_BIN_EXE_tunnel-client"))
            .arg(flag)
            .output()
            .unwrap();
        assert!(output.status.success(), "{flag}: {:?}", output);
        assert_eq!(String::from_utf8(output.stdout).unwrap(), expected);
        assert!(output.stderr.is_empty());
    }
}
