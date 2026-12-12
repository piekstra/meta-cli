//! Profiles (cli-common DESIGN.md §2.5): every command that touches an
//! account needs `--profile <NAME>`, with no default; `profiles` names,
//! renames and removes them; `profiles adopt` names the sign-in an older
//! meta kept, leaving it where it is. Offline and hermetic, as every test.

mod support;

use serde_json::Value;
use support::{Env, PROFILE};

/// Every command that touches an account, with arguments that would
/// otherwise get past clap.
const ACCOUNT_COMMANDS: &[&[&str]] = &[
    &["auth", "login"],
    &["auth", "status"],
    &["auth", "logout"],
    &["auth", "key", "--no-dialog"],
    &["auth", "set-app", "--app-id", "100000000000009"],
    &["accounts", "list"],
    &["posts", "list"],
    &["posts", "get", "17900000000000001", "-p", "ig"],
    &[
        "posts",
        "create",
        "video.mp4",
        "-p",
        "ig",
        "--caption",
        "x",
        "--dry-run",
    ],
    &["posts", "publish", "17950000000000001", "-p", "ig", "--dry-run"],
    &[
        "posts",
        "reschedule",
        "300000000000002",
        "--at",
        "2099-01-01T00:00:00Z",
        "-p",
        "facebook",
        "--force",
    ],
    &["posts", "delete", "300000000000002", "-p", "facebook", "--force"],
    &["comments", "list", "17900000000000001", "-p", "ig"],
    &["comments", "unanswered"],
    &["comments", "reply", "1", "2", "hi", "-p", "ig", "--dry-run"],
    &["api", "GET", "/me"],
    &["hosting", "status"],
    &["hosting", "unset"],
    &["hosting", "set-r2", "--bucket", "example-videos"],
    &["config", "set", "page", "Example Studio"],
    &["config", "unset", "app_id"],
];

/// `meta --profile <profile> <args> --json`: its exit code and its JSON.
fn json_as(env: &Env, profile: &str, args: &[&str]) -> (i32, Value) {
    let out = env
        .bare_cmd()
        .args(["--profile", profile])
        .args(args)
        .arg("--json")
        .output()
        .unwrap();
    let v = serde_json::from_slice(&out.stdout)
        .unwrap_or_else(|_| panic!("not JSON from {args:?}: {}", String::from_utf8_lossy(&out.stderr)));
    (out.status.code().unwrap_or(-1), v)
}

/// The vault's entries on disk (not its `.key.lock` and `.key.id`).
fn vault_files(env: &Env) -> usize {
    std::fs::read_dir(env.dir.join("config/meta/vault"))
        .map(|d| {
            d.filter(|e| !e.as_ref().unwrap().file_name().to_string_lossy().starts_with('.'))
                .count()
        })
        .unwrap_or(0)
}

#[test]
fn an_account_command_without_profile_is_exit_2_naming_the_profiles() {
    let env = Env::signed_in();
    env.cmd().args(["profiles", "add", "home"]).assert().success();
    let files = vault_files(&env);
    for args in ACCOUNT_COMMANDS {
        let out = env.bare_cmd().args(*args).arg("--json").output().unwrap();
        assert_eq!(out.status.code(), Some(2), "{args:?}");
        let v: Value = serde_json::from_slice(&out.stdout).unwrap();
        let msg = v["error"]["message"].as_str().unwrap();
        assert!(msg.contains("--profile <NAME>"), "{args:?}: {msg}");
        assert!(msg.contains("profiles: home, work"), "{args:?}: {msg}");

        // In text too, on standard error.
        let out = env.bare_cmd().args(*args).output().unwrap();
        assert_eq!(out.status.code(), Some(2), "{args:?}");
        let err = String::from_utf8_lossy(&out.stderr);
        assert!(err.contains("home, work"), "{args:?}: {err}");
    }
    // Nothing reached the vault or Meta: the guard runs first.
    assert_eq!(vault_files(&env), files);
    let (_, s) = env.json(&["auth", "status"]);
    assert_eq!(s["authenticated"], true, "the sign-in is untouched: {s}");
}

