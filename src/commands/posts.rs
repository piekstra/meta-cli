//! `meta posts list|get|create|publish|reschedule|delete`.
//!
//! Instagram Reels and Threads videos go through a container: create it,
//! let Meta fetch or receive the video and process it, then publish it.
//! Neither has a scheduling parameter, so a timed post is run at its time,
//! or prepared with `--hold` and published with `posts publish` within the
//! container's 24 hours. A Facebook Page schedules natively: a Reel through
//! `video_reels` (start, upload, finish with `scheduled_publish_time`), a
//! Page video through `videos` with `published=false`.
//!
//! Threads fetches its video from an address. Without --video-url, meta
//! puts the file in the owner's R2 bucket first (`crate::r2`) and gives
//! Threads a signed link to it, or the bucket's public address where it has
//! one.

use std::io::Read;
use std::path::Path;
use std::time::{Duration, Instant};

use pk_cli_core::transport::require_secure_url;
use pk_cli_core::{confirm, output, CliError, Paged, Reason};
use pk_cli_http::BlockingTransport;
use serde_json::{json, Map, Value};

use super::setup::strip_nulls;
use super::sources::Signed;
use super::{check_id, to_json, Ctx};
use crate::cli::{CreateArgs, DeleteArgs, FacebookKind, GetArgs, ListArgs, PostsCmd, PublishArgs, RescheduleArgs};
use crate::config::R2Settings;
use crate::dto::{one_line, Post, PostCreate};
use crate::graph::{self, Api, Which, REFUSED};
use crate::mp4::{self, VideoInfo};
use crate::platform::Platform;
use crate::{facebook, instagram, now, r2, sigv4, store, threads, time, upload, CMD};

/// Between two reads of a container's or a video's processing state.
const POLL: Duration = Duration::from_secs(10);

/// How many times a changed or deleted post is read for the change to show.
const CHANGE_READS: u32 = 3;

/// A post due within this many seconds counts as going out: a deletion is
/// tried up to three times, with waits of up to 30 seconds between.
const DUE: u64 = 120;

/// `posts delete` found the post published and had no --published.
const PUBLISHED: Reason = Reason::Provider("already_published");

/// A test's poll interval in milliseconds; honored only when hermetic.
pub const TEST_POLL_ENV: &str = "META_TEST_POLL_MS";

/// Instagram's caption limits.
const IG_CAPTION: usize = 2200;
const IG_HASHTAGS: usize = 30;
const IG_MENTIONS: usize = 20;
/// Threads' text limit, in UTF-8 bytes: Threads counts an emoji as its
/// bytes, so counting every character as its bytes never undercounts.
pub const THREADS_TEXT: usize = 500;
/// A Facebook post's.
const FB_CAPTION: usize = 63206;

/// Query parameters that make a link a referral or affiliate link.
const REFERRAL_PARAMS: &[&str] = &[
    "ref",
    "referral",
    "referrer",
    "aff",
    "aff_id",
    "affiliate",
    "tag",
    "via",
    "invite",
];
/// Words that say so in a caption.
const DISCLOSURES: &[&str] = &[
    "referral",
    "affiliate",
    "#ad",
    "commission",
    "sponsored",
    "partner link",
];

pub fn run(ctx: &Ctx, cmd: &PostsCmd) -> Result<(), CliError> {
    match cmd {
        PostsCmd::List(a) => list(ctx, a),
        PostsCmd::Get(a) => get(ctx, a),
        PostsCmd::Create(a) => create(ctx, a),
        PostsCmd::Publish(a) => publish(ctx, a),
        PostsCmd::Delete(a) => delete(ctx, a),
        PostsCmd::Reschedule(a) => reschedule(ctx, a),
    }
}

// ---------------------------------------------------------------- list, get

fn list(ctx: &Ctx, a: &ListArgs) -> Result<(), CliError> {
    if !(1..=100).contains(&a.limit) {
        return Err(CliError::Usage("--limit is 1 to 100".into()));
    }
    let since = a
        .since
        .as_deref()
        .map(|d| time::day_start("since", d, false))
        .transpose()?;
    let until = a
        .until
        .as_deref()
        .map(|d| time::day_start("until", d, true))
        .transpose()?;
    if let (Some(s), Some(u)) = (since, until) {
        if s >= u {
            return Err(CliError::Usage("--since is after --until".into()));
        }
    }
    let signed = Signed::open(ctx)?;
    let platforms = chosen(ctx, &signed)?;
    let mut range: Vec<(&str, String)> = Vec::new();
    if let Some(s) = since {
        range.push(("since", s.to_string()));
    }
    if let Some(u) = until {
        range.push(("until", u.to_string()));
    }
    let mut items: Vec<Post> = Vec::new();
    let mut warnings: Vec<(String, String)> = Vec::new();
    for p in &platforms {
        let read = match p {
            Platform::Instagram => list_instagram(&signed, a, &range),
            Platform::Facebook => list_facebook(&signed, a, &range),
            Platform::Threads => list_threads(&signed, a, &range),
        };
        match read {
            Ok(r) => {
                items.extend(r.posts);
                if r.more {
                    warnings.push((
                        "more-posts".into(),
                        format!("{} has more posts than --limit {}", p.title(), a.limit),
                    ));
                }
                if r.insights_missing > 0 {
                    warnings.push((
                        "insights-missing".into(),
                        format!("{}: {} posts' views did not read", p.title(), r.insights_missing),
                    ));
                }
            }
            // One platform asked for: its failure is the answer.
            Err(e) if platforms.len() == 1 || graph::is_blocked(&e) => return Err(e),
            Err(e) => warnings.push(("platform-failed".into(), format!("{}: {}", p.title(), e.message()))),
        }
    }
    items.sort_by(|x, y| {
        let at = |p: &Post| p.published_at.clone().or(p.scheduled_at.clone()).unwrap_or_default();
        at(y).cmp(&at(x))
    });
    let mut page = Paged::new("post", items.iter().map(to_json).collect::<Result<Vec<_>, _>>()?);
    for (code, msg) in warnings {
        page.warn(code, msg);
    }
    output::emit(ctx.json(), "post-list", to_json(&page)?, |v| {
        print_posts(&output::rows_of(v, "items"));
        for w in output::rows_of(v, "warnings") {
            eprintln!("warning: {}", w["message"].as_str().unwrap_or(""));
        }
    });
    Ok(())
}

fn print_posts(rows: &[Value]) {
    let rows: Vec<Value> = rows
        .iter()
        .map(|r| {
            let mut r = r.clone();
            let day = r["published_at"]
                .as_str()
                .or(r["scheduled_at"].as_str())
                .map(|t| t.chars().take(10).collect::<String>());
            r["date"] = day.into();
            r["caption"] = r["caption"].as_str().map(|c| one_line(c, 40)).into();
            r
        })
        .collect();
    output::table(&output::table_view(
        &rows,
        &[
            "platform", "id", "date", "kind", "views", "likes", "comments", "shares", "caption",
        ],
    ));
}

/// The platforms a read covers: the one --platform names, or every one
/// signed in.
pub fn chosen(ctx: &Ctx, signed: &Signed) -> Result<Vec<Platform>, CliError> {
    if let Some(p) = ctx.platform {
        return Ok(vec![p]);
    }
    let mut out = Vec::new();
    for p in Platform::ALL {
        if signed.signed_in(p)? {
            out.push(p);
        }
    }
    if out.is_empty() {
        return Err(signed.not_signed_in());
    }
    Ok(out)
}

/// One platform's posts.
pub struct Listed {
    pub posts: Vec<Post>,
    pub more: bool,
    pub insights_missing: usize,
}

pub fn list_instagram(signed: &Signed, a: &ListArgs, range: &[(&str, String)]) -> Result<Listed, CliError> {
    let (api, s) = signed.graph_page_api()?;
    let ig = signed.ig_user(&s)?;
    let mut q = vec![("fields", instagram::MEDIA_FIELDS.to_string())];
    q.extend(range.iter().cloned());
    let (media, more) = api.list(&format!("/{ig}/media"), &q, a.limit as usize)?;
    let mut posts: Vec<Post> = media.iter().filter_map(instagram::post).collect();
    let mut missing = 0;
    if !a.no_insights {
        for p in posts.iter_mut().filter(|p| is_video(p)) {
            match graph::unless_blocked(ig_insights(&api, &p.id))? {
                Some(v) => instagram::add_insights(p, &v),
                None => missing += 1,
            }
        }
    }
    Ok(Listed {
        posts,
        more,
        insights_missing: missing,
    })
}

fn is_video(p: &Post) -> bool {
    matches!(p.kind.as_deref(), Some("reel") | Some("video"))
}

