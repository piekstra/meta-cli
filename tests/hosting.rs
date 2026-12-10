//! Threads videos through Cloudflare R2: `hosting set-r2|status|unset`, and
//! `posts create --platform threads` without --video-url putting the file
//! in the bucket, checking its public address and giving Threads that
//! address. Against the stand-in's R2 endpoint and public address, which
//! check each request's signature; nothing reaches Cloudflare or Meta.

mod support;

use pk_cli_social::PostCreate;
use serde_json::Value;
use sha2::Digest;
use support::{social, Env, Object, R2_ACCOUNT, R2_BUCKET, R2_KEY_ID, R2_PUBLIC, R2_SECRET, THREADS_USER};

/// The key and public address a file gets: its SHA-256's first 16 hex
/// digits under `threads/`.
fn key_of(path: &std::path::Path) -> (String, String) {
    let hash = sha2::Sha256::digest(std::fs::read(path).unwrap());
    let hex: String = hash.iter().map(|b| format!("{b:02x}")).collect();
    let key = format!("threads/{}.mp4", &hex[..16]);
    let url = format!("{R2_PUBLIC}/{key}");
    (key, url)
}

fn post_threads(env: &Env, path: &str, extra: &[&str]) -> (i32, Value) {
    let mut args = vec![
        "posts",
        "create",
        path,
        "-p",
        "threads",
        "--caption",
        "Cabin",
        "--topic-tag",
        "Pixel Art",
        "--force",
    ];
    args.extend(extra);
    env.json(&args)
}

fn r2_requests(env: &Env, method: &str) -> Vec<support::Req> {
    env.server
        .requests()
        .into_iter()
        .filter(|r| r.method == method && r.path.starts_with("/r2/"))
        .collect()
}

#[test]
fn set_r2_stores_the_bucket_and_status_reads_only_the_config() {
    let env = Env::new();
    let (code, v) = env.json(&["hosting", "status"]);
    assert_eq!((code, v["configured"].as_bool()), (0, Some(false)), "{v}");
    assert!(v.get("provider").is_none(), "{v}");

    let env = env.with_hosting();
    let (code, v) = env.json(&["hosting", "status"]);
    assert_eq!(code, 0, "{v}");
    assert_eq!(v["schema"], "hosting-status/v1");
    assert_eq!(v["configured"], true);
    assert_eq!(v["provider"], "r2");
    assert_eq!(v["account_id"], R2_ACCOUNT);
    assert_eq!(v["bucket"], R2_BUCKET);
    assert_eq!(v["public_url"], R2_PUBLIC);
    assert_eq!(v["endpoint"], format!("https://{R2_ACCOUNT}.r2.cloudflarestorage.com"));
    assert_eq!(v["credentials_stored"], true);
    assert!(v.get("valid").is_none(), "no check without --check: {v}");

    // The token is in the vault, never in the config or the output.
    let cfg = std::fs::read_to_string(env.dir.join("config/meta/config.json")).unwrap();
    assert!(
        cfg.contains(R2_BUCKET) && !cfg.contains(R2_SECRET) && !cfg.contains(R2_KEY_ID),
        "{cfg}"
    );
    assert!(!v.to_string().contains(R2_SECRET));

    // Without the vault's key (as without its Keychain item), status still
    // answers from the config; --check reads the token and cannot.
    std::fs::remove_dir_all(env.vault_key_dir()).unwrap();
    let (code, v) = env.json(&["hosting", "status"]);
    assert_eq!((code, v["configured"].as_bool()), (0, Some(true)), "{v}");
    let (code, v) = env.json(&["hosting", "status", "--check"]);
    assert_ne!(code, 0, "{v}");
    assert_eq!(v["valid"], false, "{v}");
    assert!(env.server.requests().is_empty());
}

