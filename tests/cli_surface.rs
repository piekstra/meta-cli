//! The command line itself: every command's help, the exit codes, the JSON
//! error document, `info`, completions. Offline: arguments are checked
//! before the Keychain or the network, and the binary runs hermetic.

mod support;

use predicates::prelude::*;
use serde_json::Value;
use support::Env;

const COMMANDS: &[&[&str]] = &[
    &[],
    &["auth"],
    &["auth", "login"],
    &["auth", "status"],
    &["auth", "logout"],
    &["auth", "set-app"],
    &["auth", "key"],
    &["registration"],
    &["accounts"],
    &["accounts", "list"],
    &["posts"],
    &["posts", "list"],
    &["posts", "get"],
    &["posts", "create"],
    &["posts", "publish"],
    &["posts", "delete"],
    &["posts", "reschedule"],
    &["posts", "cancel"],
    &["comments"],
    &["comments", "list"],
    &["comments", "unanswered"],
    &["comments", "reply"],
    &["api"],
    &["config"],
    &["config", "path"],
    &["config", "show"],
    &["config", "set"],
    &["config", "unset"],
    &["hosting"],
    &["hosting", "set-r2"],
    &["hosting", "status"],
    &["hosting", "unset"],
    &["profiles"],
    &["profiles", "list"],
    &["profiles", "add"],
    &["profiles", "rename"],
    &["profiles", "remove"],
    &["profiles", "adopt"],
    &["self-update"],
    &["completions"],
    &["info"],
];

#[test]
fn every_command_has_help() {
    for cmd in COMMANDS {
        Env::new()
            .cmd()
            .args(*cmd)
            .arg("--help")
            .assert()
            .success()
            .stdout(predicate::str::contains("Usage"));
    }
}

#[test]
fn the_help_says_it_is_unofficial() {
    Env::new()
        .cmd()
        .arg("--help")
        .assert()
        .success()
        .stdout(predicate::str::contains(
            "Unofficial; not affiliated with or endorsed by Meta",
        ));
}

#[test]
fn the_version_names_the_build() {
    Env::new()
        .cmd()
        .arg("--version")
        .assert()
        .success()
        .stdout(predicate::str::contains(env!("CARGO_PKG_VERSION")));
}

#[test]
fn info_declares_the_social_profile() {
    let (code, v) = Env::new().json(&["info"]);
    assert_eq!(code, 0);
    assert_eq!(v["schema"], "cli-info/v1");
    assert_eq!(v["profiles"], serde_json::json!(["social/v1"]));
    // The apps are a profile's now: `info` names none.
    assert!(v.get("app_configured").is_none());
    assert_eq!(v["platforms"], serde_json::json!(["instagram", "facebook", "threads"]));
}

#[test]
fn registration_lists_the_owner_steps_and_permissions() {
    let (code, v) = Env::new().json(&["registration"]);
    assert_eq!(code, 0);
    assert_eq!(v["schema"], "registration/v1");
    assert_eq!(v["redirect_uri"], support::REDIRECT);
    assert!(v["steps"].as_array().unwrap().len() >= 10);
    assert_eq!(v["threads_permissions"].as_array().unwrap().len(), 5);
}

#[test]
fn signed_out_reads_are_exit_3_with_a_json_error() {
    let env = Env::new();
    for args in [
        &["posts", "list"][..],
        &["comments", "unanswered"],
        &["accounts", "list"],
    ] {
        let out = env.cmd().args(args).arg("--json").output().unwrap();
        assert_eq!(out.status.code(), Some(3), "{args:?}");
        let v: Value = serde_json::from_slice(&out.stdout).unwrap();
        assert_eq!(v["error"]["code"], "auth", "{args:?}");
        assert!(v["error"]["remedy"].as_str().unwrap().contains("auth login"));
    }
    let (code, s) = env.json(&["auth", "status"]);
    assert_eq!((code, s["authenticated"].as_bool()), (0, Some(false)));
}