fn ig_insights(api: &Api<'_, BlockingTransport>, id: &str) -> Result<Value, CliError> {
    api.get(
        &format!("/{id}/insights"),
        &[("metric", instagram::REEL_METRICS.to_string())],
    )
}

pub fn list_facebook(signed: &Signed, a: &ListArgs, range: &[(&str, String)]) -> Result<Listed, CliError> {
    let (api, s) = signed.graph_page_api()?;
    let mut q = vec![("fields", facebook::POST_FIELDS.to_string())];
    q.extend(range.iter().cloned());
    let (raw, more) = api.list(&format!("/{}/posts", s.page_id), &q, a.limit as usize)?;
    let mut posts = Vec::new();
    let mut missing = 0;
    for m in &raw {
        let Some(mut p) = facebook::post(m) else { continue };
        if !a.no_insights {
            if let Some(video) = facebook::video_id(m) {
                match graph::unless_blocked(api.get(&format!("/{video}/video_insights"), &[]))? {
                    Some(v) => p.counts.views = facebook::views(&v),
                    None => missing += 1,
                }
            }
        }
        posts.push(p);
    }
    Ok(Listed {
        posts,
        more,
        insights_missing: missing,
    })
}

pub fn list_threads(signed: &Signed, a: &ListArgs, range: &[(&str, String)]) -> Result<Listed, CliError> {
    let (api, _) = signed.threads_api()?;
    let mut q = vec![("fields", threads::POST_FIELDS.to_string())];
    q.extend(range.iter().cloned());
    let (raw, more) = api.list("/me/threads", &q, a.limit as usize)?;
    let mut posts: Vec<Post> = raw.iter().filter_map(threads::post).collect();
    let mut missing = 0;
    if !a.no_insights {
        for p in posts.iter_mut() {
            let read = api.get(
                &format!("/{}/insights", p.id),
                &[("metric", threads::METRICS.to_string())],
            );
            match graph::unless_blocked(read)? {
                Some(v) => threads::add_insights(p, &v),
                None => missing += 1,
            }
        }
    }
    Ok(Listed {
        posts,
        more,
        insights_missing: missing,
    })
}

fn get(ctx: &Ctx, a: &GetArgs) -> Result<(), CliError> {
    let platform = ctx.need_platform("posts get")?;
    check_id(&a.id, "post")?;
    let signed = Signed::open(ctx)?;
    let post = read_post(&signed, platform, &a.id, true)?;
    output::emit(ctx.json(), "post", to_json(&post)?, |v| {
        print_posts(std::slice::from_ref(v));
        if let Some(u) = v["url"].as_str() {
            println!("{u}");
        }
    });
    Ok(())
}

/// One post with its counts. A Facebook id with no `_` is a video's (one
/// `posts create` made), read as the video.
pub fn read_post(signed: &Signed, platform: Platform, id: &str, insights: bool) -> Result<Post, CliError> {
    let changed = || {
        CliError::Upstream(format!(
            "{} answered the read of {id} with no post in it",
            platform.title()
        ))
    };
    match platform {
        Platform::Instagram => {
            let (api, _) = signed.graph_page_api()?;
            let m = api.get(&format!("/{id}"), &[("fields", instagram::MEDIA_FIELDS.to_string())])?;
            let mut p = instagram::post(&m).ok_or_else(changed)?;
            if insights && is_video(&p) {
                if let Some(v) = graph::unless_blocked(ig_insights(&api, id))? {
                    instagram::add_insights(&mut p, &v);
                }
            }
            Ok(p)
        }
        Platform::Facebook => {
            let (api, _) = signed.graph_page_api()?;
            let video = !id.contains('_');
            let fields = if video {
                facebook::VIDEO_FIELDS
            } else {
                facebook::POST_FIELDS
            };
            let m = api.get(&format!("/{id}"), &[("fields", fields.to_string())])?;
            let mut p = if video {
                facebook::video_post(&m)
            } else {
                facebook::post(&m)
            }
            .ok_or_else(changed)?;
            let video_id = if video {
                Some(id.to_string())
            } else {
                facebook::video_id(&m)
            };
            if let (true, Some(v)) = (insights, video_id) {
                if let Some(i) = graph::unless_blocked(api.get(&format!("/{v}/video_insights"), &[]))? {
                    p.counts.views = facebook::views(&i);
                }
            }
            Ok(p)
        }
        Platform::Threads => {
            let (api, _) = signed.threads_api()?;
            let m = api.get(&format!("/{id}"), &[("fields", threads::POST_FIELDS.to_string())])?;
            let mut p = threads::post(&m).ok_or_else(changed)?;
            if insights {
                let read = api.get(&format!("/{id}/insights"), &[("metric", threads::METRICS.to_string())]);
                if let Some(v) = graph::unless_blocked(read)? {
                    threads::add_insights(&mut p, &v);
                }
            }
            Ok(p)
        }
    }
}

// ---------------------------------------------------------------- create

/// A post, checked before anything is read from the Keychain or sent.
struct Plan {
    platform: Platform,
    caption: String,
    video: String,
    info: VideoInfo,
    video_url: Option<String>,
    /// Threads without --video-url: the R2 bucket the file goes in first.
    hosting: Option<HostPlan>,
    publish_at: Option<u64>,
    facebook_as: Option<FacebookKind>,
    topic_tag: Option<String>,
    hold: bool,
    wait: Duration,
}

/// Where a Threads video will be put: the bucket, the file's checksums as
/// the checks read it, and the key they give it. The upload sends only that
/// content.
struct HostPlan {
    settings: R2Settings,
    fp: r2::Fingerprint,
    key: String,
}

impl HostPlan {
    /// The video's public address; `None` in a private bucket.
    fn public_url(&self) -> Option<String> {
        r2::public_url(&self.settings, &self.key)
    }

    /// `hosted` in the output, `uploaded` once it is known. A signed link is
    /// a credential, so it is said to be one and not shown.
    fn json(&self, uploaded: Option<bool>) -> Value {
        let url = self.public_url();
        let access = super::hosting::access(&self.settings);
        strip_nulls(json!({
            "provider": "r2", "key": self.key, "access": access, "url": url, "uploaded": uploaded,
        }))
    }
}

impl Plan {
    fn kind(&self) -> &'static str {
        match (self.platform, self.facebook_as) {
            (Platform::Instagram, _) | (Platform::Facebook, Some(FacebookKind::Reel)) => "reel",
            _ => "video",
        }
    }

    fn summary(&self) -> String {
        let what = Path::new(&self.video)
            .file_name()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_else(|| self.video.clone());
        let place = self.platform.title();
        let said = match (self.hold, self.publish_at) {
            (true, _) => format!("upload {what} to {place} as a {} and hold it unpublished", self.kind()),
            (_, Some(t)) => format!(
                "schedule {what} on {place} as a {} for {}",
                self.kind(),
                time::from_unix(t)
            ),
            _ => format!("publish {what} to {place} as a {} now", self.kind()),
        };
        match &self.hosting {
            Some(h) => match h.public_url() {
                Some(url) => format!("{said}, from R2 at {url}"),
                None => format!(
                    "{said}, from the R2 bucket {} by a signed link to {}",
                    h.settings.bucket, h.key
                ),
            },
            None => said,
        }
    }
}

