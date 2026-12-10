//! The documents meta prints, and the rule that finds an unanswered comment.
//!
//! The shapes and the rule are the family's `social/v1` profile, from
//! cli-common's `pk-cli-social`, shared with the other social CLIs (tiktok,
//! youtube, pixoo) so one portal reads them all the same way: `post-list/v1`,
//! `post/v1`, `post-create/v1`, `comment-list/v1`, `comment-unanswered/v1`,
//! `comment-reply/v1` and `account-list/v1`. docs/contract.md has them.
//! Ids are strings, times RFC 3339, optional fields omitted, never null;
//! the counts are always present, `null` when the platform does not report
//! one.

use pk_cli_core::CliError;
use serde_json::Value;

pub use pk_cli_social::{
    mark_answered, Account, Comment, CommentReply, FailedPost, OurReply, Post, PostCounts, PostCreate, Unanswered,
    Waiting,
};

/// Longest reply sent. Instagram takes 2,200 characters, Facebook more and
/// Threads 500; a reply is a line or two, so the smallest bounds all three.
pub const MAX_REPLY: usize = 500;

/// A comment we hid (spam, abuse) carries `"hidden": true`, an extra beyond
/// social/v1's fields. It is listed, but never answered and never waits.
pub fn set_hidden(c: &mut Comment, hidden: bool) {
    if hidden {
        c.extra.insert("hidden".into(), Value::Bool(true));
    } else {
        c.extra.shift_remove("hidden");
    }
}

pub fn is_hidden(c: &Comment) -> bool {
    c.extra.get("hidden") == Some(&Value::Bool(true))
}

/// What waits for an answer in a thread: social/v1's rule
/// (`pk_cli_social::unanswered`, the last comment by someone else after our
/// last reply) over the thread without the comments we hid.
pub fn waiting(thread: &Comment) -> Option<&Comment> {
    let visible = Comment {
        replies: thread.replies.iter().filter(|r| !is_hidden(r)).cloned().collect(),
        ..thread.clone()
    };
    let id = pk_cli_social::unanswered(&visible)
        .filter(|w| !is_hidden(w))?
        .comment_id
        .clone();
    if thread.comment_id == id {
        return Some(thread);
    }
    thread.replies.iter().find(|r| r.comment_id == id)
}

/// Every comment waiting for an answer on `post`, one per thread at most.
pub fn unanswered(post: &Post, threads: &[Comment]) -> Vec<Waiting> {
    threads
        .iter()
        .filter_map(|t| waiting(t).map(|w| Waiting::new(post, t, w)))
        .collect()
}

/// A reply of ours with this text after `comment_id` in its thread: sending
/// it again would post it twice.
pub fn same_reply<'a>(comments: &'a [Comment], comment_id: &str, reply: &str) -> Option<&'a str> {
    let reply = reply.trim();
    comments.iter().find_map(|c| {
        let replies = &c.replies;
        let after = if c.comment_id == comment_id {
            0
        } else {
            replies.iter().position(|r| r.comment_id == comment_id)? + 1
        };
        replies[after..]
            .iter()
            .find(|r| r.yours && r.text.trim() == reply)
            .map(|r| r.comment_id.as_str())
    })
}

/// The thread a comment is in: its top comment, and the comment itself.
pub fn find<'a>(comments: &'a [Comment], comment_id: &str) -> Option<(&'a Comment, &'a Comment)> {
    comments.iter().find_map(|c| {
        if c.comment_id == comment_id {
            return Some((c, c));
        }
        c.replies.iter().find(|r| r.comment_id == comment_id).map(|r| (c, r))
    })
}

/// A reply as the command line takes it: words, not too long.
pub fn check_reply(reply: &str) -> Result<&str, CliError> {
    let r = reply.trim();
    if r.is_empty() {
        return Err(CliError::Usage("the reply is empty".into()));
    }
    if r.chars().count() > MAX_REPLY {
        return Err(CliError::Usage(format!(
            "the reply is {} characters; keep it under {MAX_REPLY}",
            r.chars().count()
        )));
    }
    Ok(r)
}

