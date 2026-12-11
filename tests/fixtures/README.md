# Fixtures

Every file under `graph/`, `threads/` and `r2/` is invented. None is a
capture of a real account: no id, name, caption, comment, token or address
in them belongs to anyone. No Meta account or app existed when they were
written (2026-12-09); their shapes follow Meta's developer documentation,
which docs/api.md links page by page. The `r2/` answers (2026-12-10) follow
S3's XML shapes as R2 documents them; the stand-in swaps the listed
object's key and size for those of the first object it holds. The two
`error-access-blocked.json` have the codes and wordings of a block of API
access (docs/api.md), with invented ids.

When the owner's accounts exist, replace each with a scrubbed capture of the
real answer, keeping these rules:

- Keep the structure of the real answer exactly: keys, nesting, types, and
  null versus absent. Replace every value that identifies a person, an
  account or a post.
- Ids are mostly zeros (`17800000000000001`), times are round
  (`2027-01-05T18:00:00+0000`), tokens are `synthetic-…`, names are
  `example_…`, and links are to `example.com` or a Meta host with an
  invented path.
- Never commit a raw capture: a Graph answer can hold an access token or a
  signed CDN link. `tests/no_personal_data.rs` checks every tracked file for
  personal-data shapes and every fixture link and address for an example
  host.
