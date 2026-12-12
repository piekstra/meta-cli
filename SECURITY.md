# Security

## What meta keeps

| What | Where |
|---|---|
| The Meta app id, the Threads app id, the Page chosen, the Graph API version, the redirect page and the listener's port; the Page's, Instagram account's and Threads profile's ids and names | `~/.config/meta/config.json` (owner-only) |
| A copy of the same settings as meta 0.1 left them (the app ids, the Page's, Instagram account's and Threads profile's ids and names, the R2 account id and bucket; no secret), for a rollback | `~/.config/meta/config.json.pre-profiles` (owner-only), from the adopted profile's first change until `auth logout --forget` or `profiles remove` of that profile |
| The Meta app's secret | the vault entry `app-secret` |
| The Threads app's secret | the vault entry `threads-app-secret` |
| The Facebook sign-in: the long-lived user token, the Page's token, the Instagram account | the vault entry `facebook-session` |
| The Threads sign-in | the vault entry `threads-session` |
| The R2 account id and bucket, for Threads videos | `~/.config/meta/config.json` |
| The R2 API token: its access key id and secret | the vault entry `r2-credentials` |
| The vault's key | the Keychain, service `piekstra.meta`, account `vault-key` |

The vault is encrypted owner-only files under `~/.config/meta/vault/`
(cli-common's `pk_cli_auth::vault`). Nothing secret goes on argv, into the
environment or into a log; the app secrets and the R2 token's are read from standard input. No
app secret is in this repository: each install uses its owner's app.

## Tokens on the wire

A token travels in the `Authorization` header, never in an address, so no
address meta prints or quotes in an error carries one. The one exception is
Meta's own design: the Threads long-lived token exchange and renewal are
GET requests with the token and the app secret in the query, sent only to
graph.threads.com over https. A list's next page is read with its cursor on
meta's own path, never by following the address Meta sends. `meta --profile <NAME> api`
takes a path on the API's versioned root, so its token reaches no other
host.

## Signed links

Threads fetches a video from an address, so meta gives it a signed link into
the owner's private R2 bucket. The link reads that one video, by GET, for an
hour, and whoever holds it can use it. It carries the R2 token's access key
id and never its secret. meta sends it to Threads and to R2 only: no output,
note or error shows it, and text Meta answers with loses any signed link
before meta prints it (`sigv4::redact`).

## The sign-in redirect

Both sign-ins redirect to `https://piekstra.github.io/meta-cli/callback`
(`docs/callback.html`), a static page that sends the browser on to
`http://127.0.0.1:53683/callback` with the query unchanged. It loads
nothing, keeps nothing and sends nothing elsewhere; its Content Security
Policy allows only its own inline script and style, by hash. The code it
carries is useless without the app secret and the PKCE verifier, which
never leave the machine, and meta checks the `state` it sent.

## Renewal

The Page's token has no expiry of its own. The Threads token lasts 60 days
and is renewed under the family's refresh lock
(`~/.config/meta/token-refresh.lock`) once it is a day old and within 30
days of expiring, so two meta processes never renew at once. The long-lived
user token lasts about 60 days; `meta --profile <NAME> auth login` again renews it.

## Revoking

`meta --profile <NAME> auth logout` removes both sign-ins (`--only facebook|threads` for
one); `--forget` also removes the profile's app secrets and R2 token, and the
vault's key once no entry at all is left in it, and for the profile that
adopted the sign-in from before profiles, `config.json.pre-profiles`. A
sign-in can also be removed at Meta: Facebook Settings > Business
integrations, and Threads Settings > Account > Website permissions.

## Reporting

Report a vulnerability privately through GitHub's "Report a vulnerability"
on this repository.
