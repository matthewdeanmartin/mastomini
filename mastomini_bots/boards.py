"""The physical board(s) this app runs on, for miniframework's boardsafe.
Replacing a board is a deliberate edit to `mac`.
"""
from pathlib import Path

from boardsafe.boards import Board

ROOT = Path(__file__).resolve().parent

BOARDS = {
    's3': Board(
        id='s3', name='ESP32-S3 N16R8 (bots)', app='mastomini_bots', chip='esp32s3',
        target='xtensa-esp32s3-espidf', flash_size='16MB', bootloader_offset=0x0,
        hostname='mastomini-bots.local', mac='ac:a7:04:2c:38:b8', target_dir='C:/tmp/mmb',
        binary='mastomini-bots-esp32', partitions='partitions.csv',
        older_partitions=('partitions-v1.csv',),
        after='watchdog_reset',
        web_dir='', root=ROOT, cert='mastomini-bots', ca='certs/household-ca.crt'),
}
