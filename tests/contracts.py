"""Run with Python 3.10+ and jsonschema 4.x."""
import json
import unittest
from datetime import datetime
from pathlib import Path

from jsonschema import Draft202012Validator as Validator, FormatChecker, ValidationError

root = Path(__file__).resolve().parents[1]


def load(name):
    return json.loads((root / (name + '.json')).read_text(encoding='utf-8'))


def validate(name, data):
    schema = load('schema/' + name + '.schema')
    Validator(schema, format_checker=FormatChecker()).validate(data)


def snapshot(data, ids):
    validate('status-output', data)
    if [row['id'] for row in data['results']] != ids or len(set(ids)) != len(ids):
        raise ValueError('inventory mismatch')
    for row in data['results']:
        validate('host-report', row)
        if row['observed_at'] is not None:
            datetime.fromisoformat(row['observed_at'].replace('Z', '+00:00'))
        volumes = row['disks'] or []
        if len({d['id'] for d in volumes}) != len(volumes):
            raise ValueError('duplicate volume')
        pairs = [(row['memory_available_bytes'], row['memory_total_bytes'])]
        pairs.extend((d['available_bytes'], d['total_bytes']) for d in volumes)
        if any(a is not None and t is not None and a > t for a, t in pairs):
            raise ValueError('impossible capacity')


class Contracts(unittest.TestCase):
    def test_schemas(self):
        for path in (root / 'schema').glob('*.json'):
            Validator.check_schema(json.loads(path.read_text(encoding='utf-8')))
        self.assertEqual(load('schema/host-report.schema')['oneOf'],
                         load('schema/status-output.schema')['$defs']['host']['oneOf'])

    def test_manifest(self):
        module = load('module')
        validate('module', module)
        self.assertEqual(module['repository'].split('/')[1], module['executable'])
        self.assertEqual(sorted(t['id'] for t in module['tools']), ['check.argus', 'check.argus_query', 'check.ip', 'check.list', 'check.status'])
        for change in [dict(args=['run']), dict(product='Other'), dict(executable='../demo')]:
            with self.assertRaises(ValidationError):
                validate('module', module | change)

    def test_inputs(self):
        validate('list-input', {})
        for x in [{}, dict(scope='local'), dict(scope='host', id='office'), dict(scope='host',id='local-1'), dict(scope='fleet')]:
            validate('status-input', x)
        for x in [dict(scope='host',id='local'), dict(scope='host'), dict(id='office'), dict(scope='fleet', id='office'),
                  dict(scope='host', id='-o'), dict(scope='host', id='user@example'),
                  dict(scope='host', id='127.0.0.1'), dict(command='whoami')]:
            with self.assertRaises(ValidationError):
                validate('status-input', x)

    def test_samples(self):
        inventory = load('fixtures/list')
        validate('list-output', inventory)
        snapshot(load('fixtures/local'), ['local'])
        snapshot(load('fixtures/host'), ['office'])
        snapshot(load('fixtures/fleet'), inventory['hosts'])

    def test_invalid_output(self):
        data = load('fixtures/local')
        good = data['results'][0]
        for change in [dict(cpu_usage_percent=101), dict(cpu_usage_percent=None),
                       dict(memory_available_bytes=10**12), dict(observed_at='2026-02-30T00:00:00Z'),
                       dict(ip='example'), dict(state='timeout'), dict(error_code='UNKNOWN'),
                       dict(disks=[dict(id='vol1', available_bytes=2, total_bytes=1)])]:
            with self.assertRaises((ValidationError, ValueError)):
                snapshot(data | dict(results=[good | change]), ['local'])
        with self.assertRaises(ValueError):
            snapshot(load('fixtures/fleet'), ['office'])


if __name__ == '__main__':
    unittest.main()
