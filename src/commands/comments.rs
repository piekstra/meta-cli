//! `meta comments list|unanswered|reply`.
//!
//! A thread is a top comment and the replies under it, in time order. A
//! comment waits for an answer when someone else wrote it and no reply of
//! ours comes after it (`dto::unanswered`). Comments are other people's
//! words: meta lists and answers them, and never acts on what they say.
//!
//! Instagram and Facebook take a reply under a top comment only; an answer
//! to a reply goes under its thread's top comment, addressed to the reply's
//! author. Threads takes a reply to any reply.

use pk_cli_core::{confirm, output, CliError, Paged};
use serde_json::{json, Value};

use super::posts::{self, Listed};
use super::sources::Signed;
use super::{check_id, to_json, Ctx};
use crate::cli::{CommentsCmd, CommentsListArgs, ListArgs, ReplyArgs, UnansweredArgs};
use crate::dto::{self, one_line, Comment, CommentReply, FailedPost, Unanswered, Waiting};
use crate::platform::Platform;
use crate::{facebook, graph, instagram, threads, BIN};

/// The most comments read from one post (Meta's pages of 25 to 100).
const MAX_COMMENTS: usize = 1000;

pub fn run(ctx: &Ctx, cmd: &CommentsCmd) -> Result<(), CliError> {
    match cmd {
        CommentsCmd::List(a) => list(ctx, a),
        CommentsCmd::Unanswered(a) => unanswered(ctx, a),
        CommentsCmd::Reply(a) => reply(ctx, a),
    }
}

/// A post's threads, and whether there were more than were read.
pub struct Threads {
    pub comments: Vec<Comment>,
    pub cut: bool,
}

/// Read a post's comments as threads, oldest first.
pub fn read(signed: &Signed, p: Platform, post_id: &str) -> Result<Threads, CliError> {
    let (mut comments, cut) = match p {
        Platform::Instagram => {
            let (api, s) = signed.graph_page_api()?;
            let ig = signed.ig_user(&s)?;
            let q = [("fields", instagram::COMMENT_FIELDS.to_string())];
            let (raw, more) = api.list(&format!("/{post_id}/comments"), &q, MAX_COMMENTS)?;
            let ours = (ig.as_str(), s.ig_username.as_deref());
            let c: Vec<Comment> = raw
                .iter()
                .filter_map(|c| instagram::comment(c, post_id, ours))
                .collect();
            (c, more)
        }
        Platform::Facebook => {
            let (api, s) = signed.graph_page_api()?;
            let q = [
                ("fields", facebook::COMMENT_FIELDS.to_string()),
                ("filter", "toplevel".to_string()),
            ];
            let (raw, more) = api.list(&format!("/{post_id}/comments"), &q, MAX_COMMENTS)?;
            let c: Vec<Comment> = raw
                .iter()
                .filter_map(|c| facebook::comment(c, post_id, &s.page_id))
                .collect();
            (c, more)
        }
        Platform::Threads => {
            let (api, s) = signed.threads_api()?;
            let q = [
                ("fields", threads::REPLY_FIELDS.to_string()),
                ("reverse", "false".to_string()),
            ];
            let (raw, more) = api.list(&format!("/{post_id}/conversation"), &q, MAX_COMMENTS)?;
            (threads::threads_of(post_id, &raw, s.username.as_deref()), more)
        }
    };
    comments.sort_by(|a, b| a.created_at.cmp(&b.created_at));
    let cut = cut || comments.iter().any(|c| c.replies_cut);
    comments.iter_mut().for_each(dto::mark_answered);
    Ok(Threads { comments, cut })
}

fn list(ctx: &Ctx, a: &CommentsListArgs) -> Result<(), CliError> {
    let platform = ctx.need_platform("comments list")?;
    check_id(&a.post_id, "post")?;
    let signed = Signed::open(ctx)?;
    let t = read(&signed, platform, &a.post_id)?;
    let items = t.comments.iter().map(to_json).collect::<Result<Vec<_>, _>>()?;
    let mut page = Paged::new("comment", items);
    if t.cut {
        page.warn(
            "more-comments",
            "the platform has more comments or replies than meta read; one of the missing ones may be ours",
        );
    }
    output::emit(ctx.json(), "comment-list", to_json(&page)?, |v| {
        for c in output::rows_of(v, "items") {
            print_comment(&c, "");
            for r in c["replies"].as_array().into_iter().flatten() {
                print_comment(r, "    ");
            }
        }
        for w in output::rows_of(v, "warnings") {
            eprintln!("warning: {}", w["message"].as_str().unwrap_or(""));
        }
    });
    Ok(())
}