#[test]
fn an_unknown_or_malformed_profile_is_exit_2_and_none_configured_names_add() {
    let env = Env::new();
    for name in ["nobody", "Work", "a b", ""] {
        let out = env
            .bare_cmd()
            .args(["--profile", name, "posts", "list", "--json"])
            .output()
            .unwrap();
        assert_eq!(out.status.code(), Some(2), "{name:?}");
    }
    env.bare_cmd()
        .args(["profiles", "remove", PROFILE, "--force"])
        .assert()
        .success();
    let out = env.bare_cmd().args(["posts", "list", "--json"]).output().unwrap();
    assert_eq!(out.status.code(), Some(2));
    let v: Value = serde_json::from_slice(&out.stdout).unwrap();
    let remedy = v["error"]["remedy"].as_str().unwrap();
    assert!(remedy.contains("meta profiles add <NAME>"), "{v}");
    assert!(remedy.contains("meta profiles adopt <NAME>"), "{v}");
}

#[test]
fn the_commands_that_touch_no_account_need_no_profile() {
    let env = Env::new();
    for args in [
        &["--help"][..],
        &["--version"],
        &["info"],
        &["profiles", "list"],
        &["profiles", "list", "--json"],
        &["completions", "bash"],
        &["config", "path"],
        &["config", "show"],
        &["config", "set", "graph_version", "v26.0"],
        &["config", "unset", "graph_version"],
        &["registration", "--json"],
        &["posts", "list", "--help"],
    ] {
        env.bare_cmd().args(args).assert().success();
    }
    let out = env.bare_cmd().args(["registration", "--json"]).output().unwrap();
    let v: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert!(v.get("app_configured").is_none(), "no profile, no app: {v}");
    let (_, v) = env.json(&["registration"]);
    assert_eq!(
        (v["profile"].as_str(), v["app_configured"].as_bool()),
        (Some(PROFILE), Some(false))
    );
}

#[test]
fn profiles_add_list_rename_and_remove() {
    let env = Env::signed_in();
    let list = |env: &Env| -> Vec<String> {
        let out = env.bare_cmd().args(["profiles", "list", "--json"]).output().unwrap();
        let v: Value = serde_json::from_slice(&out.stdout).unwrap();
        assert_eq!(v["schema"], "profile-list/v1");
        v["profiles"]
            .as_array()
            .unwrap()
            .iter()
            .map(|p| p["name"].as_str().unwrap().to_string())
            .collect()
    };
    env.bare_cmd().args(["profiles", "add", "home"]).assert().success();
    env.bare_cmd().args(["profiles", "add", "home"]).assert().code(2);
    assert_eq!(list(&env), ["home", "work"]);

    // A second profile is an account of its own: nothing of `work` shows.
    let (code, s) = json_as(&env, "home", &["auth", "status"]);
    assert_eq!((code, s["authenticated"].as_bool()), (0, Some(false)), "{s}");
    assert_eq!(s["app_configured"], false);

    // A rename moves the sign-in and the settings with the name.
    env.bare_cmd()
        .args(["profiles", "rename", "work", "job"])
        .assert()
        .success();
    assert_eq!(list(&env), ["home", "job"]);
    let out = env
        .bare_cmd()
        .args(["--profile", "job", "posts", "list", "--json"])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(0), "{}", String::from_utf8_lossy(&out.stderr));
    let out = env
        .bare_cmd()
        .args(["--profile", "job", "auth", "status", "--json"])
        .output()
        .unwrap();
    let s: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(s["authenticated"], true);
    assert_eq!(s["app_configured"], true);

    // Removing asks; under --json it cannot, so it needs --force.
    env.bare_cmd()
        .args(["profiles", "remove", "job", "--json"])
        .assert()
        .code(6);
    env.bare_cmd()
        .args(["profiles", "remove", "job", "--force"])
        .assert()
        .success();
    assert_eq!(list(&env), ["home"]);
    env.bare_cmd().args(["profiles", "add", "job"]).assert().success();
    let out = env
        .bare_cmd()
        .args(["--profile", "job", "auth", "status", "--json"])
        .output()
        .unwrap();
    let s: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(s["authenticated"], false, "removed with its sign-in: {s}");
}

