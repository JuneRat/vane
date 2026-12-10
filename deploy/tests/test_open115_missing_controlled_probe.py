import copy
import hashlib
import io
import json
from pathlib import Path
import tempfile
import unittest

import open115_missing_controlled_probe as p


class Fake:
    def __init__(self):
        self.root = '3573873981821813891'
        self.source = '9007199254740993'
        self.objects = {self.source: dict(id=self.source, parent=self.root,
            name='PRIVATE-SOURCE', kind='1', size='12', sha1='A' * 40,
            available='1', complete='1')}
        self.parents = {self.root: True}
        self.trash = {}
        self.next_id = 9007199254740994
        self.writes, self.sleeps = [], []
        self.sleep = self.sleeps.append
        self.account_id = hashlib.sha256(b'ACCOUNT').hexdigest()

    def account(self):
        return self.account_id

    def listing(self, parent):
        if parent not in self.parents:
            raise p.ProbeError('unknown directory')
        return copy.deepcopy({i: row for i, row in self.objects.items() if row['parent'] == parent})

    def recycle(self):
        return copy.deepcopy({i: value['record'] for i, value in self.trash.items()})

    def checked(self, path, fields, method):
        fields = dict(fields)
        self.writes.append((path, fields))
        body = {'state': True, 'code': 0, 'data': {}}
        if path == '/open/folder/add':
            fid = str(self.next_id)
            self.next_id += 1
            self.parents[fid] = True
            self.objects[fid] = dict(id=fid, parent=fields['pid'], name=fields['file_name'],
                kind='0', size='0', sha1=None, available='1', complete='None')
            body['data']['file_id'] = fid
        elif path == '/open/ufile/copy':
            fid = str(self.next_id)
            self.next_id += 1
            self.objects[fid] = dict(self.objects[fields['file_id']], id=fid, parent=fields['pid'])
        elif path == '/open/ufile/update':
            self.objects[fields['file_id']]['name'] = fields['file_name']
        elif path == '/open/ufile/move':
            self.objects[fields['file_ids']]['parent'] = fields['to_cid']
        elif path == '/open/ufile/delete':
            fid = fields['file_ids']
            row = self.objects.pop(fid)
            if row['kind'] == '0':
                del self.parents[fid]
            tid = str(self.next_id)
            self.next_id += 1
            self.trash[tid] = dict(row=row, record=dict(id=tid, file_name=row['name'],
                cid=row['parent'], file_size=row['size'], type='2' if row['kind'] == '0' else '1'))
        elif path in ('/open/rb/revert', '/open/rb/del'):
            row = self.trash.pop(fields['tid'])['row']
            if path.endswith('revert'):
                self.objects[row['id']] = row
                if row['kind'] == '0':
                    self.parents[row['id']] = True
        else:
            raise AssertionError(path)
        return body

    def request(self, path, fields, token=None):
        fid = dict(fields)['file_id']
        if token:
            return 200, dict(state=False, code=40140123, data=[])
        if fid in self.objects:
            return 200, dict(state=True, code=0, data=dict(file_id=fid))
        return 200, dict(state=False, code=430004, data=[])


class Response(io.BytesIO):
    def __init__(self, status, body):
        super().__init__(json.dumps(body).encode())
        self.code = status


class Opener:
    def __init__(self, status=200, body=None):
        self.calls = []
        self.status, self.body = status, body or dict(state=True, code=0, data={})

    def open(self, request, timeout):
        self.calls.append(request)
        return Response(self.status, self.body)


