use std::process::Command;

#[test]
fn version_flags_print_only_the_package_version() {
    let expected = concat!("tunnel ", env!("CARGO_PKG_VERSION"), "\n").as_bytes();
    for flag in ["--version", "-v"] {
        let output = Command::new(env!("CARGO_BIN_EXE_tunnel-client"))
            .arg(flag)
            .output()
            .unwrap();
        assert!(output.status.success(), "{flag}: {:?}", output);
        assert_eq!(output.stdout, expected);
        assert!(output.stderr.is_empty());
    }
}