fn plan(ctx: &Ctx, a: &CreateArgs) -> Result<Plan, CliError> {
    let platform = ctx.need_platform("posts create")?;
    if !(1..=60).contains(&a.wait) {
        return Err(CliError::Usage("--wait is 1 to 60 minutes".into()));
    }
    let only = |flag: &str, set: bool, on: Platform| -> Result<(), CliError> {
        if set && platform != on {
            return Err(CliError::Usage(format!("{flag} is for {} only", on.title())));
        }
        Ok(())
    };
    only("--cover-url", a.cover_url.is_some(), Platform::Instagram)?;
    only("--thumb-offset", a.thumb_offset.is_some(), Platform::Instagram)?;
    only("--reels-only", a.reels_only, Platform::Instagram)?;
    only("--facebook-as", a.facebook_as.is_some(), Platform::Facebook)?;
    only("--topic-tag", a.topic_tag.is_some(), Platform::Threads)?;
    if let Some(t) = &a.topic_tag {
        let t = t.trim();
        if t.is_empty() || t.chars().count() > 50 || t.contains(['.', '&']) || t.chars().any(char::is_control) {
            return Err(CliError::Usage(
                "--topic-tag is a short topic with no `.` or `&` (Threads refuses those)".into(),
            ));
        }
    }
    only("--publish-at", a.publish_at.is_some(), Platform::Facebook).map_err(|e| {
        e.with_remedy(format!(
            "Instagram and Threads have no scheduling: run `{CMD} posts create` at the time, or --hold now and \
             `{CMD} posts publish` at the time (within 24 hours)"
        ))
    })?;
    if a.hold && platform == Platform::Facebook {
        return Err(CliError::Usage(
            "--hold is for Instagram and Threads; Facebook schedules with --publish-at".into(),
        ));
    }
    let caption = read_caption(a)?;
    check_caption(platform, &caption)?;

    let ext_ok = a
        .video
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("mp4") || e.eq_ignore_ascii_case("mov"));
    if !ext_ok {
        return Err(CliError::Usage(format!(
            "{}: the video is an .mp4 or .mov file",
            a.video.display()
        )));
    }
    let info = mp4::read(&a.video)?;
    let shown = a.video.display().to_string();
    let bad = |why: String| CliError::Usage(format!("{shown}: {why}"));
    if let Some(u) = &a.video_url {
        require_secure_url(u).map_err(|_| CliError::Usage("--video-url is an https address".into()))?;
    } else if platform != Platform::Threads && info.bytes > upload::MAX_VIDEO_BYTES {
        return Err(bad(format!(
            "{} MB; meta uploads at most {} MB (or give --video-url)",
            info.bytes / (1024 * 1024),
            upload::MAX_VIDEO_BYTES / (1024 * 1024)
        )));
    }
    if let Some(u) = &a.cover_url {
        require_secure_url(u).map_err(|_| CliError::Usage("--cover-url is an https address".into()))?;
    }
    let secs = info.duration;
    let mut facebook_as = None;
    let mut hosting = None;
    match platform {
        Platform::Instagram => {
            if !(3.0..=900.0).contains(&secs) {
                return Err(bad(format!(
                    "{secs:.1} s; an Instagram Reel is 3 seconds to 15 minutes"
                )));
            }
            if info.width > 1920 {
                return Err(bad(format!("{} pixels wide; Instagram takes at most 1920", info.width)));
            }
            if !info.moov_first && a.video_url.is_none() {
                return Err(
                    bad("its index (`moov`) comes after the media; Instagram needs it first".into())
                        .with_remedy("export it again with `ffmpeg -i IN -c copy -movflags +faststart OUT.mp4`"),
                );
            }
        }
        Platform::Threads => {
            if secs > 300.0 {
                return Err(bad(format!("{secs:.1} s; a Threads video is at most 5 minutes")));
            }
            if a.video_url.is_none() {
                let Some(settings) = ctx.config()?.r2 else {
                    return Err(CliError::Usage(
                        "Threads fetches the video itself: give --video-url, a public https address serving \
                         this file, or set up R2 hosting so meta puts it there"
                            .into(),
                    )
                    .with_remedy(super::hosting::set_r2_hint()));
                };
                if let Some(why) = r2::too_large(info.bytes) {
                    return Err(bad(why).with_remedy("--video-url gives Threads the video from elsewhere"));
                }
                let (ext, _) = r2::file_type(&a.video);
                let fp = r2::Fingerprint::of_file(&a.video)?;
                if fp.len != info.bytes {
                    return Err(bad("changed while meta read it".into()));
                }
                let key = fp.key(ext);
                hosting = Some(HostPlan { settings, fp, key });
            }
        }
        Platform::Facebook => {
            let reel_shaped = info.is_nine_sixteen() && (3.0..=90.0).contains(&secs);
            let kind = a.facebook_as.unwrap_or(if reel_shaped {
                FacebookKind::Reel
            } else {
                FacebookKind::Video
            });
            if kind == FacebookKind::Reel && !reel_shaped {
                return Err(bad(format!(
                    "{}x{}, {secs:.1} s; a Facebook Reel is vertical 9:16 and 3 to 90 seconds",
                    info.width, info.height
                ))
                .with_remedy("--facebook-as video posts it as a Page video"));
            }
            facebook_as = Some(kind);
        }
    }
    let publish_at = match &a.publish_at {
        Some(s) => {
            let at = time::parse_publish_at("publish-at", s)?;
            let window = if facebook_as == Some(FacebookKind::Reel) {
                REEL_WINDOW
            } else {
                VIDEO_WINDOW
            };
            in_window("publish-at", at, &window)?;
            Some(at)
        }
        None => None,
    };
    Ok(Plan {
        platform,
        caption,
        video: shown,
        info,
        video_url: a.video_url.clone(),
        hosting,
        publish_at,
        facebook_as,
        topic_tag: a.topic_tag.as_deref().map(|t| t.trim().to_string()),
        hold: a.hold,
        wait: Duration::from_secs(a.wait * 60),
    })
}

fn read_caption(a: &CreateArgs) -> Result<String, CliError> {
    let raw = match (&a.caption, &a.caption_file) {
        (Some(c), _) => c.clone(),
        (None, Some(p)) if p.as_os_str() == "-" => {
            let mut s = String::new();
            std::io::stdin()
                .take(256 * 1024)
                .read_to_string(&mut s)
                .map_err(|e| CliError::Usage(format!("reading the caption from standard input: {e}")))?;
            s
        }
        (None, Some(p)) => std::fs::read_to_string(p).map_err(|e| CliError::Usage(format!("{}: {e}", p.display())))?,
        (None, None) => return Err(CliError::Usage("give --caption or --caption-file".into())),
    };
    let caption = raw.trim().to_string();
    if caption.is_empty() {
        return Err(CliError::Usage("the caption is empty".into()));
    }
    Ok(caption)
}

/// The platform's limits, and the studio's rule that a caption with a
/// referral link says so.
fn check_caption(platform: Platform, caption: &str) -> Result<(), CliError> {
    let words = || caption.split_whitespace();
    let (size, unit, limit, name) = match platform {
        Platform::Instagram => (caption.chars().count(), "characters", IG_CAPTION, "Instagram"),
        Platform::Threads => (caption.len(), "bytes of UTF-8", THREADS_TEXT, "Threads"),
        Platform::Facebook => (caption.chars().count(), "characters", FB_CAPTION, "Facebook"),
    };
    if size > limit {
        return Err(CliError::Usage(format!(
            "the caption is {size} {unit}; {name} takes {limit}"
        )));
    }
    if platform == Platform::Instagram {
        let tags = words().filter(|w| w.starts_with('#') && w.len() > 1).count();
        let mentions = words().filter(|w| w.starts_with('@') && w.len() > 1).count();
        if tags > IG_HASHTAGS {
            return Err(CliError::Usage(format!(
                "{tags} hashtags; Instagram takes {IG_HASHTAGS}"
            )));
        }
        if mentions > IG_MENTIONS {
            return Err(CliError::Usage(format!(
                "{mentions} @-mentions; Instagram takes {IG_MENTIONS}"
            )));
        }
    }
    if undisclosed_referral(caption) {
        return Err(CliError::Usage(
            "the caption has a referral link and does not say so; a post with a referral link says so in its \
             caption (\"referral link\", \"affiliate link\", #ad)"
                .into(),
        ));
    }
    Ok(())
}

fn undisclosed_referral(caption: &str) -> bool {
    let lower = caption.to_lowercase();
    let referral_link = lower
        .split_whitespace()
        .filter(|w| w.contains("http://") || w.contains("https://"))
        .any(|w| {
            REFERRAL_PARAMS
                .iter()
                .any(|p| w.contains(&format!("?{p}=")) || w.contains(&format!("&{p}=")))
        });
    referral_link && !DISCLOSURES.iter().any(|d| lower.contains(d))
}

fn create(ctx: &Ctx, a: &CreateArgs) -> Result<(), CliError> {
    let plan = plan(ctx, a)?;
    if a.dry_run {
        let mut v = base(&plan, "dry_run", true);
        v.insert("kind".into(), plan.kind().into());
        v.insert("width".into(), plan.info.width.into());
        v.insert("height".into(), plan.info.height.into());
        v.insert("seconds".into(), ((plan.info.duration * 10.0).round() / 10.0).into());
        v.insert("would".into(), plan.summary().into());
        return emit_created(ctx, Value::Object(v));
    }
    confirm::gate(&ctx.common, a.force, &plan.summary())?;
    let signed = Signed::open(ctx)?;
    let v = match plan.platform {
        Platform::Instagram => instagram_create(ctx, &signed, &plan, a),
        Platform::Threads => threads_create(ctx, &signed, &plan),
        Platform::Facebook => facebook_create(ctx, &signed, &plan),
    }?;
    emit_created(ctx, v)
}

