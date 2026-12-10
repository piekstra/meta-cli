//! Every command against a stand-in for Meta's hosts serving the invented
//! fixtures: the sign-ins, the reads, the writes and their failures. The
//! binary keeps its vault in each test's own directory; nothing reaches Meta
//! or the Keychain.

mod support;

use pk_cli_social::{Account, Comment, CommentReply, Document, Paged, Post, PostCreate, Unanswered};
use serde_json::Value;
use support::{social, Env, IG, PAGE, REDIRECT};

fn items(v: &Value) -> Vec<Value> {
    v["items"].as_array().cloned().unwrap_or_default()
}

#[test]
fn login_stores_both_sign_ins_and_status_reads_them() {
    let env = Env::new().with_apps();
    let (code, out, err) = env.login(&[]);
    assert_eq!(code, 0, "{out}\n{err}");
    let v: Value = serde_json::from_str(&out).unwrap();
    assert_eq!(v["schema"], "auth-login/v1");
    assert_eq!(v["verified"], true);
    assert_eq!(v["facebook"]["page_id"], PAGE);
    assert_eq!(v["facebook"]["instagram_id"], IG);
    assert_eq!(v["facebook"]["missing_permissions"].as_array().map(Vec::len), Some(0));
    assert_eq!(v["threads"]["user_id"], support::THREADS_USER);
    assert_eq!(v["threads"]["username"], "example_studio");

    // Both consent pages named the redirect page and asked with PKCE.
    for sent in ["/dialog/oauth?", "/oauth/authorize?"] {
        let line = err
            .lines()
            .find(|l| l.contains(sent))
            .unwrap_or_else(|| panic!("{sent} in\n{err}"));
        assert!(line.contains("code_challenge="), "{line}");
        assert!(
            line.contains(&format!(
                "redirect_uri={}",
                REDIRECT.replace(':', "%3A").replace('/', "%2F")
            )),
            "{line}"
        );
    }
    // The secrets went in form bodies and the Threads exchange, never in a printed line.
    assert!(!err.contains(support::APP_SECRET) && !out.contains(support::APP_SECRET));
    assert!(!err.contains("synthetic-long-token") && !out.contains("synthetic-page-token"));

    let (code, s) = env.json(&["auth", "status"]);
    assert_eq!(code, 0);
    assert_eq!(s["schema"], "auth-status/v1");
    assert_eq!(s["authenticated"], true);
    let signed: Vec<&str> = s["platforms"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|p| p["signed_in"] == true)
        .map(|p| p["platform"].as_str().unwrap())
        .collect();
    assert_eq!(signed, ["facebook", "instagram", "threads"]);

    let (code, s) = env.json(&["auth", "status", "--check"]);
    assert_eq!(code, 0, "{s}");
    assert_eq!(s["session_valid"], true);
    assert!(s["expires_at"].is_string(), "the Threads token's lifetime: {s}");
}

#[test]
fn a_refused_code_is_an_auth_error_and_stores_nothing() {
    let env = Env::new().with_apps();
    // A secret that the stand-in does not know: Meta refuses the exchange.
    env.cmd()
        .args(["auth", "set-app", "--stdin"])
        .write_stdin("wrongsecret\n")
        .assert()
        .success();
    let (code, out, _) = env.login(&["--only", "facebook"]);
    assert_eq!(code, 3, "{out}");
    let v: Value = serde_json::from_str(&out).unwrap();
    assert!(
        v["error"]["message"]
            .as_str()
            .unwrap()
            .contains("authorization code has been used"),
        "{v}"
    );
    let (_, s) = env.json(&["auth", "status"]);
    assert_eq!(s["authenticated"], false);
}