/// The state a meta from before profiles left: its entries under their
/// bare names, the account's settings at the top of the config, and no
/// profiles. Made from a profile's sign-in, moved back.
fn as_before_profiles(env: &Env) {
    let vault = meta::store::hermetic_vault(&env.dir.join("config/meta/vault"));
    for entry in meta::store::ENTRIES {
        let name = format!("{PROFILE}/{entry}");
        if let Some(v) = vault.get(&name).unwrap() {
            vault.put(entry, &v).unwrap();
            vault.delete(&name).unwrap();
        }
    }
    let path = env.config_path();
    let mut cfg: Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    let own = cfg["profiles"][PROFILE].as_object().unwrap().clone();
    let top = cfg.as_object_mut().unwrap();
    top.remove("profiles");
    top.extend(own);
    std::fs::write(&path, serde_json::to_string_pretty(&cfg).unwrap()).unwrap();
}

#[test]
fn adopt_names_the_earlier_sign_in_where_it_is() {
    let env = Env::signed_in();
    as_before_profiles(&env);
    let files = vault_files(&env);
    let out = env.bare_cmd().args(["posts", "list", "--json"]).output().unwrap();
    assert_eq!(out.status.code(), Some(2), "no profile yet: the flag is still required");

    let out = env
        .bare_cmd()
        .args(["profiles", "adopt", "home", "--json"])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(0), "{}", String::from_utf8_lossy(&out.stderr));
    let v: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(
        (v["action"].as_str(), v["name"].as_str()),
        (Some("adopted"), Some("home"))
    );
    assert_eq!(vault_files(&env), files, "nothing moved");

    // The adopted profile reads the old entries and the old settings.
    let (code, s) = json_as(&env, "home", &["auth", "status"]);
    assert_eq!(code, 0, "{s}");
    assert_eq!(s["authenticated"], true);
    assert_eq!(s["app_configured"], true);
    let out = env
        .bare_cmd()
        .args(["--profile", "home", "posts", "list", "--json"])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(0), "{}", String::from_utf8_lossy(&out.stderr));

    // Adopting again is no change; under another name, a usage error.
    let out = env
        .bare_cmd()
        .args(["profiles", "adopt", "home", "--json"])
        .output()
        .unwrap();
    let v: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(v["action"], "unchanged");
    env.bare_cmd().args(["profiles", "adopt", "other"]).assert().code(2);

    // Its first change moves the old settings under its name.
    env.bare_cmd()
        .args(["--profile", "home", "config", "set", "page", "Example Studio"])
        .assert()
        .success();
    let cfg: Value = serde_json::from_str(&std::fs::read_to_string(env.config_path()).unwrap()).unwrap();
    assert!(cfg.get("app_id").is_none(), "{cfg}");
    assert_eq!(cfg["profiles"]["home"]["page"], "Example Studio");
    assert!(cfg["profiles"]["home"]["app_id"].is_string(), "{cfg}");

    // A rename keeps it on the same entries.
    env.bare_cmd()
        .args(["profiles", "rename", "home", "house"])
        .assert()
        .success();
    let (_, s) = json_as(&env, "house", &["auth", "status"]);
    assert_eq!(s["authenticated"], true, "{s}");
    assert_eq!(vault_files(&env), files);

    // Removing it removes the old entries.
    env.bare_cmd()
        .args(["profiles", "remove", "house", "--force"])
        .assert()
        .success();
    let vault = meta::store::hermetic_vault(&env.dir.join("config/meta/vault"));
    for entry in meta::store::ENTRIES {
        assert!(!vault.contains(entry).unwrap(), "{entry}");
    }
}

#[test]
fn adopt_with_nothing_to_adopt_is_a_usage_error() {
    let env = Env::signed_in();
    let out = env
        .bare_cmd()
        .args(["profiles", "adopt", "home", "--json"])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(2));
    let v: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert!(v["error"]["message"]
        .as_str()
        .unwrap()
        .contains("no sign-in from before profiles"));
}