/// The fields every `post-create/v1` carries.
fn base(plan: &Plan, status: &str, dry_run: bool) -> Map<String, Value> {
    let mut v = Map::new();
    v.insert("platform".into(), plan.platform.name().into());
    v.insert("status".into(), status.into());
    v.insert("dry_run".into(), dry_run.into());
    if let Some(t) = plan.publish_at {
        v.insert("scheduled_at".into(), time::from_unix(t).into());
    }
    v.insert("caption".into(), plan.caption.clone().into());
    v.insert("video".into(), plan.video.clone().into());
    if let Some(u) = &plan.video_url {
        v.insert("video_url".into(), u.clone().into());
    }
    if let Some(h) = &plan.hosting {
        if let Some(u) = h.public_url() {
            v.insert("video_url".into(), u.into());
        }
        v.insert("hosted".into(), h.json(None));
    }
    if let Some(t) = &plan.topic_tag {
        v.insert("topic_tag".into(), t.clone().into());
    }
    v
}

/// The document as social/v1's `PostCreate`, so `dry_run` follows from the
/// status; what meta adds (`kind`, `container_id`, `verified`, …) rides in
/// its extras, in the order meta wrote them.
fn post_create_doc(v: Value) -> Result<PostCreate, CliError> {
    let Value::Object(mut m) = strip_nulls(v) else {
        return Err(CliError::Upstream("post-create is not an object".into()));
    };
    // `shift_remove`: `remove` under preserve_order swaps the last entry
    // into the hole, which scrambles the extras.
    let mut take = |k: &str| m.shift_remove(k).and_then(|v| v.as_str().map(str::to_string));
    let mut doc = PostCreate::new(
        &take("platform").unwrap_or_default(),
        &take("status").unwrap_or_default(),
    );
    doc.id = take("id");
    doc.url = take("url");
    doc.scheduled_at = take("scheduled_at");
    doc.caption = take("caption");
    doc.video = take("video");
    m.shift_remove("dry_run");
    doc.extra = m;
    Ok(doc)
}

fn emit_created(ctx: &Ctx, v: Value) -> Result<(), CliError> {
    let doc = post_create_doc(v)?;
    output::emit(ctx.json(), "post-create", to_json(&doc)?, |v| {
        let place = v["platform"].as_str().unwrap_or("-");
        let id = v["id"].as_str().unwrap_or("-");
        match v["status"].as_str() {
            Some("dry_run") => println!(
                "Dry run: would {}. Nothing was sent.",
                v["would"].as_str().unwrap_or("post")
            ),
            Some("draft") => {
                let c = v["container_id"].as_str().unwrap_or("-");
                println!(
                    "Held on {place}: container {c}. `{CMD} posts publish {c} --platform {place}` publishes it, within 24 hours."
                )
            }
            Some("scheduled") => println!(
                "Scheduled on {place} for {}: {id} {}",
                v["scheduled_at"].as_str().unwrap_or("-"),
                v["url"].as_str().unwrap_or("")
            ),
            Some("processing") => println!(
                "Sent to {place} ({id}); Meta is still processing it and finishes it on its own. \
                 `{CMD} posts get {id} --platform {place}` shows it."
            ),
            _ => println!("Published to {place}: {} ({id})", v["url"].as_str().unwrap_or("-")),
        }
        if let Some(w) = v["warning"].as_str() {
            eprintln!("warning: {w}");
        }
    });
    Ok(())
}

fn instagram_create(ctx: &Ctx, signed: &Signed, plan: &Plan, a: &CreateArgs) -> Result<Value, CliError> {
    let (api, s) = signed.graph_page_api()?;
    let ig = signed.ig_user(&s)?;
    let mut form = vec![
        ("media_type", "REELS".to_string()),
        ("caption", plan.caption.clone()),
        ("share_to_feed", (!a.reels_only).to_string()),
    ];
    if let Some(u) = &a.cover_url {
        form.push(("cover_url", u.clone()));
    }
    if let Some(ms) = a.thumb_offset {
        form.push(("thumb_offset", ms.to_string()));
    }
    match &plan.video_url {
        Some(u) => form.push(("video_url", u.clone())),
        None => form.push(("upload_type", "resumable".into())),
    }
    let c = api.post(&format!("/{ig}/media"), &form)?;
    let container = id_of(&c, "id", "Instagram's container")?;
    if plan.video_url.is_none() {
        ctx.note(format!(
            "Uploading {} ({} KB) to Instagram.",
            plan.video,
            plan.info.bytes / 1024
        ));
        // Our own address on the upload host, never the `uri` the answer
        // names: the token goes only where meta chose to send it.
        let url = format!(
            "{}/ig-api-upload/{}/{container}",
            signed.hosts.rupload, signed.hosts.version
        );
        let bytes = read_video(&plan.video)?;
        check_upload(upload::send_video(&signed.transport, &url, &s.page_token, bytes)?)?;
    }
    ctx.note("Instagram is processing the video.");
    let state = wait_ready(&api, Platform::Instagram, &container, plan.wait)?;
    let mut v = base(plan, "draft", false);
    v.insert("container_id".into(), container.clone().into());
    if plan.hold {
        return Ok(Value::Object(v));
    }
    if state == "PUBLISHED" {
        return Err(already_published(Platform::Instagram, &container));
    }
    publish_instagram(&api, &ig, &container, &mut v)?;
    read_back(signed, Platform::Instagram, &mut v);
    Ok(Value::Object(v))
}

fn publish_instagram(
    api: &Api<'_, BlockingTransport>,
    ig: &str,
    container: &str,
    v: &mut Map<String, Value>,
) -> Result<(), CliError> {
    let r = api.post(
        &format!("/{ig}/media_publish"),
        &[("creation_id", container.to_string())],
    )?;
    let id = id_of(&r, "id", "Instagram's published post")?;
    v.insert("id".into(), id.into());
    v.insert("status".into(), "published".into());
    // A partial success: the Reel is up without its caption or its tags.
    if let Some(issue) = r["config_issue"].as_str() {
        v.insert(
            "warning".into(),
            format!("Instagram published it with an issue: {}", one_line(issue, 80)).into(),
        );
    }
    Ok(())
}

fn threads_create(ctx: &Ctx, signed: &Signed, plan: &Plan) -> Result<Value, CliError> {
    let (api, s) = signed.threads_api()?;
    let hosted = match &plan.hosting {
        Some(h) => Some((h, host_on_r2(ctx, signed, plan, h)?)),
        None => None,
    };
    let video_url = match &hosted {
        Some((_, on_r2)) => on_r2.address.expose().to_string(),
        None => plan.video_url.clone().unwrap_or_default(),
    };
    let mut form = vec![
        ("media_type", "VIDEO".to_string()),
        ("video_url", video_url),
        ("text", plan.caption.clone()),
    ];
    if let Some(t) = &plan.topic_tag {
        form.push(("topic_tag", t.clone()));
    }
    let c = api.post(&format!("/{}/threads", s.user_id), &form)?;
    let container = id_of(&c, "id", "Threads' container")?;
    ctx.note("Threads is fetching and processing the video.");
    let by_link = matches!(&hosted, Some((_, h)) if matches!(h.address, r2::Address::Signed(_)));
    wait_ready(&api, Platform::Threads, &container, plan.wait).map_err(|e| {
        if by_link && e.message().contains("DOWNLOAD") {
            e.with_remedy(format!(
                "R2 served the signed link to meta, and Threads did not fetch it; try again, or give Threads a \
                 public address: the bucket's public access on, then `{CMD} hosting set-r2 --public-url <URL>`"
            ))
        } else {
            e
        }
    })?;
    let mut v = base(plan, "draft", false);
    if let Some((h, on_r2)) = &hosted {
        v.insert("hosted".into(), h.json(Some(on_r2.uploaded)));
    }
    v.insert("container_id".into(), container.clone().into());
    if plan.hold {
        return Ok(Value::Object(v));
    }
    publish_threads(&api, &s.user_id, &container, &mut v)?;
    read_back(signed, Platform::Threads, &mut v);
    Ok(Value::Object(v))
}

/// Put the video in the R2 bucket (unless it holds it already) and check
/// that the address for Threads serves it, before Threads is asked to fetch
/// it. Reads the bucket's token from the vault.
fn host_on_r2(ctx: &Ctx, signed: &Signed, plan: &Plan, h: &HostPlan) -> Result<r2::Hosted, CliError> {
    let creds = signed.store.r2()?.ok_or_else(super::hosting::no_token)?;
    let bucket = r2::Bucket::new(
        &signed.transport,
        signed.hosts.r2_endpoint(&h.settings.account_id),
        &h.settings,
        &creds,
    );
    let hosted = r2::host_video(
        &bucket,
        |url| signed.hosts.public(url),
        Path::new(&plan.video),
        &h.fp,
        |m| ctx.note(m),
    )?;
    ctx.note(match &hosted.address {
        r2::Address::Public(url) => format!("{url} serves the video; Threads fetches it from there."),
        r2::Address::Signed(_) => format!(
            "R2 serves the video by a signed link, good for {} minutes; Threads fetches it with that.",
            r2::LINK_SECONDS / 60
        ),
    });
    Ok(hosted)
}