#[test]
fn set_r2_takes_the_secret_only_on_standard_input_and_checks_each_part() {
    let env = Env::new();
    let base = [
        "hosting",
        "set-r2",
        "--account-id",
        R2_ACCOUNT,
        "--bucket",
        R2_BUCKET,
        "--public-url",
        R2_PUBLIC,
    ];
    for (extra, why) in [
        (
            &["--access-key-id", R2_KEY_ID, "--secret-access-key", "x"][..],
            "a secret flag",
        ),
        (&["--access-key-id", R2_KEY_ID], "an id without --stdin"),
        (&["--stdin"], "--stdin without an id"),
        (&["--bucket", "Not_A_Bucket"], "a bad bucket"),
        (&["--public-url", "http://videos.example.com"], "plain http"),
        (&["--account-id", "123"], "a short account id"),
    ] {
        let mut args = base.to_vec();
        args.extend(extra);
        let out = env
            .cmd()
            .args(&args)
            .write_stdin(format!("{R2_SECRET}\n"))
            .output()
            .unwrap();
        assert_eq!(out.status.code(), Some(2), "{why}");
        let said = format!(
            "{}{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        assert!(!said.contains(R2_SECRET), "{why}: {said}");
    }
    // A first set names what is missing.
    let (code, v) = env.json(&["hosting", "set-r2", "--bucket", R2_BUCKET]);
    assert_eq!(code, 2, "{v}");
    assert!(v["error"]["message"].as_str().unwrap().contains("--account-id"), "{v}");
    env.cmd()
        .args(["hosting", "set-r2", "--access-key-id", R2_KEY_ID, "--stdin"])
        .args(&base[2..])
        .write_stdin("not a secret\n")
        .assert()
        .code(2);

    // One part can be given again alone; the others stay.
    let env = env.with_hosting();
    let (code, v) = env.json(&["hosting", "set-r2", "--public-url", "https://videos.example.com/"]);
    assert_eq!(code, 0, "{v}");
    assert_eq!(v["schema"], "hosting-set-r2/v1");
    assert_eq!(
        (
            v["public_url"].as_str(),
            v["bucket"].as_str(),
            v["token_stored"].as_bool()
        ),
        (Some("https://videos.example.com"), Some(R2_BUCKET), Some(false))
    );
    assert_eq!(v["credentials_stored"], true);

    let (code, v) = env.json(&["hosting", "unset"]);
    assert_eq!(code, 0);
    assert_eq!(
        (v["settings_removed"].as_bool(), v["token_deleted"].as_bool()),
        (Some(true), Some(true))
    );
    let (_, v) = env.json(&["hosting", "status"]);
    assert_eq!(
        (v["configured"].as_bool(), v["credentials_stored"].as_bool()),
        (Some(false), Some(false))
    );
}

#[test]
fn a_threads_post_puts_the_video_in_r2_and_gives_threads_its_public_address() {
    let env = Env::signed_in().with_hosting();
    let clip = env.video("cabin.mp4", 1080, 1920, 15, true);
    let path = clip.to_str().unwrap();
    let (key, url) = key_of(&clip);

    let (code, v) = post_threads(&env, path, &[]);
    assert_eq!(code, 0, "{v}");
    let created: PostCreate = social(&v, "post-create/v1");
    assert_eq!(created.status, "published");
    assert_eq!(v["video_url"], url.as_str());
    assert_eq!(
        v["hosted"],
        serde_json::json!({"provider": "r2", "key": key, "url": url, "uploaded": true})
    );

    // A HEAD, then the PUT: signed (the stand-in refuses any other), with
    // the file's SHA-256 and its type, at the account's endpoint.
    let heads = r2_requests(&env, "HEAD");
    let puts = r2_requests(&env, "PUT");
    assert_eq!((heads.len(), puts.len()), (1, 1));
    let put = &puts[0];
    assert_eq!(put.path, format!("/r2/{R2_ACCOUNT}/{R2_BUCKET}/{key}"));
    let auth = put.header("Authorization").unwrap();
    assert!(
        auth.starts_with(&format!("AWS4-HMAC-SHA256 Credential={R2_KEY_ID}/"))
            && auth.contains("/auto/s3/aws4_request,SignedHeaders=")
            && auth.contains("content-type;host;x-amz-content-sha256;x-amz-date,Signature="),
        "{auth}"
    );
    let sha: String = sha2::Sha256::digest(std::fs::read(&clip).unwrap())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    assert_eq!(put.header("x-amz-content-sha256"), Some(sha.as_str()));
    assert_eq!(put.header("Content-Type"), Some("video/mp4"));
    assert_eq!(put.body_len as u64, std::fs::metadata(&clip).unwrap().len());
    assert!(env.server.state.lock().unwrap().objects.contains_key(&key));

    // The public address was read, without credentials, before Threads was
    // asked for a container with it.
    let all = env.server.requests();
    let probe = all
        .iter()
        .position(|r| r.path.starts_with("/public/"))
        .expect("the public address is checked");
    assert!(all[probe].header("Authorization").is_none());
    assert_eq!(
        all[probe].path,
        format!("/public/{}/{key}", R2_PUBLIC.trim_start_matches("https://"))
    );
    let container = all
        .iter()
        .position(|r| r.method == "POST" && r.path.ends_with(&format!("{THREADS_USER}/threads")))
        .unwrap();
    assert!(probe < container);
    assert_eq!(all[container].form("video_url").as_deref(), Some(url.as_str()));
    assert_eq!(all[container].form("topic_tag").as_deref(), Some("Pixel Art"));

    // The same file again: the bucket holds it, so nothing is sent.
    let (code, v) = post_threads(&env, path, &[]);
    assert_eq!(code, 0, "{v}");
    assert_eq!(v["hosted"]["uploaded"], false, "{v}");
    assert_eq!(r2_requests(&env, "PUT").len(), 1);
    assert_eq!(r2_requests(&env, "HEAD").len(), 2);

    // Gone (the lifecycle rule deleted it): sent again.
    env.server.set(|s| {
        s.objects.clear();
    });
    let (code, v) = post_threads(&env, path, &[]);
    assert_eq!(code, 0, "{v}");
    assert_eq!(v["hosted"]["uploaded"], true, "{v}");
    assert_eq!(r2_requests(&env, "PUT").len(), 2);

    // status --check lists the bucket, reads its lifecycle rule and the
    // video's public address.
    let (code, v) = env.json(&["hosting", "status", "--check"]);
    assert_eq!(code, 0, "{v}");
    assert_eq!(
        (
            v["valid"].as_bool(),
            v["public_ok"].as_bool(),
            v["public_checked"].as_str()
        ),
        (Some(true), Some(true), Some(url.as_str()))
    );
    assert_eq!(
        (v["lifecycle"].as_str(), v["lifecycle_days"].as_u64()),
        (Some("expires"), Some(1)),
        "{v}"
    );
    assert!(v.get("warnings").is_none(), "{v}");
}

#[test]
fn only_the_same_young_object_is_used_again() {
    let env = Env::signed_in().with_hosting();
    let clip = env.video("cabin.mp4", 1080, 1920, 15, true);
    let path = clip.to_str().unwrap();
    let (key, _) = key_of(&clip);
    let file = std::fs::read(&clip).unwrap();
    let mut other = file.clone();
    *other.last_mut().unwrap() ^= 1;
    let hour = 3600;
    // What the bucket holds under the file's key, and whether meta sends
    // the file again.
    for (held, sent, why) in [
        (Object::aged(file.clone(), hour), false, "the file, an hour old"),
        (Object::aged(file.clone(), 13 * hour), true, "the file, 13 hours old"),
        (Object::aged(file[1..].to_vec(), hour), true, "another size"),
        (Object::aged(other.clone(), hour), true, "the size, another MD5"),
        (
            Object::aged(file.clone(), hour).etag_as("0123456789abcdef0123456789abcdef-2"),
            true,
            "a multipart ETag",
        ),
        (Object::aged(file.clone(), hour).etag_as(""), true, "no ETag"),
    ] {
        env.server.set(|s| {
            s.objects.clear();
            s.objects.insert(key.clone(), held);
        });
        let puts = r2_requests(&env, "PUT").len();
        let (code, v) = post_threads(&env, path, &[]);
        assert_eq!(code, 0, "{why}: {v}");
        assert_eq!(v["hosted"]["uploaded"].as_bool(), Some(sent), "{why}: {v}");
        assert_eq!(r2_requests(&env, "PUT").len() - puts, usize::from(sent), "{why}");
        assert_eq!(env.server.state.lock().unwrap().objects[&key].bytes, file, "{why}");
    }
}

#[test]
fn an_upload_r2_stored_otherwise_is_exit_5_before_any_container() {
    let env = Env::signed_in().with_hosting();
    env.server
        .set(|s| s.put_etag = Some("d41d8cd98f00b204e9800998ecf8427e".into()));
    let clip = env.video("cabin.mp4", 1080, 1920, 15, true);
    let (code, v) = post_threads(&env, clip.to_str().unwrap(), &[]);
    assert_eq!(code, 5, "{v}");
    assert!(v["error"]["message"].as_str().unwrap().contains("MD5"), "{v}");
    assert!(env.server.requests().iter().all(|r| !r.path.starts_with("/public/")));
    assert!(env.server.sent("POST", &format!("{THREADS_USER}/threads")).is_empty());
}

#[test]
fn a_host_without_head_is_read_with_a_one_byte_get() {
    let env = Env::signed_in().with_hosting();
    env.server.set(|s| s.public_head_status = Some(405));
    let clip = env.video("cabin.mp4", 1080, 1920, 15, true);
    let (code, v) = post_threads(&env, clip.to_str().unwrap(), &[]);
    assert_eq!(code, 0, "{v}");
    let probes: Vec<_> = env
        .server
        .requests()
        .into_iter()
        .filter(|r| r.path.starts_with("/public/"))
        .collect();
    assert_eq!(
        probes.iter().map(|r| r.method.as_str()).collect::<Vec<_>>(),
        ["HEAD", "GET"]
    );
    assert_eq!(probes[1].header("Range"), Some("bytes=0-0"));
}

#[test]
fn a_public_address_serving_another_length_is_exit_5() {
    let env = Env::signed_in().with_hosting();
    env.server.set(|s| s.public_length = Some(1));
    let clip = env.video("cabin.mp4", 1080, 1920, 15, true);
    let (code, v) = post_threads(&env, clip.to_str().unwrap(), &[]);
    assert_eq!(code, 5, "{v}");
    assert_eq!(v["error"]["reason"], "not_public", "{v}");
    assert!(env.server.sent("POST", &format!("{THREADS_USER}/threads")).is_empty());
}

#[test]
fn status_check_warns_when_no_lifecycle_rule_deletes_the_videos() {
    let env = Env::signed_in().with_hosting();
    for (status, lifecycle, code) in [
        (404, "none", "no-lifecycle-rule"),
        (403, "unreadable", "lifecycle-unreadable"),
    ] {
        env.server.set(|s| s.lifecycle_status = Some(status));
        let (exit, v) = env.json(&["hosting", "status", "--check"]);
        assert_eq!(exit, 0, "a warning, not a failure: {v}");
        assert_eq!(v["valid"], true, "{v}");
        assert_eq!(v["lifecycle"], lifecycle, "{v}");
        assert!(v.get("lifecycle_days").is_none(), "{v}");
        assert_eq!(v["warnings"][0]["code"], code, "{v}");
        assert!(
            v["warnings"][0]["message"]
                .as_str()
                .unwrap()
                .contains("Object Lifecycle Rules"),
            "{v}"
        );
    }
}

#[test]
fn a_held_threads_post_is_hosted_too() {
    let env = Env::signed_in().with_hosting();
    let clip = env.video("cabin.mp4", 1080, 1920, 15, true);
    let (code, v) = post_threads(&env, clip.to_str().unwrap(), &["--hold"]);
    assert_eq!(code, 0, "{v}");
    assert_eq!(v["status"], "draft");
    assert_eq!(v["hosted"]["uploaded"], true, "{v}");
    assert!(env.server.sent("POST", "/threads_publish").is_empty());
}

#[test]
fn a_public_address_that_refuses_is_exit_5_before_any_container() {
    let env = Env::signed_in().with_hosting();
    env.server.set(|s| s.public_status = Some(403));
    let clip = env.video("cabin.mp4", 1080, 1920, 15, true);
    let (code, v) = post_threads(&env, clip.to_str().unwrap(), &[]);
    assert_eq!(code, 5, "{v}");
    assert_eq!(v["error"]["reason"], "not_public", "{v}");
    assert!(v["error"]["message"].as_str().unwrap().contains("403"), "{v}");
    assert!(
        v["error"]["remedy"]
            .as_str()
            .unwrap()
            .contains("Public Development URL"),
        "{v}"
    );
    assert_eq!(r2_requests(&env, "PUT").len(), 1, "uploaded, then checked");
    assert!(env.server.sent("POST", &format!("{THREADS_USER}/threads")).is_empty());

    // An address that serves another bucket: 404, exit 5 too.
    env.server.set(|s| s.public_status = Some(404));
    let (code, v) = post_threads(&env, clip.to_str().unwrap(), &[]);
    assert_eq!(code, 5, "{v}");
    assert!(v["error"]["remedy"].as_str().unwrap().contains("--public-url"), "{v}");
}

#[test]
fn a_refused_token_is_exit_3_naming_set_r2() {
    let env = Env::signed_in().with_hosting();
    env.cmd()
        .args(["hosting", "set-r2", "--access-key-id", R2_KEY_ID, "--stdin"])
        .write_stdin("syntheticWrongSecretAccessKeyForTests\n")
        .assert()
        .success();
    let clip = env.video("cabin.mp4", 1080, 1920, 15, true);
    let (code, v) = post_threads(&env, clip.to_str().unwrap(), &[]);
    assert_eq!(code, 3, "{v}");
    assert!(v["error"]["remedy"].as_str().unwrap().contains("hosting set-r2"), "{v}");
    assert!(env.server.sent("POST", &format!("{THREADS_USER}/threads")).is_empty());
    let (code, v) = env.json(&["hosting", "status", "--check"]);
    assert_eq!((code, v["valid"].as_bool()), (3, Some(false)), "{v}");
    assert!(
        v["error"]["message"]
            .as_str()
            .unwrap()
            .contains("SignatureDoesNotMatch"),
        "{v}"
    );
}

#[test]
fn a_dry_run_reads_no_keychain_and_sends_nothing() {
    let env = Env::new().with_hosting();
    // No vault key: a read of the vault would fail.
    std::fs::remove_dir_all(env.vault_key_dir()).unwrap();
    let clip = env.video("cabin.mp4", 1080, 1920, 15, true);
    let (key, url) = key_of(&clip);
    let (code, v) = post_threads(&env, clip.to_str().unwrap(), &["--dry-run"]);
    assert_eq!(code, 0, "{v}");
    let created: PostCreate = social(&v, "post-create/v1");
    assert!(created.dry_run);
    assert_eq!(v["video_url"], url.as_str());
    assert_eq!(
        v["hosted"],
        serde_json::json!({"provider": "r2", "key": key, "url": url})
    );
    assert!(v["would"].as_str().unwrap().contains(&url), "{v}");
    assert!(env.server.requests().is_empty());
}

#[test]
fn a_video_url_still_goes_to_threads_as_given() {
    let env = Env::signed_in().with_hosting();
    let clip = env.video("cabin.mp4", 1080, 1920, 15, true);
    let (code, v) = post_threads(
        &env,
        clip.to_str().unwrap(),
        &["--video-url", "https://videos.example.com/cabin.mp4"],
    );
    assert_eq!(code, 0, "{v}");
    assert!(v.get("hosted").is_none(), "{v}");
    assert_eq!(v["video_url"], "https://videos.example.com/cabin.mp4");
    assert!(env
        .server
        .requests()
        .iter()
        .all(|r| !r.path.starts_with("/r2/") && !r.path.starts_with("/public/")));
}

#[test]
fn without_hosting_threads_needs_a_video_url_and_says_how_to_set_one() {
    let env = Env::new();
    let clip = env.video("cabin.mp4", 1080, 1920, 15, true);
    let (code, v) = post_threads(&env, clip.to_str().unwrap(), &["--dry-run"]);
    assert_eq!(code, 2, "{v}");
    assert!(v["error"]["message"].as_str().unwrap().contains("--video-url"), "{v}");
    assert!(
        v["error"]["remedy"].as_str().unwrap().contains("meta hosting set-r2"),
        "{v}"
    );
    assert!(env.server.requests().is_empty());
}

#[test]
fn instagram_and_facebook_never_touch_r2() {
    let env = Env::signed_in().with_hosting();
    let clip = env.video("cabin.mp4", 1080, 1920, 15, true);
    for p in ["ig", "fb"] {
        let (code, v) = env.json(&[
            "posts",
            "create",
            clip.to_str().unwrap(),
            "-p",
            p,
            "--caption",
            "Cabin",
            "--force",
        ]);
        assert_eq!(code, 0, "{p}: {v}");
        assert!(v.get("hosted").is_none(), "{v}");
    }
    assert!(env
        .server
        .requests()
        .iter()
        .all(|r| !r.path.starts_with("/r2/") && !r.path.starts_with("/public/")));
}
