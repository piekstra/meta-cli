//! `posts reschedule`: a scheduled Facebook post moved to another time, and
//! the read that shows the new one.

mod support;

use serde_json::Value;
use support::{Env, Moving, PAGE};

const VIDEO: &str = "300000000000002";
const DAY: i64 = 86_400;

fn scheduled(secs: i64) -> Env {
    let env = Env::signed_in();
    env.server.set(|s| {
        s.scheduled_in = Some(secs);
        s.requests.clear();
    });
    env
}

/// A whole second, `secs` from now, as the command takes it.
fn ahead(secs: i64) -> String {
    let t = jiff::Timestamp::now().as_second() + secs;
    jiff::Timestamp::from_second(t).unwrap().to_string()
}

fn reschedule(env: &Env, id: &str, at: &str, flags: &[&str]) -> (i32, Value) {
    let mut args = vec!["posts", "reschedule", id, "--at", at, "-p", "facebook"];
    args.extend(flags);
    env.json(&args)
}

fn writes(env: &Env) -> usize {
    env.server.requests().iter().filter(|r| r.method != "GET").count()
}

#[test]
fn a_scheduled_reel_moves_and_the_new_time_is_read_back() {
    let env = scheduled(3600);
    let at = ahead(7 * DAY);
    let (code, v) = reschedule(&env, VIDEO, &at, &["--force"]);
    assert_eq!(code, 0, "{v}");
    assert_eq!(v["schema"], "post-reschedule/v1");
    assert_eq!(v["status"], "scheduled", "{v}");
    assert_eq!(v["scheduled_at"], at.as_str(), "{v}");
    assert_eq!((&v["verified"], &v["already"]), (&true.into(), &false.into()), "{v}");
    assert!(v["was_scheduled_at"].as_str().unwrap() < at.as_str(), "{v}");
    let sent = env.server.sent("POST", VIDEO);
    assert_eq!(sent.len(), 1);
    let t: jiff::Timestamp = at.parse().unwrap();
    assert_eq!(sent[0].body, format!("scheduled_publish_time={}", t.as_second()));

    // Asked again: nothing is sent.
    let (code, v) = reschedule(&env, VIDEO, &at, &["--force"]);
    assert_eq!((code, &v["already"]), (0, &true.into()), "{v}");
    assert_eq!(writes(&env), 1);
    let (code, v) = reschedule(&env, VIDEO, &at, &["--dry-run"]);
    assert_eq!(code, 0, "{v}");
    assert!(v["would"].as_str().unwrap().contains("send nothing"), "{v}");
}

#[test]
fn nothing_moves_without_a_yes() {
    let env = scheduled(3600);
    let at = ahead(DAY);
    let (code, v) = reschedule(&env, VIDEO, &at, &[]);
    assert_eq!(code, 6, "{v}");
    assert!(env.server.requests().is_empty(), "refused before anything is read");
    let (code, v) = reschedule(&env, VIDEO, &at, &["--dry-run"]);
    assert_eq!((code, &v["status"]), (0, &"dry_run".into()), "{v}");
    assert!(v["would"].as_str().unwrap().contains(&at), "{v}");
    assert_eq!(writes(&env), 0);
}

#[test]
fn only_a_scheduled_post_of_ours_moves() {
    let page_post = format!("{PAGE}_200000000000001");
    for (env, id) in [
        (Env::signed_in(), VIDEO),
        (Env::signed_in(), page_post.as_str()),
        (scheduled(60), VIDEO),
    ] {
        env.server.set(|s| s.requests.clear());
        let (code, v) = reschedule(&env, id, &ahead(DAY), &["--force"]);
        assert_eq!((code, &v["error"]["reason"]), (2, &"already_published".into()), "{v}");
        assert_eq!(writes(&env), 0);
    }
    let env = scheduled(3600);
    env.server.set(|s| s.video_from = Some("100000000000002".into()));
    let (code, v) = reschedule(&env, VIDEO, &ahead(DAY), &["--force"]);
    assert_eq!(code, 2, "{v}");
    assert_eq!(writes(&env), 0);
}

#[test]
fn the_window_is_the_reel_s() {
    let env = scheduled(3600);
    // Outside every window: refused before anything is read.
    for secs in [-DAY, 300, 200 * DAY] {
        let (code, v) = reschedule(&env, VIDEO, &ahead(secs), &["--force"]);
        assert_eq!(code, 2, "{v}");
    }
    assert!(env.server.requests().is_empty());
    let (code, v) = reschedule(&env, VIDEO, &ahead(40 * DAY), &["--force"]);
    assert_eq!(code, 2, "{v}");
    assert!(v["error"]["message"].as_str().unwrap().contains("29 days"), "{v}");
    assert_eq!(writes(&env), 0);
}

