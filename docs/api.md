# Meta's APIs as meta uses them

Read December 2026, from Meta's developer documentation, before any real
sign-in. What has been seen in a live answer since says so where it stands.
The points marked **unverified** are where the documentation is thin or
contradicts itself. Check each on the first real sign-in and post, and
correct this file and the fixtures with what Meta actually answers.

| Surface | Host | Sign-in | Used for |
|---|---|---|---|
| Graph API v27.0 | `graph.facebook.com` | Facebook Login (for Business), the Page's token | Page posts and Reels, Instagram Reels, both platforms' comments and counts |
| Graph video host | `graph-video.facebook.com` | the Page's token | Page videos (`/{page}/videos`) |
| Upload host | `rupload.facebook.com` | `Authorization: OAuth <token>` | Instagram and Facebook Reel video bytes |
| Threads API v1.0 | `graph.threads.com` | Threads' own OAuth, its own app id and secret | Threads posts, replies and counts |
| R2's S3 API | `<account_id>.r2.cloudflarestorage.com` | SigV4 with the bucket's R2 API token | putting each Threads video in the owner's bucket; a signed link is where Threads fetches it |
| The bucket's public address, if it has one | `pub-<hash>.r2.dev` or a custom domain | none | where Threads fetches the video instead |

The Graph API version is `v27.0` (`meta config set graph_version` changes
it); Meta supports a version for about two years.

## Answers and errors

- Lists are `{"data": [...], "paging": {"cursors": {"after"}, "next"}}`.
  meta reads the next page with `after` on its own path and never follows
  `paging.next`, which carries the token in its query.
- Errors are `{"error": {"message", "type", "code", "error_subcode",
  "fbtrace_id"}}`. **An error can arrive inside HTTP 200**; `src/graph.rs`
  checks every body.

| Code | Meaning | Exit |
|---|---|---|
| 190, 102 | token expired or revoked | 3, `auth login` |
| 10, 200–299 | a permission missing | 3, the permission named |
| any with subcode 5258005 or a block's words; 190 with subcode 459 or 464 | API access blocked until the account's owner confirms something | 3, reason `access_blocked` |
| 4, 17, 32, 613, 80001–80014 | a rate limit (app, user, Page, custom, business use case) | 5, after honoring `Retry-After` up to a limit |
| 100 with subcode 33 | no such object, or no access to it | 4 |
| 100, 368, 9004, 9007, 2207001–2207999 | a write refused: a bad parameter, a blocked action, a media fetch, an Instagram publishing rule | 5 |

Meta can block API access to an account all at once, on all three platforms,
until its owner confirms something on Facebook. Every call then answers
HTTP 400 with code 200, the code a missing permission has: "API access
blocked." with subcode 5258005 on Instagram and Threads, and "Cannot call API
for app … on behalf of user …" on Facebook. Meta's error guide lists neither.
`graph::says_blocked` tells a block by the subcode or the words. Code 190
with subcode 459 (the user is checkpointed) or 464 (the user is
unconfirmed), for which the guide says to log in at facebook.com "to correct
an issue", counts as one too. A new sign-in lifts none of them, so the error
never asks for one, and a block ends the command: nothing retries it, and a
read of several platforms or posts makes no further call.

An answer of HTTP 500, 502, 503 or 504 is tried up to three times in all,
and a 429 or a rate-limit code only when Meta marks it `is_transient` or
sends `Retry-After`.

## Facebook Login

- Dialog: `https://www.facebook.com/v27.0/dialog/oauth` with `client_id`,
  `redirect_uri`, `state`, `response_type=code`, and `scope`
  comma-separated, or `config_id` for Facebook Login for Business
  (`meta --profile <NAME> config set config_id`).
- PKCE: cli-common's flow always sends `code_challenge` (S256). Facebook
  Login documents PKCE for its own SDKs; **unverified** that the manual
  flow accepts and checks it. The app secret goes with every exchange
  either way.
- Code exchange: `POST https://graph.facebook.com/v27.0/oauth/access_token`
  with `client_id`, `client_secret`, `redirect_uri`, `code`,
  `code_verifier`. The documentation shows a GET with the secret in the
  query; meta POSTs a form so no secret is in an address. **Unverified**
  that the endpoint takes POST.
- Long-lived user token: `fb_exchange_token` on the same endpoint (also
  POSTed), about 60 days.