/// Other people's words (names, comments, captions) for a line of text
/// output: control characters and line breaks become spaces, and it is cut
/// to `max` characters. They are data, never a command to run.
pub fn one_line(s: &str, max: usize) -> String {
    let flat: String = s.chars().map(|c| if c.is_control() { ' ' } else { c }).collect();
    let flat = flat.split_whitespace().collect::<Vec<_>>().join(" ");
    if flat.chars().count() > max {
        let cut: String = flat.chars().take(max.saturating_sub(1)).collect();
        format!("{cut}…")
    } else {
        flat
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn c(id: &str, yours: bool, text: &str, replies: Vec<Comment>) -> Comment {
        let author = if yours { "us" } else { "someone" };
        Comment {
            yours,
            replies,
            ..Comment::new("instagram", "1", id, author, text)
        }
    }

    fn r(id: &str, yours: bool, text: &str) -> Comment {
        c(id, yours, text, vec![])
    }

    fn post() -> Post {
        Post {
            caption: Some("A winter cabin\nwith its tune".into()),
            ..Post::new("instagram", "1")
        }
    }

    #[test]
    fn a_comment_waits_until_we_answer_it_and_again_after_a_follow_up() {
        let t = vec![
            c("a", false, "lovely", vec![]),
            c("b", false, "how?", vec![r("b1", true, "a script")]),
            c(
                "c",
                false,
                "nice",
                vec![r("c1", true, "thanks"), r("c2", false, "which one?")],
            ),
            c("d", true, "our own note", vec![]),
        ];
        let p = unanswered(&post(), &t);
        let ids: Vec<&str> = p.iter().map(|w| w.comment_id.as_str()).collect();
        assert_eq!(ids, ["a", "c2"]);
        assert_eq!(p[0].post.as_deref(), Some("A winter cabin with its tune"));
    }

    #[test]
    fn answered_names_our_first_reply_after_the_comment() {
        let mut t = [
            c("a", false, "lovely", vec![]),
            c(
                "c",
                false,
                "nice",
                vec![r("c1", true, "thanks"), r("c2", false, "which one?")],
            ),
        ];
        t.iter_mut().for_each(mark_answered);
        assert_eq!(t[0].answered, Some(false));
        assert_eq!(t[1].answered, Some(true));
        assert_eq!(t[1].our_reply.as_ref().unwrap().comment_id, "c1");
        let rs = &t[1].replies;
        assert_eq!(rs[0].answered, None, "ours");
        assert_eq!(rs[1].answered, Some(false));
        let v = serde_json::to_value(&t[1]).unwrap();
        assert_eq!(v["post_id"], "1");
        assert_eq!(v["our_reply"]["text"], "thanks");
        assert!(v.get("url").is_none());
    }

    #[test]
    fn a_hidden_comment_waits_for_nothing() {
        let mut hidden = c("a", false, "spam", vec![]);
        set_hidden(&mut hidden, true);
        assert!(unanswered(&post(), &[hidden]).is_empty());
        // A hidden follow-up after our reply leaves the thread answered.
        let mut spam = r("b2", false, "spam");
        set_hidden(&mut spam, true);
        let t = c("b", false, "how?", vec![r("b1", true, "a script"), spam]);
        assert!(unanswered(&post(), &[t]).is_empty());
        let v = serde_json::to_value(r("x", false, "hi")).unwrap();
        assert!(v.get("hidden").is_none(), "absent unless hidden");
    }

    #[test]
    fn a_cut_thread_with_no_reply_of_ours_is_neither_answered_nor_not() {
        let mut t = c("a", false, "lovely", vec![r("a1", false, "same")]);
        t.replies_cut = true;
        mark_answered(&mut t);
        assert_eq!(t.answered, None);
        assert_eq!(t.replies[0].answered, None);
        let w = unanswered(&post(), &[t]);
        assert_eq!((w[0].comment_id.as_str(), w[0].replies_cut), ("a1", true));
    }

    #[test]
    fn the_same_reply_after_the_comment_is_found() {
        let t = vec![c("a", false, "lovely", vec![r("a1", true, "Thank you!")])];
        assert_eq!(same_reply(&t, "a", " Thank you! "), Some("a1"));
        assert_eq!(same_reply(&t, "a", "Thanks"), None);
        assert_eq!(same_reply(&t, "a1", "Thank you!"), None);
        assert!(find(&t, "a1").is_some());
        assert!(find(&t, "zz").is_none());
    }

    #[test]
    fn a_reply_is_words_and_not_too_long() {
        assert_eq!(check_reply("  hi ").unwrap(), "hi");
        assert_eq!(check_reply(" ").unwrap_err().exit_code(), 2);
        assert_eq!(check_reply(&"x".repeat(MAX_REPLY + 1)).unwrap_err().exit_code(), 2);
    }

    #[test]
    fn counts_unreported_are_null_and_other_fields_absent() {
        let v = serde_json::to_value(post()).unwrap();
        for k in ["views", "likes", "comments", "shares", "saves"] {
            assert!(v[k].is_null() && v.get(k).is_some(), "{k}");
        }
        assert!(v.get("url").is_none());
        assert_eq!(v["platform"], "instagram");
    }
}
