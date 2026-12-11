//! Meta blocking API access: exit 3 with `reason: access_blocked`, and no
//! further call to any of the three platforms from the command it happens in.

mod support;

use serde_json::Value;
use support::{Env, PAGE};

const REEL: &str = "/graph/v27.0/17900000000000001";
const FB_VIDEO: &str = "/graph/v27.0/300000000000002";

/// Meta blocks every request whose path contains `at`, from here on.
fn block(env: &Env, at: &str) {
    env.server.set(|s| {
        s.blocked_at = vec![at.to_string()];
        s.requests.clear();
        s.container_polls = 0;
        s.video_polls = 0;
    });
}

fn paths(env: &Env) -> Vec<String> {
    env.server.requests().into_iter().map(|r| r.path).collect()
}

/// The error of a block, and what it tells a person.
fn assert_blocked(what: &str, code: i32, v: &Value) {
    assert_eq!(code, 3, "{what}: {v}");
    assert_eq!(v["error"]["reason"], "access_blocked", "{what}: {v}");
    let remedy = v["error"]["remedy"].as_str().unwrap_or_default();
    assert!(
        remedy.contains("open Facebook") && remedy.contains("https://developers.facebook.com/apps"),
        "{what}: {v}"
    );
    assert!(!v["error"].to_string().contains("auth login"), "{what}: {v}");
}

/// The blocked request was made once, and nothing after it.
fn assert_ended_there(env: &Env, what: &str, at: &str) {
    let paths = paths(env);
    assert_eq!(paths.iter().filter(|p| p.contains(at)).count(), 1, "{what}: {paths:?}");
    assert!(paths.last().unwrap().contains(at), "{what}: {paths:?}");
}

fn create<'a>(clip: &'a str, platform: &'a str) -> Vec<&'a str> {
    vec![
        "posts",
        "create",
        clip,
        "-p",
        platform,
        "--caption",
        "A winter cabin",
        "--force",
    ]
}

#[test]
fn a_read_of_every_platform_makes_one_call() {
    let env = Env::signed_in();
    for args in [
        ["posts", "list"].as_slice(),
        &["comments", "unanswered"],
        &["accounts", "list"],
        &["auth", "status", "--check"],
    ] {
        block(&env, "/");
        let (code, v) = env.json(args);
        let what = args.join(" ");
        assert_blocked(&what, code, &v);
        assert_eq!(paths(&env).len(), 1, "{what}: {:?}", paths(&env));
    }
}

#[test]
fn a_block_part_way_ends_the_command_there() {
    let env = Env::signed_in();
    let page = format!("/graph/v27.0/{PAGE}");
    let page_posts = format!("{page}/posts");
    for (args, at) in [
        // One platform answers, and the next is blocked.
        (["posts", "list"].as_slice(), page_posts.as_str()),
        (&["posts", "list"], "/threads/v1.0/me/threads"),
        (&["comments", "unanswered"], &page_posts),
        (&["accounts", "list"], &page),
        // The extra reads whose failures are otherwise only missing counts.
        (&["posts", "list"], "/17900000000000001/insights"),
        (&["posts", "list"], "/video_insights"),
        (&["posts", "list"], "/18000000000000001/insights"),
        (&["posts", "get", "17900000000000001", "-p", "ig"], "/insights"),
        (&["posts", "get", "300000000000002", "-p", "fb"], "/video_insights"),
        (&["posts", "get", "18000000000000001", "-p", "threads"], "/insights"),
        (&["accounts", "list"], "/threads_insights"),
        // One post's comments, which otherwise leave the others' to read.
        (&["comments", "unanswered"], "/17900000000000001/comments"),
        (&["comments", "unanswered"], "/conversation"),
    ] {
        block(&env, at);
        let (code, v) = env.json(args);
        let what = format!("{} at {at}", args.join(" "));
        assert_blocked(&what, code, &v);
        assert_ended_there(&env, &what, at);
    }
}

#[test]
fn status_says_which_accounts_it_did_not_check() {
    let env = Env::signed_in();
    block(&env, "/");
    let (code, v) = env.json(&["auth", "status", "--check"]);
    assert_eq!(code, 3, "{v}");
    assert_eq!(v["session_valid"], false);
    assert_eq!(v["platforms"][0]["valid"], false);
    for p in &v["platforms"].as_array().unwrap()[1..] {
        assert_eq!(p["signed_in"], true, "{v}");
        assert!(p.get("valid").is_none(), "{v}");
    }
    let out = env.cmd().args(["auth", "status", "--check"]).output().unwrap();
    let text = String::from_utf8_lossy(&out.stdout);
    assert_eq!(text.matches("not checked").count(), 2, "{text}");
}

