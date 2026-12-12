//! The command tree.

use std::path::PathBuf;

use clap::{Args, Parser, Subcommand, ValueEnum};
use clap_complete::Shell;
use pk_cli_config::profile::command::ProfilesCommand;
use pk_cli_config::profile::ProfileArg;
use pk_cli_core::CommonArgs;
use pk_cli_selfupdate::SelfUpdateArgs;

use crate::platform::Platform;

/// Post videos to an Instagram professional account, a Facebook Page and
/// Threads through Meta's official APIs, list the posts with their counts,
/// and answer the comments on them. Unofficial; not affiliated with or
/// endorsed by Meta Platforms, Inc.
#[derive(Parser, Debug)]
#[command(name = "meta", version, long_version = pk_cli_core::version!())]
pub struct Cli {
    #[command(flatten)]
    pub common: CommonArgs,

    /// `--profile <NAME>`: the profile (one account: a Page, its Instagram
    /// account and a Threads profile) a command acts on. Required by every
    /// command that touches an account or its credentials; there is no
    /// default and no environment variable.
    #[command(flatten)]
    pub profile: ProfileArg,

    /// Config file location (default ~/.config/meta/config.json).
    #[arg(long, global = true, value_name = "PATH", env = "META_CONFIG")]
    pub config: Option<PathBuf>,

    /// The platform a command acts on: instagram (ig), facebook (fb) or
    /// threads. `posts list` and `comments unanswered` cover every signed-in
    /// platform without it; the other post and comment commands need it.
    #[arg(short = 'p', long, global = true, value_name = "PLATFORM", env = "META_PLATFORM")]
    pub platform: Option<Platform>,

    #[command(subcommand)]
    pub command: Command,
}

#[derive(Subcommand, Debug)]
pub enum Command {
    /// Sign in to Facebook (the Page and its Instagram account) and to
    /// Threads, store the app's secrets, and the stored sign-ins.
    #[command(subcommand)]
    Auth(AuthCmd),
    /// The profiles on this machine, one account each: list, add, rename,
    /// remove, and adopt the sign-in kept before meta had profiles. Needs no
    /// --profile.
    #[command(subcommand)]
    Profiles(ProfilesCommand),
    /// What the owner sets up at developers.facebook.com for meta: the app,
    /// its use cases, the redirect URIs and the permissions
    /// (registration/v1). Reads no secret and makes no request. Needs no
    /// --profile; with one, says whether that profile's apps are set.
    Registration,
    /// The accounts the sign-ins reach: the Facebook Page, its Instagram
    /// account and the Threads profile (account-list/v1).
    #[command(subcommand)]
    Accounts(AccountsCmd),
    /// Our posts: list them with their counts, read one, post a video,
    /// move or delete a Facebook post.
    #[command(subcommand)]
    Posts(PostsCmd),
    /// Comments on our posts: read a thread, find the ones waiting for an
    /// answer, reply.
    #[command(subcommand)]
    Comments(CommentsCmd),
    /// One request to the Graph API (or with --threads the Threads API) as
    /// the signed-in account: `meta --profile <NAME> api GET /me`. Anything but GET needs
    /// --force.
    Api(ApiCmd),
    /// Non-secret settings: the app ids, the Page, the Graph API version.
    #[command(subcommand)]
    Config(ConfigCmd),
    /// Where meta puts the videos Threads fetches: a private Cloudflare R2
    /// bucket. With it set, `posts create --platform threads` needs no
    /// --video-url.
    #[command(subcommand)]
    Hosting(HostingCmd),
    /// Update to the latest release from GitHub.
    SelfUpdate(SelfUpdateArgs),
    /// Print a shell completion script.
    Completions { shell: Shell },
    /// Machine-readable capability discovery (cli-info/v1).
    Info,
}

/// Which sign-in an auth command acts on.
#[derive(Clone, Copy, Debug, PartialEq, Eq, ValueEnum)]
pub enum Service {
    /// Facebook Login: the Page and the Instagram account linked to it.
    Facebook,
    /// The Threads API's own sign-in.
    Threads,
}

#[derive(Subcommand, Debug)]
pub enum AuthCmd {
    /// Sign in and allow meta its permissions: Facebook Login, then Threads
    /// (each a consent page in the browser and a redirect to this machine).
    Login(LoginArgs),
    /// The sign-ins and whether they still work (auth-status/v1). Reads the
    /// Keychain only with --check.
    Status(StatusArgs),
    /// Remove the profile's stored sign-ins; --forget also removes its app
    /// secrets and R2 token, and the vault's key once nothing is
    /// left in it.
    Logout(LogoutArgs),
    /// Store the app: its id in the config, and its secret, read from
    /// standard input, in the Keychain vault. --threads for the Threads app
    /// id and secret, which the app dashboard shows apart.
    SetApp(SetAppArgs),
    /// Read the vault's key from the Keychain past every cache and say
    /// whether macOS had to ask (auth-key/v1). The first command to run after
    /// an install, with someone at the screen.
    Key(pk_cli_auth::key::KeyArgs),
}