#[test]
fn forget_removes_the_profiles_secrets_and_the_key_with_the_last() {
    let env = Env::signed_in();
    env.bare_cmd().args(["profiles", "add", "home"]).assert().success();
    env.bare_cmd()
        .args([
            "--profile",
            "home",
            "auth",
            "set-app",
            "--app-id",
            "100000000000009",
            "--stdin",
        ])
        .write_stdin("abc123\n")
        .assert()
        .success();
    let (code, v) = env.json(&["auth", "logout", "--forget"]);
    assert_eq!(code, 0, "{v}");
    assert_eq!(v["key_removed"], false, "home still keeps its app secret");
    assert!(env.vault_key_dir().exists());
    let (_, s) = json_as(&env, "home", &["auth", "status"]);
    assert_eq!(s["app_secret_stored"], true);

    let (code, v) = json_as(&env, "home", &["auth", "logout", "--forget"]);
    assert_eq!(code, 0, "{v}");
    assert_eq!(v["key_removed"], true);
    assert_eq!(vault_files(&env), 0);
    assert!(!env.vault_key_dir().join("vault-key").exists());
}

#[test]
fn remedies_name_the_profile() {
    let env = Env::new();
    let (code, v) = env.json(&["posts", "list"]);
    assert_eq!(code, 3);
    let remedy = v["error"]["remedy"].as_str().unwrap();
    assert!(
        remedy.contains(&format!("meta --profile {PROFILE} auth login")),
        "{remedy}"
    );
}

#[test]
fn forget_keeps_a_sign_in_from_before_profiles_nobody_adopted() {
    let env = Env::signed_in();
    // An older meta's sign-in, not adopted, beside the new profile's.
    let vault = meta::store::hermetic_vault(&env.dir.join("config/meta/vault"));
    vault
        .put(meta::store::THREADS, &pk_cli_secrets::Secret::new("{}"))
        .unwrap();
    let (code, v) = env.json(&["auth", "logout", "--forget"]);
    assert_eq!(code, 0, "{v}");
    assert_eq!(v["key_removed"], false, "{v}");
    let vault = meta::store::hermetic_vault(&env.dir.join("config/meta/vault"));
    assert!(vault.contains(meta::store::THREADS).unwrap());
    assert!(env.vault_key_dir().join("vault-key").exists());
}

#[test]
fn adding_a_profile_says_an_older_sign_in_is_not_adopted() {
    let env = Env::signed_in();
    let add = |n: &str| {
        let out = env.bare_cmd().args(["profiles", "add", n]).output().unwrap();
        assert!(out.status.success());
        String::from_utf8_lossy(&out.stderr).into_owned()
    };
    assert!(!add("one").contains("profiles adopt"));
    as_before_profiles(&env);
    // The vault's key out of reach: looking needs only the files.
    let (key, aside) = (env.vault_key_dir(), env.dir.join("key-aside"));
    std::fs::rename(&key, &aside).unwrap();
    assert!(add("two").contains("`meta profiles adopt <NAME>`"));
    std::fs::rename(&aside, &key).unwrap();
    env.bare_cmd().args(["profiles", "adopt", "home"]).assert().success();
    assert!(!add("three").contains("profiles adopt"));
}

#[test]
fn the_copy_for_a_rollback_goes_with_the_account() {
    for end in [
        &["--profile", "home", "auth", "logout", "--forget"][..],
        &["profiles", "remove", "home", "--force"],
    ] {
        let env = Env::signed_in();
        as_before_profiles(&env);
        env.bare_cmd().args(["profiles", "adopt", "home"]).assert().success();
        env.bare_cmd()
            .args(["--profile", "home", "config", "set", "page", "Example Studio"])
            .assert()
            .success();
        let backup = env.config_path().with_file_name("config.json.pre-profiles");
        assert!(backup.exists());
        env.bare_cmd().args(end).assert().success();
        assert!(!backup.exists(), "{end:?}");
    }
}