#[test]
fn a_page_post_moves_within_its_own_window() {
    let env = scheduled(3600);
    let id = format!("{PAGE}_200000000000002");
    let (code, v) = reschedule(&env, &id, &ahead(31 * DAY), &["--force"]);
    assert_eq!(code, 2, "{v}");
    assert!(v["error"]["message"].as_str().unwrap().contains("30 days"), "{v}");
    assert_eq!(writes(&env), 0);
    let at = ahead(29 * DAY + 3600);
    let (code, v) = reschedule(&env, &id, &at, &["--force"]);
    assert_eq!((code, &v["verified"]), (0, &true.into()), "{v}");
    assert_eq!(v["scheduled_at"], at.as_str(), "{v}");
    assert_eq!(env.server.sent("POST", &id).len(), 1);
}

#[test]
fn a_move_that_does_not_show_is_an_error_with_the_time_it_has() {
    for (how, why) in [
        (Moving::SaysNo, Some("refused")),
        (Moving::Unsupported, Some("refused")),
        // Facebook said yes, or failed: no rule of its was broken.
        (Moving::Ignored, None),
        (Moving::ServerError, None),
    ] {
        let env = scheduled(3600);
        env.server.set(|s| s.moving = how);
        let (code, v) = reschedule(&env, VIDEO, &ahead(DAY), &["--force"]);
        assert_eq!((code, v["error"]["reason"].as_str()), (5, why), "{v}");
        let m = v["error"]["message"].as_str().unwrap();
        assert!(m.contains("was not moved") && m.contains("it is scheduled for"), "{v}");
        assert!(v["error"]["remedy"].is_string(), "{v}");
    }
}

#[test]
fn the_read_settles_a_late_or_lost_answer() {
    let env = scheduled(3600);
    env.server.set(|s| s.move_lag = 2);
    let (code, v) = reschedule(&env, VIDEO, &ahead(DAY), &["--force"]);
    assert_eq!((code, &v["verified"]), (0, &true.into()), "{v}");

    let env = scheduled(3600);
    env.server.set(|s| {
        s.moving = Moving::LostAnswer;
        s.move_lag = 2;
    });
    let (code, v) = reschedule(&env, VIDEO, &ahead(DAY), &["--force"]);
    assert_eq!((code, &v["verified"]), (0, &true.into()), "{v}");
}

#[test]
fn a_move_nothing_confirms_says_so() {
    let env = scheduled(3600);
    env.server.set(|s| {
        s.moving = Moving::Unsupported;
        s.expired_after_write = true;
    });
    let (code, v) = reschedule(&env, VIDEO, &ahead(DAY), &["--force"]);
    assert_eq!(code, 5, "{v}");
    assert!(
        v["error"]["message"].as_str().unwrap().contains("may or may not"),
        "{v}"
    );

    let env = scheduled(3600);
    env.server.set(|s| s.expired_after_write = true);
    let (code, v) = reschedule(&env, VIDEO, &ahead(DAY), &["--force"]);
    assert_eq!((code, &v["verified"]), (0, &false.into()), "{v}");
    assert_eq!(v["warning_reason"], "credential_refused", "{v}");
}

#[test]
fn a_block_ends_it() {
    // On the write.
    let env = scheduled(3600);
    env.server.set(|s| s.blocked_after = Some(VIDEO.into()));
    let (code, v) = reschedule(&env, VIDEO, &ahead(DAY), &["--force"]);
    assert_eq!((code, &v["error"]["reason"]), (3, &"access_blocked".into()), "{v}");
    assert_eq!(env.server.requests().len(), 2);
    // On the read after a refused one, and after one Facebook took.
    for (how, want) in [(Moving::SaysNo, 3), (Moving::Works, 0)] {
        let env = scheduled(3600);
        env.server.set(|s| {
            s.moving = how;
            s.blocked_after_write = true;
        });
        let (code, v) = reschedule(&env, VIDEO, &ahead(DAY), &["--force"]);
        assert_eq!(code, want, "{v}");
        let reason = if want == 0 {
            &v["warning_reason"]
        } else {
            &v["error"]["reason"]
        };
        assert_eq!(reason, "access_blocked", "{v}");
        assert_eq!(env.server.requests().len(), 3);
    }
}

#[test]
fn without_a_profile_it_is_refused_before_any_request() {
    let env = scheduled(3600);
    for flags in [&["--force"][..], &["--dry-run"]] {
        let out = env
            .bare_cmd()
            .args(["posts", "reschedule", VIDEO, "--at", &ahead(7 * DAY), "-p", "facebook"])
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