#[derive(Args, Debug)]
pub struct LoginArgs {
    /// Sign in to this one only (default both: facebook, then threads).
    #[arg(long, value_enum, value_name = "SERVICE")]
    pub only: Option<Service>,
    /// The Page to act on, by id or name, when the sign-in reaches several.
    #[arg(long, value_name = "PAGE")]
    pub page: Option<String>,
    /// Print the sign-in address instead of opening the browser.
    #[arg(long)]
    pub no_browser: bool,
    /// How long to wait for each sign-in to finish, in minutes.
    #[arg(long, value_name = "MIN", default_value_t = 10)]
    pub timeout: u64,
}

#[derive(Args, Debug)]
pub struct StatusArgs {
    /// Also read each account once with its token (and renew the Threads
    /// token when due): a request to Meta, which reads the Keychain.
    #[arg(long)]
    pub check: bool,
}

#[derive(Args, Debug)]
pub struct LogoutArgs {
    /// Remove this one only (default both).
    #[arg(long, value_enum, value_name = "SERVICE")]
    pub only: Option<Service>,
    /// Also remove the profile's app secrets and R2 token, and the vault's
    /// key once nothing is left in it.
    #[arg(long, conflicts_with = "only")]
    pub forget: bool,
}

#[derive(Args, Debug)]
pub struct SetAppArgs {
    /// The Threads app id and secret, not the Meta app's.
    #[arg(long)]
    pub threads: bool,
    /// The app id (digits) from the app dashboard.
    #[arg(long, value_name = "ID")]
    pub app_id: Option<String>,
    /// Read the app secret from standard input.
    #[arg(long)]
    pub stdin: bool,
}

#[derive(Subcommand, Debug)]
pub enum AccountsCmd {
    /// The Page, its Instagram account and the Threads profile.
    #[command(visible_alias = "ls")]
    List,
}

#[derive(Subcommand, Debug)]
pub enum PostsCmd {
    /// Our posts, newest first, with their views, likes, comments and shares
    /// (post-list/v1). Every signed-in platform without --platform.
    #[command(visible_alias = "ls")]
    List(ListArgs),
    /// One post with its counts (post/v1). Needs --platform.
    Get(GetArgs),
    /// Post a video with its caption (post-create/v1). Needs --platform.
    /// Asks first unless --force.
    Create(CreateArgs),
    /// Publish a container `posts create --hold` prepared (Instagram,
    /// Threads) (post-create/v1). Asks first unless --force.
    Publish(PublishArgs),
    /// Delete a Facebook post of ours, a scheduled one before it goes out
    /// (post-delete/v1). Reads it first, refuses one already published, or due
    /// within two minutes, without --published, and reads it again to see it
    /// gone. Asks first unless --force.
    #[command(visible_alias = "cancel")]
    Delete(DeleteArgs),
    /// Move a scheduled Facebook post to another time (post-reschedule/v1).
    /// Reads it first, refuses one already published, or due within two
    /// minutes, and reads the new time back. Asks first unless --force.
    Reschedule(RescheduleArgs),
}

#[derive(Args, Debug)]
pub struct ListArgs {
    /// How many posts per platform, newest first (1 to 100).
    #[arg(long, value_name = "N", default_value_t = 25)]
    pub limit: u32,
    /// Skip the per-post insights read (views, shares): fewer requests.
    #[arg(long)]
    pub no_insights: bool,
    /// Only posts published on or after this day (YYYY-MM-DD, UTC).
    #[arg(long, value_name = "DATE")]
    pub since: Option<String>,
    /// Only posts published on or before this day (YYYY-MM-DD, UTC).
    #[arg(long, value_name = "DATE")]
    pub until: Option<String>,
}

#[derive(Args, Debug)]
pub struct GetArgs {
    /// The post's id (`posts list` shows it).
    #[arg(value_name = "ID")]
    pub id: String,
}

/// How a video goes to a Facebook Page.
#[derive(Clone, Copy, Debug, PartialEq, Eq, ValueEnum)]
pub enum FacebookKind {
    /// A Reel (vertical 9:16, 3 to 90 seconds).
    Reel,
    /// A regular Page video (any aspect, square included).
    Video,
}

