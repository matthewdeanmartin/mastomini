# Install mastomini on a board

The household server is an ESP32-P4, MAC `e8:f6:0a:e3:6f:a2`, at `mastomini.local`. The commands mean
that board unless you say otherwise (`BOARD=household`). `BOARD=p4` and `BOARD=s3` build test images
for boards that do not exist today.

[The board guide](../../microcontroller/miniframework/docs/BOARDS.md) explains the commands. What was installed before is in
[DEPLOY_LOG.md](DEPLOY_LOG.md).

## Update

In Git Bash, in `mastomini_rs/`:

```bash
make check                              # the same gate as GitHub
make firmware
make image-check
make update PORT=COM19
make boot-log PORT=COM19                # note the accounts and statuses it counts
make probe-board ADDRESS=192.168.1.164  # by address: names are slow to resolve on Windows
make board-version ADDRESS=192.168.1.164
```

`make undo PORT=COM19` puts the previous firmware back. Accounts, posts, media and Wi-Fi are not
touched by either.

`make probe-board` is read-only. It also proves that the board presents this build's certificate.
`make board-version` says whether the board runs this working tree, so you can also ask it first.

## Rules

- Never create accounts, register apps or post anything to prove a deployment.
- Never print `.env`, tokens or the contents of a backup. Backups hold posts and password hashes.
- Do not watch the board with `espflash`, `idf.py monitor` or a terminal program. Their reset can
  leave it in download mode. Use `make boot-log`.
- If the household CA is missing from `.local/ca` on this computer, stop and ask. Never let a build
  create a second one.

## When something looks wrong

| Symptom | Action |
|---|---|
| A refusal about MAC, layout or marker | Wrong board or wrong build. Stop; do not work around it. |
| The boot log shows a store error, or crashes before `Wi-Fi up` | Do not erase anything; the data may be recoverable. Try `make undo`. |
| `accounts` or `statuses` dropped to 0 after an update | Stop. Do not set the board up again. Keep the log. |
| `setup mode` after an update | It cannot join its Wi-Fi any more: changed router, or out of range. |
| `the chip is in download mode` | Run `make boot-log` again. If it repeats, unplug and replug the cable. |
| Only `mastomini.local` fails, the address works | A name problem on the network. `make probe-mdns ADDRESS=...` tells which. |
| The certificate check fails | Look at `certs/` and run `make certs-check`. Do not rotate certificates. |

## A brand-new board

**Never do this to a board that already runs mastomini.** The scripts refuse it. `scripts/install.py` copies the whole flash to `../.local/board-backups/`
before it writes, and needs the board's MAC:

```bash
make firmware BOARD=s3
make install BOARD=s3 PORT=COMn MAC=aa:bb:cc:dd:ee:ff
```

Then record the board in `boards.py` and in the table below.

### First-time setup (the household does this)

After a first install the board is unprovisioned. Do not create the household
yourself unless the user gave you the owner's username and password for that
purpose. The household does it like this:

1. **Wi-Fi** (only if the boot log said setup mode): on a phone, join the Wi-Fi
   network `mastomini-setup`. The setup page opens by itself (or open
   `http://192.168.4.1/`). Pick the home network, type its password, and tap
   **Join network**. The page then shows the board's address on the home
   network, e.g. `http://192.168.1.161/`.
2. **Household**: tap **Create your household** (or visit the board's address
   from any browser on the home network). Enter a household name, a username
   and a password. That account is the owner.
3. **Family**: **Invite your family** opens the household app at `/app/`;
   sign in as the owner and create invite links.

The `mastomini-setup` network closes about two minutes after the household is
created; the phone then goes back to the home network.

### Put a full backup back

The backup made by `install.py` restores the board exactly as it was:

```bash
/c/Espressif/python_env/idf5.5_py3.11_env/Scripts/python.exe -m esptool \
  --chip esp32s3 --port "$PORT" --after watchdog_reset   write_flash 0x0 ../.local/board-backups/<file>.bin
```

