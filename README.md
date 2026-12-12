# meta-cli

`meta` posts videos to an Instagram professional account, a Facebook Page and
Threads through Meta's official APIs, lists the posts with their views, likes,
comments and shares, and answers the comments on them. It is a member of the
piekstra family of command-line tools: every command answers `--json`, every
write has `--dry-run` and asks first unless `--force`, and secrets live only in
the macOS Keychain.

Unofficial; not affiliated with or endorsed by Meta Platforms, Inc.

It posts only through Meta's APIs, only to accounts its owner holds, and does
nothing automatic on anyone else's posts: no follows, likes or comments.
Replying to a comment on one of our own posts is the one thing it writes
outside its own posts.

## Install

```sh
make install          # cargo install --locked, then signs the binary (macOS)
meta --version
```

`meta self-update` installs the latest release once there is one.

## Profiles

Every command that touches an account takes `--profile <NAME>`. A profile is
one account: a Facebook Page with its Instagram account, a Threads profile,
the apps they sign in through and the R2 bucket for Threads videos. There is
no default profile, no environment variable and no config value that picks
one, and a lone profile is never picked: without `--profile` such a command
exits 2 and lists the profiles there are.

```sh
meta profiles list                  # the names; needs no --profile
meta profiles add work              # then set the apps and sign in as below
meta profiles rename work studio    # moves its sign-ins and settings
meta profiles remove studio         # with its sign-ins; asks first (--force)
meta --profile work posts list
```

`--help`, `--version`, `info`, `profiles`, `completions`, `self-update` and
`config path` need no profile. `auth key` needs one, though every profile
shares the vault's key: it reads a credential. `registration` and `config show` take one
optionally (with it they show that profile's settings), as do `config set`
and `config unset` for this machine's keys (`graph_version`, `redirect_page`,
`port`). The Page or account a command reads within a profile stays a flag:
`--platform`, and `page` in the profile's settings.

A profile's secrets are vault entries under its name (`<profile>/…`), all
under the vault's one Keychain item, so adding a profile asks the Keychain
for nothing new.

### Upgrading from meta 0.1

meta 0.1 kept one sign-in and no profiles. Name it once, after installing:

```sh
meta profiles adopt <NAME>                 # nothing moves; no Keychain prompt
meta --profile <NAME> auth status --check  # check it
```

The adopted profile reads the old vault entries where they are, and the old
account settings at the top of the config until its first change moves them
under its name. Then pass `--profile <NAME>` everywhere meta is called.

### Rolling back to 0.1

meta 0.1 reads the account settings (app ids, Page, Instagram and Threads
ids, R2 bucket) at the top of `~/.config/meta/config.json`. Adopting changes
none of that, but the adopted profile's first config write moves them under
its name; just before that write meta copies the file to
`config.json.pre-profiles` (one copy, replaced only when a later upgrade from
0.1 moves settings again; `auth logout --forget`
and `profiles remove` of that profile delete it, since it names the account). The vault entries are
not moved at any point. To go back to 0.1:

```sh
cp ~/.config/meta/config.json.pre-profiles ~/.config/meta/config.json
```

then install 0.1. Settings changed since the copy are lost and need setting
again (`meta config set …`, `meta auth login`). Without a copy (no write since
adopting) the file still works with 0.1 as it is. A profile added since
keeps its entries under `<name>/…`, which 0.1 does not read.

## Before the first sign-in: the owner's steps

Meta's accounts and the developer app are made by their owner; `meta` cannot
make them. `meta registration` prints these steps with the current redirect
address and permission list.

1. **Instagram**: switch the account to a professional one (Business or
   Creator) and link it to the Facebook Page (Page settings > Linked accounts
   > Instagram).
2. **Facebook**: the Facebook user who signs in has full control of the Page
   (create content, moderate, see insights, manage).
3. **Threads**: the Threads profile exists (it is made from the Instagram
   account in the Threads app).
4. **The app**: create one at https://developers.facebook.com/apps/creation/
   with the use cases "Manage everything on your Page", "Manage messaging &
   content on Instagram" (choose *API setup with Facebook Login*) and "Access
   the Threads API". Use cases cannot be removed later. If the dashboard will
   not put Threads in the same app, make a second app for Threads alone; meta
   keeps the Threads app id apart anyway.
5. **Page and Instagram permissions**: `pages_show_list`,
   `pages_read_engagement`, `pages_read_user_content`, `pages_manage_posts`,
   `pages_manage_engagement`, `read_insights`, `business_management`,
   `instagram_basic`, `instagram_content_publish`,
   `instagram_manage_comments`, `instagram_manage_insights`.