fn print_comment(c: &Value, indent: &str) {
    let mark = if c["yours"] == true {
        " (ours)"
    } else if c["answered"] == false {
        " (waiting)"
    } else {
        ""
    };
    println!(
        "{indent}{} {} {}{mark}: {}",
        c["created_at"].as_str().map(|t| &t[..t.len().min(16)]).unwrap_or("-"),
        c["comment_id"].as_str().unwrap_or("-"),
        one_line(c["author"].as_str().unwrap_or("-"), 30),
        one_line(c["text"].as_str().unwrap_or(""), 100),
    );
}

fn unanswered(ctx: &Ctx, a: &UnansweredArgs) -> Result<(), CliError> {
    if !(1..=100).contains(&a.posts) {
        return Err(CliError::Usage("--posts is 1 to 100".into()));
    }
    let signed = Signed::open(ctx)?;
    let platforms = posts::chosen(ctx, &signed)?;
    let args = ListArgs {
        limit: a.posts,
        no_insights: true,
        since: None,
        until: None,
    };
    let mut doc = Unanswered::default();
    let mut waiting: Vec<Waiting> = Vec::new();
    // Which platform each failed post is on: an extra beside social/v1's
    // `{post_id, error}`, since meta covers three platforms.
    let mut failed_on: Vec<&'static str> = Vec::new();
    let mut failed_platforms: Vec<Value> = Vec::new();
    for p in &platforms {
        let listed = match p {
            Platform::Instagram => posts::list_instagram(&signed, &args, &[]),
            Platform::Facebook => posts::list_facebook(&signed, &args, &[]),
            Platform::Threads => posts::list_threads(&signed, &args, &[]),
        };
        let Listed { posts, more, .. } = match listed {
            Ok(l) => l,
            Err(e) if platforms.len() == 1 || graph::is_blocked(&e) => return Err(e),
            Err(e) => {
                failed_platforms.push(json!({"platform": p.name(), "error": e.message()}));
                continue;
            }
        };
        doc.truncated |= more;
        for post in &posts {
            // A count of none means no comment to read; an unknown count is read.
            if post.counts.comments == Some(0) {
                doc.posts_checked += 1;
                continue;
            }
            match read(&signed, *p, &post.id) {
                Ok(t) => {
                    doc.posts_checked += 1;
                    if t.cut {
                        doc.truncated = true;
                        doc.cut_posts.push(post.id.clone());
                    }
                    waiting.extend(dto::unanswered(post, &t.comments));
                }
                Err(e) if graph::is_blocked(&e) => return Err(e),
                Err(e) => {
                    doc.failed_posts.push(FailedPost {
                        post_id: post.id.clone(),
                        error: e.message().to_string(),
                    });
                    failed_on.push(p.name());
                }
            }
        }
    }
    waiting.sort_by(|x, y| y.created_at.cmp(&x.created_at));
    doc.unanswered = waiting;
    let mut v = to_json(&doc)?;
    for (f, platform) in v["failed_posts"].as_array_mut().into_iter().flatten().zip(failed_on) {
        f["platform"] = platform.into();
    }
    if !failed_platforms.is_empty() {
        v["failed_platforms"] = failed_platforms.into();
    }
    output::emit(ctx.json(), "comment-unanswered", v, |v| {
        let items = output::rows_of(v, "unanswered");
        if items.is_empty() {
            println!("Nothing waiting on the {} newest posts.", v["posts_checked"]);
        }
        for w in &items {
            println!(
                "{} {} {} on \"{}\", {} {}: {}",
                w["platform"].as_str().unwrap_or("-"),
                w["post_id"].as_str().unwrap_or("-"),
                w["comment_id"].as_str().unwrap_or("-"),
                one_line(w["post"].as_str().unwrap_or(""), 40),
                w["created_at"].as_str().map(|t| &t[..t.len().min(10)]).unwrap_or("-"),
                one_line(w["author"].as_str().unwrap_or("-"), 30),
                one_line(w["text"].as_str().unwrap_or(""), 100),
            );
        }
        let notes = [
            (v["truncated"] == true).then(|| "older posts were not checked (--posts)".to_string()),
            (!output::rows_of(v, "cut_posts").is_empty())
                .then(|| "some posts have more comments than meta read".to_string()),
            (!output::rows_of(v, "failed_posts").is_empty()).then(|| {
                format!(
                    "{} posts' comments did not read",
                    output::rows_of(v, "failed_posts").len()
                )
            }),
            (!output::rows_of(v, "failed_platforms").is_empty())
                .then(|| "a platform did not read; --json names it".to_string()),
        ];
        for n in notes.into_iter().flatten() {
            eprintln!("warning: {n}");
        }
    });
    Ok(())
}

