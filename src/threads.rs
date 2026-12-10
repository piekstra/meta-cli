//! Threads (graph.threads.com): the profile's posts, their insights, and the
//! replies under them. Its answers become the shared DTOs here.

use serde_json::Value;

use crate::dto::{set_hidden, Comment, Post};
use crate::platform::Platform;

/// The post fields `posts list` reads.
pub const POST_FIELDS: &str =
    "id,media_product_type,media_type,permalink,username,text,timestamp,shortcode,is_quote_post";

/// A post's insights.
pub const METRICS: &str = "views,likes,replies,reposts,quotes,shares";

/// The reply fields `comments list` reads, from a post's conversation.
pub const REPLY_FIELDS: &str =
    "id,text,username,permalink,timestamp,is_reply,replied_to,root_post,hide_status,is_reply_owned_by_me,has_replies";

/// A Threads post as a post. A reply of ours (in someone's conversation) is
/// not one of our posts and reads as `None`.
pub fn post(m: &Value) -> Option<Post> {
    if m["is_reply"].as_bool() == Some(true) || m["media_product_type"].as_str() == Some("THREADS_REPLY") {
        return None;
    }
    let id = s(m, "id")?;
    let kind = match m["media_type"].as_str() {
        Some("VIDEO") => "video",
        Some("TEXT_POST") => "text",
        Some("IMAGE") => "image",
        Some("CAROUSEL_ALBUM") => "carousel",
        Some("REPOST_FACADE") => "repost",
        _ => "post",
    };
    Some(Post {
        url: s(m, "permalink"),
        published_at: m["timestamp"].as_str().and_then(crate::time::rfc3339),
        caption: s(m, "text"),
        kind: Some(kind.into()),
        ..Post::new(Platform::Threads.name(), id)
    })
}

/// A post's insights into the post.
pub fn add_insights(p: &mut Post, insights: &Value) {
    use crate::instagram::metric;
    let c = &mut p.counts;
    c.views = metric(insights, "views").or(c.views);
    c.likes = metric(insights, "likes").or(c.likes);
    c.comments = metric(insights, "replies").or(c.comments);
    let reposts = metric(insights, "reposts");
    let shares = metric(insights, "shares");
    c.shares = match (reposts, shares) {
        (None, None) => c.shares,
        (r, s) => Some(r.unwrap_or(0) + s.unwrap_or(0)),
    };
}

/// A post's conversation (every reply under it, at any depth) as threads:
/// each direct reply to the post, with the replies below it flattened under
/// it in time order. `ours` is our username.
pub fn threads_of(post_id: &str, conversation: &[Value], ours: Option<&str>) -> Vec<Comment> {
    let replies: Vec<(Comment, Option<String>)> = conversation
        .iter()
        .filter_map(|r| {
            let c = one(r, post_id, ours)?;
            let parent = r["replied_to"]["id"].as_str().map(str::to_string);
            Some((c, parent))
        })
        .collect();
    let parent_of = |id: &str| {
        replies
            .iter()
            .find(|(c, _)| c.comment_id == id)
            .and_then(|(_, p)| p.clone())
    };
    // The direct reply to the post that `id` sits under.
    let root_of = |id: &str| -> Option<String> {
        let mut cur = id.to_string();
        for _ in 0..64 {
            match parent_of(&cur) {
                Some(p) if p == post_id => return Some(cur),
                Some(p) => cur = p,
                None => return None,
            }
        }
        None
    };
    let mut tops: Vec<Comment> = replies
        .iter()
        .filter(|(_, p)| p.as_deref() == Some(post_id))
        .map(|(c, _)| Comment {
            replies: Vec::new(),
            ..c.clone()
        })
        .collect();
    for (c, p) in &replies {
        if p.as_deref() == Some(post_id) {
            continue;
        }
        if let Some(root) = root_of(&c.comment_id) {
            if let Some(t) = tops.iter_mut().find(|t| t.comment_id == root) {
                t.replies.push(c.clone());
            }
        }
    }
    for t in &mut tops {
        t.replies.sort_by(|a, b| a.created_at.cmp(&b.created_at));
    }
    tops.sort_by(|a, b| a.created_at.cmp(&b.created_at));
    tops
}

fn one(r: &Value, post_id: &str, ours: Option<&str>) -> Option<Comment> {
    let author = s(r, "username")?;
    let yours = r["is_reply_owned_by_me"].as_bool().unwrap_or(false) || Some(author.as_str()) == ours;
    let mut comment = Comment {
        created_at: r["timestamp"].as_str().and_then(crate::time::rfc3339),
        yours,
        url: s(r, "permalink"),
        ..Comment::new(
            Platform::Threads.name(),
            post_id,
            s(r, "id")?,
            author,
            s(r, "text").unwrap_or_default(),
        )
    };
    set_hidden(
        &mut comment,
        matches!(r["hide_status"].as_str(), Some("HIDDEN") | Some("COVERED")),
    );
    Some(comment)
}

fn s(v: &Value, k: &str) -> Option<String> {
    v[k].as_str().filter(|t| !t.is_empty()).map(str::to_string)
}