#[test]
fn a_config_meta_0_1_never_wrote_is_not_copied() {
    let env = Env::signed_in();
    env.cmd()
        .args(["config", "set", "page", "Example Studio"])
        .assert()
        .success();
    env.cmd().args(["auth", "logout", "--forget"]).assert().success();
    assert!(!env.config_path().with_file_name("config.json.pre-profiles").exists());
}

#[test]
fn the_first_move_of_the_old_settings_keeps_a_copy_for_a_rollback() {
    let env = Env::signed_in();
    as_before_profiles(&env);
    let read = |p: &std::path::Path| -> Value {
        let mut v: Value = serde_json::from_str(&std::fs::read_to_string(p).unwrap()).unwrap();
        // 0.1 ignores `profiles`: the copy is the old file for it.
        v.as_object_mut().unwrap().remove("profiles");
        v
    };
    let before = read(&env.config_path());
    env.bare_cmd().args(["profiles", "adopt", "home"]).assert().success();
    let backup = env.config_path().with_file_name("config.json.pre-profiles");
    assert!(!backup.exists(), "adopt changes nothing that needs one");
    env.bare_cmd()
        .args(["--profile", "home", "config", "set", "page", "Example Studio"])
        .assert()
        .success();
    assert_eq!(read(&backup), before);
    let raw = std::fs::read_to_string(&backup).unwrap();
    assert!(!raw.contains("\"profiles\""), "only the old account is in it: {raw}");
    // A later write leaves the copy as it was.
    env.bare_cmd()
        .args(["--profile", "home", "config", "set", "page", "Another Page"])
        .assert()
        .success();
    assert_eq!(read(&backup), before);
}

/// Upgrade, go back to 0.1 with the copy, change a setting there, upgrade
/// again: the copy is the state 0.1 left last, not the first one.
#[test]
fn a_second_upgrade_replaces_the_copy_with_the_newer_state() {
    let env = Env::signed_in();
    as_before_profiles(&env);
    let config = env.config_path();
    let backup = config.with_file_name("config.json.pre-profiles");
    let read = |p: &std::path::Path| -> Value { serde_json::from_str(&std::fs::read_to_string(p).unwrap()).unwrap() };
    let upgrade = |page: &str| {
        env.bare_cmd().args(["profiles", "adopt", "home"]).assert().success();
        env.bare_cmd()
            .args(["--profile", "home", "config", "set", "page", page])
            .assert()
            .success();
    };
    upgrade("First Upgrade");
    assert!(read(&backup).get("page").is_none());

    std::fs::copy(&backup, &config).unwrap();
    let mut old = read(&config);
    old["page"] = "Set In 0.1".into();
    old["port"] = 50001.into();
    std::fs::write(&config, serde_json::to_string_pretty(&old).unwrap()).unwrap();

    upgrade("Second Upgrade");
    assert_eq!(read(&backup), old);
    // What this version writes is never copied over it.
    for args in [["page", "Later"], ["port", "50002"]] {
        env.bare_cmd()
            .args(["--profile", "home", "config", "set"])
            .args(args)
            .assert()
            .success();
    }
    assert_eq!(read(&backup), old);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(std::fs::metadata(&backup).unwrap().permissions().mode() & 0o777, 0o600);
    }
}

#[test]
fn changes_at_once_all_land() {
    let env = Env::new();
    let names: Vec<String> = (0..8).map(|n| format!("p{n}")).collect();
    let all_at_once = |args: &(dyn Fn(&str) -> Vec<String> + Sync)| {
        std::thread::scope(|s| {
            for n in &names {
                let env = &env;
                s.spawn(move || env.bare_cmd().args(args(n)).assert().success());
            }
        });
    };
    let words = |w: &[&str]| w.iter().map(|s| s.to_string()).collect::<Vec<_>>();
    all_at_once(&|n| words(&["profiles", "add", n]));
    all_at_once(&|n| words(&["--profile", n, "config", "set", "page", &format!("Page {n}")]));
    for n in &names {
        let (code, v) = json_as(&env, n, &["config", "show"]);
        assert_eq!(
            (code, v["page"].as_str()),
            (0, Some(format!("Page {n}").as_str())),
            "{v}"
        );
    }
}
