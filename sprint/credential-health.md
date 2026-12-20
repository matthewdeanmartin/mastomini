# Credential health and rotation

Owner direction, 2026-10-24: credential maintenance is part of household SRE.
The first implemented tool is bots' `make credential-inventory`: inspect a
private settings backup, report presence, optionally check read-only account,
admin-counts and tracker identity endpoints. It never returns secrets.
Automatic scheduled checks and rotation below are proposed, not implemented.

Use an inventory of connections with an owner, target origin, purpose/scope,
last successful use, last failed check, failure class and expiration when the
provider exposes it. Report credential IDs/labels, not values. Put failures
on the SRE page and file one deduplicated issue per connection. Do not rely
solely on the broken notification channel to report its own failure.

Distinguish missing, present/unverified, working, expired/revoked, insufficient
scope, wrong credential type, rate-limited, TLS failure and unreachable.
A network timeout is not evidence that a key needs rotation. Never retry a
401 forever; a PKCE connection should offer Reconnect. A successful account
lookup verifies identity/read access, not every operation the bot may perform.

Rotation should issue a replacement with the same narrow scope, validate it
using a side-effect-free endpoint, atomically switch the saved connection,
verify normal operation, then revoke the old token. Preserve a resumable
receipt when any step fails. Providers without issuance/revocation APIs need
an explicit manual step. Firmware-compiled credentials require a firmware
update; do not pretend a config write changes what a board trusts.

Board Compose should manage these connections and their secret references.
PKCE should replace pasted Mastodon keys wherever user authorization is
available, eventually including bot posting accounts. No credentials were
rotated during the storage-layout work.