#[test]
fn posts_list_merges_the_platforms_with_their_counts() {
    let env = Env::signed_in();
    let (code, v) = env.json(&["posts", "list"]);
    assert_eq!(code, 0, "{v}");
    let typed: Paged<Post> = social(&v, "post-list/v1");
    assert_eq!(typed.items.len(), 5);
    let posts = items(&v);
    let reel = posts.iter().find(|p| p["id"] == "17900000000000001").unwrap();
    assert_eq!(reel["platform"], "instagram");
    assert_eq!(reel["kind"], "reel");
    assert_eq!(reel["views"], 1520);
    assert_eq!(reel["saves"], 9);
    assert_eq!(reel["published_at"], "2027-01-05T18:00:00Z");
    let image = posts.iter().find(|p| p["id"] == "17900000000000002").unwrap();
    assert!(
        image["views"].is_null() && image.get("views").is_some(),
        "unreported counts are null: {image}"
    );
    let fb = posts
        .iter()
        .find(|p| p["id"] == format!("{PAGE}_200000000000001"))
        .unwrap();
    assert_eq!(
        (fb["kind"].as_str(), fb["views"].as_u64(), fb["likes"].as_u64()),
        (Some("reel"), Some(860), Some(28))
    );
    assert_eq!(fb["shares"], 0, "Facebook leaves shares out at zero");
    let th = posts.iter().find(|p| p["platform"] == "threads").unwrap();
    assert_eq!(
        (th["views"].as_u64(), th["comments"].as_u64(), th["shares"].as_u64()),
        (Some(310), Some(2), Some(1))
    );
    // Newest first across platforms.
    let times: Vec<&str> = posts.iter().filter_map(|p| p["published_at"].as_str()).collect();
    let mut sorted = times.clone();
    sorted.sort_by(|a, b| b.cmp(a));
    assert_eq!(times, sorted);
}

#[test]
fn posts_get_reads_one_post() {
    let env = Env::signed_in();
    let (code, v) = env.json(&["posts", "get", "17900000000000001", "--platform", "ig"]);
    assert_eq!(code, 0, "{v}");
    let _: Document<Post> = social(&v, "post/v1");
    assert_eq!(v["url"], "https://www.instagram.com/reel/ExAmPlE0001/");
    let (code, v) = env.json(&["posts", "get", "17900000000000099", "--platform", "instagram"]);
    assert_eq!(code, 4, "{v}");
}

#[test]
fn an_instagram_reel_is_uploaded_processed_and_published() {
    let env = Env::signed_in();
    let clip = env.video("cabin.mp4", 1080, 1920, 15, true);
    let (code, v) = env.json(&[
        "posts",
        "create",
        clip.to_str().unwrap(),
        "--platform",
        "instagram",
        "--caption",
        "A winter cabin with its own tune #pixelart",
        "--force",
    ]);
    assert_eq!(code, 0, "{v}");
    let created: PostCreate = social(&v, "post-create/v1");
    assert_eq!((created.status.as_str(), created.dry_run), ("published", false));
    assert_eq!(v["status"], "published");
    assert_eq!(v["id"], "17900000000000001");
    assert_eq!(v["url"], "https://www.instagram.com/reel/ExAmPlE0001/");
    assert_eq!(v["verified"], true);
    assert_eq!(v["dry_run"], false);

    let created = &env.server.sent("POST", &format!("{IG}/media"))[0];
    assert_eq!(created.form("media_type").as_deref(), Some("REELS"));
    assert_eq!(created.form("upload_type").as_deref(), Some("resumable"));
    assert_eq!(created.form("share_to_feed").as_deref(), Some("true"));
    let upload = &env.server.sent("POST", "/ig-api-upload/v27.0/17950000000000001")[0];
    assert_eq!(upload.body_len as u64, std::fs::metadata(&clip).unwrap().len());
    assert_eq!(upload.header("Authorization"), Some("OAuth synthetic-page-token"));
    assert!(
        env.server.state.lock().unwrap().container_polls >= 2,
        "waited for FINISHED"
    );
}

