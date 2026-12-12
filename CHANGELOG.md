# Changelog

## 0.2.0

### Changed: `--profile <NAME>` is required

- Every command that touches an account or its credentials now needs
  `--profile <NAME>`: `auth login|status|logout|set-app|key`, `accounts
  list`, `posts list|get|create|publish`, `comments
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
  token, and the vault's key only once no profile keeps anything in the
  vault (`key_removed` in its JSON).
- Messages that name a command include the profile
  (`meta --profile work auth login`).

### Added

- `meta profiles list|add|rename|remove|adopt` (cli-common v0.49.0).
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

### Other

- cli-common v0.49.0, from v0.46.0.

## 0.1.0

First version.