fn publish_threads(
    api: &Api<'_, BlockingTransport>,
    user_id: &str,
    container: &str,
    v: &mut Map<String, Value>,
) -> Result<(), CliError> {
    // Publishing a published container answers the post it became.
    let r = api.post(
        &format!("/{user_id}/threads_publish"),
        &[("creation_id", container.to_string())],
    )?;
    v.insert("id".into(), id_of(&r, "id", "Threads' published post")?.into());
    v.insert("status".into(), "published".into());
    Ok(())
}

fn facebook_create(ctx: &Ctx, signed: &Signed, plan: &Plan) -> Result<Value, CliError> {
    let (api, s) = signed.graph_page_api()?;
    let page = &s.page_id;
    let reel = plan.facebook_as == Some(FacebookKind::Reel);
    let video_id = if reel {
        let start = api.post(
            &format!("/{page}/video_reels"),
            &[("upload_phase", "start".to_string())],
        )?;
        let video_id = id_of(&start, "video_id", "Facebook's upload")?;
        let url = format!(
            "{}/video-upload/{}/{video_id}",
            signed.hosts.rupload, signed.hosts.version
        );
        let answer = match &plan.video_url {
            Some(u) => upload::send_hosted(&signed.transport, &url, &s.page_token, u)?,
            None => {
                ctx.note(format!(
                    "Uploading {} ({} KB) to Facebook.",
                    plan.video,
                    plan.info.bytes / 1024
                ));
                upload::send_video(&signed.transport, &url, &s.page_token, read_video(&plan.video)?)?
            }
        };
        check_upload(answer)?;
        let mut form = vec![
            ("video_id", video_id.clone()),
            ("upload_phase", "finish".to_string()),
            ("description", plan.caption.clone()),
        ];
        match plan.publish_at {
            Some(t) => {
                form.push(("video_state", "SCHEDULED".into()));
                form.push(("scheduled_publish_time", t.to_string()));
            }
            None => form.push(("video_state", "PUBLISHED".into())),
        }
        let fin = api.post(&format!("/{page}/video_reels"), &form)?;
        if fin["success"] == false {
            return Err(
                CliError::Upstream("Facebook did not accept the Reel at its last step".into()).because(REFUSED),
            );
        }
        video_id
    } else {
        let mut form = vec![("description", plan.caption.clone())];
        match plan.publish_at {
            Some(t) => {
                form.push(("published", "false".into()));
                form.push(("scheduled_publish_time", t.to_string()));
            }
            None => form.push(("published", "true".into())),
        }
        match &plan.video_url {
            Some(u) => form.push(("file_url", u.clone())),
            None => {
                ctx.note(format!(
                    "Uploading {} ({} KB) to Facebook.",
                    plan.video,
                    plan.info.bytes / 1024
                ));
                form.push((
                    "fbuploader_video_file_chunk",
                    upload_session(signed, plan, &s.user_token)?,
                ));
            }
        }
        let video_api = Api::new(
            &signed.transport,
            signed.hosts.graph_video.clone(),
            s.page_token.clone(),
            Which::Graph,
        );
        let r = video_api.post(&format!("/{page}/videos"), &form)?;
        id_of(&r, "id", "Facebook's video")?
    };
    ctx.note("Facebook is processing the video.");
    let (status, unread) = match wait_video(&api, &video_id, plan.wait) {
        Ok(true) if plan.publish_at.is_some() => ("scheduled", None),
        Ok(true) => ("published", None),
        Ok(false) => ("processing", None),
        // Facebook has the post by now. Exit 3 says nothing was posted, and a
        // caller that took it so would send the post a second time.
        Err(e) if e.is_auth() => ("processing", Some(e)),
        Err(e) => return Err(e),
    };
    let mut v = base(plan, status, false);
    v.insert("id".into(), video_id.clone().into());
    v.insert("video_id".into(), video_id.clone().into());
    v.insert("kind".into(), plan.kind().into());
    match unread {
        None => read_back(signed, Platform::Facebook, &mut v),
        Some(e) => not_read_back(&mut v, &e),
    }
    if v.get("url").is_none() && reel {
        v.insert("url".into(), format!("https://www.facebook.com/reel/{video_id}").into());
    }
    Ok(Value::Object(v))
}

/// A Page video's bytes through a Graph upload session: the app's
/// `uploads` edge opens it with the user token, the bytes go to
/// `/upload:<id>`, and the answer's handle names the file to `videos`.
fn upload_session(signed: &Signed, plan: &Plan, user_token: &str) -> Result<String, CliError> {
    let app_id = signed.cfg.app_id.clone().ok_or_else(|| {
        CliError::Usage("the Meta app id is not set".into()).with_remedy(format!("`{CMD} auth set-app --app-id <ID>`"))
    })?;
    let api = Api::new(
        &signed.transport,
        signed.hosts.graph.clone(),
        user_token.to_string(),
        Which::Graph,
    );
    let name = Path::new(&plan.video)
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_else(|| "video.mp4".into());
    let opened = api.post(
        &format!("/{app_id}/uploads"),
        &[
            ("file_name", name),
            ("file_length", plan.info.bytes.to_string()),
            ("file_type", "video/mp4".to_string()),
        ],
    )?;
    let session = opened["id"].as_str().unwrap_or_default();
    let safe = session.starts_with("upload:")
        && session.len() < 512
        && session
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, ':' | '_' | '-' | '='));
    if !safe {
        return Err(CliError::Upstream(
            "Facebook answered the upload session with an id meta does not know".into(),
        ));
    }
    let url = format!("{}/{session}", signed.hosts.graph);
    let answer = upload::send_file(&signed.transport, &url, user_token, read_video(&plan.video)?)?;
    match answer.body["h"].as_str() {
        Some(h) if answer.ok() => Ok(h.to_string()),
        _ if graph::says_blocked(&answer.body) => Err(graph::access_blocked(&answer.reason())),
        _ => Err(CliError::Upstream(answer.reason()).because(REFUSED)),
    }
}

fn read_video(path: &str) -> Result<Vec<u8>, CliError> {
    std::fs::read(path).map_err(|e| CliError::Usage(format!("{path}: {e}")))
}

fn check_upload(answer: upload::Answer) -> Result<(), CliError> {
    if answer.ok() {
        Ok(())
    } else if graph::says_blocked(&answer.body) {
        Err(graph::access_blocked(&answer.reason()))
    } else if answer.status == 401 || answer.status == 403 {
        Err(CliError::Auth(answer.reason()).with_remedy(format!("`{CMD} auth status --check`")))
    } else {
        Err(CliError::Upstream(answer.reason()).because(REFUSED))
    }
}

/// An id from a Meta answer, checked before it goes into a path.
pub fn id_of(v: &Value, key: &str, what: &str) -> Result<String, CliError> {
    let id = match &v[key] {
        Value::String(s) => s.clone(),
        Value::Number(n) => n.to_string(),
        _ => String::new(),
    };
    check_id(&id, "post").map_err(|_| CliError::Upstream(format!("{what} came back without an id meta can use")))?;
    Ok(id)
}

fn poll_interval() -> Duration {
    if store::hermetic() {
        if let Some(ms) = std::env::var(TEST_POLL_ENV).ok().and_then(|v| v.parse::<u64>().ok()) {
            return Duration::from_millis(ms);
        }
    }
    POLL
}

