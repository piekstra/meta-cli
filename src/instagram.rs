//! Instagram (API with Facebook Login): an Instagram professional account
//! linked to the Page, read and written through graph.facebook.com with the
//! Page's token. Its answers become the shared DTOs here.

use serde_json::Value;

use crate::dto::{set_hidden, Comment, Post, PostCounts};
use crate::platform::Platform;

/// The media fields `posts list` reads.
pub const MEDIA_FIELDS: &str = "id,caption,media_type,media_product_type,permalink,timestamp,like_count,comments_count";

/// The insights a Reel reports (`views` replaced `plays` in 2025).
pub const REEL_METRICS: &str = "views,shares,saved";

/// The comment fields `comments list` reads, a reply's included.
pub const COMMENT_FIELDS: &str = "id,text,timestamp,username,like_count,hidden,from{id,username},\
replies{id,text,timestamp,username,like_count,hidden,from{id,username}}";

/// A media object as a post.
pub fn post(m: &Value) -> Option<Post> {
    let id = s(m, "id")?;
    let kind = match (m["media_product_type"].as_str(), m["media_type"].as_str()) {
        (Some("REELS"), _) => "reel",
        (_, Some("VIDEO")) => "video",
        (_, Some("CAROUSEL_ALBUM")) => "carousel",
        (_, Some("IMAGE")) => "image",
        _ => "post",
    };
    Some(Post {
        url: s(m, "permalink"),
        published_at: m["timestamp"].as_str().and_then(crate::time::rfc3339),
        caption: s(m, "caption"),
        kind: Some(kind.into()),
        counts: PostCounts {
            likes: m["like_count"].as_u64(),
            comments: m["comments_count"].as_u64(),
            ..PostCounts::default()
        },
        ..Post::new(Platform::Instagram.name(), id)
    })
}

/// A media object's insights into the post: `views`, `shares` and `saved`.
pub fn add_insights(p: &mut Post, insights: &Value) {
    let c = &mut p.counts;
    c.views = metric(insights, "views").or(c.views);
    c.shares = metric(insights, "shares").or(c.shares);
    c.saves = metric(insights, "saved").or(c.saves);
}

/// One metric's lifetime value from an insights answer, which Meta writes
/// either as `values[0].value` or as `total_value.value`.
pub fn metric(insights: &Value, name: &str) -> Option<u64> {
    insights["data"]
        .as_array()?
        .iter()
        .find(|m| m["name"] == name)
        .and_then(|m| {
            m["values"][0]["value"]
                .as_u64()
                .or_else(|| m["total_value"]["value"].as_u64())
        })
}

/// A comment on `post_id` and its replies. `ours` is the account's own id
/// and username.
pub fn comment(c: &Value, post_id: &str, ours: (&str, Option<&str>)) -> Option<Comment> {
    let mut top = one(c, post_id, ours)?;
    let mut replies: Vec<Comment> = c["replies"]["data"]
        .as_array()
        .map(|rs| rs.iter().filter_map(|r| one(r, post_id, ours)).collect())
        .unwrap_or_default();
    replies.sort_by(|a, b| a.created_at.cmp(&b.created_at));
    top.replies_cut = c["replies"]["paging"]["next"].is_string();
    top.replies = replies;
    Some(top)
}

fn one(c: &Value, post_id: &str, (id, username): (&str, Option<&str>)) -> Option<Comment> {
    let author = s(c, "username").or_else(|| c["from"]["username"].as_str().map(str::to_string))?;
    let author_id = c["from"]["id"].as_str().map(str::to_string);
    let yours = author_id.as_deref() == Some(id) || Some(author.as_str()) == username;
    let mut comment = Comment {
        author_id,
        created_at: c["timestamp"].as_str().and_then(crate::time::rfc3339),
        likes: c["like_count"].as_u64(),
        yours,
        ..Comment::new(
            Platform::Instagram.name(),
            post_id,
            s(c, "id")?,
            author,
            s(c, "text").unwrap_or_default(),
        )
    };
    set_hidden(&mut comment, c["hidden"].as_bool().unwrap_or(false));
    Some(comment)
}

fn s(v: &Value, k: &str) -> Option<String> {
    v[k].as_str().filter(|t| !t.is_empty()).map(str::to_string)
}
