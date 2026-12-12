# Changelog

## 0.2.0

### Changed: `--profile <NAME>` is required

- Every command that touches an account or its credentials now needs
  `--profile <NAME>`: `auth login|status|logout|set-app|key`, `accounts
  list`, `posts list|get|create|publish|reschedule|delete`, `comments
  list|unanswered|reply`, `api`, `hosting set-r2|status|unset`, and `config
  set|unset` of `app_id`, `threads_app_id`, `config_id` and `page`. There is
  no default profile, no environment variable and no config value that picks
  one, and a lone profile is never picked. Without the flag the command exits
  2 listing the profiles, before any vault or network work. Callers (scripts,
  schedulers, skills) must pass it.
- Needing no profile: `--help`, `--version`, `info`, `profiles …`,
  `completions`, `self-update`, `config path`. `registration` and `config
  show` take one optionally; `config set|unset` of `graph_version`,
  `redirect_page` and `port` (this machine's) too.
- `--platform` and the `page` setting still pick the Page or account within
  a profile.
- `info` no longer reports `app_configured`, `threads_app_configured` or
  `hosting_configured`: they are a profile's (`auth status`, `registration
  --profile <NAME>`, `hosting status`).
- `auth logout --forget` removes the profile's sign-ins, app secrets and R2
  token, and the vault's key only once no entry at all is left in the vault,
  one that no profile points to included (`key_removed` in its JSON). The check and the clear run under the lock
  every sign-in and secret write takes.
- Messages that name a command include the profile
  (`meta --profile work auth login`).

### Added

- `meta profiles list|add|rename|remove|adopt` (cli-common v0.50.0).
  A profile's settings are `profiles.<name>` in the config; its secrets are
  vault entries `<name>/…` under the vault's one Keychain item, so a new
  profile adds no Keychain item.

### Upgrading from 0.1

The sign-in 0.1 kept stays where it is. After installing, name it once:

```sh
meta profiles adopt <NAME>
meta --profile <NAME> auth status --check
```

Nothing is moved or renamed, so the Keychain asks for nothing new. The
adopted profile reads the old top-level settings until its first change moves
them under its name.

### Rolling back to 0.1

meta 0.1 reads the account settings (app ids, Page, Instagram and Threads
ids, R2 bucket) at the top of `~/.config/meta/config.json`. Adopting changes
none of that, but the adopted profile's first config write moves them under
its name; just before that write meta copies the file once to
`config.json.pre-profiles` (never replaced afterwards; `auth logout --forget`
and `profiles remove` of that profile delete it, since it names the account). The vault entries are
not moved at any point. To go back to 0.1:

```sh
cp ~/.config/meta/config.json.pre-profiles ~/.config/meta/config.json
```

then install 0.1. Settings changed since the copy are lost and need setting
again (`meta config set …`, `meta auth login`). Without a copy (no write since
adopting) the file still works with 0.1 as it is. A profile added since
keeps its entries under `<name>/…`, which 0.1 does not read.

### Other

- cli-common v0.50.0, from v0.46.0.
- Every config write is one locked read-modify-write, so two commands at once
  both land. A command that waits 10 s for the lock
  (`~/.config/meta/config.json.lock`) is exit 5, with nothing written. A
  profile removed or renamed while a command runs is not written to: the
  command is exit 1 and stores no sign-in or secret for it. A sign-in, app
  secret or R2 token that cannot be recorded in the config is taken back, so
  it never sits beside another account's settings.
- `profiles add` says so when the sign-in from before profiles is still there
  and no profile adopted it.

## 0.1.0

First version: posts (list, get, create, publish, reschedule, delete),
comments, accounts, and video hosting for Threads on R2.
