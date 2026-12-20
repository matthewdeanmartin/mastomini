"""Credential diagnostics must not return credentials or call write endpoints."""
import importlib.util
import json
from pathlib import Path

import pytest

spec = importlib.util.spec_from_file_location('inventory', Path(__file__).resolve().parents[1] / 'scripts' / 'credential-inventory.py')
inventory = importlib.util.module_from_spec(spec)
spec.loader.exec_module(inventory)


def test_inventory_returns_presence_and_read_status_not_secret_values():
    values = {'admin': 'password-verifier', 'i.openrouter': json.dumps({'key': 'openrouter-secret'}),
              'b.sre': json.dumps({'config': {'enabled': True, 'instance': 'https://mastomini.local', 'token': 'posting-secret'},
                                   'settings': {'admin_key': 'admin-secret', 'tracker_token': 'tracker-secret',
                                                'tracker_url': 'https://ops.local', 'notify_brevo_key': 'brevo-secret'}})}
    calls = []
    def check(base, key, path):
        calls.append((base, path))
        return 'verified read access'
    report = inventory.inventory(values, check)
    text = json.dumps(report)
    for secret in ('password-verifier', 'openrouter-secret', 'posting-secret', 'admin-secret', 'tracker-secret', 'brevo-secret'):
        assert secret not in text
    assert report['bots'][0]['credentials']['admin_key'] is True
    assert calls == [('https://mastomini.local', '/api/v1/accounts/verify_credentials'),
                     ('https://mastomini.local', '/api/mastomini/v1/admin/digest'),
                     ('https://ops.local', '/api/v1/whoami')]


@pytest.mark.parametrize('base', ['http://board.local', 'https://user:password@board.local', 'https://board.local/path', 'https://board.local/?secret=x'])
def test_refuses_unsafe_origins_before_network(base, monkeypatch):
    import requests
    monkeypatch.setattr(requests, 'get', lambda *a, **kw: pytest.fail('unexpected network request'))
    assert 'HTTPS origin required' in inventory.verify(base, 'secret', '/api/v1/whoami', Path('ca.crt'))


def test_verification_disables_redirects_and_distinguishes_auth_failure(monkeypatch):
    import requests
    from types import SimpleNamespace
    def get(url, **kwargs):
        assert kwargs['allow_redirects'] is False
        assert kwargs['verify'] == 'ca.crt'
        return SimpleNamespace(status_code=401)
    monkeypatch.setattr(requests, 'get', get)
    assert inventory.verify('https://ops.local', 'TOP-SECRET', '/api/v1/whoami', Path('ca.crt')).startswith('rejected (401)')


def test_wrong_user_token_is_not_reported_as_expired(monkeypatch):
    import requests
    from types import SimpleNamespace
    monkeypatch.setattr(requests, 'get', lambda *a, **kw: SimpleNamespace(
        status_code=422, json=lambda: {'error': 'This method requires an authenticated user'}))
    status = inventory.verify('https://mastomini.local', 'secret', '/api/v1/accounts/verify_credentials', Path('ca.crt'))
    assert status == 'wrong credential type: no authenticated user (422)'


def test_v2_snapshot_overrides_legacy_and_refuses_corrupt_chunks():
    import hashlib
    root = 'r0123456789'
    values = {'b.sre': json.dumps({'config': {'token': 'old-secret'}})}
    manifest = {'version': 2, 'id': 'sre'}
    for name, kind, data in [('config', 'c', {'config': {'token': 'new-secret'}, 'settings': {}}),
                              ('history', 'h', {'runs': 7, 'state': {'note': '🐈'}})]:
        raw = json.dumps(data, ensure_ascii=False)
        values[root + kind + '000'] = raw
        manifest[name] = {'bank': 0, 'chunks': 1, 'bytes': len(raw.encode()),
                          'sha256': hashlib.sha256(raw.encode()).hexdigest()}
    values[root] = json.dumps(manifest)
    assert inventory.records(values)['sre']['config']['token'] == 'new-secret'
    assert inventory.records(values)['sre']['runs'] == 7
    values[root + 'h000'] += ' '
    with pytest.raises(ValueError, match='checksum'):
        inventory.records(values)
