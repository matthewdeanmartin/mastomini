"""Exercise USB migration and recovery plans without opening a serial port."""
import importlib.util
import subprocess
import sys
from pathlib import Path

import pytest

SCRIPTS = Path(__file__).resolve().parents[1] / "scripts"
sys.path.insert(0, str(SCRIPTS))
import board  # noqa: E402

MAC = "ac:a7:04:2c:38:b8"


@pytest.fixture
def migration(tmp_path, monkeypatch):
    spec = importlib.util.spec_from_file_location("relayout_under_test", SCRIPTS / "relayout.py")
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    for name in (board.IMAGE, board.TABLE, board.BOOTLOADER):
        (tmp_path / name).write_bytes(b"\xe9" * 32)
    args = ["relayout.py", "--port", "COM15", "--images", str(tmp_path),
            "--backup-dir", str(tmp_path / "backups"), "--confirm-mac", MAC]
    monkeypatch.setattr(sys, "argv", args)
    state = {"mac": MAC, "table": board.BOTS_LAYOUT_V1, "verify": board.BOTS_LAYOUT,
             "commands": [], "short": None, "fail": None}
    monkeypatch.setattr(module, "read_mac", lambda *a, **kw: state["mac"])
    reads = []

    def read_table(*args, **kwargs):
        reads.append(kwargs.get("after", "watchdog_reset"))
        return state["table"] if len(reads) == 1 else state["verify"]

    def run(command, **kwargs):
        state["commands"].append(command)
        operation = next(x for x in ("read_flash", "erase_region", "write_flash") if x in command)
        assert command[command.index("--after") + 1] == "no_reset"
        if state["fail"] == operation:
            raise subprocess.CalledProcessError(1, command)
        if operation == "read_flash":
            offset, size, path = command[command.index(operation) + 1:]
            count = int(size, 16) - (1 if state["short"] == offset else 0)
            Path(path).write_bytes(b"\xff" * count)

    monkeypatch.setattr(module, "read_table", read_table)
    monkeypatch.setattr(module.subprocess, "run", run)
    return module, state, args, reads


def test_migration_backs_up_before_exact_writes(migration):
    module, state, _, reads = migration
    module.main()
    commands = state["commands"]
    assert len(commands) == 4
    for command, offset, size in zip(commands[:2], ("0x9000", "0x410000"), ("0x6000", "0x100000")):
        assert command[command.index("read_flash") + 1:-1] == [offset, size]
        assert Path(command[-1]).stat().st_size == int(size, 16)
    assert commands[2][commands[2].index("erase_region"):] == ["erase_region", "0x520000", "0x2000"]
    writes = commands[3][commands[3].index("write_flash") + 1:]
    assert writes[:4] == ["--flash_mode", "dio", "--flash_size", "16MB"]
    assert writes[4::2] == ["0x0", "0x8000", "0x10000"]
    assert [Path(p).name for p in writes[5::2]] == [board.BOOTLOADER, board.TABLE, board.IMAGE]
    assert reads == ["no_reset", "watchdog_reset"]
    for name in ("nvs", "phy_init", "store", "coredump"):
        assert board.BOTS_LAYOUT[name] == board.BOTS_LAYOUT_V1[name]


@pytest.mark.parametrize("table,mac,message", [
    (board.MASTOMINI_LAYOUT, MAC, "runs mastomini"),
    (board.BOTS_LAYOUT_V1, "ac:a7:04:2c:29:9c", "runs mastomini"),
    (board.BOTS_LAYOUT, MAC, "already has the OTA layout"),
    ({}, MAC, "not the first"),
    (board.BOTS_LAYOUT_V1, "11:22:33:44:55:66", "confirm-mac"),
])
def test_refusal_never_writes(migration, table, mac, message):
    module, state, _, _ = migration
    state.update(table=table, mac=mac)
    with pytest.raises(SystemExit, match=message):
        module.main()
    assert state["commands"] == []


def test_dry_run_only_identifies(migration):
    module, state, args, reads = migration
    args.append("--dry-run")
    module.main()
    assert state["commands"] == []
    assert reads == ["no_reset"]


@pytest.mark.parametrize("layout", [board.BOTS_LAYOUT_V1, board.BOTS_LAYOUT])
def test_backup_only_reads_data_and_restarts_without_flash_writes(migration, layout):
    module, state, args, reads = migration
    args.append("--backup-only")
    state["table"] = state["verify"] = layout
    module.main()
    assert len(state["commands"]) == 2
    assert all("read_flash" in command for command in state["commands"])
    assert reads == ["no_reset", "watchdog_reset"]


@pytest.mark.parametrize("offset", ["0x9000", "0x410000"])
def test_short_backup_prevents_all_writes(migration, offset):
    module, state, _, _ = migration
    state["short"] = offset
    with pytest.raises(SystemExit, match="incomplete"):
        module.main()
    assert all("read_flash" in command for command in state["commands"])


def test_backup_command_failure_prevents_all_writes(migration):
    module, state, _, _ = migration
    state["fail"] = "read_flash"
    with pytest.raises(subprocess.CalledProcessError):
        module.main()
    assert len(state["commands"]) == 1


def test_verification_failure_does_not_attempt_destructive_recovery(migration):
    module, state, _, _ = migration
    state["verify"] = {}
    with pytest.raises(SystemExit, match="did not read back"):
        module.main()
    assert len(state["commands"]) == 4


@pytest.mark.parametrize("name,limit", [(board.IMAGE, board.APP_LIMIT), (board.TABLE, 0x1000),
                                       (board.BOOTLOADER, 0x8000)])
def test_invalid_artifacts_stop_before_board_access(migration, name, limit, monkeypatch):
    module, state, args, _ = migration
    image = Path(args[args.index("--images") + 1]) / name
    with image.open("wb") as stream:
        stream.truncate(limit + 1)
    monkeypatch.setattr(module, "read_mac", lambda *a, **kw: pytest.fail("opened board"))
    with pytest.raises(SystemExit, match="oversized image"):
        module.main()
    assert state["commands"] == []


@pytest.mark.parametrize("layout,allowed", [(board.BOTS_LAYOUT, True),
                                           (board.BOTS_LAYOUT_V1, False),
                                           (board.MASTOMINI_LAYOUT, False), ({}, False)])
def test_usb_recovery_only_writes_ota_slot_and_selection(tmp_path, monkeypatch, layout, allowed):
    spec = importlib.util.spec_from_file_location("deploy_under_test", SCRIPTS / "deploy.py")
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    image = tmp_path / board.IMAGE
    image.write_bytes(b"\xe9" * 32)
    monkeypatch.setattr(sys, "argv", ["deploy.py", "--port", "COM15", "--image", str(image)])
    monkeypatch.setattr(module, "read_mac", lambda *a, **kw: MAC)
    monkeypatch.setattr(module, "read_table", lambda *a, **kw: layout)
    commands = []
    monkeypatch.setattr(module.subprocess, "run", lambda command, **kw: commands.append(command))
    if not allowed:
        with pytest.raises(SystemExit, match="REFUSED"):
            module.main()
        assert commands == []
        return
    module.main()
    assert len(commands) == 2
    assert commands[0][commands[0].index("erase_region"):] == ["erase_region", "0x520000", "0x2000"]
    assert commands[1][commands[1].index("write_flash"):] == [
        "write_flash", "--flash_mode", "dio", "--flash_size", "16MB", "0x10000", str(image)]