/// Wait until a container is processed; its final state (`FINISHED`, or
/// `PUBLISHED` when it already was).
fn wait_ready(
    api: &Api<'_, BlockingTransport>,
    p: Platform,
    container: &str,
    wait: Duration,
) -> Result<String, CliError> {
    let (fields, key) = match p {
        Platform::Instagram => ("status_code,status", "status_code"),
        _ => ("status,error_message", "status"),
    };
    let deadline = Instant::now() + wait;
    loop {
        let v = api.get(&format!("/{container}"), &[("fields", fields.to_string())])?;
        let state = v[key].as_str().unwrap_or("").to_string();
        match state.as_str() {
            "FINISHED" | "PUBLISHED" => return Ok(state),
            "ERROR" => {
                let why = v["error_message"]
                    .as_str()
                    .or_else(|| v["status"].as_str())
                    .unwrap_or("no reason given");
                return Err(CliError::Upstream(format!(
                    "{} could not process the video: {}",
                    p.title(),
                    one_line(&sigv4::redact(why), 200)
                ))
                .because(REFUSED));
            }
            "EXPIRED" => {
                return Err(CliError::Upstream(format!(
                    "the {} container {container} expired (24 hours); run `{CMD} posts create` again",
                    p.title()
                ))
                .because(REFUSED))
            }
            _ => {}
        }
        if Instant::now() >= deadline {
            return Err(CliError::Upstream(format!(
                "{} is still processing container {container} after {} minutes",
                p.title(),
                wait.as_secs() / 60
            ))
            .with_remedy(format!(
                "`{CMD} posts publish {container} --platform {}` once it is ready",
                p.name()
            )));
        }
        std::thread::sleep(poll_interval());
    }
}

/// Wait until Facebook has processed a video and published or scheduled
/// it: true when done, false when still processing at the deadline (Meta
/// finishes it on its own). An error state is an error.
fn wait_video(api: &Api<'_, BlockingTransport>, video_id: &str, wait: Duration) -> Result<bool, CliError> {
    let deadline = Instant::now() + wait;
    loop {
        let v = api.get(&format!("/{video_id}"), &[("fields", "status".to_string())])?;
        let st = &v["status"];
        let video = st["video_status"].as_str().unwrap_or("");
        let processing = st["processing_phase"]["status"].as_str().unwrap_or("");
        let publish = st["publishing_phase"]["publish_status"].as_str().unwrap_or("");
        let publishing = st["publishing_phase"]["status"].as_str().unwrap_or("");
        if matches!(video, "error" | "upload_failed" | "expired") || processing == "error" || publishing == "error" {
            let why = st["processing_phase"]["error"]["message"]
                .as_str()
                .or_else(|| st["publishing_phase"]["error"]["message"].as_str())
                .unwrap_or(video);
            return Err(
                CliError::Upstream(format!("Facebook could not process the video: {}", one_line(why, 200)))
                    .because(REFUSED),
            );
        }
        // Meta's guide spells the finished phase both `complete` and `completed`.
        let phase_done = matches!(publishing, "complete" | "completed");
        if video == "ready" && (phase_done || matches!(publish, "published" | "scheduled")) {
            return Ok(true);
        }
        if Instant::now() >= deadline {
            return Ok(false);
        }
        std::thread::sleep(poll_interval());
    }
}

/// Read the new post back for its address: a write is reported from what
/// the platform shows, not from what was sent. A read that fails leaves the
/// post as posted, with `verified: false`.
fn read_back(signed: &Signed, p: Platform, v: &mut Map<String, Value>) {
    let Some(id) = v.get("id").and_then(Value::as_str).map(str::to_string) else {
        return;
    };
    match read_post(signed, p, &id, false) {
        Ok(post) => {
            if let Some(u) = post.url {
                v.insert("url".into(), absolute(&u).into());
            }
            if let Some(t) = post.published_at {
                v.insert("published_at".into(), t.into());
            }
            v.insert("verified".into(), true.into());
        }
        Err(e) => not_read_back(v, &e),
    }
}

fn not_read_back(v: &mut Map<String, Value>, e: &CliError) {
    v.insert("verified".into(), false.into());
    warn_unread(v, "posted, but reading it back failed", e);
}

/// `warning` and `warning_reason` on a write that went out and was not read
/// back. Only a sign-in's remedy goes with it: any other's "try again" would
/// read as sending it again.
pub fn warn_unread(v: &mut Map<String, Value>, what: &str, e: &CliError) {
    let remedy = e.remedy().filter(|_| e.is_auth()).map(|r| format!("; {r}"));
    v.insert(
        "warning".into(),
        format!("{what}: {}{}", e.message(), remedy.unwrap_or_default()).into(),
    );
    if let Some(reason) = e.reason() {
        v.insert("warning_reason".into(), reason.slug().into());
    }
}

/// Facebook gives a video's address as a path on www.facebook.com.
fn absolute(u: &str) -> String {
    if u.starts_with('/') {
        format!("https://www.facebook.com{u}")
    } else {
        u.to_string()
    }
}

fn already_published(p: Platform, container: &str) -> CliError {
    CliError::Usage(format!("the {} container {container} is already published", p.title()))
        .with_remedy(format!("`{CMD} posts list --platform {}` shows it", p.name()))
}

// ---------------------------------------------------------------- publish

fn publish(ctx: &Ctx, a: &PublishArgs) -> Result<(), CliError> {
    let platform = ctx.need_platform("posts publish")?;
    if platform == Platform::Facebook {
        return Err(CliError::Usage(format!(
            "Facebook has no containers to publish; `{CMD} posts create --publish-at` schedules a Facebook post"
        )));
    }
    check_id(&a.container, "container")?;
    if !(1..=60).contains(&a.wait) {
        return Err(CliError::Usage("--wait is 1 to 60 minutes".into()));
    }
    let mut v = Map::new();
    v.insert("platform".into(), platform.name().into());
    v.insert("container_id".into(), a.container.clone().into());
    let prompt = format!("publish container {} on {} now", a.container, platform.title());
    if a.dry_run {
        v.insert("status".into(), "dry_run".into());
        v.insert("dry_run".into(), true.into());
        v.insert("would".into(), prompt.into());
        return emit_created(ctx, Value::Object(v));
    }
    confirm::gate(&ctx.common, a.force, &prompt)?;
    let signed = Signed::open(ctx)?;
    v.insert("dry_run".into(), false.into());
    let wait = Duration::from_secs(a.wait * 60);
    match platform {
        Platform::Instagram => {
            let (api, s) = signed.graph_page_api()?;
            let ig = signed.ig_user(&s)?;
            if wait_ready(&api, platform, &a.container, wait)? == "PUBLISHED" {
                return Err(already_published(platform, &a.container));
            }
            publish_instagram(&api, &ig, &a.container, &mut v)?;
        }
        _ => {
            let (api, s) = signed.threads_api()?;
            wait_ready(&api, platform, &a.container, wait)?;
            publish_threads(&api, &s.user_id, &a.container, &mut v)?;
        }
    }
    read_back(&signed, platform, &mut v);
    emit_created(ctx, Value::Object(v))
}

// ---------------------------------------------------------------- reschedule

const DAY: u64 = 86_400;

/// How far ahead Facebook schedules a kind of post, from 10 minutes on.
struct Window {
    what: &'static str,
    most: u64,
    said: &'static str,
}

const REEL_WINDOW: Window = Window {
    what: "Reel",
    most: 29 * DAY,
    said: "29 days",
};
const VIDEO_WINDOW: Window = Window {
    what: "Page video",
    most: 180 * DAY,
    said: "6 months",
};
const POST_WINDOW: Window = Window {
    what: "post",
    most: 30 * DAY,
    said: "30 days",
};

fn in_window(flag: &str, at: u64, w: &Window) -> Result<(), CliError> {
    let now = now();
    if at <= now + 600 || at >= now + w.most {
        return Err(CliError::Usage(format!(
            "--{flag} is {}; Facebook schedules a {} from 10 minutes to {} ahead",
            time::from_unix(at),
            w.what,
            w.said
        )));
    }
    Ok(())
}

/// Exit 6 before the Keychain or Meta is read, when nobody can be asked.
fn confirmable(ctx: &Ctx, sure: bool, what: &str) -> Result<(), CliError> {
    confirm::require_confirmable(sure, ctx.common.interactive(), what)
}

