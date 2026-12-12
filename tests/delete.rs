//! `posts delete`: a scheduled Facebook post taken back before it goes out,
//! a published one only with --published, and the read that shows it gone.

mod support;

use serde_json::Value;
use support::{Deletion, Env, PAGE};

const VIDEO: &str = "300000000000002";

/// A signed-in account whose Page video goes out in `secs` seconds.
fn scheduled(secs: i64) -> Env {
    let env = Env::signed_in();
    env.server.set(|s| {
        s.scheduled_in = Some(secs);
        s.requests.clear();
    });
    env
}

fn delete(env: &Env, id: &str, flags: &[&str]) -> (i32, Value) {
    let mut args = vec!["posts", "delete", id, "-p", "facebook"];
    args.extend(flags);
    env.json(&args)
}

fn deletes(env: &Env) -> usize {
    env.server.sent("DELETE", "").len()
}

#[test]
fn a_scheduled_reel_is_deleted_and_read_back_gone() {
    let env = scheduled(3600);
    let (code, v) = delete(&env, VIDEO, &["--force"]);
    assert_eq!(code, 0, "{v}");
    assert_eq!(v["schema"], "post-delete/v1");
    assert_eq!(
        (&v["status"], &v["was"]),
        (&"deleted".into(), &"scheduled".into()),
        "{v}"
    );
    assert_eq!(v["verified"], true, "{v}");
    assert_eq!(v["dry_run"], false, "{v}");
    assert!(v["scheduled_at"].is_string() && v.get("published_at").is_none(), "{v}");
    let calls: Vec<(String, String)> = env.server.requests().into_iter().map(|r| (r.method, r.path)).collect();
    let path = format!("/graph/v27.0/{VIDEO}");
    let want = ["GET", "DELETE", "GET"].map(|m| (m.to_string(), path.clone()));
    assert_eq!(calls, want);

    // Deleted already: no such post.
    let (code, v) = delete(&env, VIDEO, &["--force"]);
    assert_eq!(code, 4, "{v}");
    assert_eq!(deletes(&env), 1);
}

#[test]
fn a_scheduled_video_reads_as_scheduled() {
    let env = scheduled(3600);
    let (code, v) = env.json(&["posts", "get", VIDEO, "-p", "facebook"]);
    assert_eq!(code, 0, "{v}");
    assert!(v["scheduled_at"].is_string(), "{v}");
    assert!(v.get("visibility").is_none(), "{v}");
}

#[test]
fn a_published_post_needs_its_own_flag() {
    let page_post = format!("{PAGE}_200000000000001");
    for (env, id, was) in [
        (Env::signed_in(), VIDEO, "published"),
        (Env::signed_in(), page_post.as_str(), "published"),
        // Its time has come, whatever `published` still says, or is close.
        (scheduled(-1), VIDEO, "published"),
        (scheduled(60), VIDEO, "scheduled"),
    ] {
        for flags in [&["--force"][..], &["--dry-run"]] {
            let (code, v) = delete(&env, id, flags);
            assert_eq!(code, 2, "{v}");
            assert_eq!(v["error"]["reason"], "already_published", "{v}");
        }
        assert_eq!(deletes(&env), 0);
        let (code, v) = delete(&env, id, &["--published"]);
        assert_eq!(code, 6, "--published does not stand in for --force: {v}");
        assert_eq!(deletes(&env), 0);
        let (code, v) = delete(&env, id, &["--published", "--force"]);
        assert_eq!(code, 0, "{v}");
        assert_eq!((&v["was"], &v["verified"]), (&was.into(), &true.into()), "{v}");
        assert_eq!(deletes(&env), 1);
    }
}

#[test]
fn nothing_is_deleted_without_a_yes() {
    let env = scheduled(3600);
    let (code, v) = delete(&env, VIDEO, &[]);
    assert_eq!(code, 6, "{v}");
    assert!(env.server.requests().is_empty(), "refused before anything is read");
    let (code, v) = delete(&env, VIDEO, &["--dry-run"]);
    assert_eq!(code, 0, "{v}");
    assert_eq!((&v["status"], &v["dry_run"]), (&"dry_run".into(), &true.into()), "{v}");
    assert!(v["would"].as_str().unwrap().contains("A winter cabin"), "{v}");
    assert!(v.get("verified").is_none(), "{v}");
    assert_eq!(deletes(&env), 0);
}

#[test]
fn only_the_page_s_own_post_is_deleted() {
    let env = scheduled(3600);
    env.server.set(|s| s.video_from = Some("100000000000002".into()));
    // Another Page's video, and a comment's id.
    for id in [VIDEO, "200000000000001_400000000000001"] {
        let (code, v) = delete(&env, id, &["--published", "--force"]);
        assert_eq!(code, 2, "{v}");
        assert!(v["error"]["message"].as_str().unwrap().contains("not a post of"), "{v}");
    }
    assert_eq!(deletes(&env), 0);
}

#[test]
fn a_refused_deletion_is_an_error() {
    for (how, says) in [
        (Deletion::SaysNo, "did not delete"),
        (Deletion::Refused, "cannot be deleted"),
        // Not exit 4: the post is there.
        (Deletion::Unsupported, "still on Facebook"),
    ] {
        let env = scheduled(3600);
        env.server.set(|s| s.delete = how);
        let (code, v) = delete(&env, VIDEO, &["--force"]);
        assert_eq!(code, 5, "{v}");
        assert_eq!(v["error"]["reason"], "refused", "{v}");
        assert!(v["error"]["message"].as_str().unwrap().contains(says), "{v}");
    }
}

