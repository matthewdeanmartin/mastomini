# mastomini: agent notes

Three programs for household boards: a small Mastodon-compatible server, the bots that post to it,
and a file cloud. Built on miniframework, which must be cloned beside this repo
(`../microcontroller`). The bots' tests also need `../nanacoin`.

## Where things are

| Path | What |
|---|---|
| `mastomini_rs/` | The server. `src/domain/` is the rules and storage, `src/api/` the routes, `src/bin/esp32/` the board |
| `mastomini_ui/` | Its household app |
| `mastomini_bots/, mastomini_bots_ui/` | The bots and their admin site |
| `minicloud_rs/, minicloud_ui/` | File storage, MQTT and a kitchen screen |
| `spec/api-coverage.json` | Every REST endpoint, with the source files it was reviewed against |
| `docs/` | The public manual |

## Commands (Git Bash)

```sh
make -C mastomini_rs check     # each program has its own full gate
make -C mastomini_bots check
make -C minicloud_rs check
make -C mastomini_rs run-web   # the server and its app on this PC
```

## The board

- `mastomini_rs`: the household server is an ESP32-P4, MAC `e8:f6:0a:e3:6f:a2`, `mastomini.local`.
  `make firmware` and `make update` mean this board (`BOARD=household`). The posts are real.
- `mastomini_bots`: an ESP32-S3, MAC `ac:a7:04:2c:38:b8`, `mastomini-bots.local`. After the first
  USB install, `make ota` updates it over Wi-Fi.
- `minicloud_rs`: no board today. Its C6 now runs Game Matcher; do not flash that one.

Board work follows [../microcontroller/miniframework/docs/BOARDS.md](../microcontroller/miniframework/docs/BOARDS.md): `make firmware`,
`make image-check`, `make update PORT=`, `make undo PORT=`, `make probe ADDRESS=`.
**Never flash, erase, restart or relayout a board unless the owner asked for that in this
conversation.**

## Rules

- **Stored records must survive every update.** Append fields and give new record kinds new keys. Test by opening data the previous firmware wrote.
- Changing a file listed in `spec/api-coverage.json` fails `make api-coverage` until you review its routes and acknowledge it. Read the diff first; the check exists for that.
- Before writing something general, look in miniframework (`docs/RECIPES.md`, "Share code between apps"). Do not copy it here.
- The bots can spend money (LLM calls) and post in public. Use the mocks in tests.

Leave commits, branches and tags to the owner unless asked. No co-author or generated-by lines.
