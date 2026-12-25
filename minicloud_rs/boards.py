"""The physical board(s) this app runs on, for miniframework's boardsafe.
Minicloud has no board now: its C6 (ac:eb:e6:1e:13:40) runs Game Matcher. Fill in
`mac` when it gets another one.
"""
from pathlib import Path

from boardsafe.boards import Board

ROOT = Path(__file__).resolve().parent

BOARDS = {
    'c6': Board(
        id='c6', name='Waveshare ESP32-C6-LCD-1.47 (unassigned)', app='minicloud', chip='esp32c6',
        target='riscv32imac-esp-espidf', flash_size='8MB', bootloader_offset=0x0,
        hostname='minicloud.local', mac='', target_dir='C:/tmp/mcr',
        binary='minicloud-c6', partitions='partitions.csv',
        web_dir='', root=ROOT, cert='minicloud', ca='certs/household-ca.crt'),
}