#[derive(Args, Debug)]
pub struct CreateArgs {
    /// The video file (MP4). Instagram and Facebook take it from here.
    /// Threads takes only an address: --video-url, or with R2 hosting set
    /// (`meta --profile <NAME> hosting set-r2`) meta puts the file in the bucket and gives
    /// Threads a signed link to it.
    #[arg(value_name = "VIDEO")]
    pub video: PathBuf,
    /// The caption.
    #[arg(long, value_name = "TEXT", conflicts_with = "caption_file")]
    pub caption: Option<String>,
    /// The caption, from a file (`-` reads standard input).
    #[arg(long, value_name = "PATH")]
    pub caption_file: Option<PathBuf>,
    /// A public https address serving the same video. Threads needs one
    /// (its API fetches the video itself) unless R2 hosting is set;
    /// Instagram and Facebook use it instead of uploading the file when
    /// given.
    #[arg(long, value_name = "URL")]
    pub video_url: Option<String>,
    /// Publish at this time (RFC 3339, e.g. 2027-01-05T18:00:00-05:00):
    /// Facebook only, which schedules natively, a Reel 10 minutes to 29 days
    /// ahead and a Page video up to 6 months. Instagram and Threads have no
    /// scheduling: run `meta --profile <NAME> posts create` at the time, or --hold and
    /// `meta --profile <NAME> posts publish` within 24 hours.
    #[arg(long, value_name = "TIME", visible_alias = "schedule")]
    pub publish_at: Option<String>,
    /// Facebook: a Reel or a regular Page video. Default: a Reel when the
    /// video is vertical 9:16 and 3 to 90 seconds long, a Page video otherwise.
    #[arg(long, value_enum, value_name = "KIND")]
    pub facebook_as: Option<FacebookKind>,
    /// Instagram: a cover image's public https address.
    #[arg(long, value_name = "URL")]
    pub cover_url: Option<String>,
    /// Instagram: the cover frame, in milliseconds from the start.
    #[arg(long, value_name = "MS", conflicts_with = "cover_url")]
    pub thumb_offset: Option<u64>,
    /// Instagram: keep the Reel off the profile grid (default: shown there too).
    #[arg(long)]
    pub reels_only: bool,
    /// Threads: the post's topic (sent as its topic tag, not in the text;
    /// no `.` or `&`).
    #[arg(long, value_name = "TAG")]
    pub topic_tag: Option<String>,
    /// Instagram, Threads: upload and process the video, then stop before
    /// publishing; `meta --profile <NAME> posts publish <CONTAINER>` finishes it (within 24 hours).
    #[arg(long, conflicts_with = "publish_at")]
    pub hold: bool,
    /// How long to wait for Meta to process the video, in minutes.
    #[arg(long, value_name = "MIN", default_value_t = 15)]
    pub wait: u64,
    /// Show what would be sent, without sending anything.
    #[arg(long)]
    pub dry_run: bool,
    /// Post without asking (required with --json or without a terminal).
    #[arg(long)]
    pub force: bool,
}

#[derive(Args, Debug)]
pub struct PublishArgs {
    /// The container id `posts create --hold` printed.
    #[arg(value_name = "CONTAINER")]
    pub container: String,
    /// How long to wait for Meta to finish processing, in minutes.
    #[arg(long, value_name = "MIN", default_value_t = 15)]
    pub wait: u64,
    /// Show what would be sent, without sending anything.
    #[arg(long)]
    pub dry_run: bool,
    /// Publish without asking (required with --json or without a terminal).
    #[arg(long)]
    pub force: bool,
}

#[derive(Args, Debug)]
pub struct RescheduleArgs {
    /// The post's id, as `posts create` printed it.
    #[arg(value_name = "ID")]
    pub id: String,
    /// The new time (RFC 3339, e.g. 2027-01-05T18:00:00-05:00): at least 10
    /// minutes ahead, a Reel up to 29 days, another post up to 30 days and a
    /// Page video up to 6 months.
    #[arg(long, value_name = "TIME", visible_alias = "publish-at")]
    pub at: String,
    /// Read the post and show what would change, without changing it.
    #[arg(long)]
    pub dry_run: bool,
    /// Move it without asking (required with --json or without a terminal).
    #[arg(long)]
    pub force: bool,
}

#[derive(Args, Debug)]
pub struct DeleteArgs {
    /// The post's id, as `posts create` or `posts list` printed it.
    #[arg(value_name = "ID")]
    pub id: String,
    /// Delete it even if it is already published, with its views, likes and
    /// comments.
    #[arg(long)]
    pub published: bool,
    /// Read the post and show what would be deleted, without deleting it.
    #[arg(long)]
    pub dry_run: bool,
    /// Delete without asking (required with --json or without a terminal).
    /// Does not stand in for --published.
    #[arg(long)]
    pub force: bool,
}