#[test]
fn an_instagram_reel_can_be_held_and_published_later() {
    let env = Env::signed_in();
    let clip = env.video("cabin.mp4", 1080, 1920, 15, true);
    let (code, v) = env.json(&[
        "posts",
        "create",
        clip.to_str().unwrap(),
        "-p",
        "ig",
        "--caption",
        "Later",
        "--hold",
        "--force",
    ]);
    assert_eq!(code, 0, "{v}");
    assert_eq!(
        (v["status"].as_str(), v["container_id"].as_str()),
        (Some("draft"), Some("17950000000000001"))
    );
    assert!(env.server.sent("POST", "/media_publish").is_empty());
    let (code, v) = env.json(&["posts", "publish", "17950000000000001", "-p", "ig", "--force"]);
    assert_eq!(code, 0, "{v}");
    assert_eq!(v["status"], "published");
    assert_eq!(env.server.sent("POST", "/media_publish").len(), 1);
}

#[test]
fn a_facebook_reel_is_scheduled_natively() {
    let env = Env::signed_in();
    let clip = env.video("cabin.mp4", 1080, 1920, 15, true);
    let at = jiff::Timestamp::now() + jiff::SignedDuration::from_hours(48);
    let at = at.strftime("%Y-%m-%dT%H:%M:%S+00:00").to_string();
    let (code, v) = env.json(&[
        "posts",
        "create",
        clip.to_str().unwrap(),
        "-p",
        "facebook",
        "--caption",
        "A winter cabin",
        "--schedule",
        &at,
        "--force",
    ]);
    assert_eq!(code, 0, "{v}");
    assert_eq!(v["status"], "scheduled");
    assert_eq!(v["kind"], "reel");
    assert_eq!(v["id"], "300000000000002");
    assert_eq!(v["url"], "https://www.facebook.com/reel/300000000000002/");
    let finish = env
        .server
        .sent("POST", &format!("{PAGE}/video_reels"))
        .into_iter()
        .find(|r| r.form("upload_phase").as_deref() == Some("finish"))
        .unwrap();
    assert_eq!(finish.form("video_state").as_deref(), Some("SCHEDULED"));
    let sent_at: i64 = finish.form("scheduled_publish_time").unwrap().parse().unwrap();
    assert_eq!(sent_at, at.parse::<jiff::Timestamp>().unwrap().as_second());
    assert_eq!(finish.form("description").as_deref(), Some("A winter cabin"));
}

#[test]
fn a_square_video_goes_to_facebook_as_a_page_video() {
    let env = Env::signed_in();
    let clip = env.video("square.mp4", 1080, 1080, 15, true);
    let (code, v) = env.json(&[
        "posts",
        "create",
        clip.to_str().unwrap(),
        "-p",
        "fb",
        "--caption",
        "Square",
        "--force",
    ]);
    assert_eq!(code, 0, "{v}");
    assert_eq!(
        (v["kind"].as_str(), v["status"].as_str()),
        (Some("video"), Some("published"))
    );
    let posted = &env.server.sent("POST", &format!("{PAGE}/videos"))[0];
    assert_eq!(
        posted.form("fbuploader_video_file_chunk").as_deref(),
        Some("2:c3ludGhldGljaGFuZGxl")
    );
    assert_eq!(posted.form("published").as_deref(), Some("true"));
    // A square video asked for as a Reel is refused before anything is sent.
    let before = env.server.requests().len();
    let (code, v) = env.json(&[
        "posts",
        "create",
        clip.to_str().unwrap(),
        "-p",
        "fb",
        "--caption",
        "Square",
        "--facebook-as",
        "reel",
        "--force",
    ]);
    assert_eq!(code, 2, "{v}");
    assert_eq!(env.server.requests().len(), before);
}