#[test]
fn a_server_error_is_not_called_a_refusal() {
    let env = scheduled(3600);
    env.server.set(|s| s.delete = Deletion::ServerError);
    let (code, v) = delete(&env, VIDEO, &["--force"]);
    assert_eq!(code, 5, "{v}");
    assert!(
        v["error"]["message"].as_str().unwrap().contains("still on Facebook"),
        "{v}"
    );
    assert!(v["error"].get("reason").is_none(), "{v}");
    assert!(v["error"]["remedy"].as_str().unwrap().contains("posts get"), "{v}");
}

#[test]
fn a_deletion_nothing_confirms_is_not_called_either_way() {
    for how in [Deletion::Unsupported, Deletion::LostAnswer] {
        let env = scheduled(3600);
        env.server.set(|s| {
            s.delete = how;
            s.expired_after_write = true;
        });
        let (code, v) = delete(&env, VIDEO, &["--force"]);
        assert_eq!(code, 5, "{v}");
        assert!(
            v["error"]["message"].as_str().unwrap().contains("may or may not"),
            "{v}"
        );
        assert_eq!(v["error"]["reason"], "credential_refused", "{v}");
        assert!(v["error"]["remedy"].as_str().unwrap().contains("posts get"), "{v}");
    }
}

#[test]
fn a_deletion_whose_answer_was_lost_is_seen_in_the_read() {
    let env = scheduled(3600);
    env.server.set(|s| {
        s.delete = Deletion::LostAnswer;
        s.delete_lag = 2;
    });
    let (code, v) = delete(&env, VIDEO, &["--force"]);
    assert_eq!(code, 0, "{v}");
    assert_eq!(v["verified"], true, "{v}");
}

#[test]
fn a_post_still_shown_is_read_again_then_an_error() {
    let env = scheduled(3600);
    env.server.set(|s| s.delete_lag = 2);
    let (code, v) = delete(&env, VIDEO, &["--force"]);
    assert_eq!((code, &v["verified"]), (0, &true.into()), "{v}");

    let env = scheduled(3600);
    env.server.set(|s| s.delete_lag = 3);
    let (code, v) = delete(&env, VIDEO, &["--force"]);
    assert_eq!(code, 5, "{v}");
    assert!(
        v["error"]["message"].as_str().unwrap().contains("still shows it"),
        "{v}"
    );
}

#[test]
fn a_block_is_told_by_when_it_came() {
    // Before the deletion: nothing was deleted.
    let env = scheduled(3600);
    env.server.set(|s| s.blocked_at = vec![VIDEO.into()]);
    let (code, v) = delete(&env, VIDEO, &["--force"]);
    assert_eq!((code, &v["error"]["reason"]), (3, &"access_blocked".into()), "{v}");
    assert_eq!(env.server.requests().len(), 1);

    // After the first read: the DELETE is refused, and nothing follows it.
    let env = scheduled(3600);
    env.server.set(|s| s.blocked_after = Some(VIDEO.into()));
    let (code, v) = delete(&env, VIDEO, &["--force"]);
    assert_eq!((code, &v["error"]["reason"]), (3, &"access_blocked".into()), "{v}");
    assert_eq!(env.server.requests().len(), 2);
}

#[test]
fn a_block_after_a_failed_deletion_is_the_error() {
    let env = scheduled(3600);
    env.server.set(|s| {
        s.delete = Deletion::Refused;
        s.blocked_after_write = true;
    });
    let (code, v) = delete(&env, VIDEO, &["--force"]);
    assert_eq!((code, &v["error"]["reason"]), (3, &"access_blocked".into()), "{v}");
    assert_eq!(env.server.requests().len(), 3);
}

#[test]
fn a_block_after_the_deletion_is_a_warning() {
    let env = scheduled(3600);
    env.server.set(|s| s.blocked_after_write = true);
    let (code, v) = delete(&env, VIDEO, &["--force"]);
    assert_eq!(code, 0, "{v}");
    assert_eq!(
        (&v["status"], &v["verified"]),
        (&"deleted".into(), &false.into()),
        "{v}"
    );
    assert_eq!(v["warning_reason"], "access_blocked", "{v}");
    assert_eq!(env.server.requests().len(), 3, "one read after it");
}

#[test]
fn without_a_profile_it_is_refused_before_any_request() {
    let env = scheduled(3600);
    for flags in [&["--force"][..], &["--dry-run"]] {
        let out = env
            .bare_cmd()
            .args(["posts", "delete", VIDEO, "-p", "facebook"])
            .args(flags)
            .arg("--json")
            .output()
            .unwrap();
        assert_eq!(out.status.code(), Some(2));
        let v: Value = serde_json::from_slice(&out.stdout).unwrap();
        let msg = v["error"]["message"].as_str().unwrap();
        assert!(
            msg.contains("--profile <NAME>") && msg.contains("profiles: work"),
            "{v}"
        );
    }
    assert!(env.server.requests().is_empty(), "nothing reached Meta");
}
