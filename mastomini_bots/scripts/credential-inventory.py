"""Read a private settings backup; print presence/verification, never credentials.

No board writes or messages. --verify uses only authenticated GETs for Mastodon
identity, admin counts and tracker identity. Other credentials stay unverified.
--export-kv writes a PRIVATE raw map for offline migration testing, never stdout.
"""
import argparse
import hashlib
import json
import pathlib
import sys
from urllib.parse import urlsplit

SECRETS = ('admin_key', 'tracker_token', 'ops_safe_key', 'ops_approval_key',
           'notify_ntfy_topic', 'notify_ntfy_token', 'notify_brevo_key')


def nvs_values(path, parser_dir):
    sys.path.insert(0, str(parser_dir))
    from nvs_parser import NVS_Partition
    partition = NVS_Partition('store', bytearray(path.read_bytes()))
    entries = []
    for page in sorted(partition.pages, key=lambda p: p.header['page_index']):
        if page.is_empty:
            continue
        if page.header['crc']['original'] != page.header['crc']['computed']:
            raise ValueError('NVS page CRC mismatch')
        for entry in page.entries:
            if entry.state == 'Written' and not entry.is_empty:
                crc = entry.metadata['crc']
                if crc['original'] != crc['computed']:
                    raise ValueError('NVS entry CRC mismatch')
                entries.append(entry)
    namespaces = {e.data['value'] for e in entries if e.metadata['namespace'] == 0 and e.key == 'bots'}
    values = {}
    for e in entries:
        if e.metadata['namespace'] not in namespaces or e.metadata['type'] != 'string':
            continue
        crc = e.metadata['crc']
        if crc['data_original'] != crc['data_computed']:
            raise ValueError('NVS string CRC mismatch')
        data = b''.join(bytes(child.raw) for child in e.children)[:e.data['size']]
        values[e.key] = data.rstrip(b'\0').decode('utf-8')
    return values


def records(values):
    result = {k[2:]: json.loads(v) for k, v in values.items() if k.startswith('b.')}
    for key, value in values.items():
        if len(key) != 11 or not key.startswith('r'):
            continue
        manifest = json.loads(value)
        if manifest.get('version') != 2:
            raise ValueError('Unsupported bot manifest')
        sections = []
        for name, kind in [('config', 'c'), ('history', 'h')]:
            section = manifest[name]
            text = ''.join(values[f'{key}{kind}{section["bank"]}{i:02x}'] for i in range(section['chunks']))
            raw = text.encode()
            if len(raw) != section['bytes'] or hashlib.sha256(raw).hexdigest() != section['sha256']:
                raise ValueError('Bot snapshot checksum mismatch')
            sections.append(json.loads(text))
        result[manifest['id']] = {**sections[0], **sections[1]}
    return result


def verify(base, token, endpoint, ca):
    import requests
    url = urlsplit(base)
    if url.scheme != 'https' or not url.hostname or url.username or url.password or url.query or url.fragment or url.path not in ('', '/'):
        return 'not checked: HTTPS origin required'
    try:
        local = url.hostname.endswith(('.local', '.lan', '.home.arpa'))
        response = requests.get(base.rstrip('/') + endpoint, headers={'Authorization': 'Bearer ' + token},
                                timeout=15, allow_redirects=False, verify=str(ca) if local else True)
        if response.status_code == 200:
            body = response.json()
            if endpoint.endswith('verify_credentials'):
                valid = isinstance(body, dict) and bool(body.get('id'))
            elif endpoint.endswith('/digest'):
                valid = body.get('schema') == 'mastomini.admin-digest/1'
            else:
                valid = body.get('scope') in ('admin', 'triage', 'report')
            return 'verified read access' if valid else 'unexpected response (not verified)'
        if response.status_code in (401, 403):
            return f'rejected ({response.status_code}): expired, revoked, wrong credential or insufficient scope'
        if response.status_code == 422 and response.json().get('error') == 'This method requires an authenticated user':
            return 'wrong credential type: no authenticated user (422)'
        return f'not verified: HTTP {response.status_code}'
    except requests.exceptions.SSLError:
        return 'not verified: TLS validation failed'
    except (requests.RequestException, ValueError):
        return 'not verified: network, timeout or invalid response'


def inventory(values, check=None):
    rows = []
    for bot, record in sorted(records(values).items()):
        config, settings = record.get('config', {}), record.get('settings', {})
        token = config.get('token', '')
        row = {'bot': bot, 'enabled': bool(config.get('enabled')), 'posting_credential': bool(token)}
        if token and check:
            row['posting_status'] = check(config.get('instance', ''), token, '/api/v1/accounts/verify_credentials')
        row['credentials'] = {name: bool(settings.get(name)) for name in SECRETS if bot == 'sre' or name in settings}
        for name, base, endpoint in [('admin_key', config.get('instance', ''), '/api/mastomini/v1/admin/digest'),
                                    ('tracker_token', settings.get('tracker_url', ''), '/api/v1/whoami')]:
            if settings.get(name) and check:
                row[name + '_status'] = check(base, settings[name], endpoint)
        rows.append(row)
    return {'admin_password_set': bool(values.get('admin')),
            'openrouter_key_set': bool(json.loads(values.get('i.openrouter', '{}')).get('key')),
            'bots': rows,
            'maintenance_connections': [{'board': p['board'], 'enabled': p['enabled'],
                                        'credentials_set': bool(p['safe_key'] and p['approval_key'])}
                                       for p in json.loads(values.get('sre.restart', '[]'))]}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('backup', type=pathlib.Path)
    parser.add_argument('--parser-dir', type=pathlib.Path, default=pathlib.Path('C:/Espressif/frameworks/esp-idf-v5.5.3/components/nvs_flash/nvs_partition_tool'))
    parser.add_argument('--ca', type=pathlib.Path, default=pathlib.Path('certs/household-ca.crt'))
    parser.add_argument('--verify', action='store_true')
    parser.add_argument('--export-kv', type=pathlib.Path)
    args = parser.parse_args()
    try:
        values = nvs_values(args.backup, args.parser_dir)
        if args.export_kv:
            with args.export_kv.open('x', encoding='utf-8') as output:
                json.dump(values, output)
        check = (lambda base, key, endpoint: verify(base, key, endpoint, args.ca)) if args.verify else None
        print(json.dumps(inventory(values, check), indent=2))
    except Exception:
        raise SystemExit('Inventory failed; no credential values printed. Check backup format, CRCs and private output path.') from None


if __name__ == '__main__':
    main()
