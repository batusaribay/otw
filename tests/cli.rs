use std::process::{Command, Output, Stdio};

static NEXT_DIR: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

fn otw(args: &[&str]) -> Output {
    let directory = std::env::temp_dir().join(format!(
        "otw-cli-test-{}-{}",
        std::process::id(),
        NEXT_DIR.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
    ));
    let _ = std::fs::remove_dir_all(&directory);
    std::fs::create_dir_all(&directory).unwrap();

    let output = Command::new(env!("CARGO_BIN_EXE_otw"))
        .args(args)
        .env("XDG_CONFIG_HOME", &directory)
        .env("XDG_CACHE_HOME", &directory)
        .stdin(Stdio::null())
        .output()
        .expect("failed to run otw");

    std::fs::remove_dir_all(&directory).ok();
    output
}

#[test]
fn help_and_version_are_plain() {
    let output = otw(&["--help"]);
    assert!(output.status.success());
    let text = String::from_utf8_lossy(&output.stdout);
    assert!(text.contains("Usage: otw"));
    assert!(text.contains("--no-pager"));
    assert!(!text.contains('\u{1b}'));

    let output = otw(&["--version"]);
    assert!(output.status.success());
    assert!(String::from_utf8_lossy(&output.stdout).starts_with("otw "));
}

#[test]
fn usage_errors_exit_two() {
    for args in [
        vec!["--offline", "--refresh", "games"],
        vec!["--slow", "--json", "games"],
        vec!["--speak", "games"],
        vec!["page", "../rules/"],
        vec!["page", "https://example.org/rules/"],
        vec!["search", "  "],
        vec!["cache", "fetch"],
        vec!["pass", "nosuch"],
        vec!["walkthrough", "nosuch", "--url"],
    ] {
        let output = otw(&args);
        assert_eq!(output.status.code(), Some(2), "{args:?}");
    }
}

#[test]
fn runtime_errors_exit_one() {
    // Removing a password that was never saved fails at runtime, not in the
    // argument parser, and needs no network or cache.
    let output = otw(&["pass", "bandit", "3", "--remove"]);
    assert_eq!(output.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&output.stderr).contains("no saved password"));
}