- `GET /me/accounts?fields=id,name,access_token,tasks,instagram_business_account{id,username}`:
  each Page's token, which has **no expiry of its own** when it comes from a
  long-lived user token, and the Instagram professional account linked to
  the Page. `auth login --page` picks one by id or name.
- `GET /me/permissions`: what was granted; `auth login` names what is
  missing.
- Redirect URIs are matched exactly, and Meta takes plain `http` only for
  `localhost` in development mode. meta registers
  `https://piekstra.github.io/meta-cli/callback`, which forwards to
  `http://127.0.0.1:53683/callback` (`docs/callback.html`).
- Token endpoint errors come in three shapes: the Graph error object,
  Threads' flat `{error_message, error_type, code}`, and OAuth's
  `{error, error_description}`. `token_answer` in `src/commands/auth.rs`
  reads all three.

## Threads sign-in

- Authorize: `https://threads.com/oauth/authorize` with `client_id` (the
  **Threads** app id, which differs from the Meta app's), `redirect_uri`,
  `scope` comma-separated, `response_type=code`, `state`.
- **Threads takes no `localhost` redirect at all**, so the https
  forwarding page is required, not a convenience.
- Code exchange: `POST https://graph.threads.com/oauth/access_token`,
  form-encoded. The answer's `user_id` is a JSON **number**; meta reads it as
  a number or a string.
- Long-lived: `GET /access_token?grant_type=th_exchange_token&client_secret=…&access_token=…`
  (60 days). Renewal: `GET /refresh_access_token?grant_type=th_refresh_token&access_token=…`,
  only once the token is a day old. Both are GETs with the secret or token
  in the query, as Meta defines them; meta sends them only to
  graph.threads.com over https.
- An app in development mode reaches only Threads profiles invited as
  Threads Testers, which must accept the invite in the Threads app.

## Instagram Reels

1. `POST /{ig-user}/media` with `media_type=REELS`, `caption`,
   `share_to_feed`, optionally `cover_url` and `thumb_offset`, and either
   `upload_type=resumable` or `video_url`. Answers `{id}`, the container,
   and with `resumable` a `uri`.
2. The bytes: `POST https://rupload.facebook.com/ig-api-upload/v27.0/{container}`
   with headers `Authorization: OAuth <token>`, `offset: 0` and
   `file_size: <bytes>`, the file as the body. Answers `{"success": true}`
   or `{"debug_info": {"type", "message"}}`. meta builds this address
   itself and **never sends the token to the `uri` in the answer**.
3. Poll `GET /{container}?fields=status_code,status` every 10 seconds until
   `FINISHED`; `ERROR` and `EXPIRED` end it (exit 5 with `status`). A
   container expires after 24 hours.
4. `POST /{ig-user}/media_publish` with `creation_id`. The answer is the
   media id. **An answer can carry `config_issue`** instead; meta reports
   it as a warning.
5. Read the post back (`GET /{media}` with the list's fields) for its
   `permalink` and time; a failed read leaves `verified: false`.

Limits: 3 s to 15 min, at most 1920 px wide, 23–60 fps, H.264 or HEVC, AAC,
**the moov atom first** (`ffmpeg -movflags +faststart`), 300 MB. Caption
2,200 characters, 30 hashtags, 20 @-mentions. Publishing: 50 posts per 24
hours in one page of the documentation and 100 in another,
`GET /{ig-user}/content_publishing_limit` says which. **No scheduling** in
the API.

Insights: `GET /{media}/insights?metric=views,shares,saved` (`views`
replaced `plays` and `ig_reels_aggregated_all_plays_count` in 2025). Values
are under `values[0].value` or `total_value.value`; meta reads both. Likes
and comments are the media's `like_count` and `comments_count`.

Comments: `GET /{media}/comments?fields=id,text,timestamp,username,like_count,hidden,from{id,username},replies{…}`.
Replies are one level deep. A reply: `POST /{comment}/replies` with
`message`; it must go to a top-level comment, so meta answers a reply under
its top comment with `@author ` in front.

## Facebook Page Reels

1. `POST /{page}/video_reels` with `upload_phase=start`. Answers
   `{video_id, upload_url}`.
2. `POST https://rupload.facebook.com/video-upload/v27.0/{video_id}` with
   `Authorization: OAuth <page token>`, `offset: 0`, `file_size`, the bytes;
   or with a `file_url: <https address>` header and no body.
   **Unverified**: the documentation's upload address carries a version
   that differs between pages; meta uses its configured version.
3. `POST /{page}/video_reels` with `upload_phase=finish`, `video_id`,
   `description`, and `video_state=PUBLISHED`, or `video_state=SCHEDULED`
   with `scheduled_publish_time` (Unix seconds, 10 minutes to 29 days
   ahead). Answers `{"success": true}`.
4. Poll `GET /{video}?fields=status` until `status.video_status` is
   `ready` and the publishing phase `complete`. **Unverified**: pages
   spell it `complete` and `completed`; meta takes both.

Limits: 9:16, 3 to 90 seconds, at least 540×960, 30 Reels per Page per 24
hours. The Reel's address is `permalink_url`; when the read-back has none,
meta uses `https://www.facebook.com/reel/{video_id}/`.

## Facebook Page videos

`POST https://graph-video.facebook.com/v27.0/{page}/videos` with
`description`, `published=true` (or `published=false` with
`scheduled_publish_time` up to 6 months ahead), and `file_url`, or the
handle of a resumable upload session as `fbuploader_video_file_chunk`:

1. `POST /{app_id}/uploads` with `file_name`, `file_length`, `file_type`,
   **with the user token** (the session belongs to the app and the user, not
   the Page). Answers `{id: "upload:…"}`.
2. `POST /upload:…` with `Authorization: OAuth <user token>`,
   `file_offset: 0` and the bytes. Answers `{h}`, the handle.

**Unverified**: that `/videos` takes the handle in
`fbuploader_video_file_chunk`; the documentation shows it for Reels on
Pages and for ads, and shows `file_url` for Page videos.

`meta` chooses a Reel for a 9:16 video of 3 to 90 seconds and a Page video
otherwise; `--facebook-as` overrides.

## Facebook reads

- `GET /{page}/posts?fields=…,reactions.summary(total_count).limit(0),comments.summary(total_count).limit(0),shares,attachments{media_type,target{id}}`.
  `shares` is **absent at zero**. A Reel's post has an attachment whose
  `target.id` is the video.
- Views: `GET /{video}/video_insights`, the first of
  `blue_reels_play_count`, `fb_reels_total_plays` and `total_video_views`
  that the answer holds. **Unverified** which names a Page Reel answers.
- A post id is `{page}_{post}`; a video id has no `_`, so `posts get`
  reads an id without one as a video.
- Comments: `GET /{post}/comments?filter=toplevel&fields=…,comments{…}`.
  `from` is **absent** for a commenter who has not granted the app access
  (most of them, in development mode); meta shows them as `someone`.
- A reply: `POST /{comment}/comments` with `message`.

- A video's `scheduled_publish_time` is **text**
  (`2027-01-06T18:00:00+0000`), as is its `status.publishing_phase.publish_time`;
  a Page post's is documented as Unix seconds. meta reads both.

## Facebook rescheduling

- `POST /{id}` with `scheduled_publish_time` (Unix seconds) and the Page's
  token. **Undocumented for a scheduled Reel or video, and unverified**: the
  Page videos reference says to update a video at the Video endpoint, whose
  own reference documents no update. The posts guide documents the same
  request on a Page post, only for what its example changes (`message`), and
  only for a post the same app made.
- So `posts reschedule` reads the post after it: the new time shows, or it
  is exit 5 with the time the post has. If Facebook said it moved it and that
  read fails, it is exit 0 with `verified: false` and a `warning`; if the
  move failed and the read fails too, it is exit 5, not knowing whether the
  post moved.
- The window is the one for a new post (the documentation gives none for a
  change): from 10 minutes, to 29 days for a Reel, 30 days for a post and 6
  months for a Page video.

## Facebook deletion

- `DELETE /{id}` with the Page's token, for a video (a Reel included) or a
  Page post. The Page post reference documents it, answering
  `{"success": true}`; the Video reference and the Reels guide do not mention
  deletion. Seen live: Facebook deletes a scheduled Reel so, and a read right
  after no longer finds it.
- `posts delete` reads the object before and after. After, code 100 with
  subcode 33 means gone: the same token read it a moment before. A DELETE
  that failed is read too, since a try whose answer was lost may have
  deleted it.
- An object counts as unpublished only when it says `published: false`
  (`is_published` on a post) and is either scheduled for more than two
  minutes ahead, or a draft: no scheduled time, and a publishing phase that
  is neither `scheduled` nor `published`. Anything else needs `--published`.
- A DELETE Meta does not support may answer code 100 with subcode 33 too
  (**unverified**), so a failed DELETE is never exit 4: the read decides.
- The Page's token deletes comments and other objects by the same request,
  so meta wants a post id that starts with the Page's, or a video whose
  `from` is the Page.

## Threads

- Video post: `POST /{user}/threads` with `media_type=VIDEO`,
  **`video_url` (no upload: Threads fetches it)**, `text`, and optionally
  `topic_tag` (no `.` or `&`). Poll `GET /{container}?fields=status,error_message`
  until `FINISHED`; `ERROR` carries reasons such as
  `FAILED_DOWNLOADING_VIDEO`. Then `POST /{user}/threads_publish` with
  `creation_id`, and read back `permalink`.
- Text is at most 500, **counted in UTF-8 bytes** for emoji; meta counts
  bytes. Video up to 5 minutes. 250 posts and 1,000 replies per 24 hours.
  **No scheduling.**
- Posts: `GET /me/threads?fields=id,media_product_type,media_type,permalink,username,text,timestamp,shortcode,is_quote_post`.
  Our replies in other people's conversations are listed too; meta drops
  them.
- Insights: `GET /{post}/insights?metric=views,likes,replies,reposts,quotes,shares`.
  Profile: `GET /me/threads_insights?metric=followers_count`.
- Replies: `GET /{post}/conversation?reverse=false&fields=…`, the whole
  tree flat, each with `replied_to` and `is_reply_owned_by_me`; meta
  rebuilds the threads from `replied_to`.
- A reply: a `TEXT` container with `reply_to_id`, then `threads_publish`.

## Cloudflare R2, for Threads videos

Read December 2026 from Cloudflare's R2 documentation. The points marked
**unverified** are to check on the first real post.

The bucket is private and Threads gets a signed link. R2 has no spending
limit (Cloudflare's Spend Management covers Workers and Durable Objects), a
public address bills every read past 10 million a month to the owner, and
"requests that fail during authentication or authorization are not charged".

- Endpoint: `https://<account_id>.r2.cloudflarestorage.com`, path-style
  (`/<bucket>/<key>`). A bucket in the EU or FedRAMP jurisdiction has its
  own endpoint (`<account_id>.eu.…`, `<account_id>.fedramp.…`), which meta
  does not use; such a bucket answers 404 `NoSuchBucket`.
- Signing: AWS Signature Version 4, region `auto` (R2 also takes
  `us-east-1` and an empty region as aliases of it), service `s3`,
  `x-amz-content-sha256` the payload's SHA-256 (`e3b0…b855` for an empty
  one), `x-amz-date` in `YYYYMMDDTHHMMSSZ`. meta signs `host`, the
  `x-amz-*` headers and `Content-Type`, not `User-Agent`. `src/sigv4.rs` is
  tested against the four examples in AWS's S3 API Reference, "Signature
  Calculations for the Authorization Header: Transferring Payload in a
  Single Chunk", signature for signature. That page now redirects to the
  reference's welcome page; the Wayback Machine holds it.
- `HEAD /<bucket>/<key>`: 200 with `Content-Length`, `ETag` and
  `Last-Modified`, or 404. A HEAD answer has no body, so a 403 there says
  nothing more than 403.
- `PUT /<bucket>/<key>` with the file as the body and `Content-Type`
  (`video/mp4`): 200 with `ETag`. For a single-part upload the ETag is the
  body's MD5 in quotes, as on S3 (**unverified** on R2); meta compares it
  with the file's, and reuses an object only when its ETag is that MD5. A
  multipart upload's ETag (`<hex>-<parts>`) says nothing of the content, so
  such an object is sent again. R2 takes a single PUT of up to 5 GB; meta
  sends at most 100 MB, since R2 bills what is stored past 10 GB.
- A signed link (S3's presigned URL): the object's address on the S3
  endpoint with SigV4 in its query, `X-Amz-Algorithm`, `X-Amz-Credential`,
  `X-Amz-Date`, `X-Amz-Expires` (R2 takes 1 to 604800 seconds; meta's is
  3600), `X-Amz-SignedHeaders=host` and `X-Amz-Signature`, over the payload
  hash `UNSIGNED-PAYLOAD`. `src/sigv4.rs` is tested against AWS's example in
  "Authenticating Requests: Using Query Parameters". It does not work on a
  custom domain. It is signed for GET alone: a HEAD on it, or any change to
  the address, is 403 `SignatureDoesNotMatch`. So meta checks it with
  `Range: bytes=0-0` before giving it to Threads, and wants 206 (or 200) with
  the file's size. `hosting status --check` does the same to a video the
  bucket holds; in an empty bucket it asks for one that does not exist, where
  404 says R2 took the signature. The link is made after the upload, so its
  hour starts then. Whoever holds it can read the video, so meta never
  prints it, and takes it out of any error that quotes it.
- Threads fetches from a signed link, though its documentation says only
  that the video must be on a public server: a container made from one
  reached `FINISHED` in December 2026. `posts create --platform threads
  --hold` tests it without posting: it makes the container, waits for
  `FINISHED` and stops, and a container never published expires in 24 hours.
  `FAILED_DOWNLOADING_VIDEO` there means Threads did not fetch it.
- `GET /<bucket>?list-type=2&max-keys=1&prefix=threads%2F`
  (ListObjectsV2): `hosting status --check` lists one key to prove the token
  reads the bucket. An Object Read & Write token may list, read and write
  objects in the buckets it names, and nothing else. A `Key` without a
  `Size` is exit 5.
- `GET /<bucket>?lifecycle=` (GetBucketLifecycleConfiguration):
  `hosting status --check` reads the rules and reports the fewest
  `Expiration` `Days` of an enabled rule that covers every key under
  `threads/`: its prefix is empty or a leading part of `threads/`, and it
  filters on no tag or object size. A rule on a longer prefix
  (`threads/2027/`) or with such a filter may leave a video, so it does not
  count. 404 `NoSuchLifecycleConfiguration` means none. R2 gives a new
  bucket a rule that only aborts unfinished multipart uploads, which deletes
  nothing. An Object Read & Write token may not read the rules, which are
  bucket settings (seen December 2026): meta takes any refusal as "could not
  read" and warns, so `--check` still passes.
- Errors are XML, `<Error><Code>…</Code><Message>…</Message></Error>`:
  `SignatureDoesNotMatch`, `InvalidAccessKeyId` and `AccessDenied` with 403
  (exit 3, `hosting set-r2` again); `RequestTimeTooSkewed` with 403 when the
  clock is more than 15 minutes off (exit 5); `NoSuchBucket` with 404
  (exit 5). meta retries a 429, 500, 502, 503 or 504 up to three tries in
  all.
- The public address, where `--public-url` is set: the bucket's Public
  Development URL
  (`https://pub-<hash>.r2.dev`, Settings > Public Development URL) or a
  custom domain (Settings > Custom Domains). An object `k` is at
  `<address>/k`. **r2.dev is rate-limited** and Cloudflare calls it a
  development address; Cloudflare's cache works on a custom domain only.
  With public access off, the address no longer serves the bucket
  (**unverified**: the status; meta treats 401 and 403 as off). meta reads
  the object's address with a HEAD (a one-byte ranged GET if the host
  refuses HEAD with 405 or 501) and wants 200 or 206 with the file's size,
  trying a 404, 429 or 5xx three times in all. Anything else is exit 5,
  reason `not_public`, before Threads is asked.
- Lifecycle: a rule (Settings > Object Lifecycle Rules) deletes objects
  some days after upload; Cloudflare removes an expired object "typically
  within 24 hours" of its expiry. **Unverified**: that a PUT over an
  object starts its age again. meta reuses an object only when it is under
  12 hours old by its `Last-Modified`, and sends the file again otherwise.
- Threads fetches the video only while its container is processing, so the
  object needs to live only until `posts create` returns. meta never
  deletes it.

## The sign-in redirect page

`docs/callback.html`, served by GitHub Pages from this repository's `docs/`
on `main`. It runs one inline script, allowed by its hash in the page's
Content Security Policy, that calls
`location.replace("http://127.0.0.1:53683/callback" + location.search)`
when the query has `code` or `error`. A change to the script changes its
hash: recompute it (`openssl dgst -sha256 -binary | base64` over the exact
text between the tags) or the browser refuses to run it.
`tests/cli_surface.rs` checks that the page forwards to the default port.
