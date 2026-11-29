//! The binary's behaviour before it touches podman.

use std::process::Command;

fn bin() -> Command {
    Command::new(env!("CARGO_BIN_EXE_codewhale-container"))
}

#[test]
fn help_and_version_exit_zero() {
    let out = bin().arg("--help").output().unwrap();
    assert!(out.status.success());
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(text.contains("container <doctor|precondition|verify|build>"));
    assert!(text.contains("--auth broker"));

    let out = bin().arg("--version").output().unwrap();
    assert!(out.status.success());
    assert!(String::from_utf8_lossy(&out.stdout).starts_with("codewhale-container "));
}

#[test]
fn usage_errors_exit_two() {
    for args in [
        vec!["container", "bogus"],
        vec!["container"],
        vec!["--auth", "magic"],
        vec!["--git-repo", "a/b"],
        vec!["--no-cache"],
        vec!["--pids", "lots"],
        vec!["container", "verify", "extra"],
    ] {
        let out = bin().args(&args).output().unwrap();
        assert_eq!(out.status.code(), Some(2), "{args:?}");
        assert!(
            String::from_utf8_lossy(&out.stderr).contains("error:"),
            "{args:?}"
        );
    }
}