#[test]
fn threads_fetches_the_video_from_its_address() {
    let env = Env::signed_in();
    let clip = env.video("cabin.mp4", 1080, 1920, 15, true);
    let path = clip.to_str().unwrap();
    let (code, v) = env.json(&[
        "posts",
        "create",
        path,
        "-p",
        "threads",
        "--caption",
        "Cabin",
        "--force",
    ]);
    assert_eq!(code, 2, "no --video-url: {v}");
    let (code, v) = env.json(&[
        "posts",
        "create",
        path,
        "-p",
        "threads",
        "--caption",
        "Cabin",
        "--force",
        "--video-url",
        "https://videos.example.com/cabin.mp4",
        "--topic-tag",
        "Pixel Art",
    ]);
    assert_eq!(code, 0, "{v}");
    assert_eq!(v["url"], "https://www.threads.com/@example_studio/post/ExAmPlE0001");
    let made = &env.server.sent("POST", &format!("{}/threads", support::THREADS_USER))[0];
    assert_eq!(made.form("topic_tag").as_deref(), Some("Pixel Art"));
    assert_eq!(
        made.form("video_url").as_deref(),
        Some("https://videos.example.com/cabin.mp4")
    );
}

#[test]
fn a_video_threads_cannot_fetch_is_an_upstream_error() {
    let env = Env::signed_in();
    env.server.set(|s| s.threads_fetch_fails = true);
    let clip = env.video("cabin.mp4", 1080, 1920, 15, true);
    let (code, v) = env.json(&[
        "posts",
        "create",
        clip.to_str().unwrap(),
        "-p",
        "threads",
        "--caption",
        "Cabin",
        "--force",
        "--video-url",
        "https://videos.example.com/cabin.mp4",
    ]);
    assert_eq!(code, 5, "{v}");
    assert!(
        v["error"]["message"]
            .as_str()
            .unwrap()
            .contains("FAILED_DOWNLOADING_VIDEO"),
        "{v}"
    );
    assert!(env.server.sent("POST", "/threads_publish").is_empty());
}

#[test]
fn a_refused_upload_stops_before_publishing() {
    let env = Env::signed_in();
    env.server.set(|s| s.upload_fails = true);
    let clip = env.video("cabin.mp4", 1080, 1920, 15, true);
    let (code, v) = env.json(&[
        "posts",
        "create",
        clip.to_str().unwrap(),
        "-p",
        "ig",
        "--caption",
        "x",
        "--force",
    ]);
    assert_eq!(code, 5, "{v}");
    assert!(
        v["error"]["message"]
            .as_str()
            .unwrap()
            .contains("ProcessingFailedError"),
        "{v}"
    );
    assert!(env.server.sent("POST", "/media_publish").is_empty());
}

#[test]
fn a_dry_run_sends_nothing_and_needs_no_sign_in() {
    let env = Env::new();
    let clip = env.video("cabin.mp4", 1080, 1920, 15, true);
    let (code, v) = env.json(&[
        "posts",
        "create",
        clip.to_str().unwrap(),
        "-p",
        "ig",
        "--caption",
        "x",
        "--dry-run",
    ]);
    assert_eq!(code, 0, "{v}");
    assert_eq!(
        (v["status"].as_str(), v["dry_run"].as_bool()),
        (Some("dry_run"), Some(true))
    );
    assert_eq!(
        (v["width"].as_u64(), v["height"].as_u64(), v["seconds"].as_f64()),
        (Some(1080), Some(1920), Some(15.0))
    );
    let created: PostCreate = social(&v, "post-create/v1");
    assert!(created.dry_run && created.id.is_none());
    let (code, v) = env.json(&["comments", "reply", "1", "2", "Thanks!", "-p", "ig", "--dry-run"]);
    assert_eq!(code, 0, "{v}");
    let r: CommentReply = social(&v, "comment-reply/v1");
    assert!(r.dry_run && r.reply_id.is_none());
    // --like is refused everywhere, before anything is read or sent.
    for p in ["ig", "fb", "threads"] {
        let (code, _) = env.json(&["comments", "reply", "1", "2", "Thanks!", "-p", p, "--like", "--dry-run"]);
        assert_eq!(code, 2, "{p}");
    }
    assert!(env.server.requests().is_empty());
}

