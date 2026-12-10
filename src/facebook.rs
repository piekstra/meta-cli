//! A Facebook Page: its posts with their counts, and the comments under them,
//! read through graph.facebook.com with the Page's token. Its answers become
//! the shared DTOs here.

use serde_json::Value;

use crate::dto::{set_hidden, Comment, Post, PostCounts};
use crate::platform::Platform;

/// The post fields `posts list` reads: the counts come as summaries.
pub const POST_FIELDS: &str = "id,message,created_time,permalink_url,status_type,is_published,scheduled_publish_time,\
attachments{media_type,target{id}},shares,\
reactions.summary(total_count).limit(0),comments.summary(total_count).limit(0)";

/// The fields a video (a Reel `posts create` made) is read with.
pub const VIDEO_FIELDS: &str = "id,description,created_time,permalink_url,published,scheduled_publish_time,\
likes.summary(total_count).limit(0),comments.summary(total_count).limit(0)";

/// The comment fields `comments list` reads, a reply's included.
pub const COMMENT_FIELDS: &str = "id,message,created_time,from{id,name},like_count,is_hidden,permalink_url,\
comments{id,message,created_time,from{id,name},like_count,is_hidden,permalink_url}";

/// A Page post as a post.
pub fn post(m: &Value) -> Option<Post> {
    let id = s(m, "id")?;
    let attachment = &m["attachments"]["data"][0];
    let kind = match (attachment["media_type"].as_str(), m["status_type"].as_str()) {
        (Some("video"), _) if m["permalink_url"].as_str().is_some_and(|u| u.contains("/reel/")) => "reel",
        (Some("video"), _) | (_, Some("added_video")) => "video",
        (Some("photo"), _) => "image",
        (Some("album"), _) => "carousel",
        _ => "text",
    };
    let unpublished = m["is_published"].as_bool() == Some(false);
    let scheduled_at = m["scheduled_publish_time"].as_u64().map(crate::time::from_unix);
    Some(Post {
        url: s(m, "permalink_url"),
        published_at: if unpublished {
            None
        } else {
            m["created_time"].as_str().and_then(crate::time::rfc3339)
        },
        scheduled_at: scheduled_at.clone().filter(|_| unpublished),
        visibility: (unpublished && scheduled_at.is_none()).then(|| "draft".to_string()),
        caption: s(m, "message"),
        kind: Some(kind.into()),
        counts: PostCounts {
            likes: m["reactions"]["summary"]["total_count"].as_u64(),
            comments: m["comments"]["summary"]["total_count"].as_u64(),
            // Facebook leaves `shares` out of a post nobody has shared.
            shares: Some(m["shares"]["count"].as_u64().unwrap_or(0)),
            ..PostCounts::default()
        },
        ..Post::new(Platform::Facebook.name(), id)
    })
}

/// A video object as a post.
pub fn video_post(m: &Value) -> Option<Post> {
    let id = s(m, "id")?;
    let url = s(m, "permalink_url").map(|u| {
        if u.starts_with('/') {
            format!("https://www.facebook.com{u}")
        } else {
            u
        }
    });
    let reel = url.as_deref().is_some_and(|u| u.contains("/reel"));
    let unpublished = m["published"].as_bool() == Some(false);
    let scheduled_at = m["scheduled_publish_time"].as_u64().map(crate::time::from_unix);
    Some(Post {
        url,
        published_at: if unpublished {
            None
        } else {
            m["created_time"].as_str().and_then(crate::time::rfc3339)
        },
        scheduled_at: scheduled_at.clone().filter(|_| unpublished),
        visibility: (unpublished && scheduled_at.is_none()).then(|| "draft".to_string()),
        caption: s(m, "description"),
        kind: Some(if reel { "reel" } else { "video" }.into()),
        counts: PostCounts {
            likes: m["likes"]["summary"]["total_count"].as_u64(),
            comments: m["comments"]["summary"]["total_count"].as_u64(),
            ..PostCounts::default()
        },
        ..Post::new(Platform::Facebook.name(), id)
    })
}

/// The video behind a post, whose insights hold its views.
pub fn video_id(m: &Value) -> Option<String> {
    let a = &m["attachments"]["data"][0];
    (a["media_type"].as_str() == Some("video"))
        .then(|| a["target"]["id"].as_str().map(str::to_string))
        .flatten()
}

/// A video's views from its insights: a Reel's plays, or a video's views.
pub fn views(insights: &Value) -> Option<u64> {
    ["blue_reels_play_count", "fb_reels_total_plays", "total_video_views"]
        .iter()
        .find_map(|name| crate::instagram::metric(insights, name))
}

/// A comment on `post_id` and its replies. `page_id` is ours.
pub fn comment(c: &Value, post_id: &str, page_id: &str) -> Option<Comment> {
    let mut top = one(c, post_id, page_id)?;
    let mut replies: Vec<Comment> = c["comments"]["data"]
        .as_array()
        .map(|rs| rs.iter().filter_map(|r| one(r, post_id, page_id)).collect())
        .unwrap_or_default();
    replies.sort_by(|a, b| a.created_at.cmp(&b.created_at));
    top.replies_cut = c["comments"]["paging"]["next"].is_string();
    top.replies = replies;
    Some(top)
}

fn one(c: &Value, post_id: &str, page_id: &str) -> Option<Comment> {
    // `from` is left out for a person who has not allowed the app to show
    // them; they are someone else, never the Page.
    let author_id = c["from"]["id"].as_str().map(str::to_string);
    let author = c["from"]["name"].as_str().unwrap_or("someone").to_string();
    let mut comment = Comment {
        yours: author_id.as_deref() == Some(page_id),
        author_id,
        created_at: c["created_time"].as_str().and_then(crate::time::rfc3339),
        likes: c["like_count"].as_u64(),
        url: s(c, "permalink_url"),
        ..Comment::new(
            Platform::Facebook.name(),
            post_id,
            s(c, "id")?,
            author,
            s(c, "message").unwrap_or_default(),
        )
    };
    set_hidden(&mut comment, c["is_hidden"].as_bool().unwrap_or(false));
    Some(comment)
}

fn s(v: &Value, k: &str) -> Option<String> {
    v[k].as_str().filter(|t| !t.is_empty()).map(str::to_string)
}