fn reschedule(ctx: &Ctx, a: &RescheduleArgs) -> Result<(), CliError> {
    let platform = ctx.need_platform("posts reschedule")?;
    if platform != Platform::Facebook {
        return Err(CliError::Usage(format!(
            "{} has no scheduled posts; only Facebook schedules",
            platform.title()
        )));
    }
    check_id(&a.id, "post")?;
    let at = time::parse_publish_at("at", &a.at)?;
    // The widest window, before anything is read; the post's own after.
    if at <= now() + 600 || at >= now() + VIDEO_WINDOW.most {
        return Err(CliError::Usage(format!(
            "--at is {}; Facebook schedules from 10 minutes to at most {} ahead, less for a Reel or a post",
            time::from_unix(at),
            VIDEO_WINDOW.said
        )));
    }
    confirmable(ctx, a.force || a.dry_run, &format!("move Facebook post {}", a.id))?;
    let signed = Signed::open(ctx)?;
    let (api, s) = signed.graph_page_api()?;
    let m = ours(&api, &s.page_id, &a.id)?;
    let post = as_post(&m, &a.id)?;
    still_scheduled(&m, &a.id)?;
    let window = match post.kind.as_deref() {
        Some("reel") => REEL_WINDOW,
        Some("video") => VIDEO_WINDOW,
        _ => POST_WINDOW,
    };
    in_window("at", at, &window)?;

    let new = time::from_unix(at);
    let old = post.scheduled_at.clone().unwrap_or_default();
    let prompt = format!(
        "move the scheduled Facebook post {} from {old} to {new}: \"{}\"",
        a.id,
        one_line(post.caption.as_deref().unwrap_or(""), 60)
    );
    let mut v = Map::new();
    v.insert("platform".into(), platform.name().into());
    v.insert("id".into(), a.id.clone().into());
    v.insert("status".into(), if a.dry_run { "dry_run" } else { "scheduled" }.into());
    v.insert("dry_run".into(), a.dry_run.into());
    v.insert("was_scheduled_at".into(), old.into());
    v.insert("scheduled_at".into(), new.clone().into());
    for (k, x) in [("url", post.url), ("caption", post.caption)] {
        if let Some(x) = x {
            v.insert(k.into(), x.into());
        }
    }
    let already = scheduled_for(&m) == Some(at);
    v.insert("already".into(), already.into());
    if a.dry_run {
        let would = if already {
            format!("send nothing: {} is already scheduled for {new}", a.id)
        } else {
            prompt
        };
        v.insert("would".into(), would.into());
        return emit_moved(ctx, Value::Object(v));
    }
    if already {
        v.insert("verified".into(), true.into());
        return emit_moved(ctx, Value::Object(v));
    }
    confirm::gate(&ctx.common, a.force, &prompt)?;
    // The question may have waited long for its answer.
    if !a.force {
        still_scheduled(&ours(&api, &s.page_id, &a.id)?, &a.id)?;
        in_window("at", at, &window)?;
    }

    let form = [("scheduled_publish_time", at.to_string())];
    let refused = match api.post(&format!("/{}", a.id), &form) {
        Ok(r) if r["success"] == false => {
            Some(CliError::Upstream(format!("Facebook did not move {}", a.id)).because(REFUSED))
        }
        Ok(_) => None,
        Err(e) if e.is_auth() => return Err(e),
        Err(e) => Some(e),
    };
    // Meta's refusal leaves nothing on its way. After any other failure the
    // move may have been made and not show yet.
    let said_no = refused
        .as_ref()
        .is_some_and(|e| e.exit_code() == 4 || e.reason() == Some(REFUSED));
    match (moved(&api, &s.page_id, &a.id, at, !said_no), refused) {
        (Ok(None), _) => {
            v.insert("verified".into(), true.into());
        }
        (Err(read), Some(_)) if graph::is_blocked(&read) => return Err(read),
        (Ok(Some(now_is)), e) => {
            let said = e.as_ref().map_or("Facebook said it moved it", |e| e.message());
            let what = format!("{} was not moved to {new}; it is {now_is}: {said}", a.id);
            let why = match &e {
                // Meta refuses a change it does not support as it does one
                // of an object it does not have.
                Some(e) if e.exit_code() == 4 => Some(REFUSED),
                Some(e) => e.reason(),
                None => None,
            };
            let fix = e.as_ref().and_then(CliError::remedy).map_or_else(
                || {
                    format!(
                        "`{CMD} posts get {} --platform facebook` shows how it stands; move it in Meta Business Suite",
                        a.id
                    )
                },
                str::to_string,
            );
            return Err(because(CliError::Upstream(what), why).with_remedy(fix));
        }
        (Err(read), Some(e)) => {
            let what = format!(
                "{} may or may not have moved: {}; and reading it back failed: {}",
                a.id,
                e.message(),
                read.message()
            );
            let why = read.reason().or_else(|| e.reason());
            return Err(because(CliError::Upstream(what), why)
                .with_remedy(format!("`{CMD} posts get {} --platform facebook` shows its time", a.id)));
        }
        (Err(e), None) => {
            v.insert("verified".into(), false.into());
            warn_unread(&mut v, "Facebook said it moved it, but reading it back failed", &e);
        }
    }
    emit_moved(ctx, Value::Object(v))
}

fn scheduled_for(m: &Value) -> Option<u64> {
    time::either(&m["scheduled_publish_time"]).and_then(|t| u64::try_from(t.as_second()).ok())
}

fn still_scheduled(m: &Value, id: &str) -> Result<(), CliError> {
    match facebook::stage(m, (now() + DUE) as i64) {
        facebook::Stage::Scheduled => Ok(()),
        facebook::Stage::Draft => Err(CliError::Usage(format!("{id} is a draft, with no time to move"))),
        facebook::Stage::Published => Err(CliError::Usage(format!(
            "{id} is already published, or goes out within two minutes"
        ))
        .because(PUBLISHED)),
    }
}

/// `None` once the post is scheduled for `at`; otherwise how it stands.
/// `wait` reads it again for a change that has yet to show.
fn moved(
    api: &Api<'_, BlockingTransport>,
    page: &str,
    id: &str,
    at: u64,
    wait: bool,
) -> Result<Option<String>, CliError> {
    let reads = if wait { CHANGE_READS } else { 1 };
    for n in 1..=reads {
        let m = ours(api, page, id)?;
        match (facebook::stage(&m, now() as i64), scheduled_for(&m)) {
            (facebook::Stage::Scheduled, Some(t)) if t == at => return Ok(None),
            (facebook::Stage::Scheduled, Some(t)) if n == reads => {
                return Ok(Some(format!("scheduled for {}", time::from_unix(t))))
            }
            (stage, _) if n == reads => return Ok(Some(stage.name().to_string())),
            _ => std::thread::sleep(poll_interval()),
        }
    }
    unreachable!("the last read returns")
}

fn emit_moved(ctx: &Ctx, v: Value) -> Result<(), CliError> {
    output::emit(ctx.json(), "post-reschedule", v, |v| {
        let id = v["id"].as_str().unwrap_or("-");
        let at = v["scheduled_at"].as_str().unwrap_or("-");
        match v["would"].as_str() {
            Some(w) => println!("Dry run: would {w}. Nothing was changed."),
            None if v["already"] == true => println!("The Facebook post {id} is already scheduled for {at}."),
            None => println!(
                "Moved the Facebook post {id} from {} to {at}.",
                v["was_scheduled_at"].as_str().unwrap_or("-")
            ),
        }
        if let Some(w) = v["warning"].as_str() {
            eprintln!("warning: {w}");
        }
    });
    Ok(())
}

// ---------------------------------------------------------------- delete