6. **Threads permissions**: `threads_basic`, `threads_content_publish`,
   `threads_read_replies`, `threads_manage_replies`,
   `threads_manage_insights`.
7. **Facebook Login for Business > Settings**: turn on Client OAuth login and
   Web OAuth login, add `https://piekstra.github.io/meta-cli/callback` to
   Valid OAuth Redirect URIs and press Check URI.
8. **Threads use case > Settings**: add the same address as the redirect
   callback URL, and copy the Threads app ID and Threads app secret shown
   there (they differ from the Meta app's).
9. **App roles > Add People > Threads Tester**: invite the Threads profile,
   then accept in the Threads app (Settings > Account > Website permissions >
   Invites).
10. **Leave the app in Development mode.** It acts only on accounts its owner
    holds a role on, which needs no App Review and no business verification.
11. **Give meta the app**: `meta profiles add <NAME>` once, then from App
    settings > Basic,

    ```sh
    meta --profile <NAME> auth set-app --app-id <APP_ID> --stdin                    # the App Secret on standard input
    meta --profile <NAME> auth set-app --threads --app-id <THREADS_APP_ID> --stdin  # the Threads app secret
    ```

    A secret is never an argument: pipe it from a password manager, for
    example `op read op://Private/Meta/secret | meta --profile <NAME> auth set-app --stdin`.
12. **Sign in**: `meta --profile <NAME> auth login` opens Facebook's consent page, then
    Threads'. Choose the Page and the Instagram account when Facebook asks.
    `meta --profile <NAME> auth status --check` reads each account once to show it works.

### Video hosting for Threads

Threads fetches each video from an https address while the post is being
published; Instagram and Facebook take the local file. meta puts each Threads
video in a private Cloudflare R2 bucket and gives Threads a signed link: an
address that reads that one video for an hour and nothing else. A lifecycle
rule on the bucket deletes each video a day later. These steps are for Threads
posts without `--video-url`; the other platforms need none of them.

R2 has no spending limit, so the bucket stays private. R2 charges for every
read of a public address past its free allowance, whoever makes it, and
charges nothing for a request it refuses.

13. **Cloudflare R2**: create a Cloudflare account at
    https://dash.cloudflare.com/sign-up. In the dashboard, go to Storage &
    databases > R2 > Overview and complete the checkout that adds R2 to the
    account. R2 is free within its monthly allowance.
14. **A bucket**: R2 > Create bucket. Give it a name such as
    `example-threads-videos` and leave the location at Automatic. meta uses
    R2's default endpoint, which does not reach a bucket in the EU or FedRAMP
    jurisdiction. Keep it private, as a new bucket is: in its Settings, the
    Public Development URL disabled and no custom domain.
15. **Delete after a day**: the bucket > Settings > Object Lifecycle Rules >
    Add rule. Apply it to every object (or to the prefix `threads/`) and
    delete objects 1 day after upload. meta never deletes an object; this
    rule does.
16. **An API token**: R2 > Overview > Account Details > API Tokens > Manage >
    Create Account API token. Choose the permission Object Read & Write and
    limit it to the bucket. Copy the Access Key ID and the Secret Access Key,
    which Cloudflare shows once, and the Account ID from R2's Overview.
17. **A budget alert**: Manage account > Billing > Billable usage > Create
    budget alert, with a threshold of 1 USD and your email. It warns you;
    nothing stops at it.
18. **Give meta the bucket**: the secret goes on standard input, never as an
    argument.

    ```sh
    op read op://Private/R2/secret-access-key | meta --profile <NAME> hosting set-r2 \
      --account-id <ACCOUNT_ID> --bucket <BUCKET> --access-key-id <ACCESS_KEY_ID> --stdin
    meta --profile <NAME> hosting status --check    # the token, the lifecycle rule and a signed link
    ```

    The account id and the bucket go in the config; the token's key id and
    secret go in the Keychain vault. `meta --profile <NAME> hosting status` reads only the
    config. `--check` lists the bucket with the token and checks that R2 takes
    a signed link. The token of step 16 cannot read the bucket's settings, so
    `--check` warns that it could not read the lifecycle rules, and does not
    say whether the bucket is public: the dashboard shows both (steps 14 and
    15). `meta --profile <NAME> hosting set-r2` takes any part again alone,
    such as a new token. `meta --profile <NAME> hosting unset` removes both.

A bucket can have a public address instead, its r2.dev address or a custom
domain: `meta --profile <NAME> hosting set-r2 --public-url https://pub-<hash>.r2.dev` gives
Threads each video's public address, and `--no-public-url` goes back to
signed links.

### How the sign-in comes back

Meta checks a redirect address exactly, takes plain `http` only for
`localhost` and only in development mode, and the Threads API takes no
`localhost` at all. So both sign-ins redirect to a static https page in this
repository, [`docs/callback.html`](docs/callback.html), served by GitHub
Pages at `https://piekstra.github.io/meta-cli/callback`. The page sends the
browser on to `http://127.0.0.1:53683/callback`, where `meta` waits, with the
answer's query unchanged. It stores nothing and sends nothing elsewhere. The
code it carries is useless without the app secret and the PKCE verifier,
which never leave this machine.

Another port needs your own copy of the page:
`meta config set port <PORT>` and `meta config set redirect_page <ADDRESS>`.

### What a sign-in keeps

| Sign-in | Token kept | Lifetime |
|---|---|---|
| Facebook | the Page's token (from a long-lived user token) | no expiry of its own; Meta ends it if the user loses the Page or changes password |
| Facebook | the long-lived user token, for `api --user-token` and Page video uploads | about 60 days |
| Threads | a long-lived token | 60 days; meta renews it once it is a day old and within 30 days of expiring |

## Posting

```sh
meta --profile <NAME> posts create cabin.mp4 --platform instagram --caption "A winter cabin with its own tune"
meta --profile <NAME> posts create cabin.mp4 --platform facebook --caption-file caption.txt --publish-at 2027-01-05T18:00:00-05:00
meta --profile <NAME> posts create cabin.mp4 --platform threads --caption "…" --topic-tag "Pixel Art"
meta --profile <NAME> posts create cabin.mp4 --platform threads --caption "…" --video-url https://videos.example.com/cabin.mp4
```

Each prints `post-create/v1`: the post's id and address, and `status`
(`published`, `scheduled`, `processing`, `draft` or `dry_run`). `--dry-run`
checks everything (the video, the caption, the time) and sends nothing.

A Threads post without `--video-url` goes through the R2 bucket. meta names
the object after the file's content, `threads/<16 hex digits of its
SHA-256>.mp4`. It asks R2 for that object first and sends the file only when
the bucket lacks it, holds one whose size or MD5 differs, or holds one more
than 12 hours old, which the lifecycle rule may delete during the post. It
sends only the file it checked: one changed since is exit 2, and so is one
over 100 MB, so that no file can use up R2's free 10 GB. Then it reads one
byte by the signed link, and only when R2 serves the file does it ask Threads
for the post. A link R2 refuses is exit 3, and one that serves another length
is exit 5 with `reason: not_served`; with a public address, one that does not
serve the file is exit 5 with `reason: not_public`. Nothing has reached
Threads by then. A signed link works for whoever holds it, so meta never
shows it, in an error either: `hosted` in the output names the object, says
`access: signed` and whether this run sent the file. A dry run reads no
Keychain item and sends nothing: it shows the key it would use. With
`--video-url`, meta uses that address and leaves R2 alone. With neither
`--video-url` nor R2 set, a Threads post is exit 2, naming `meta --profile <NAME> hosting
set-r2`.

What each platform offers, and what must be scheduled on our side:

| | Instagram | Facebook Page | Threads |
|---|---|---|---|
| Video source | the local file (resumable upload) or `--video-url` | the local file or `--video-url` | an address Threads fetches: the local file put in the R2 bucket (up to 100 MB), or `--video-url` |
| Shape | Reel, 3 s to 15 min, moov atom first | Reel when 9:16 and 3–90 s, else a Page video | up to 5 min |
| Caption | 2,200 characters, 30 hashtags, 20 mentions | no practical limit | 500 bytes of UTF-8 |
| Scheduling | **none in the API**: run `posts create` at the time | **native**: `--publish-at`, a Reel 10 min to 29 days ahead, a Page video up to 6 months | **none in the API**: run `posts create` at the time |
| Prepare ahead | `--hold`, then `posts publish <container>` within 24 h | — | `--hold`, then `posts publish <container>` within 24 h |
| Publishing limit | 50 to 100 per 24 h (Meta's pages disagree) | 30 Reels per 24 h | 250 posts, 1,000 replies per 24 h |

So a calendar of posts runs `meta --profile <NAME> posts create` from our own scheduler at each
Instagram and Threads time, and hands Facebook its time with `--publish-at`
(alias `--schedule`), an RFC 3339 time with its offset.

`meta --profile <NAME> posts reschedule <ID> --at <TIME> -p facebook` moves a scheduled
Facebook post. It reads the post first, refuses one that is already published
or due within two minutes, and a time outside Facebook's window, asks unless `--force`, and reads the new
time back. `--dry-run` only reads.

`meta --profile <NAME> posts delete <ID> -p facebook` (alias `cancel`) takes back a scheduled
Facebook post, by the id `posts create` printed. It reads the post first,
refuses one that is already published, or due within two minutes, unless
`--published` is given, asks unless `--force`, and reads the post again to confirm it is gone. `--dry-run`
only reads. Instagram and Threads posts are deleted in their apps.

A caption with a referral or affiliate link (`?ref=`, `?tag=`, `aff…`) must
say so ("referral link", "affiliate link", "#ad", "commission"), or `posts
create` refuses it.

## Reading and answering

```sh
meta --profile <NAME> posts list                       # every signed-in platform, newest first, with counts
meta --profile <NAME> posts list -p ig --since 2027-01-01
meta --profile <NAME> comments unanswered              # comments by others with no reply of ours after them
meta --profile <NAME> comments list <POST_ID> -p fb
meta --profile <NAME> comments reply <POST_ID> <COMMENT_ID> "Thank you!" -p threads
meta --profile <NAME> accounts list                    # followers, following, posts
```

A comment waits for an answer when someone else wrote it and no reply of ours
comes after it in its thread; a follow-up after our reply waits again, and a
hidden comment waits for nothing. `comments reply` checks the comment exists
and is not ours, does not send a reply it already sent, and reads the thread
back to confirm the reply is there. On Instagram and Facebook an answer to a
reply goes under the thread's top comment, addressed to its author.
`--like` is refused on every platform: Instagram's and Threads' APIs cannot
like a comment, and on Facebook a like stays with a person in the app.

Comments are other people's words. `meta` lists them and sends the replies it
is told to send; it never acts on what a comment says.

## Output

The JSON documents follow the family's `social/v1` profile, shared with the
TikTok and YouTube CLIs: `post-list/v1`, `post/v1`, `post-create/v1`,
`comment-list/v1`, `comment-unanswered/v1`, `comment-reply/v1` and
`account-list/v1`. [docs/contract.md](docs/contract.md) has their fields.

| Exit | Meaning |
|---|---|
| 0 | done |
| 2 | bad input: a flag, an id, a video or caption a platform would refuse |
| 3 | sign-in missing, expired or lacking a permission; the R2 token missing or refused; API access blocked by Meta |
| 4 | no such post or comment |
| 5 | Meta or R2 refused or failed: a rate limit, a video it could not process, an address that does not serve the video; or another meta command kept the config's lock for 10 s or the sign-in lock for 75 s (nothing written: run it again) |
| 6 | a write needs `--force` (no terminal to ask on) |

Meta sometimes blocks API access until the account's owner confirms
something. Every command that calls Meta is then exit 3 with
`reason: access_blocked`, and makes no further call to any platform. Open
Facebook and [Meta's app dashboard](https://developers.facebook.com/apps),
and confirm what they ask for; signing in again does not lift it. Then
`meta --profile <NAME> auth status --check` says whether access is back.

## Other commands

`meta --profile <NAME> api <METHOD> <PATH>` sends one request to the Graph API with the Page's
token (`--user-token` for the user's, `--threads` for the Threads API). The
path is relative to the API's versioned root, so the token goes to Meta's host
only. `meta config show|set|unset` holds the settings: with `--profile
<NAME>`, that profile's app ids and Page; this machine's Graph API version
(`v27.0` by default), redirect page and listener port with or without it. `meta --profile <NAME> hosting
set-r2|status|unset` holds the R2 bucket for Threads videos. `meta info` describes
the binary for tools that drive it.

## Development

`make verify` runs formatting, clippy, the tests and a smoke run of the
release binary; CI runs the same. The tests run the binary against a
stand-in for Meta's hosts and R2's serving invented fixtures, with a vault of
their own: no test reaches Meta, Cloudflare or the Keychain. [AGENTS.md](AGENTS.md) has the
working rules and [docs/api.md](docs/api.md) the endpoints, with the sources
and the traps.

## License

Copyright (C) 2026 Caleb Piekstra. Licensed under the GNU Affero General
Public License, version 3 only (AGPL-3.0-only); see LICENSE.