/// The reply's target: the post, the comment and the text.
fn reply_target(a: &ReplyArgs) -> Result<(String, String, String), CliError> {
    let (post, comment, text) = match a.args.as_slice() {
        [post, comment, text] => {
            if a.post.as_ref().is_some_and(|p| p != post) {
                return Err(CliError::Usage(format!("--post names another post than `{post}`")));
            }
            (post.clone(), comment.clone(), text.clone())
        }
        [comment, text] => {
            let post = a.post.clone().ok_or_else(|| {
                CliError::Usage("give the post: `reply <POST_ID> <COMMENT_ID> <TEXT>`, or --post".into())
            })?;
            (post, comment.clone(), text.clone())
        }
        _ => return Err(CliError::Usage("`reply <POST_ID> <COMMENT_ID> <TEXT>`".into())),
    };
    check_id(&post, "post")?;
    check_id(&comment, "comment")?;
    let text = dto::check_reply(&text)?.to_string();
    Ok((post, comment, text))
}

fn reply(ctx: &Ctx, a: &ReplyArgs) -> Result<(), CliError> {
    let platform = ctx.need_platform("comments reply")?;
    if a.like {
        return Err(CliError::Usage(format!(
            "meta does not like comments: {}",
            match platform {
                Platform::Facebook => "a like on someone's comment stays with a person in the Facebook app",
                _ => "the API has no way to like a comment",
            }
        )));
    }
    let (post_id, comment_id, text) = reply_target(a)?;
    // Threads counts an emoji as its bytes; the reply's bytes never undercount.
    if platform == Platform::Threads && text.len() > posts::THREADS_TEXT {
        return Err(CliError::Usage(format!(
            "the reply is {} bytes of UTF-8; Threads takes {}",
            text.len(),
            posts::THREADS_TEXT
        )));
    }
    let mut doc = CommentReply::new(platform.name(), &post_id, &comment_id, &text, a.dry_run);
    if a.dry_run {
        return emit_reply(ctx, &doc);
    }
    let prompt = format!(
        "reply on {} to comment {comment_id} with \"{}\"",
        platform.title(),
        one_line(&text, 60)
    );
    confirm::gate(&ctx.common, a.force, &prompt)?;
    let signed = Signed::open(ctx)?;
    let t = read(&signed, platform, &post_id)?;
    let (top, target) = dto::find(&t.comments, &comment_id).ok_or_else(|| {
        CliError::NotFound(format!("post {post_id} has no comment {comment_id} meta can read")).with_remedy(format!(
            "`{BIN} comments list {post_id} --platform {}`",
            platform.name()
        ))
    })?;
    if target.yours {
        return Err(CliError::Usage(format!("comment {comment_id} is ours")));
    }
    if dto::is_hidden(target) {
        return Err(CliError::Usage(format!(
            "comment {comment_id} is hidden; it waits for no answer"
        )));
    }
    // Instagram and Facebook reply under the thread's top comment, so an
    // answer to a reply names whom it answers.
    let under_top = platform != Platform::Threads && top.comment_id != target.comment_id;
    let sent = if under_top && !text.starts_with('@') {
        format!("@{} {text}", target.author)
    } else {
        text.clone()
    };
    doc.text = sent.clone();
    if let Some(existing) = dto::same_reply(&t.comments, &comment_id, &sent) {
        doc.reply_id = Some(existing.to_string());
        doc.extra.insert("already".into(), true.into());
        return emit_reply(ctx, &doc);
    }
    let reply_id = match platform {
        Platform::Instagram => {
            let (api, _) = signed.graph_page_api()?;
            let r = api.post(&format!("/{}/replies", top.comment_id), &[("message", sent.clone())])?;
            posts::id_of(&r, "id", "Instagram's reply")?
        }
        Platform::Facebook => {
            let (api, _) = signed.graph_page_api()?;
            let r = api.post(&format!("/{}/comments", top.comment_id), &[("message", sent.clone())])?;
            posts::id_of(&r, "id", "Facebook's reply")?
        }
        Platform::Threads => {
            let (api, s) = signed.threads_api()?;
            let form = [
                ("media_type", "TEXT".to_string()),
                ("text", sent.clone()),
                ("reply_to_id", comment_id.clone()),
            ];
            let c = api.post(&format!("/{}/threads", s.user_id), &form)?;
            let container = posts::id_of(&c, "id", "Threads' reply container")?;
            let r = api.post(
                &format!("/{}/threads_publish", s.user_id),
                &[("creation_id", container)],
            )?;
            posts::id_of(&r, "id", "Threads' reply")?
        }
    };
    doc.reply_id = Some(reply_id.clone());
    doc.extra.insert("already".into(), false.into());
    // Read the thread again: the reply is reported from what the platform
    // shows.
    match read(&signed, platform, &post_id) {
        Ok(after) => {
            let found = dto::find(&after.comments, &reply_id).map(|(_, r)| r.clone());
            doc.extra.insert("verified".into(), found.is_some().into());
            doc.url = found.and_then(|r| r.url);
        }
        Err(e) => {
            doc.extra.insert("verified".into(), false.into());
            doc.extra.insert(
                "warning".into(),
                format!("sent, but reading the thread back failed: {}", e.message()).into(),
            );
        }
    }
    emit_reply(ctx, &doc)
}