#[test]
fn a_write_without_force_off_a_terminal_is_exit_6() {
    let env = Env::signed_in();
    let clip = env.video("cabin.mp4", 1080, 1920, 15, true);
    let before = env.server.requests().len();
    let (code, v) = env.json(&["posts", "create", clip.to_str().unwrap(), "-p", "ig", "--caption", "x"]);
    assert_eq!(code, 6, "{v}");
    let (code, _) = env.json(&[
        "comments",
        "reply",
        "17900000000000001",
        "17800000000000003",
        "Thanks!",
        "-p",
        "ig",
    ]);
    assert_eq!(code, 6);
    assert_eq!(env.server.requests().len(), before);
}

#[test]
fn bad_videos_and_captions_are_refused_before_the_keychain() {
    let env = Env::new();
    let late = env.video("late.mp4", 1080, 1920, 15, false);
    let (code, v) = env.json(&[
        "posts",
        "create",
        late.to_str().unwrap(),
        "-p",
        "ig",
        "--caption",
        "x",
        "--force",
    ]);
    assert_eq!(code, 2, "moov last: {v}");
    assert!(v["error"]["remedy"].as_str().unwrap_or("").contains("faststart"), "{v}");
    let ok = env.video("ok.mp4", 1080, 1920, 15, true);
    let ok = ok.to_str().unwrap();
    for (args, why) in [
        (
            vec!["-p", "ig", "--caption", "see https://shop.example.com/x?ref=me"],
            "undisclosed referral",
        ),
        (
            vec!["-p", "ig", "--caption", "x", "--publish-at", "2030-01-01T00:00:00Z"],
            "Instagram has no scheduling",
        ),
        (
            vec!["-p", "fb", "--caption", "x", "--publish-at", "2020-01-01T00:00:00Z"],
            "in the past",
        ),
        (vec!["-p", "fb", "--caption", "x", "--hold"], "Facebook does not hold"),
        (
            vec![
                "-p",
                "threads",
                "--caption",
                "x",
                "--topic-tag",
                "a.b",
                "--video-url",
                "https://v.example.com/a.mp4",
            ],
            "a . in the tag",
        ),
        (vec!["--caption", "x"], "no platform"),
    ] {
        let mut all = vec!["posts", "create", ok];
        all.extend(args);
        all.push("--force");
        let (code, v) = env.json(&all);
        assert_eq!(code, 2, "{why}: {v}");
    }
    let text = env.dir.join("notes.mp4");
    std::fs::write(&text, "not a video").unwrap();
    let (code, _) = env.json(&[
        "posts",
        "create",
        text.to_str().unwrap(),
        "-p",
        "ig",
        "--caption",
        "x",
        "--force",
    ]);
    assert_eq!(code, 2);
    assert!(env.server.requests().is_empty());
}

#[test]
fn comments_list_marks_what_we_answered() {
    let env = Env::signed_in();
    let (code, v) = env.json(&["comments", "list", "17900000000000001", "-p", "ig"]);
    assert_eq!(code, 0, "{v}");
    let _: Paged<Comment> = social(&v, "comment-list/v1");
    let threads = items(&v);
    let first = &threads[0];
    assert_eq!(
        (first["comment_id"].as_str(), first["post_id"].as_str()),
        (Some("17800000000000001"), Some("17900000000000001"))
    );
    assert_eq!(first["answered"], true);
    assert_eq!(first["our_reply"]["comment_id"], "17800000000000002");
    let replies = first["replies"].as_array().unwrap();
    assert_eq!(replies[0]["yours"], true);
    assert_eq!(replies[1]["answered"], false, "the follow-up after our reply waits");
}

