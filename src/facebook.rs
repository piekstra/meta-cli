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

/// What `posts delete` reads of a video besides: whose it is, and its
/// publishing phase.
pub const VIDEO_DELETE_FIELDS: &str = "from{id},status";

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
    let scheduled_at = crate::time::either(&m["scheduled_publish_time"]).map(|t| t.to_string());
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
    let scheduled_at = crate::time::either(&m["scheduled_publish_time"]).map(|t| t.to_string());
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

/// Where a post or a video stands, as `posts delete` decides by it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stage {
    Scheduled,
    Draft,
    /// Out, going out (its time has come), or not said: anything that is not
    /// plainly still unpublished.
    Published,
}

impl Stage {
    pub fn name(self) -> &'static str {
        match self {
            Stage::Scheduled => "scheduled",
            Stage::Draft => "draft",
            Stage::Published => "published",
        }
    }
}

/// A post's (`is_published`) or a video's (`published`) stage at `now`, in
/// Unix seconds.
pub fn stage(m: &Value, now: i64) -> Stage {
    let flag = m["published"].as_bool().or(m["is_published"].as_bool());
    let phase = m["status"]["publishing_phase"]["publish_status"].as_str();
    if flag != Some(false) || phase == Some("published") {
        return Stage::Published;
    }
    let at = &m["scheduled_publish_time"];
    match crate::time::either(at) {
        Some(t) if t.as_second() > now => Stage::Scheduled,
        Some(_) => Stage::Published,
        // Scheduled, for a time that does not read.
        None if !at.is_null() || phase == Some("scheduled") => Stage::Published,
        None => Stage::Draft,
    }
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

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn only_a_post_plainly_unpublished_is_not_published() {
        const NOW: i64 = 1_800_000_000;
        let phase = |p: &str| json!({"publishing_phase": {"publish_status": p}});
        for (m, want) in [
            (
                json!({"published": false, "scheduled_publish_time": "2027-01-15T08:00:01+0000", "status": phase("scheduled")}),
                Stage::Scheduled,
            ),
            (
                json!({"is_published": false, "scheduled_publish_time": NOW + 1}),
                Stage::Scheduled,
            ),
            (json!({"published": false, "status": phase("draft")}), Stage::Draft),
            (json!({"is_published": false}), Stage::Draft),
            // Its time has come: Facebook is publishing it.
            (
                json!({"published": false, "scheduled_publish_time": NOW}),
                Stage::Published,
            ),
            (
                json!({"published": false, "scheduled_publish_time": NOW + 60, "status": phase("published")}),
                Stage::Published,
            ),
            (
                json!({"published": false, "scheduled_publish_time": "soon"}),
                Stage::Published,
            ),
            (
                json!({"published": false, "status": phase("scheduled")}),
                Stage::Published,
            ),
            (json!({"published": true}), Stage::Published),
            (json!({"is_published": true}), Stage::Published),
            (json!({"id": "1"}), Stage::Published),
        ] {
            assert_eq!(stage(&m, NOW), want, "{m}");
        }
    }
}