#[derive(Subcommand, Debug)]
pub enum CommentsCmd {
    /// A post's comments, with the replies under each (comment-list/v1).
    /// Needs --platform.
    #[command(visible_alias = "ls")]
    List(CommentsListArgs),
    /// Comments on our posts waiting for an answer: by someone else, with no
    /// reply of ours after them (comment-unanswered/v1). Every signed-in
    /// platform without --platform.
    Unanswered(UnansweredArgs),
    /// Reply to a comment on one of our posts, as our account
    /// (comment-reply/v1): `reply <POST_ID> <COMMENT_ID> <TEXT>`, or
    /// `reply <COMMENT_ID> <TEXT> --post <POST_ID>`. Needs --platform. Asks
    /// first unless --force.
    Reply(ReplyArgs),
}

#[derive(Args, Debug)]
pub struct CommentsListArgs {
    /// The post's id.
    #[arg(value_name = "POST_ID")]
    pub post_id: String,
}

#[derive(Args, Debug)]
pub struct UnansweredArgs {
    /// How many of the newest posts per platform to check (1 to 100).
    #[arg(long, value_name = "N", default_value_t = 25)]
    pub posts: u32,
}

#[derive(Args, Debug)]
pub struct ReplyArgs {
    /// `<POST_ID> <COMMENT_ID> <TEXT>`, or `<COMMENT_ID> <TEXT>` with --post.
    #[arg(value_name = "ARGS", num_args = 2..=3, required = true)]
    pub args: Vec<String>,
    /// The post the comment is on (with two arguments).
    #[arg(long, value_name = "POST_ID")]
    pub post: Option<String>,
    /// Like the comment too: refused on every platform (exit 2). Instagram's
    /// and Threads' APIs cannot like a comment, and on Facebook a like on
    /// someone's comment stays with a person in the app.
    #[arg(long)]
    pub like: bool,
    /// Show what would be sent, without sending it.
    #[arg(long)]
    pub dry_run: bool,
    /// Reply without asking (required with --json or without a terminal).
    #[arg(long)]
    pub force: bool,
}

#[derive(Args, Debug)]
pub struct ApiCmd {
    #[command(flatten)]
    pub api: pk_cli_http::ApiArgs,
    /// Send to the Threads API (graph.threads.com) with the Threads token.
    #[arg(long)]
    pub threads: bool,
    /// Use the user token rather than the Page's (Graph API only).
    #[arg(long, conflicts_with = "threads")]
    pub user_token: bool,
    /// Send a request other than GET without asking.
    #[arg(long)]
    pub force: bool,
}

#[derive(Subcommand, Debug)]
pub enum HostingCmd {
    /// Store the R2 bucket for Threads videos (hosting-set-r2/v1): the
    /// account id, the bucket and any public address in the config, and its
    /// API token's access key id and secret access key, read from standard
    /// input, in the Keychain vault. Any part can be given again alone.
    SetR2(SetR2Args),
    /// Whether video hosting is set (hosting-status/v1). Reads no Keychain
    /// item; --check does, and reads the bucket.
    Status(HostingStatusArgs),
    /// Remove the R2 settings and the API token (hosting-unset/v1). The
    /// bucket and its objects are left as they are.
    Unset,
}

#[derive(Args, Debug)]
pub struct SetR2Args {
    /// The Cloudflare account id (32 hex digits; R2's Overview shows it).
    #[arg(long, value_name = "ID")]
    pub account_id: Option<String>,
    /// The bucket's name.
    #[arg(long, value_name = "NAME")]
    pub bucket: Option<String>,
    /// The bucket's public address, if it has one: its r2.dev address
    /// (https://pub-<hash>.r2.dev) or a custom domain. Leave it out for a
    /// private bucket: Threads gets a signed link to each video instead.
    #[arg(long, value_name = "URL")]
    pub public_url: Option<String>,
    /// Forget the public address: Threads gets signed links again.
    #[arg(long, conflicts_with = "public_url")]
    pub no_public_url: bool,
    /// The R2 API token's Access Key ID; its Secret Access Key comes on
    /// standard input (--stdin).
    #[arg(long, value_name = "ID", requires = "stdin")]
    pub access_key_id: Option<String>,
    /// Read the Secret Access Key from standard input.
    #[arg(long, requires = "access_key_id")]
    pub stdin: bool,
}

#[derive(Args, Debug)]
pub struct HostingStatusArgs {
    /// Also list the bucket with the stored token, read its lifecycle rules
    /// (a warning when none deletes `threads/`), and check that R2 takes a
    /// signed link, or when the bucket has a public address, that a video is
    /// served there: requests to R2, which read the Keychain.
    #[arg(long)]
    pub check: bool,
}

#[derive(Subcommand, Debug)]
pub enum ConfigCmd {
    /// Where the config file is.
    Path,
    /// The settings: the whole file, or with --profile that profile's view.
    Show,
    /// Set one: per profile (with --profile) app_id, threads_app_id,
    /// config_id, page; this machine's graph_version, redirect_page, port.
    Set { key: String, value: String },
    /// Remove one.
    Unset { key: String },
}
