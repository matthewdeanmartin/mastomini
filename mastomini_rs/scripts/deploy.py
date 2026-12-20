"""Upgrade the application on a board that already runs mastomini.

Writes ONLY the application at 0x10000, after checking that the board has
exactly the mastomini partition layout. Household data (the `store` NVS
partition), avatars, Wi-Fi config, bootloader and partition table are never
written. No erase, no recovery, no serial monitor.
"""
import argparse
import pathlib
import subprocess
import re
import tempfile

from board import APP_LIMIT, MASTOMINI_LAYOUT, PROFILE, check_image, describe, esptool, parse_table


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--port', required=True)
    parser.add_argument('--image', type=pathlib.Path, required=True)
    parser.add_argument('--expected-mac', help='Require the selected physical board')
    parser.add_argument('--baud', type=int, default=115200)
    parser.add_argument('--dry-run', action='store_true', help='Print the plan without opening the port')
    args = parser.parse_args()
    image = args.image.resolve()
    check_image(image, APP_LIMIT)
    data = image.read_bytes()
    if len(data) < 24 or data[:1] != b'\xe9' or int.from_bytes(data[12:14], 'little') != {'esp32p4': 18, 'esp32s3': 9}[PROFILE['chip']]:
        parser.error('Not an Espressif application image')
    print(f'Plan: verify the mastomini partition layout on {args.port}, then write {image} at 0x10000 only.')
    print('Household store, media, Wi-Fi config, bootloader and partition table will not be written.')
    if args.dry_run:
        return
    # Read the identity and partition table in one session. Keep the chip
    # in the bootloader until the verified app write, without a second reset.
    tool = esptool(args.port)
    before = tool[:tool.index('--after')]
    with tempfile.TemporaryDirectory() as folder:
        path = pathlib.Path(folder) / 'table.bin'
        probe = subprocess.run([*before, '--after', 'no_reset', 'read_flash', '0x8000', '0x1000', str(path)],
                               capture_output=True, check=True, encoding='utf-8')
        mac = re.search(r'^(?:BASE )?MAC:\s*([0-9a-f:]{17})\s*$', probe.stdout, re.I | re.M)
        if args.expected_mac and (not mac or mac.group(1).lower() != args.expected_mac.lower()):
            raise SystemExit('REFUSED: chip MAC did not match the selected board. Nothing written.')
        table = parse_table(path.read_bytes())
        print('Chip identity:', mac.group(1) if mac else 'unknown')
    if table != MASTOMINI_LAYOUT:
        raise SystemExit('REFUSED: the board does not have the mastomini partition layout.\n'
                         f'Found:\n{describe(table)}\n'
                         'Use the first-install procedure (DEPLOY.md) only for a board that has never run mastomini.')
    if image.read_bytes() != data:
        raise SystemExit('REFUSED: image changed during verification.')
    subprocess.run([*tool, '--before', 'no_reset', '--baud', str(args.baud), 'write_flash', '--flash_mode', 'dio', '--flash_size', PROFILE['flash_size'],
                    '0x10000', str(image)], check=True)
    print('Application updated. The board restarts; household data was not touched.')


if __name__ == '__main__':
    main()
