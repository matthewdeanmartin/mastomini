# Board Compose: configure the household from this computer

Status: proposed design, 2026-10-24. The owner requested computer-managed
configuration to replace copying URLs and credentials between board pages.
The commands and manifest below are the intended interface, not implemented
commands. The first version targets the existing bots and ops boards; no new
hardware, pairing firmware or always-on controller is required.

Related work now implemented in bots (not yet deployed): PKCE connection for
Mastomini admin counts, per-board restart permissions, and bulk enable/disable
buttons. `GET/PATCH /api/v1/bots/sre/actions/boards` is the first concrete
configuration adapter: PATCH one board with `board`, optional `enabled`,
`safe_key`, `approval_key`; omitted credentials are preserved. `{all: true}`
enables connected monitored boards; `{all: false}` disables them and the
legacy execution switch. Reads expose only credential-presence flags.
The fleet CLI itself remains proposed, not implemented.

## User workflow

Keep a household YAML manifest with board identities, desired settings and
links. Keep credentials in ignored local files, referenced by name. An agent
can edit the manifest and run the same Make targets as the owner:

```sh
make fleet-check                 # offline schema, references and secret presence
make fleet-plan                  # authenticated reads; redacted changes, no writes
make fleet-apply                 # apply declared configuration, verify by reading back
make fleet-status                # reachability, identities and configuration drift
```

These names are reserved for a Python CLI in miniframework/tools/fleet,
invoked through `uv run` and Git Bash Make targets. Prefer a small tool with
app adapters over a permanent daemon. Firmware updates stay explicit in
`make ota` / `make tracker-ota`; applying config never flashes or runs a bot.

```yaml
version: 1
trust:
  ca: ../mastomini/mastomini_bots/certs/household-ca.crt
secrets:
  bots_admin: {file: .local/fleet/bots-admin.txt}
  ops_admin: {file: .local/fleet/ops-admin.txt}
boards:
  bots:
    url: https://mastomini-bots.local
    identity: {app: mastomini-bots, mac: 'ac:a7:04:2c:38:b8'}
    auth: {secret: bots_admin}
  ops:
    url: https://ops.local
    identity: {app: issue_tracker, mac: '28:84:85:88:ce:28'}
    auth: {secret: ops_admin}
links:
  sre_tracker:
    from: bots/sre
    to: ops
    credential: {name: sre-bot, scope: triage}
settings:
  bots/sre:
    tracker_close_days: 30
    # Enable flags and posting credentials remain unchanged when omitted.
maintenance:
  restart: {boards: [ops], enabled: true}
  # Standing permission; only effective when that firmware supports restart.
```

The link means: provision or reuse a scoped tracker token, save its secret
locally, then write the tracker URL/token into SRE settings. The user should
never need to carry a token between web pages. Bootstrap needs existing admin
credentials once; discovery alone cannot grant administrative access.

## Contract

- Validate the entire manifest before network writes. Resolve relative paths
  against the manifest. Reject unknown keys, duplicate YAML keys, unresolved
  references and inline secret values. Never interpolate shell commands.
- Verify household TLS and expected app/MAC through public identity endpoints.
  Pin the resolved address for the operation, retaining hostname verification.
  A different device at the same hostname is a refusal, not a new enrollment.
- Own only declared settings. Read, merge and preserve unrelated settings,
  enable flags and runtime memory. Compare the observed config immediately
  before writing; stop if a person changed it. Use revisions/ETags when apps
  support them; read/compare alone has a race and is an interim limitation.
- Plan shows changed field names and redacted values. Secrets never appear in
  logs, diffs, exceptions or receipts. Secret fields masked by an API are
  "unverified", not an empty value to overwrite.
- First apply creates the token before updating bots. Save returned secrets
  atomically to ignored files with restricted access. Later applies reuse
  the saved token and must make zero writes when already converged.
- A token creation timeout is ambiguous: reconcile by token name/id before
  retrying. If the secret was lost, offer explicit revoke/recreate; never
  silently accumulate tokens or revoke a credential a working board uses.
- A failed second board leaves a resumable partial receipt. There is no
  cross-board transaction. Do not claim automatic rollback; preserve enough
  local state to resume safely, and retain old credentials until verification.
- Changes to enable flags, public posting, notifications, destructive resets
  and hardware maintenance must be explicitly present and authorized. Config
  apply must not use a "test" endpoint that sends email, posts, or spends money.
- Owner decision: a configured restart permission is standing authorization.
  Do not ask for approval again on every restart. Allow per-board and bulk
  selection; boards without permission remain monitor/notify only. Keep
  cooldowns, shared-outage suppression and uncertain-outcome pause. A board's
  short-lived execution grant is a protocol detail obtained automatically.
- Preflight the bots' 4000-byte record budget; refuse config that would evict
  runtime state. Surface this limit before apply, not after it forgets history.

## First implementation slice

1. Inventory the existing bots login/settings and tracker token APIs. Add only
   missing capabilities (revision checks and secret-preserving updates), with
   desktop tests. Do not introduce a second admin authentication scheme.
2. Build schema validation, secret resolution, redacted planning and identity
   checks. Use fake HTTP services for wrong identity, TLS failures, missing
   secrets, masked reads, conflicts and oversized bot records.
3. Implement the single `sre_tracker` link and a small explicit SRE setting
   allowlist. Test twice-apply idempotence, token reuse, timeout reconciliation,
   concurrent edits, interrupted local saves and partial multi-board failure.
4. Run against desktop instances, then read-only plan against the real boards.
   Apply the reviewed configuration when requested; verify without sending a
   notice or running a bot. Add collector and notification adapters afterward.

## Improvements worth doing next

The biggest reliability improvement is splitting SRE settings/credentials
from its growing history instead of dropping state to fit one NVS record.
Next, expose config revision and capacity in the admin API so both the UI and
Board Compose can reject unsafe updates. Keep deployment receipts machine
readable (firmware hash, framework commit, board MAC, version and probe result)
so status documents can refer to evidence instead of drifting independently.

Current restart permissions are stored separately from SRE history, but the
general history/settings split is still needed. A future collector polling
loop should refresh trends continuously: the present bot obtains them during
scheduled runs. An unreachable board cannot be rescued by an HTTPS reboot
request; power control would require separate hardware and is not assumed.

Discovery/pairing remains useful later for new boards. It should feed this
same inventory and credential store, rather than becoming a competing setup
workflow. P4 consolidation can wait until the hardware arrives.