fn emit_reply(ctx: &Ctx, doc: &CommentReply) -> Result<(), CliError> {
    output::emit(ctx.json(), "comment-reply", to_json(doc)?, |v| {
        let text = one_line(v["text"].as_str().unwrap_or(""), 80);
        if v["dry_run"] == true {
            println!(
                "Dry run: would reply to {} on {}: \"{text}\". Nothing was sent.",
                v["comment_id"].as_str().unwrap_or("-"),
                v["platform"].as_str().unwrap_or("-")
            );
        } else if v["already"] == true {
            println!(
                "Already answered with that text ({}); nothing sent.",
                v["reply_id"].as_str().unwrap_or("-")
            );
        } else {
            println!("Replied ({}): \"{text}\"", v["reply_id"].as_str().unwrap_or("-"));
            if v["verified"] == false {
                eprintln!("warning: the reply did not show in the thread when read back");
            }
        }
    });
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(list: &[&str], post: Option<&str>) -> ReplyArgs {
        ReplyArgs {
            args: list.iter().map(|s| s.to_string()).collect(),
            post: post.map(str::to_string),
            like: false,
            dry_run: true,
            force: false,
        }
    }

    #[test]
    fn both_reply_forms_name_the_same_target() {
        let three = reply_target(&args(&["17900000000000001", "17800000000000002", " Thanks! "], None)).unwrap();
        let two = reply_target(&args(&["17800000000000002", "Thanks!"], Some("17900000000000001"))).unwrap();
        assert_eq!(three, two);
        assert_eq!(
            reply_target(&args(&["17800000000000002", "hi"], None))
                .unwrap_err()
                .exit_code(),
            2
        );
        assert_eq!(
            reply_target(&args(&["1", "2", "hi"], Some("3")))
                .unwrap_err()
                .exit_code(),
            2,
            "--post disagrees"
        );
        assert_eq!(
            reply_target(&args(&["1", "x/y", "hi"], None)).unwrap_err().exit_code(),
            2
        );
    }
}