fn delete(ctx: &Ctx, a: &DeleteArgs) -> Result<(), CliError> {
    let platform = ctx.need_platform("posts delete")?;
    if platform != Platform::Facebook {
        return Err(CliError::Usage(format!(
            "meta deletes Facebook posts only; delete one on {} in its app",
            platform.title()
        )));
    }
    check_id(&a.id, "post")?;
    confirmable(ctx, a.force || a.dry_run, &format!("delete Facebook post {}", a.id))?;
    let signed = Signed::open(ctx)?;
    let (api, s) = signed.graph_page_api()?;
    let path = format!("/{}", a.id);
    let m = ours(&api, &s.page_id, &a.id)?;
    let post = as_post(&m, &a.id)?;
    let stage = allowed(&m, a)?;

    let mut v = Map::new();
    v.insert("platform".into(), platform.name().into());
    v.insert("id".into(), a.id.clone().into());
    v.insert("status".into(), if a.dry_run { "dry_run" } else { "deleted" }.into());
    v.insert("dry_run".into(), a.dry_run.into());
    v.insert("was".into(), stage.name().into());
    let when = match stage {
        facebook::Stage::Scheduled => post.scheduled_at.as_deref().map(|t| format!(" for {t}")),
        _ => None,
    };
    let prompt = format!(
        "delete the {} Facebook post {}{}: \"{}\"",
        stage.name(),
        a.id,
        when.unwrap_or_default(),
        one_line(post.caption.as_deref().unwrap_or(""), 60)
    );
    for (k, x) in [
        ("url", post.url),
        ("scheduled_at", post.scheduled_at),
        ("published_at", post.published_at),
        ("caption", post.caption),
    ] {
        if let Some(x) = x {
            v.insert(k.into(), x.into());
        }
    }
    if a.dry_run {
        v.insert("would".into(), prompt.into());
        return emit_deleted(ctx, Value::Object(v));
    }
    confirm::gate(&ctx.common, a.force, &prompt)?;
    // It may have gone out while the question waited for its answer.
    if !a.force {
        allowed(&ours(&api, &s.page_id, &a.id)?, a)?;
    }

    let refused = match api.delete(&path) {
        Ok(r) if r["success"] == false => {
            Some(CliError::Upstream(format!("Facebook did not delete {}", a.id)).because(REFUSED))
        }
        Ok(_) => None,
        Err(e) if e.is_auth() => return Err(e),
        Err(e) => Some(e),
    };
    // Only a refusal is read once. "No such object" may be the second try of
    // a deletion that worked and whose answer was lost.
    match (
        gone(
            &api,
            &path,
            refused.as_ref().and_then(CliError::reason) != Some(REFUSED),
        ),
        refused,
    ) {
        (Ok(true), _) => {
            v.insert("verified".into(), true.into());
        }
        (Err(read), Some(_)) if graph::is_blocked(&read) => return Err(read),
        // Never the refusal's own exit code: Meta refuses a deletion it does
        // not support as it does one of an object it does not have.
        (Ok(false), Some(e)) => {
            let what = format!("{} is still on Facebook, not deleted: {}", a.id, e.message());
            let why = if e.exit_code() == 4 { Some(REFUSED) } else { e.reason() };
            let fix = e.remedy().map_or_else(|| still_there(&a.id), str::to_string);
            return Err(because(CliError::Upstream(what), why).with_remedy(fix));
        }
        (Err(read), Some(e)) => {
            let what = format!(
                "{} may or may not be deleted: {}; and reading it back failed: {}",
                a.id,
                e.message(),
                read.message()
            );
            let why = read.reason().or_else(|| e.reason());
            return Err(because(CliError::Upstream(what), why).with_remedy(still_there(&a.id)));
        }
        (Ok(false), None) => {
            return Err(
                CliError::Upstream(format!("Facebook said it deleted {}, and still shows it", a.id))
                    .with_remedy(still_there(&a.id)),
            )
        }
        (Err(e), None) => {
            v.insert("verified".into(), false.into());
            warn_unread(&mut v, "Facebook said it deleted it, but reading it back failed", &e);
        }
    }
    emit_deleted(ctx, Value::Object(v))
}

/// The error with a reason, when there is one.
fn because(e: CliError, why: Option<Reason>) -> CliError {
    match why {
        Some(r) => e.because(r),
        None => e,
    }
}

fn still_there(id: &str) -> String {
    format!("`{CMD} posts get {id} --platform facebook` is exit 4 once it is gone; otherwise delete it on Facebook")
}

/// What [`ours`] read, as a post.
fn as_post(m: &Value, id: &str) -> Result<Post, CliError> {
    if id.contains('_') {
        facebook::post(m)
    } else {
        facebook::video_post(m)
    }
    .ok_or_else(|| CliError::Upstream(format!("Facebook answered the read of {id} with no post in it")))
}

/// The post as Facebook has it, when it is the Page's own. A Page post's id
/// starts with the Page's, which a comment's does not; a video names its
/// Page in `from`.
fn ours(api: &Api<'_, BlockingTransport>, page: &str, id: &str) -> Result<Value, CliError> {
    let not_ours = || CliError::Usage(format!("{id} is not a post of the signed-in Page"));
    let video = !id.contains('_');
    let fields = if video {
        format!("{},{}", facebook::VIDEO_FIELDS, facebook::VIDEO_DELETE_FIELDS)
    } else if id.strip_prefix(page).is_some_and(|rest| rest.starts_with('_')) {
        facebook::POST_FIELDS.to_string()
    } else {
        return Err(not_ours());
    };
    let m = api.get(&format!("/{id}"), &[("fields", fields)])?;
    if video && m["from"]["id"].as_str() != Some(page) {
        return Err(not_ours());
    }
    Ok(m)
}

/// The post's stage now, refused when it is published, or about to be, and
/// --published was not given.
fn allowed(m: &Value, a: &DeleteArgs) -> Result<facebook::Stage, CliError> {
    let soon = facebook::stage(m, (now() + DUE) as i64);
    if soon == facebook::Stage::Published && !a.published {
        return Err(
            CliError::Usage(format!("{} is already published, or goes out within two minutes", a.id))
                .because(PUBLISHED)
                .with_remedy("add --published to delete a published post with its views, likes and comments"),
        );
    }
    Ok(facebook::stage(m, now() as i64))
}

/// Whether Facebook no longer has the object. `wait` reads it again for one
/// that a deletion has yet to reach.
fn gone(api: &Api<'_, BlockingTransport>, path: &str, wait: bool) -> Result<bool, CliError> {
    let reads = if wait { CHANGE_READS } else { 1 };
    for n in 1..=reads {
        match api.get(path, &[("fields", "id".to_string())]) {
            Err(e) if e.exit_code() == 4 => return Ok(true),
            Err(e) => return Err(e),
            Ok(_) if n < reads => std::thread::sleep(poll_interval()),
            Ok(_) => {}
        }
    }
    Ok(false)
}

fn emit_deleted(ctx: &Ctx, v: Value) -> Result<(), CliError> {
    output::emit(ctx.json(), "post-delete", v, |v| {
        let id = v["id"].as_str().unwrap_or("-");
        match v["would"].as_str() {
            Some(w) => println!("Dry run: would {w}. Nothing was deleted."),
            None => println!("Deleted the {} Facebook post {id}.", v["was"].as_str().unwrap_or("")),
        }
        if let Some(w) = v["warning"].as_str() {
            eprintln!("warning: {w}");
        }
    });
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn post_create_keeps_meta_s_fields_in_order() {
        let v = json!({
            "platform": "instagram", "status": "dry_run", "dry_run": true,
            "kind": "reel", "caption": "x", "width": 1080, "id": null,
            "height": 1920, "video": "a.mp4", "seconds": 6.0, "would": "publish",
        });
        let doc = post_create_doc(v).unwrap();
        assert!(doc.dry_run && doc.id.is_none());
        let keys: Vec<&str> = doc.extra.keys().map(String::as_str).collect();
        assert_eq!(keys, ["kind", "width", "height", "seconds", "would"]);
    }

    #[test]
    fn a_post_that_is_out_is_never_told_to_try_again() {
        let warned = |e: CliError| {
            let mut v = Map::new();
            warn_unread(&mut v, "posted", &e);
            v["warning"].as_str().unwrap().to_string()
        };
        let limited = CliError::Upstream("a limit".into()).with_remedy("wait and try again");
        assert_eq!(warned(limited), "posted: a limit");
        let refused = CliError::Auth("expired".into()).with_remedy("sign in");
        assert_eq!(warned(refused), "posted: expired; sign in");
    }

    #[test]
    fn a_referral_link_must_say_so() {
        assert!(undisclosed_referral(
            "Get the lamp https://shop.example.com/lamp?ref=pixoo"
        ));
        assert!(!undisclosed_referral(
            "Get the lamp (referral link) https://shop.example.com/lamp?ref=pixoo"
        ));
        assert!(!undisclosed_referral("#ad https://shop.example.com/lamp?tag=pixoo-20"));
        assert!(!undisclosed_referral(
            "A winter cabin https://example.com/designs/cabin"
        ));
        assert!(undisclosed_referral("x https://shop.example.com/p?id=1&aff_id=9"));
    }

    #[test]
    fn captions_keep_to_each_platform() {
        assert!(check_caption(Platform::Threads, &"x".repeat(501)).is_err());
        assert!(
            check_caption(Platform::Threads, &"\u{1F3A8}".repeat(126)).is_err(),
            "504 bytes"
        );
        assert!(check_caption(Platform::Threads, &"\u{1F3A8}".repeat(125)).is_ok());
        assert!(check_caption(Platform::Instagram, &"x".repeat(2200)).is_ok());
        let tags = (0..31).map(|i| format!("#t{i}")).collect::<Vec<_>>().join(" ");
        assert_eq!(check_caption(Platform::Instagram, &tags).unwrap_err().exit_code(), 2);
        assert!(check_caption(Platform::Facebook, &tags).is_ok());
    }

    #[test]
    fn ids_and_addresses_from_answers() {
        assert_eq!(
            absolute("/examplepage/videos/1/"),
            "https://www.facebook.com/examplepage/videos/1/"
        );
        assert_eq!(
            absolute("https://www.instagram.com/reel/x/"),
            "https://www.instagram.com/reel/x/"
        );
        assert!(id_of(&json!({"id": "17900000000000001"}), "id", "x").is_ok());
        assert!(id_of(&json!({"id": 17900000000000001u64}), "id", "x").is_ok());
        assert_eq!(id_of(&json!({"id": "../me"}), "id", "x").unwrap_err().exit_code(), 5);
    }
}