#[test]
fn bad_arguments_are_exit_2() {
    let env = Env::new();
    for args in [
        &["posts", "list", "--limit", "0"][..],
        &["posts", "list", "--since", "yesterday"],
        &["posts", "list", "--since", "2027-02-01", "--until", "2027-01-01"],
        &["posts", "get", "17900000000000001"],
        &["posts", "get", "../me", "-p", "ig"],
        &["posts", "publish", "17950000000000001", "-p", "facebook"],
        &["posts", "reschedule", "300000000000002", "-p", "fb"],
        &["posts", "reschedule", "300000000000002", "--at", "tomorrow", "-p", "fb"],
        &[
            "posts",
            "reschedule",
            "300000000000002",
            "--at",
            "2020-01-01T00:00:00Z",
            "-p",
            "fb",
        ],
        &[
            "posts",
            "reschedule",
            "300000000000002",
            "--at",
            "2027-01-05T18:00:00Z",
            "-p",
            "ig",
        ],
        &["posts", "delete", "300000000000002", "--force"],
        &["posts", "delete", "17900000000000001", "-p", "ig", "--force"],
        &["posts", "delete", "18000000000000001", "-p", "threads", "--force"],
        &["posts", "delete", "../me", "-p", "fb", "--force"],
        &["comments", "list", "x", "-p", "ig"],
        &["comments", "reply", "1", "hi", "-p", "ig"],
        &["comments", "reply", "1", "2", " ", "-p", "ig"],
        &["comments", "unanswered", "--posts", "101"],
        &["auth", "login", "--timeout", "0"],
        &["auth", "login"],
        &["auth", "set-app"],
        &["auth", "set-app", "--app-id", "abc"],
        &["config", "set", "graph_version", "27"],
        &["config", "set", "redirect_page", "http://example.com/cb"],
        &["config", "set", "colour", "red"],
        &["hosting", "set-r2"],
        &["hosting", "set-r2", "--stdin"],
        &[
            "hosting",
            "set-r2",
            "--access-key-id",
            "abcdefabcdefabcdabcdefabcdefabcd",
        ],
        &["api", "GET", "me"],
        &["--platform", "myspace", "posts", "list"],
    ] {
        let out = env.cmd().args(args).arg("--json").output().unwrap();
        assert_eq!(
            out.status.code(),
            Some(2),
            "{args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    }
}

#[test]
fn a_threads_reply_counts_bytes() {
    let long = "\u{1F3A8}".repeat(130);
    let (code, v) = Env::new().json(&["comments", "reply", "1", "2", &long, "-p", "threads", "--dry-run"]);
    assert_eq!(code, 2, "{v}");
}

#[test]
fn config_round_trips() {
    let env = Env::new();
    env.cmd()
        .args(["config", "set", "page", "Example Studio"])
        .assert()
        .success();
    env.cmd()
        .args(["config", "set", "graph_version", "v26.0"])
        .assert()
        .success();
    let (code, v) = env.json(&["config", "show"]);
    assert_eq!(code, 0);
    assert_eq!(v["page"], "Example Studio");
    assert_eq!(v["graph_version"], "v26.0");
    env.cmd().args(["config", "unset", "graph_version"]).assert().success();
    let (_, v) = env.json(&["config", "show"]);
    assert_eq!(v["graph_version"], "v27.0");
}

#[test]
fn set_app_never_takes_the_secret_as_an_argument() {
    let env = Env::new();
    // A secret has no flag of its own: it comes on standard input.
    env.cmd()
        .args(["auth", "set-app", "--app-id", "100000000000009", "--secret", "x"])
        .assert()
        .code(2);
    env.cmd()
        .args(["auth", "set-app", "--stdin"])
        .write_stdin("has spaces in it\n")
        .assert()
        .code(2);
}

#[test]
fn completions_render() {
    Env::new()
        .cmd()
        .args(["completions", "zsh"])
        .assert()
        .success()
        .stdout(predicate::str::contains("comments"));
}

#[test]
fn no_color_is_accepted() {
    Env::new()
        .cmd()
        .env("NO_COLOR", "1")
        .args(["auth", "status"])
        .assert()
        .success();
}

#[test]
fn the_platform_comes_from_the_environment_too() {
    let (code, v) = {
        let env = Env::new();
        let out = env
            .cmd()
            .env("META_PLATFORM", "threads")
            .args(["comments", "reply", "1", "2", "hi", "--dry-run", "--json"])
            .output()
            .unwrap();
        (out.status.code(), serde_json::from_slice::<Value>(&out.stdout).unwrap())
    };
    assert_eq!(code, Some(0));
    assert_eq!(v["platform"], "threads");
}

#[test]
fn the_redirect_page_forwards_to_the_default_listener() {
    let page = std::fs::read_to_string(format!("{}/docs/callback.html", env!("CARGO_MANIFEST_DIR"))).unwrap();
    let listener = format!("http://127.0.0.1:{}/callback", meta::config::DEFAULT_PORT);
    assert!(page.contains(&format!("location.replace(\"{listener}\" + query)")));
    assert!(meta::config::DEFAULT_REDIRECT_PAGE.ends_with("/meta-cli/callback"));
}