#[test]
fn unanswered_finds_what_waits_on_every_platform() {
    let env = Env::signed_in();
    let (code, v) = env.json(&["comments", "unanswered"]);
    assert_eq!(code, 0, "{v}");
    let u: Unanswered = pk_cli_social::read(&v, "comment-unanswered/v1").unwrap();
    assert_eq!(u.posts_checked, 5);
    assert!(u.cut_posts.is_empty() && !u.truncated);
    let mut waiting: Vec<(String, String)> = v["unanswered"]
        .as_array()
        .unwrap()
        .iter()
        .map(|w| {
            (
                w["platform"].as_str().unwrap().to_string(),
                w["comment_id"].as_str().unwrap().to_string(),
            )
        })
        .collect();
    waiting.sort();
    let want = [
        ("facebook", "200000000000001_400000000000003"),
        ("instagram", "17800000000000003"),
        ("instagram", "17800000000000005"),
        ("threads", "18100000000000003"),
    ];
    assert_eq!(waiting, want.map(|(p, c)| (p.to_string(), c.to_string())));
    assert_eq!(v["failed_posts"].as_array().map(Vec::len), Some(0));
    // Posts with no comments are not read: the image and the text post.
    assert!(env.server.sent("GET", "/17900000000000002/comments").is_empty());
    let fb = v["unanswered"]
        .as_array()
        .unwrap()
        .iter()
        .find(|w| w["platform"] == "facebook")
        .unwrap();
    assert_eq!(fb["author"], "someone", "a commenter Facebook does not show");
}

#[test]
fn a_reply_to_a_reply_goes_under_its_thread_once() {
    let env = Env::signed_in();
    let args = [
        "comments",
        "reply",
        "17900000000000001",
        "17800000000000005",
        "A Python one.",
        "-p",
        "ig",
        "--force",
    ];
    let (code, v) = env.json(&args);
    assert_eq!(code, 0, "{v}");
    let r: CommentReply = social(&v, "comment-reply/v1");
    assert_eq!((r.dry_run, r.reply_id.is_some()), (false, true));
    assert_eq!(v["text"], "@example_fan_one A Python one.");
    assert_eq!(v["verified"], true);
    let sent = env.server.sent("POST", "/17800000000000001/replies");
    assert_eq!(sent.len(), 1, "under the top comment");
    // The same reply again is found, not sent.
    let (code, v) = env.json(&args);
    assert_eq!(code, 0, "{v}");
    assert_eq!(v["already"], true);
    assert_eq!(env.server.sent("POST", "/17800000000000001/replies").len(), 1);
    // And the comment no longer waits.
    let (_, u) = env.json(&["comments", "unanswered", "-p", "ig"]);
    let ids: Vec<&str> = u["unanswered"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|w| w["comment_id"].as_str())
        .collect();
    assert_eq!(ids, ["17800000000000003"]);
}

#[test]
fn replies_on_facebook_and_threads() {
    let env = Env::signed_in();
    let (code, v) = env.json(&[
        "comments",
        "reply",
        "200000000000001_400000000000003",
        "From the studio shop soon.",
        "--post",
        &format!("{PAGE}_200000000000001"),
        "-p",
        "fb",
        "--force",
    ]);
    assert_eq!(code, 0, "{v}");
    assert_eq!(v["verified"], true);
    assert_eq!(
        env.server
            .sent("POST", "/200000000000001_400000000000003/comments")
            .len(),
        1
    );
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
    assert_eq!(v["verified"], true);
    let made = env.server.sent("POST", &format!("{}/threads", support::THREADS_USER));
    assert_eq!(made[0].form("reply_to_id").as_deref(), Some("18100000000000003"));
    assert!(v["url"].as_str().unwrap().starts_with("https://www.threads.com/"));
    // Our own comment and an unknown one are refused.
    let (code, _) = env.json(&[
        "comments",
        "reply",
        "18000000000000001",
        "18100000000000002",
        "x",
        "-p",
        "threads",
        "--force",
    ]);
    assert_eq!(code, 2);
    let (code, _) = env.json(&[
        "comments",
        "reply",
        "18000000000000001",
        "18100000000000077",
        "x",
        "-p",
        "threads",
        "--force",
    ]);
    assert_eq!(code, 4);
}