class ControlledProbeTests(unittest.TestCase):
    def rename_checkpoint(self, folder):
        class KeepExtension(Fake):
            def checked(self, path, fields, method):
                body = super().checked(path, fields, method)
                fields = dict(fields)
                if path == '/open/ufile/update':
                    row = self.objects[fields['file_id']]
                    if row['kind'] == '1' and not row['name'].endswith('.mkv'):
                        row['name'] += '.mkv'
                return body

        class LegacyRename(p.Experiment):
            def renamed_name(self, kind, sample):
                return self.prefix + '-' + kind + '-renamed'

        client = KeepExtension()
        client.objects[client.source]['name'] += '.mkv'
        path = Path(folder) / 'report.json'
        experiment = LegacyRename(client, client.root, path)
        with self.assertRaisesRegex(p.ProbeError, 'changed sample identity/content mismatch') as error:
            experiment.run()
        experiment.report['stopped_reason'] = str(error.exception)
        experiment.save()
        self.assertEqual(len(experiment.report['receipts']), 12)
        self.assertEqual(len(experiment.report['observations']), 9)
        return client, path

    def test_complete_state_sequence_only_modifies_new_samples(self):
        with tempfile.TemporaryDirectory() as folder:
            client = Fake()
            original = copy.deepcopy(client.objects[client.source])
            experiment = p.Experiment(client, client.root, Path(folder) / 'report.json')
            report = experiment.run()
            self.assertTrue(report['completed'])
            self.assertTrue(report['original_root_preserved'])
            self.assertFalse(report['missing_semantics_verified'])
            self.assertFalse(report['other_account_control_covered'])
            self.assertEqual(len(report['observations']), 16)
            self.assertEqual(client.objects[client.source], original)
            self.assertEqual(len(client.trash), 0)
            self.assertEqual(report['invalid_token_control']['code'], 40140123)
            self.assertNotIn('PRIVATE-SOURCE', json.dumps(report))
            for path, fields in client.writes:
                if path == '/open/ufile/delete':
                    self.assertIn(fields['file_ids'], [report['samples']['directory'], report['samples']['file']])
                    self.assertEqual(fields['parent_id'], report['samples']['parent_b'])
                if path in ('/open/rb/revert', '/open/rb/del'):
                    self.assertEqual(set(fields), {'tid'})
                    self.assertNotIn(fields['tid'], report['samples'].values())

    def test_unknown_record_and_empty_purge_send_no_requests(self):
        opener = Opener()
        client = p.Client('PRIVATE-TOKEN', opener=opener, clock=lambda: 0, sleep=lambda _: None)
        for fields in ([], [('tid', '')], [('tid', '0')], [('tid', '42,43')], [('tid', '42'), ('all', '1')], [('tid', ''), ('tid', '42')]):
            with self.subTest(fields=fields), self.assertRaises(p.ProbeError):
                client.request('/open/rb/del', fields, 'POST')
        self.assertEqual(opener.calls, [])
        with tempfile.TemporaryDirectory() as folder:
            fake = Fake()
            experiment = p.Experiment(fake, fake.root, Path(folder) / 'report.json')
            with self.assertRaises(p.ProbeError):
                experiment.recycle_action('42', False)
            self.assertEqual(fake.writes, [])

    def test_scope_drift_and_account_drift_stop_all_writes(self):
        with tempfile.TemporaryDirectory() as folder:
            fake = Fake()
            experiment = p.Experiment(fake, fake.root, Path(folder) / 'report.json')
            experiment.report['account_sha256'] = fake.account()
            experiment.expected[fake.root] = fake.listing(fake.root)
            fake.objects[fake.source]['name'] = 'EXTERNAL-CHANGE'
            with self.assertRaises(p.ProbeError):
                experiment.mkdir(fake.root, 'new')
            self.assertEqual(fake.writes, [])
            experiment.expected[fake.root] = fake.listing(fake.root)
            fake.account_id = 'OTHER-ACCOUNT'
            with self.assertRaises(p.ProbeError):
                experiment.mkdir(fake.root, 'new')
            self.assertEqual(fake.writes, [])

    def test_unowned_mutations_and_nonempty_directory_are_refused(self):
        with tempfile.TemporaryDirectory() as folder:
            fake = Fake()
            experiment = p.Experiment(fake, fake.root, Path(folder) / 'report.json')
            with self.assertRaises(p.ProbeError):
                experiment.change(fake.source, 'rename', 'unsafe')
            with self.assertRaises(p.ProbeError):
                experiment.trash(fake.source)
            experiment.owned['42'] = dict(id='42', parent=fake.root, name='sample', kind='0')
            experiment.expected['42'] = {'43': {}}
            with self.assertRaises(p.ProbeError):
                experiment.trash('42')
            self.assertEqual(fake.writes, [])

    def test_multipart_explicit_record_no_cookie_and_rate_limit(self):
        opener = Opener()
        sleeps = []
        client = p.Client('PRIVATE-TOKEN', opener=opener, clock=lambda: 0, sleep=sleeps.append)
        client.request('/open/rb/del', [('tid', '9007199254740993')], 'POST')
        client.request('/open/rb/list', [('limit', '200')])
        request = opener.calls[0]
        self.assertEqual(request.get_method(), 'POST')
        self.assertIn(b'name="tid"\r\n\r\n9007199254740993\r\n', request.data)
        self.assertTrue(request.data.endswith(b'--\r\n'))
        self.assertIsNone(request.get_header('Cookie'))
        self.assertEqual(sleeps, [5.1])

    def test_redirect_auth_and_bad_endpoint_have_no_retry_or_refresh(self):
        for status, body in [(302, {'location': 'PRIVATE'}), (429, {}), (503, {}),
                              (200, dict(state=False, code=40140125))]:
            opener = Opener(status, body)
            client = p.Client('PRIVATE-TOKEN', opener=opener)
            with self.subTest(status=status), self.assertRaises(p.ProbeError) as error:
                client.request('/open/user/info')
            self.assertEqual(len(opener.calls), 1)
            self.assertNotIn('PRIVATE', str(error.exception))
        opener = Opener()
        client = p.Client('PRIVATE-TOKEN', opener=opener)
        with self.assertRaises(p.ProbeError):
            client.request('/open/unknown')
        self.assertEqual(opener.calls, [])

    def test_truncated_duplicate_and_wrong_parent_lists_are_refused(self):
        row = dict(fid='42', pid='43', fn='PRIVATE', fc='1', fs='12', sha1='A' * 40)
        for body in [dict(state=True, count=1, data=[row]),
                     dict(state=True, count=3, data=[]),
                     dict(state=True, count=200, data=[row] * 200),
                     dict(state=True, count=2, data=[dict(row, pid='44')] * 2)]:
            with self.subTest(body=body):
                client = p.Client('PRIVATE', opener=Opener(body=body))
                with self.assertRaises(p.ProbeError):
                    client.listing('44')
        for body in [dict(state=True, count=0, data=[]),
                     dict(state=True, count=2, data={}),
                     dict(state=True, count=1, data={'0': {'id': '0'}})]:
            with self.subTest(body=body), self.assertRaises(p.ProbeError):
                p.Client('PRIVATE', opener=Opener(body=body)).recycle()

    def test_no_small_complete_source_makes_no_cloud_writes(self):
        with tempfile.TemporaryDirectory() as folder:
            fake = Fake()
            fake.objects[fake.source]['size'] = str(11 * 1024 * 1024)
            experiment = p.Experiment(fake, fake.root, Path(folder) / 'report.json')
            with self.assertRaises(p.ProbeError):
                experiment.run()
            self.assertEqual(fake.writes, [])

    def test_live_recycle_shape_keeps_metadata_separate_from_record_ids(self):
        tid = '9007199254740993'
        body = dict(state=True, code=0, data={'offset': 0, 'limit': 200, 'count': '1',
            'rb_pass': 0, tid: dict(id=tid, cid='42', type='2', file_name='PRIVATE',
                                  file_size='0', pick_code='PRIVATE-CODE')})
        opener = Opener(body=body)
        records = p.Client('PRIVATE-TOKEN', opener=opener).recycle()
        self.assertEqual(list(records), [tid])
        self.assertEqual(records[tid]['id'], tid)
        self.assertEqual(len(opener.calls), 1)

    def test_recycle_count_pagination_unknown_metadata_and_map_id_mismatch_refuse(self):
        tid = '9007199254740993'
        base = {'offset': 0, 'limit': 200, 'count': '1', 'rb_pass': 0,
                tid: dict(id=tid, cid='42', type='2')}
        for mutation in [dict(count='2'), dict(offset=1), dict(limit=20),
                         {'unknown': True}, {tid: dict(id='43')}]:
            with self.subTest(mutation=mutation):
                body = dict(state=True, data=dict(base, **mutation))
                with self.assertRaises(p.ProbeError):
                    p.Client('PRIVATE', opener=Opener(body=body)).recycle()

    def test_explicit_file_suffix_keeps_complete_sequence_and_content(self):
        with tempfile.TemporaryDirectory() as folder:
            client = Fake()
            client.objects[client.source]['name'] += '.mkv'
            source = copy.deepcopy(client.objects[client.source])
            report = p.Experiment(client, client.root, Path(folder) / 'report.json').run()
            rename = [fields for path, fields in client.writes
                      if path == '/open/ufile/update' and fields['file_id'] == report['samples']['file']]
            self.assertEqual(len(rename), 1)
            self.assertTrue(rename[0]['file_name'].endswith('-file-renamed.mkv'))
            self.assertEqual(client.objects[client.source], source)
            self.assertEqual(len(report['receipts']), 17)
            self.assertTrue(report['completed'])

    def test_resume_extension_checkpoint_sends_only_remaining_five_writes(self):
        with tempfile.TemporaryDirectory() as folder:
            client, path = self.rename_checkpoint(folder)
            original = copy.deepcopy(client.objects[client.source])
            count = len(client.writes)
            resumed = p.Experiment.resume_file_rename(client, client.root, path)
            report = resumed.run_resumed()
            self.assertEqual(len(client.writes) - count, 5)
            self.assertEqual([operation for operation, _ in client.writes[count:]],
                             ['/open/ufile/move', '/open/ufile/delete', '/open/rb/revert',
                              '/open/ufile/delete', '/open/rb/del'])
            self.assertEqual(len(report['receipts']), 17)
            self.assertEqual(len(report['observations']), 16)
            self.assertFalse(report['resume']['rename_replayed'])
            self.assertTrue(report['resume']['content_fields_match'])
            self.assertEqual(client.objects[client.source], original)
            self.assertTrue(report['completed'])
            self.assertNotIn('stopped_reason', report)
            self.assertNotIn('PRIVATE-SOURCE', path.read_text())

    def test_corrupt_or_advanced_resume_history_makes_no_requests(self):
        with tempfile.TemporaryDirectory() as folder:
            client, path = self.rename_checkpoint(folder)
            baseline = json.loads(path.read_text())
            mutations = [
                lambda r: r.update(completed=True),
                lambda r: r.update(root_id='42'),
                lambda r: r['receipts'].pop(),
                lambda r: r['receipts'].append(r['receipts'][-1]),
                lambda r: r['receipts'][-1]['fields'].update(file_id=client.source),
                lambda r: r['receipts'][0]['response'].update(code=1),
                lambda r: r['receipts'][0]['response'].update(errno=False),
                lambda r: r['receipts'][0].update(created_id=client.source),
                lambda r: r['observations'][0].update(query_id=client.source),
                lambda r: r['samples'].update(file=r['samples']['directory']),
                lambda r: r.update(resume={}),
                lambda r: r.update(sample_prefix='UNSCOPED'),
            ]

            class NoRequests:
                def account(self):
                    raise AssertionError('must reject before requests')

            for mutate in mutations:
                with self.subTest(mutate=mutate):
                    report = copy.deepcopy(baseline)
                    mutate(report)
                    path.write_text(json.dumps(report))
                    with self.assertRaises(p.ProbeError):
                        p.Experiment.resume_file_rename(NoRequests(), client.root, path)
                    self.assertEqual(json.loads(path.read_text()), report)

    def test_resume_source_or_copy_content_drift_refuses_remaining_writes(self):
        for target in ('source', 'file'):
            for key, value in [('size', '13'), ('sha1', 'B' * 40), ('complete', '0'),
                               ('available', '0'), ('kind', '0')]:
                with self.subTest(target=target, key=key), tempfile.TemporaryDirectory() as folder:
                    client, path = self.rename_checkpoint(folder)
                    report = json.loads(path.read_text())
                    sample = client.source if target == 'source' else report['samples']['file']
                    client.objects[sample][key] = value
                    previous_writes = copy.deepcopy(client.writes)
                    with self.assertRaises(p.ProbeError):
                        p.Experiment.resume_file_rename(client, client.root, path)
                    self.assertEqual(client.writes, previous_writes)
                    self.assertEqual(json.loads(path.read_text()), report)

    def test_resume_layout_name_recycle_and_account_drift_refuse_writes(self):
        for drift in ('account', 'name', 'extra', 'parent', 'container', 'recycle'):
            with self.subTest(drift=drift), tempfile.TemporaryDirectory() as folder:
                client, path = self.rename_checkpoint(folder)
                report = json.loads(path.read_text())
                samples = report['samples']
                if drift == 'account':
                    client.account_id = 'OTHER-ACCOUNT'
                elif drift == 'name':
                    client.objects[samples['file']]['name'] += '.unexpected'
                elif drift == 'extra':
                    client.objects['42'] = dict(client.objects[client.source], id='42', parent=samples['parent_a'])
                elif drift == 'parent':
                    client.objects[samples['file']]['parent'] = samples['parent_b']
                elif drift == 'container':
                    client.objects[samples['parent_a']]['name'] = 'EXTERNAL'
                elif drift == 'recycle':
                    tid = report['receipts'][9]['recycle_record_id']
                    client.trash[tid] = dict(row={}, record=dict(id=tid))
                previous_writes = copy.deepcopy(client.writes)
                with self.assertRaises(p.ProbeError):
                    p.Experiment.resume_file_rename(client, client.root, path)
                self.assertEqual(client.writes, previous_writes)
                self.assertEqual(json.loads(path.read_text()), report)

    def test_nonobject_response_stops_with_fixed_diagnostic(self):
        client = p.Client('PRIVATE-TOKEN', opener=Opener(body=['PRIVATE-RESPONSE']))
        with self.assertRaisesRegex(p.ProbeError, 'invalid controlled response envelope') as error:
            client.request('/open/user/info')
        self.assertNotIn('PRIVATE', str(error.exception))


if __name__ == '__main__':
    unittest.main()