## Move the household to another board

Proven 2026-10-21, ESP32-S3 → ESP32-P4 (spec/board_migration_plan.md, path
2, with lessons learned and wanted features). The household's name,
certificate, tokens and passwords move, so phones, apps and bots stay
signed in. The source board is never written: **rollback is powering it
back on** (and powering the target off). Downtime is under a minute; the
risk is writes to the source between the export and unplugging it.

Before the day:

1. **Both boards on the same schema-capable firmware.** The target must run
   firmware with the import fix (2026-10-21; older firmware answers 413 to
   any real household's archive). The source only needs `admin/export`.
2. **Rehearse on the target with throwaway data**: seed it
   (`loadtests/seed_board.py`), `make move-export` it, erase, `make
   move-import` it back, check a seeded token still works. It costs ten
   minutes and found the 413 before the household was at stake.
3. **Owner sessions**: the export signs in as the owner, and a ninth
   session evicts their least recently used device. Revoke a stale device
   first if `/me/devices` shows 8.

On the day (target on USB; the source only needs the network):

```bash
make firmware                        # the household name + certs/, HTTP/2
# Flash the app and erase store, media, coredump (keep nvs: the target's
# Wi-Fi), leaving the chip in its bootloader: it must not claim
# mastomini.local while the source still serves. MAC and layout checked first.
#   esptool ... -b 921600 --after no_reset write_flash 0x10000 <app>
#   esptool ... --after no_reset erase_region 0x410000 0x800000 (and media, coredump)
make move-export ADDRESS=<source ip>   # .local/move/: archive, passphrase, token
#   esptool --chip esp32p4 -p COM19 --after hard_reset run     # boot the target
make move-import ADDRESS=<target ip> FILE=../.local/move/<file>.mmexport
```

Then, at once: **unplug the source.** Verify: `make probe-board` and
`make board-version` at the target's address; `/api/mastomini/v1/status`
shows the source's `accounts`/`statuses`; `/.well-known/ops/health`; a
member's device still loads its timeline. Update *Known boards*, and move
the DHCP reservation (or `make reissue-cert` for the new IP: the certificate
names the old one). The archive in `.local/move/` holds password and token
hashes: keep it private, and keep it at all while it is the only copy of the
household from before the move (it is, once the source board is reused;
full flash backups over USB are too slow to be a routine step).

## Known boards

| MAC | Installed | Previous contents | Backup | Last known address |
|---|---|---|---|---|
| `ac:a7:04:2c:29:9c` (ESP32-S3 N16R8, COM11 on the build PC). **Retired 2026-10-21** (household moved to the P4, procedure C) and **repurposed the same day for party** (`microcontroller/party`, `party.local`, full erase, no backup at the owner's request). Not a mastomini board any more. Provisioned 2026-09-23 through the setup page with the owner from the repo-root `.env`; Wi-Fi saved on the board | 2026-09-23, procedure B | MicroPython 1.19.1 with an LED demo `main.py`; no household data | `.local/board-backups/aca7042c299c-20260923-081302-full16MB.bin`, sha256 `d73b6dd5…6fb15` | 192.168.1.161 (DHCP; may change) |

| `e8:f6:0a:e3:6f:a2` (Meshnology/Waveshare ESP32-P4-WIFI6, ESP32-C6 Wi-Fi over SDIO, CH343 COM19). **Household board since 2026-10-21** (procedure C): `make firmware` and `make update`, `mastomini.local`, certificates in `certs/`. Before that a test board (`mastomini-p4.local`, `certs-p4/`, seeded) | 2026-10-09, manual esptool install (owner declined the backup) | nanacoin P4 test deploy (owner: not needed; nanacoin can be redeployed) | none | 192.168.1.164 (DHCP) |

Add a row after every first install. Update the address when it changes.
