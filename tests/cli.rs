use std::process::Command;

fn flint_bin() -> Command {
    Command::new(env!("CARGO_BIN_EXE_flint"))
}

#[test]
fn test_version() {
    let output = flint_bin().arg("--version").output().unwrap();
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(output.status.success());
    assert!(stdout.contains("flint"));
    assert!(stdout.contains("0.1.0"));
}

#[test]
fn test_help() {
    let output = flint_bin().arg("--help").output().unwrap();
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(output.status.success());
    assert!(stdout.contains("--version"));
    assert!(stdout.contains("--prompt"));
    assert!(stdout.contains("--base-url"));
    assert!(stdout.contains("--model"));
}

#[test]
fn test_print_system() {
    let output = flint_bin().arg("--print-system").output().unwrap();
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(output.status.success());
    assert!(stdout.contains("You are an expert coding assistant"));
    assert!(stdout.contains("read"));
    assert!(stdout.contains("write"));
    assert!(stdout.contains("edit"));
    assert!(stdout.contains("bash"));
}

#[test]
fn test_list_sessions_empty() {
    // Use a temp session dir to avoid interfering with real sessions
    let tmp = tempfile::TempDir::new().unwrap();
    let output = flint_bin()
        .env("FLINT_TEST_SESSION_DIR", tmp.path())
        .arg("--list-sessions")
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(output.status.success());
    assert!(stdout.contains("No saved sessions"));
}