#[test]
fn a_blocked_sign_in_does_not_go_on_to_the_next() {
    let env = Env::new().with_apps();
    block(&env, "/graph/v27.0/oauth");
    let (code, out, err) = env.login(&[]);
    assert_blocked("auth login", code, &serde_json::from_str(&out).unwrap());
    assert!(!err.contains("/oauth/authorize?"), "Threads was not asked: {err}");
    assert_eq!(paths(&env).len(), 1);

    block(&env, "/threads/oauth");
    let (code, out, err) = env.login(&[]);
    assert_blocked("auth login", code, &serde_json::from_str(&out).unwrap());
    assert!(err.contains("The Facebook sign-in is stored"), "{err}");
    assert!(!err.contains("tries it again"), "{err}");
}

#[test]
fn a_post_blocked_before_it_is_out_is_exit_3() {
    let env = Env::signed_in();
    let tall = env.video("cabin.mp4", 1080, 1920, 15, true);
    let square = env.video("square.mp4", 1080, 1080, 15, true);
    let (tall, square) = (tall.to_str().unwrap(), square.to_str().unwrap());
    let mut by_address = create(tall, "threads");
    by_address.extend(["--video-url", "https://videos.example.com/cabin.mp4"]);
    for (args, at) in [
        (create(tall, "ig"), "/media"),
        (create(tall, "ig"), "/rupload/ig-api-upload"),
        (create(tall, "ig"), "/17950000000000001"),
        (create(tall, "ig"), "/media_publish"),
        (create(tall, "fb"), "/video_reels"),
        (create(tall, "fb"), "/rupload/video-upload"),
        (create(square, "fb"), "/uploads"),
        (create(square, "fb"), "/upload:"),
        (create(square, "fb"), "/videos"),
        (by_address.clone(), "/threads_publish"),
    ] {
        // Its own bytes' upload names the container in its path too.
        let at = if at == "/17950000000000001" {
            "/graph/v27.0/17950000000000001"
        } else {
            at
        };
        block(&env, at);
        let (code, v) = env.json(&args);
        let what = format!("{args:?} at {at}");
        assert_blocked(&what, code, &v);
        assert_ended_there(&env, &what, at);
    }
}

/// A caller takes exit 3 for nothing posted and sends the post again once
/// the block is lifted, so a post that is out is never exit 3.
#[test]
fn a_post_that_is_out_is_not_an_error() {
    let env = Env::signed_in();
    let tall = env.video("cabin.mp4", 1080, 1920, 15, true);
    let square = env.video("square.mp4", 1080, 1080, 15, true);
    for (clip, platform, at, status) in [
        (&tall, "ig", REEL, "published"),
        (&tall, "fb", FB_VIDEO, "processing"),
        (&square, "fb", FB_VIDEO, "processing"),
    ] {
        block(&env, at);
        let (code, v) = env.json(&create(clip.to_str().unwrap(), platform));
        assert_eq!(code, 0, "{v}");
        assert_eq!(v["status"], status, "{v}");
        assert!(v["id"].is_string(), "{v}");
        assert_eq!(v["verified"], false, "{v}");
        let warning = v["warning"].as_str().unwrap();
        assert!(
            warning.contains("Meta has blocked API access") && warning.contains("do not retry"),
            "{v}"
        );
        assert_eq!(v["warning_reason"], "access_blocked", "{v}");
        assert_ended_there(&env, platform, at);
    }
}

#[test]
fn a_reply_that_is_out_is_not_an_error() {
    let env = Env::signed_in();
    env.server.set(|s| {
        s.blocked_after = Some("/threads_publish".into());
        s.requests.clear();
    });
    let (code, v) = env.json(&[
        "comments",
        "reply",
        "18000000000000001",
        "18100000000000003",
        "Thank you!",
        "-p",
        "threads",
        "--force",
    ]);
    assert_eq!(code, 0, "{v}");
    assert!(v["reply_id"].is_string(), "{v}");
    assert_eq!(v["verified"], false, "{v}");
    assert_eq!(v["warning_reason"], "access_blocked", "{v}");
    assert!(v["warning"].as_str().unwrap().contains("do not retry"), "{v}");
    let paths = paths(&env);
    let sent = paths.iter().position(|p| p.contains("/threads_publish")).unwrap();
    assert_eq!(paths.len(), sent + 2, "one read after the reply: {paths:?}");
}

#[test]
fn a_sign_in_refused_after_facebook_took_the_post_is_not_an_error() {
    let env = Env::signed_in();
    let clip = env.video("cabin.mp4", 1080, 1920, 15, true);
    env.server.set(|s| s.expired_at = Some("/300000000000002".into()));
    let (code, v) = env.json(&create(clip.to_str().unwrap(), "fb"));
    assert_eq!(code, 0, "{v}");
    assert_eq!(v["status"], "processing", "{v}");
    let warning = v["warning"].as_str().unwrap();
    assert!(warning.contains("code 190") && warning.contains("auth login"), "{v}");
    assert_eq!(v["warning_reason"], "credential_refused", "{v}");
}