#[test]
fn an_expired_token_is_exit_3_with_one_json_document() {
    let env = Env::signed_in();
    env.server.set(|s| s.expired = true);
    let out = env
        .cmd()
        .args(["posts", "list", "-p", "ig", "--json"])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(3));
    let v: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert!(v["error"]["message"].as_str().unwrap().contains("code 190"), "{v}");
    assert!(v["error"]["remedy"].as_str().unwrap().contains("auth login"));
    // Several platforms: the one that fails is a warning, the rest answer.
    let (code, v) = env.json(&["posts", "list"]);
    assert_eq!(code, 0, "{v}");
    assert!(items(&v).iter().all(|p| p["platform"] == "threads"));
    let codes: Vec<&str> = v["warnings"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|w| w["code"].as_str())
        .collect();
    assert_eq!(codes, ["platform-failed", "platform-failed"]);
}

#[test]
fn accounts_list_has_the_three_profiles() {
    let env = Env::signed_in();
    let (code, v) = env.json(&["accounts", "list"]);
    assert_eq!(code, 0, "{v}");
    let _: Paged<Account> = social(&v, "account-list/v1");
    let a = items(&v);
    let ig = a.iter().find(|x| x["platform"] == "instagram").unwrap();
    assert_eq!(
        (
            ig["handle"].as_str(),
            ig["followers"].as_u64(),
            ig["following"].as_u64(),
            ig["posts"].as_u64()
        ),
        (Some("example_studio"), Some(340), Some(12), Some(2))
    );
    let fb = a.iter().find(|x| x["platform"] == "facebook").unwrap();
    assert!(fb["following"].is_null() && fb.get("following").is_some(), "{fb}");
    let th = a.iter().find(|x| x["platform"] == "threads").unwrap();
    assert_eq!(
        (th["followers"].as_u64(), th["url"].as_str()),
        (Some(56), Some("https://www.threads.com/@example_studio"))
    );
}

#[test]
fn logout_removes_one_or_both() {
    let env = Env::signed_in();
    let (code, v) = env.json(&["auth", "logout", "--only", "threads"]);
    assert_eq!(code, 0, "{v}");
    assert_eq!(
        (v["threads_deleted"].as_bool(), v["facebook_deleted"].as_bool()),
        (Some(true), Some(false))
    );
    let (_, s) = env.json(&["auth", "status"]);
    assert_eq!(s["authenticated"], true);
    let (code, _) = env.json(&["posts", "list", "-p", "threads"]);
    assert_eq!(code, 3);
    let (code, v) = env.json(&["auth", "logout", "--forget"]);
    assert_eq!(code, 0, "{v}");
    let (_, s) = env.json(&["auth", "status"]);
    assert_eq!(
        (s["authenticated"].as_bool(), s["app_secret_stored"].as_bool()),
        (Some(false), Some(false))
    );
}

#[test]
fn the_api_passthrough_uses_the_page_token() {
    let env = Env::signed_in();
    let out = env
        .cmd()
        .args(["api", "GET", &format!("/{PAGE}"), "--json"])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(0), "{}", String::from_utf8_lossy(&out.stderr));
    let v: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(v["name"], "Example Studio");
    let (code, _) = env.json(&["api", "POST", &format!("/{PAGE}/feed")]);
    assert_eq!(code, 6, "a write through the passthrough asks first");
    // The token goes to Meta's host only: an address elsewhere is refused.
    let (code, _) = env.json(&["api", "GET", "https://elsewhere.example.com/x"]);
    assert_eq!(code, 2);
    assert!(env.server.requests().iter().all(|r| !r.path.contains("elsewhere")));
}
