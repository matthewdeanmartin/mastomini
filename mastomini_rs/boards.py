"""The physical board(s) this app runs on, for miniframework's boardsafe.
The household server moved to the P4 on 2026-10-21. The other two profiles have no
board now (their old ones run other apps), so nothing can be written to them until
someone fills in `mac`.
"""
from pathlib import Path

from boardsafe.boards import Board

ROOT = Path(__file__).resolve().parent

BOARDS = {
    'household': Board(
        id='household', name='ESP32-P4-WIFI6 (the household server)', app='mastomini', chip='esp32p4',
        target='riscv32imafc-esp-espidf', flash_size='32MB', bootloader_offset=0x2000,
        hostname='mastomini.local', mac='e8:f6:0a:e3:6f:a2', target_dir='C:/tmp/mmr-p4', baud=921600,
        binary='mastomini-esp32', partitions='partitions.csv',
        web_dir='', root=ROOT, cert='mastomini', ca='certs/household-ca.crt'),
    'p4': Board(
        id='p4', name='ESP32-P4-WIFI6 (spare; unassigned)', app='mastomini', chip='esp32p4',
        target='riscv32imafc-esp-espidf', flash_size='32MB', bootloader_offset=0x2000,
        hostname='mastomini-p4.local', mac='', target_dir='C:/tmp/mmr-p4',
        binary='mastomini-esp32', partitions='partitions.csv',
        web_dir='', root=ROOT, cert='mastomini-p4', ca='certs/household-ca.crt'),
    's3': Board(
        id='s3', name='ESP32-S3 N16R8 (spare; unassigned)', app='mastomini', chip='esp32s3',
        target='xtensa-esp32s3-espidf', flash_size='16MB', bootloader_offset=0x0,
        hostname='mastomini.local', mac='', target_dir='C:/tmp/mmr',
        binary='mastomini-esp32', partitions='partitions.csv',
        after='watchdog_reset',
        web_dir='', root=ROOT, cert='mastomini', ca='certs/household-ca.crt'),
}
