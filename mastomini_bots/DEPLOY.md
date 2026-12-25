# Install mastomini-bots on its board

One board: an ESP32-S3 N16R8, MAC `ac:a7:04:2c:38:b8`, at `mastomini-bots.local`. It holds the bots'
settings, keys and memory. It is not the mastomini server; the scripts refuse that one.

[The board guide](../../microcontroller/miniframework/docs/BOARDS.md) explains the commands. What was installed before is in
[DEPLOY_LOG.md](DEPLOY_LOG.md).

## Update over Wi-Fi (the normal way)

In Git Bash, in `mastomini_bots/`:

```bash
make check                                       # the same gate as GitHub
make ota                                         # build, sign, send, and wait for the result
make probe-board ADDRESS=mastomini-bots.local
```

The board runs the new version on trial for a minute and goes back to the old one by itself if it is
not healthy. This needs the household's signing key in
`../../microcontroller/miniframework/.local/ota/` and `MASTOBOTS_OTA_KEY` in `.env`. Never print or
replace either.

## Update over USB

For when Wi-Fi updates are not possible:

```bash
make firmware
make image-check
make update PORT=COM15
make boot-log PORT=COM15       # must still say "admin password set"
make probe-board ADDRESS=192.168.1.162
```

`make undo PORT=COM15` puts the previous firmware back. How stored data survives updates and
downgrades: [STORAGE.md](STORAGE.md).

## Rules

- Never set the admin password, save settings, enter keys, turn a bot on or press **Run now** to prove
  a deployment. Bots post in public, and some spend money.
- Never print `.env`, keys, the CA's private key or the contents of a backup.
- Do not watch the board with `espflash`, `idf.py monitor` or a terminal program. Their reset can
  leave it in download mode. Use `make boot-log`.
- Wi-Fi settings are compiled in; this board has no setup network. The build reads them from `.env`,
  `../.env` or `../mastomini_rs/.env`.
- `make certs` uses mastomini's household CA. If it says there is none, stop and ask.

## When something looks wrong

| Symptom | Action |
|---|---|
| A refusal about MAC, layout or marker | Wrong board or wrong build. Stop; do not work around it. |
| `no Wi-Fi credentials in this build` | Add them to `.env` and build again. |
| `could not join` | It keeps trying. Weak signal, a router that is restarting, or wrong credentials. |
| `the chip is in download mode` | Run `make boot-log` again. If it repeats, unplug and replug the cable. |
| A crash or store error before `Wi-Fi up` | Do not erase anything; the settings may be recoverable. Try `make undo`. |
| After an update the boot log says the admin password is not set | Stop. Do not open the admin site. |
| The certificate check fails | Run `make certs`, which checks without replacing. Never rotate the CA. |

## Forgotten admin password

Identify the bots board by MAC and port, pass `make check`, then run:

```bash
bash scripts/recover-admin.sh COM15
make boot-log PORT=COM15
make probe-board ADDRESS=192.168.1.162
```

Use the actual port/address. The wrapper generates a random, non-secret
recovery identifier and uses the normal app-only upgrade with its board and
partition protections. On first boot, before serving HTTP, the firmware
deletes only the `admin` verifier and saves an `admin_reset` marker. Bot
settings, Mastodon/OpenRouter keys and bot memory remain intact. If either
operation fails, startup fails; setup is not exposed until recovery commits.

The owner should promptly open `/app/`, refresh, and choose the new password.
The minimum is four characters, with no character-type rules. Existing
passwords still work after an ordinary upgrade. Login throttling and salted
password hashing remain enabled.

The same recovery image will not clear a replacement password on later
reboots: its identifier already matches the durable marker. Normal builds
have no recovery identifier. Do not put `MASTOMINI_BOTS_RESET_ADMIN_ONCE` in
`.env`; it is intentionally accepted only from the build process environment.
For another recovery, rerun the wrapper to generate a fresh identifier.
There is no unauthenticated network reset endpoint or built-in password.

## The status light

`MASTOMINI_BOTS_STATUS_LED_PIN=48` enables a single WS2812 GRB LED on GPIO48;
`38` selects GPIO38. Unset, `off`, or invalid settings leave it disabled.
Use only a pin appropriate for the board; no autodetection or pin scanning
is possible because a WS2812 gives no acknowledgement. A board with no LED
on the selected pin still serves the app and runs its bots. An RMT/thread
failure disables only the light. Generic builds default to off, and the
bots setting is separate from mastomini's setting.

- White for 1.5 seconds at boot, then a gap and flashes: reset class,
  1 power-on, 2 software, 3 crash, 4 watchdog,
  5 brownout, 6 other. The serial log names the reset cause too.
- Pulsing blue: no Wi-Fi address yet (including reconnecting).
- Cyan Morse phrase, then three green blinks: both admin server tasks executed queued
  probes within 15 seconds and the scheduler completed a pass within 5 seconds.
  These are real task callbacks, not a timer claiming that everything is alive.
- Amber: a bot job is in progress, the clock is unset, or an outbound/request
  failure occurred in the last 30 seconds. A long-running or stuck bot job
  stays amber; green never promises that credentials or a remote server work.
- Red: startup failed, or a required task stopped reporting progress.
  LED output can also freeze or go dark on severe crashes or power faults.

The light has its own low-priority task, no service lock, and dim output
(at most 12/255). Its hardware writes wait at most 20 ms before disabling
the driver; they never block the scheduler or admin request handlers.

## A brand-new board

**Never do this to a board that already runs mastomini-bots.** The scripts refuse it. `scripts/install.py` copies the whole flash to
`../.local/board-backups/` before it writes:

```bash
make firmware
make install PORT=COMn MAC=aa:bb:cc:dd:ee:ff
```

Then record the board in `boards.py` and in the table below.

### Hand over to the admin

After a **first install** the board has no admin password, and **the first
person to open the admin app sets it**. Tell the admin straight away, with the
address from `make boot-log`, so nobody else on the network claims the board first:

1. Open `https://mastomini-bots.local/app/`, or `http://192.168.x.y/app/` on a
   device that does not trust the household CA yet (it can download it at
   `/ca`). Choose the admin password.
2. **Device → OpenRouter**: only for the LLM bots. Add a key made at
   openrouter.ai with a credit limit.
3. On mastomini: make a member for each bot that should have its own name,
   sign in as that member, and make an API key under **My account → API keys**.
4. **Bots → Settings**: the server (`https://mastomini.local`), the key and
   the bot's own settings. Then **Check API key**, then turn the bot on.

Bots start **off** and stay off until the admin turns them on. An update keeps the password, the settings and the keys. Admin sessions
live in RAM, so the admin signs in again after any restart.

### Put a full backup back

The backup made by `install.py` restores the board exactly as it was. Check the MAC in
the backup's file name against the attached board first:

```bash
/c/Espressif/python_env/idf5.5_py3.11_env/Scripts/python.exe -m esptool \
  --chip esp32s3 --port "$PORT" --after watchdog_reset write_flash 0x0 ../.local/board-backups/<file>.bin
```

## Known boards

| MAC | Installed | Previous contents | Backup | Last known address |
|---|---|---|---|---|
| `ac:a7:04:2c:38:b8` | 2026-09-26, bots 0.1.0 | factory/vfs layout (details below) | `aca7042c38b8-20260926-170416-full16MB.bin` | `192.168.1.162` (COM15) |

Add a row after every first install, and add the MAC to nothing else: only
mastomini boards go in `MASTOMINI_BOARDS`. Update the address when it changes.
