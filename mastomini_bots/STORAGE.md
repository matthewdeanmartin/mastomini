# Bot storage, version 2

Configuration/credentials and runtime history have independent limits:
8 KiB for configuration and 16 KiB for history per bot. Serialized UTF-8
sections are split into strings no larger than 3500 bytes, below NVS's
4000-byte string limit. NVS keys remain at most 15 bytes. These are logical
records in the existing `store` partition; no data partition moves or erasure.

Each section has two reusable banks. A save writes only changed sections to
their inactive bank, verifies every chunk by reading it back, then commits a
single manifest containing both section references, lengths and SHA-256 hashes.
The manifest includes the full bot ID so a hashed-key collision fails closed.
An interrupted save leaves the previous manifest and its chunks readable.
Unchanged history does not rewrite settings or credentials. Identical saves
write nothing. Oversized sections are refused before any write; the service
reports the failure instead of deleting arbitrary memory to make space.
Individual bots' intentional bounded-history policies still apply.

SRE keeps its daily observations and up to sixteen short check transitions
together in the existing 4 KiB `health_history` budget. Old events are removed
first when the byte limit is reached. Events name the check, observation time,
previous successful probe when known, and at most 160 characters of evidence.
No full health responses or extra log copies are stored. Confirmation counters
for twelve boards add at most 2 KiB (`sre_confirmation`); they survive posting
failures and do not count retries within the same schedule slot twice.

Wi-Fi and observer latency need two bad readings to warn and two healthy
readings to clear. Wi-Fi clears with a 3 dB margin relative to either the
board's warning threshold or its baseline captured when the warning began.
Latency warns at 5 seconds and clears below 4 seconds. A failed health request
gets one confirmation retry using the transport's existing timeouts. Crash,
allocation and application failure findings remain immediate. Connection-test
buttons do not change confirmation state or history.

## Booster review checkpoints

Booster uses synchronous scheduler checkpoints before model calls and before
posting a comment. These use the same verified, atomic record store; a missing
or failed checkpoint stops the run before the external call. Network requests
do not hold the service lock.

The `ledger_v2` state records decisions by server, account and status ID,
including skips, existing interactions and evaluations whose responses were
lost. An interrupted evaluation is never repeated. Saved positive verdicts
resume their unfinished actions without another model call. An uncertain
comment attempt is reconciled against account reply history but never blindly
resent. This favors missing an interaction over duplicating one.

Records expire only when their original posts are outside the 24-hour window.
A monotonic saved time floor prevents clock rollback from reopening expired
posts. The ledger allows at most 64 records and a 12 KiB serialized state budget;
at capacity, new evaluations stop until records expire, rather than evicting
still-eligible decisions. Existing cursor/range progress migrates without
reopening previously handled posts. Account changes use separate namespaces.

Startup reads legacy `b.<id>` records and migrates them additively. It preserves
credentials, settings, enabled flags, schedule cursors, run counts and state.
Legacy records remain frozen migration backups. A corrupt/unsupported v2
manifest is an error, not permission to resurrect stale legacy credentials.

**Downgrades:** firmware predating v2 cannot read the current snapshots. Do
not flash it over this store: its frozen legacy schedule/settings may be stale.
Use firmware that understands v2, or a deliberate offline export/conversion
and restore. Future OTA images must preserve v2 read compatibility or add an
explicit migration policy. The one-time USB installation starts in ota_0;
there is no pre-v2 fallback image in ota_1.

Validation includes interruption at every chunk/manifest write, restart and
retry, Unicode boundaries, unchanged-section writes, overflow without loss,
checksum errors, future versions and bounded bank reuse. `check_migration`
can compare every field against a private KV backup without printing values.

Private backups stay in `.local/`. Credential inventory prints presence and
read-access results only:

```sh
make credential-inventory BACKUP=.local/layout-backups/...-store-0x410000.bin
make credential-inventory BACKUP=.local/layout-backups/...-store-0x410000.bin VERIFY=--verify
```

The optional verification performs GET requests only. It does not post, send
notifications, spend model credits, obtain restart grants or rotate keys.
Presence is not validity; account identity read access does not prove posting
scope. Backups contain credentials and must not be committed or shared.
