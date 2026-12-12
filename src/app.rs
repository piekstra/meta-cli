//! The owner's Meta app: what to set up at developers.facebook.com, and the
//! permissions meta asks for at each sign-in. docs/setup.md says the same in
//! prose, with the sources.

pub const DASHBOARD: &str = "https://developers.facebook.com/apps";

/// A permission and what meta uses it for.
pub struct Scope {
    pub name: &'static str,
    pub for_what: &'static str,
}

/// Facebook Login's permissions: the Page, and the Instagram professional
/// account linked to it (Instagram API with Facebook Login).
pub const FACEBOOK_SCOPES: &[Scope] = &[
    Scope {
        name: "pages_show_list",
        for_what: "find the Page and its token",
    },
    Scope {
        name: "pages_read_engagement",
        for_what: "read the Page's posts and their counts",
    },
    Scope {
        name: "pages_read_user_content",
        for_what: "read the comments people leave on the Page's posts",
    },
    Scope {
        name: "pages_manage_posts",
        for_what: "post Reels and videos to the Page, and move or delete its posts",
    },
    Scope {
        name: "pages_manage_engagement",
        for_what: "reply to comments as the Page",
    },
    Scope {
        name: "read_insights",
        for_what: "read the Page's video views",
    },
    Scope {
        name: "business_management",
        for_what: "reach a Page held in a business portfolio",
    },
    Scope {
        name: "instagram_basic",
        for_what: "read the Instagram account and its posts",
    },
    Scope {
        name: "instagram_content_publish",
        for_what: "publish Reels",
    },
    Scope {
        name: "instagram_manage_comments",
        for_what: "read comments and reply to them",
    },
    Scope {
        name: "instagram_manage_insights",
        for_what: "read views and shares",
    },
];

/// The Threads API's permissions.
pub const THREADS_SCOPES: &[Scope] = &[
    Scope {
        name: "threads_basic",
        for_what: "read the profile and its posts",
    },
    Scope {
        name: "threads_content_publish",
        for_what: "publish videos and replies",
    },
    Scope {
        name: "threads_read_replies",
        for_what: "read the replies to our posts",
    },
    Scope {
        name: "threads_manage_replies",
        for_what: "reply to them",
    },
    Scope {
        name: "threads_manage_insights",
        for_what: "read views, likes, replies, reposts and shares",
    },
];

pub fn scope_list(scopes: &[Scope]) -> String {
    scopes.iter().map(|s| s.name).collect::<Vec<_>>().join(",")
}

/// The owner's steps, in order. Each is something only the owner can do
/// (their accounts, their app); meta does the rest.
pub fn owner_steps(redirect: &str, port: u16) -> Vec<String> {
    let fb = scope_list(FACEBOOK_SCOPES).replace(',', ", ");
    let th = scope_list(THREADS_SCOPES).replace(',', ", ");
    vec![
        "Instagram: switch the account to a professional one (Business or Creator) and link it to the \
         Facebook Page (Page settings > Linked accounts > Instagram)."
            .into(),
        "Facebook: the Facebook user who signs in has full control of the Page (create content, moderate, \
         see insights, manage)."
            .into(),
        "Threads: the Threads profile exists (it is made from the Instagram account in the Threads app).".into(),
        format!(
            "Create an app at {DASHBOARD}/creation/ with the use cases \"Manage everything on your Page\", \
             \"Manage messaging & content on Instagram\" (choose API setup with Facebook Login) and \"Access \
             the Threads API\". Use cases cannot be removed later. If the dashboard will not put Threads in the \
             same app, make a second app for Threads alone: meta keeps the Threads app id apart anyway."
        ),
        format!("Page and Instagram use cases: add the permissions {fb}."),
        format!("Threads use case: add the permissions {th}."),
        format!(
            "Facebook Login for Business > Settings: turn on Client OAuth login and Web OAuth login, add {redirect} \
             to Valid OAuth Redirect URIs and press Check URI."
        ),
        format!(
            "Threads use case > Settings: add {redirect} as the redirect callback URL, and copy the Threads app \
             ID and Threads app secret shown there."
        ),
        "App roles > Add People > Threads Tester: invite your Threads profile, then accept in the Threads app \
         (Settings > Account > Website permissions > Invites)."
            .into(),
        "Leave the app in Development mode. It acts only on accounts you hold a role on, which needs no App \
         Review and no business verification."
            .into(),
        "App settings > Basic: copy the App ID and App Secret; name the account with `meta profiles add <NAME>` (once), then `meta --profile <NAME> auth set-app --app-id <APP_ID> \
         --stdin` with the secret on standard input, and `meta --profile <NAME> auth set-app --threads --app-id \
         <THREADS_APP_ID> --stdin` with the Threads app secret."
            .into(),
        format!(
            "`meta --profile <NAME> auth login`: Facebook's consent page, then Threads'. Choose the Page and the Instagram \
             account when Facebook asks. The redirect page forwards each answer to meta on \
             http://127.0.0.1:{port}/callback."
        ),
        "Video hosting for Threads: Threads fetches each video from an https address; Instagram and Facebook \
         take the local file. meta puts each Threads video in a private Cloudflare R2 bucket and gives Threads \
         a signed link to it, good for an hour. Create a Cloudflare account, then in the dashboard go to Storage & databases > R2 > Overview and complete the \
         checkout that adds R2 to the account (free within its monthly allowance)."
            .into(),
        "R2 > Create bucket: a name such as `example-threads-videos`, location Automatic (meta uses R2's default \
         endpoint, which does not reach a bucket in the EU or FedRAMP jurisdiction). Keep it private, as a new \
         bucket is: Settings > Public Development URL disabled, no custom domain. R2 has no spending limit, and \
         it charges for every read of a public address past the free allowance but for no request it refuses."
            .into(),
        "The bucket > Settings > Object Lifecycle Rules > Add rule: every object (or the prefix `threads/`), \
         deleted 1 day after upload. meta never deletes an object; this rule does."
            .into(),
        "R2 > Overview > Account Details > API Tokens > Manage > Create Account API token: permission Object Read \
         & Write, limited to the bucket. Copy the Access Key ID and the Secret Access Key (shown once), and the \
         Account ID from R2's Overview."
            .into(),
        "Manage account > Billing > Billable usage > Create budget alert: a threshold of 1 USD, to your email. It \
         warns; nothing stops at it."
            .into(),
        "`meta --profile <NAME> hosting set-r2 --account-id <ACCOUNT_ID> --bucket <BUCKET> --access-key-id <ACCESS_KEY_ID> \
         --stdin` with the Secret Access Key on standard input, then `meta --profile <NAME> hosting status --check`."
            .into(),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_steps_name_every_permission_and_the_redirect() {
        let steps = owner_steps("https://example.com/cb", 53683).join("\n");
        for s in FACEBOOK_SCOPES.iter().chain(THREADS_SCOPES) {
            assert!(steps.contains(s.name), "{}", s.name);
        }
        assert!(steps.contains("https://example.com/cb"));
        assert!(steps.contains("meta --profile <NAME> hosting set-r2") && steps.contains("1 day after upload"));
        assert!(steps.contains("Keep it private") && steps.contains("Create budget alert"));
        assert!(!steps.contains("--public-url"));
        assert_eq!(scope_list(THREADS_SCOPES).split(',').count(), 5);
    }
}
