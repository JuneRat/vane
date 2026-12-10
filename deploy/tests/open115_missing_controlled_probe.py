#!/usr/bin/env python3
"""One-shot controlled Open115 experiment, never a Missing classifier.

Only newly created samples under the explicitly supplied root may be changed.
Receipts and scope are saved before the next write. No retries or refresh.
Resume is limited to a verified stop immediately after the file rename.
"""
import argparse
import hashlib
import json
import os
from pathlib import Path
import re
import secrets
import sys
import time
import urllib.error
import urllib.parse
import urllib.request

from open115_events_probe import MAX_BODY, NoRedirect, ProbeError, private_file
from open115_presence_probe import BASE, DELAY, facts, identifier, success


def decimal(value):
    value = identifier(value)
    if value is None or value == '0' or len(value) > 19:
        raise ProbeError('canonical non-root ID required')
    return value


def digest(value):
    return hashlib.sha256(json.dumps(value, sort_keys=True, separators=(',', ':')).encode()).hexdigest()


class Client:
    def __init__(self, token, opener=None, clock=time.monotonic, sleep=time.sleep):
        self.token, self.clock, self.sleep = token, clock, sleep
        self.opener = opener or urllib.request.build_opener(urllib.request.ProxyHandler({}), NoRedirect())
        self.last_call = None

    def request(self, path, fields=(), method='GET', token=None):
        reads = {'/open/user/info', '/open/folder/get_info', '/open/ufile/files', '/open/rb/list'}
        writes = {'/open/folder/add', '/open/ufile/copy', '/open/ufile/update',
                  '/open/ufile/move', '/open/ufile/delete', '/open/rb/revert', '/open/rb/del'}
        if path not in (reads if method == 'GET' else writes if method == 'POST' else set()):
            raise ProbeError('unsupported controlled endpoint')
        if path in {'/open/rb/revert', '/open/rb/del'}:
            if len(fields) != 1 or fields[0][0] != 'tid':
                raise ProbeError('one explicit recycle record required')
            decimal(dict(fields)['tid'])
        if self.last_call is not None:
            self.sleep(max(0, self.last_call + DELAY - self.clock()))
        self.last_call = self.clock()
        headers = {'Authorization': 'Bearer ' + (self.token if token is None else token),
                   'User-Agent': 'vane-open115', 'Accept': 'application/json'}
        data = None
        url = BASE + path
        if method == 'GET':
            url += '?' + urllib.parse.urlencode(fields) if fields else ''
        else:
            boundary = 'vane-' + secrets.token_hex(12)
            data = b''.join(('--' + boundary + '\r\nContent-Disposition: form-data; name="' + key + '"\r\n\r\n' + value + '\r\n').encode() for key, value in fields)
            data += ('--' + boundary + '--\r\n').encode()
            headers['Content-Type'] = 'multipart/form-data; boundary=' + boundary
        request = urllib.request.Request(url, data=data, headers=headers, method=method)
        try:
            try:
                response = self.opener.open(request, timeout=25)
            except urllib.error.HTTPError as error:
                response = error
            with response:
                status, raw = response.code, response.read(MAX_BODY + 1)
        except (OSError, ValueError, urllib.error.URLError):
            raise ProbeError('controlled request failed; no retry') from None
        if len(raw) > MAX_BODY or status == 429 or status >= 500 or 300 <= status < 400:
            raise ProbeError('controlled response refused; no retry')
        try:
            body = json.loads(raw)
        except (ValueError, UnicodeError):
            raise ProbeError('invalid controlled JSON') from None
        if not isinstance(body, dict):
            raise ProbeError('invalid controlled response envelope')
        if token is None and (status in (401, 403) or any(type(body.get(k)) is int and 40100000 <= body[k] <= 40149999 for k in ('code', 'errno'))):
            raise ProbeError('authorization unavailable; no refresh')
        return status, body

    def checked(self, path, fields=(), method='GET'):
        status, body = self.request(path, fields, method)
        if not success(status, body):
            detail = facts(status, body)
            raise ProbeError('controlled operation refused: ' + json.dumps(detail, sort_keys=True))
        return body

    def account(self):
        body = self.checked('/open/user/info')
        uid = decimal(body.get('data', {}).get('user_id'))
        return hashlib.sha256(uid.encode()).hexdigest()

    def listing(self, parent):
        parent = decimal(parent)
        body = self.checked('/open/ufile/files', [('cid', parent), ('offset', '0'), ('limit', '200'),
            ('show_dir', '1'), ('fc_mix', '0'), ('custom_order', '2'), ('o', 'user_utime'),
            ('asc', '0'), ('record_open_time', '0')])
        rows = body.get('data')
        if not isinstance(rows, list) or len(rows) >= 200:
            raise ProbeError('complete bounded parent list required')
        count = identifier(body.get('count'))
        if count is None or int(count) != len(rows):
            raise ProbeError('parent list count mismatch')
        result = {}
        for row in rows:
            if not isinstance(row, dict):
                raise ProbeError('invalid parent member')
            fid = decimal(row.get('fid'))
            if decimal(row.get('pid')) != parent or fid in result or str(row.get('fc')) not in ('0', '1'):
                raise ProbeError('parent member identity mismatch')
            name = row.get('fn')
            if not isinstance(name, str) or not name or any(c in name for c in '\r\n'):
                raise ProbeError('invalid parent member name')
            result[fid] = dict(id=fid, parent=parent, name=name, kind=str(row['fc']),
                size=identifier(row.get('fs')), sha1=row.get('sha1'),
                available=str(row.get('aid')), complete=str(row.get('fta')))
        return result

    def recycle(self):
        body = self.checked('/open/rb/list', [('offset', '0'), ('limit', '200')])
        data = body.get('data')
        if not isinstance(data, dict):
            raise ProbeError('recycle records object required')
        metadata = {'offset', 'limit', 'count', 'rb_pass'}
        rows = [(key, value) for key, value in data.items() if key not in metadata]
        count = identifier(data.get('count'))
        if identifier(data.get('offset')) != '0' or identifier(data.get('limit')) != '200':
            raise ProbeError('recycle pagination mismatch')
        if len(rows) >= 200 or count is None or int(count) != len(rows):
            raise ProbeError('complete bounded recycle list required')
        result = {}
        for key, row in rows:
            if not isinstance(row, dict):
                raise ProbeError('invalid recycle record')
            tid = decimal(row.get('id'))
            if tid != decimal(key) or tid in result:
                raise ProbeError('duplicate recycle record')
            result[tid] = row
        return result


class Experiment:
    def __init__(self, client, root, report_path):
        self.client, self.root, self.path = client, decimal(root), Path(report_path)
        self.prefix = 'vane-missing-' + time.strftime('%Y%m%d') + '-' + secrets.token_hex(8)
        self.expected, self.owned, self.parents, self.records = {}, {}, {}, {}
        self.report = dict(format_version=1, root_id=self.root, sample_prefix=self.prefix,
            started_at_unix=int(time.time()), receipts=[], observations=[],
            missing_semantics_verified=False, other_account_control_covered=False,
            completed=False)
        fd = os.open(self.path, os.O_WRONLY | os.O_CREAT | os.O_EXCL, 0o600)
        os.close(fd)
        self.save()

    def save(self):
        self.path.write_text(json.dumps(self.report, indent=2))
        with self.path.open('rb') as source:
            os.fsync(source.fileno())

    def receipt(self, operation, fields, body):
        safe_fields = dict(fields)
        if operation == '/open/ufile/copy':
            safe_fields['source_id_sha256'] = hashlib.sha256(safe_fields.pop('file_id').encode()).hexdigest()
        self.report['receipts'].append(dict(operation=operation, fields=safe_fields,
            observed_at_unix=int(time.time()), response=facts(200, body)))
        self.save()

    def guard(self):
        if self.client.account() != self.report['account_sha256']:
            raise ProbeError('account changed')
        for parent, expected in self.expected.items():
            current = self.client.listing(parent)
            if current != expected:
                raise ProbeError('scope changed; all further writes stopped')

    def write(self, path, fields):
        self.guard()
        body = self.client.checked(path, fields, 'POST')
        self.receipt(path, fields, body)
        return body

    def mkdir(self, parent, name):
        if parent != self.root and parent not in self.owned:
            raise ProbeError('unowned create parent')
        before = self.expected[parent]
        body = self.write('/open/folder/add', [('pid', parent), ('file_name', name)])
        fid = decimal(body.get('data', {}).get('file_id'))
        self.report['receipts'][-1]['created_id'] = fid
        self.save()
        after = self.client.listing(parent)
        if fid in self.owned or fid in before or set(after) != set(before) | {fid} or any(after[i] != before[i] for i in before) or after[fid]['name'] != name or after[fid]['kind'] != '0':
            raise ProbeError('create receipt/list identity mismatch')
        self.owned[fid] = after[fid]
        self.expected[parent] = after
        self.expected[fid] = self.client.listing(fid)
        if self.expected[fid]:
            raise ProbeError('new directory not empty')
        return fid

    def observe(self, label, sample, tid=None):
        status, body = self.client.request('/open/folder/get_info', [('file_id', sample)])
        observed = facts(status, body)
        observed.update(label=label, query_id=sample, observed_at_unix=int(time.time()),
            matching_present_id=success(status, body) and observed['file_id'] == sample)
        if tid:
            observed['recycle_record_id'] = tid
        self.report['observations'].append(observed)
        self.save()
        return observed

    def change(self, sample, operation, value):
        if operation not in ('rename', 'move'):
            raise ProbeError('unsupported sample change')
        if sample not in self.owned or sample == self.parents['container'] or sample in (self.parents['a'], self.parents['b']):
            raise ProbeError('only owned sample may change')
        previous = self.owned[sample]
        old_parent = previous['parent']
        target = old_parent if operation == 'rename' else value
        if target not in self.owned:
            raise ProbeError('unowned destination')
        fields = [('file_id', sample), ('file_name', value)] if operation == 'rename' else [('file_ids', sample), ('to_cid', target)]
        self.write('/open/ufile/update' if operation == 'rename' else '/open/ufile/move', fields)
        after = self.client.listing(target)
        expected = dict(self.expected[target])
        updated = dict(previous, parent=target)
        if operation == 'rename':
            updated['name'] = value
        expected[sample] = updated
        if after != expected:
            raise ProbeError('changed sample identity/content mismatch')
        self.expected[target], self.owned[sample] = after, updated
        if target != old_parent:
            old = self.client.listing(old_parent)
            expected_old = dict(self.expected[old_parent])
            del expected_old[sample]
            if old != expected_old:
                raise ProbeError('move source mismatch')
            self.expected[old_parent] = old

    def trash(self, sample):
        if sample not in self.owned or sample in self.parents.values():
            raise ProbeError('only owned sample may enter recycle')
        current = self.owned[sample]
        if current['kind'] == '0' and self.expected.get(sample) != {}:
            raise ProbeError('directory contents changed')
        before = self.client.recycle()
        self.write('/open/ufile/delete', [('file_ids', sample), ('parent_id', current['parent'])])
        after = self.client.listing(current['parent'])
        expected = dict(self.expected[current['parent']])
        del expected[sample]
        if after != expected:
            raise ProbeError('trashed parent mismatch')
        self.expected[current['parent']] = after
        if current['kind'] == '0':
            del self.expected[sample]
        records = self.client.recycle()
        matches = [(tid, row) for tid, row in records.items() if tid not in before
            and row.get('file_name') == current['name'] and identifier(row.get('cid')) == current['parent']
            and str(row.get('type')) == ('2' if current['kind'] == '0' else '1')
            and (current['kind'] == '0' or identifier(row.get('file_size')) == current['size'])]
        if len(matches) != 1:
            raise ProbeError('unique new recycle record not established')
        tid, row = matches[0]
        self.records[tid] = dict(sample=sample, record=row)
        self.report['receipts'][-1]['recycle_record_id'] = tid
        self.save()
        return tid

    def recycle_action(self, tid, restore):
        tid = decimal(tid)
        if tid not in self.records:
            raise ProbeError('recycle record not owned by this experiment')
        record = self.records[tid]
        if self.client.recycle().get(tid) != record['record']:
            raise ProbeError('owned recycle record changed')
        self.write('/open/rb/revert' if restore else '/open/rb/del', [('tid', tid)])
        if tid in self.client.recycle():
            raise ProbeError('recycle record still present')
        sample = record['sample']
        current = self.owned[sample]
        after = self.client.listing(current['parent'])
        expected = dict(self.expected[current['parent']])
        if restore:
            expected[sample] = current
        if after != expected:
            raise ProbeError('recycle result parent mismatch')
        self.expected[current['parent']] = after
        if restore and current['kind'] == '0':
            self.expected[sample] = self.client.listing(sample)
            if self.expected[sample]:
                raise ProbeError('restored directory not empty')
        del self.records[tid]

    def renamed_name(self, kind, sample):
        # Keep the known file suffix explicitly. The server retained .mkv when
        # a suffixless rename was requested; other implicit rewrites stay refused.
        suffix = Path(self.owned[sample]['name']).suffix if kind == 'file' else ''
        return self.prefix + '-' + kind + '-renamed' + suffix

    @staticmethod
    def resume_history(report, root):
        """Accept only the exact pre-move file-rename stop, before any request."""
        if (report.get('format_version') != 1 or report.get('root_id') != root
                or report.get('completed') is not False
                or report.get('missing_semantics_verified') is not False
                or report.get('other_account_control_covered') is not False
                or report.get('stopped_reason') != 'changed sample identity/content mismatch'
                or 'resume' in report):
            raise ProbeError('unsupported resume checkpoint')
        prefix = report.get('sample_prefix')
        if not isinstance(prefix, str) or not re.fullmatch(r'vane-missing-[0-9]{8}-[0-9a-f]{16}', prefix):
            raise ProbeError('invalid resume sample prefix')
        samples = report.get('samples')
        if not isinstance(samples, dict) or set(samples) != {'directory', 'file', 'container', 'parent_a', 'parent_b'}:
            raise ProbeError('invalid resume sample identities')
        ids = [decimal(value) for value in samples.values()]
        if len(set(ids)) != 5 or root in ids or any(type(value) is not str for value in samples.values()):
            raise ProbeError('conflicting resume sample identities')
        receipts = report.get('receipts')
        if not isinstance(receipts, list) or len(receipts) != 12:
            raise ProbeError('incomplete or advanced resume receipts')
        source_hash = receipts[4].get('fields', {}).get('source_id_sha256')
        if not isinstance(source_hash, str) or not re.fullmatch('[0-9a-f]{64}', source_hash):
            raise ProbeError('invalid resume source fingerprint')
        first_tid = decimal(receipts[7].get('recycle_record_id'))
        second_tid = decimal(receipts[9].get('recycle_record_id'))
        if first_tid == second_tid or first_tid in ids or second_tid in ids:
            raise ProbeError('conflicting resume recycle identities')
        sequence = [
            ('/open/folder/add', {'pid': root, 'file_name': prefix}),
            ('/open/folder/add', {'pid': samples['container'], 'file_name': 'a'}),
            ('/open/folder/add', {'pid': samples['container'], 'file_name': 'b'}),
            ('/open/folder/add', {'pid': samples['parent_a'], 'file_name': prefix + '-directory'}),
            ('/open/ufile/copy', {'pid': samples['parent_a'], 'source_id_sha256': source_hash, 'nodupli': '1'}),
            ('/open/ufile/update', {'file_id': samples['directory'], 'file_name': prefix + '-directory-renamed'}),
            ('/open/ufile/move', {'file_ids': samples['directory'], 'to_cid': samples['parent_b']}),
            ('/open/ufile/delete', {'file_ids': samples['directory'], 'parent_id': samples['parent_b']}),
            ('/open/rb/revert', {'tid': first_tid}),
            ('/open/ufile/delete', {'file_ids': samples['directory'], 'parent_id': samples['parent_b']}),
            ('/open/rb/del', {'tid': second_tid}),
            ('/open/ufile/update', {'file_id': samples['file'], 'file_name': prefix + '-file-renamed'}),
        ]
        for receipt, (operation, fields) in zip(receipts, sequence):
            response = receipt.get('response', {})
            if (receipt.get('operation') != operation or receipt.get('fields') != fields
                    or response.get('http_status') != 200 or response.get('state') is not True
                    or any(response.get(k) is not None and (type(response[k]) is not int or response[k] != 0)
                           for k in ('code', 'errno'))):
                raise ProbeError('resume write history mismatch')
        for index, key in enumerate(('container', 'parent_a', 'parent_b', 'directory', 'file')):
            if receipts[index].get('created_id') != samples[key]:
                raise ProbeError('resume creation receipt mismatch')
            if index < 4 and receipts[index]['response'].get('file_id') != samples[key]:
                raise ProbeError('resume creation identity mismatch')
        states = ('present', 'renamed', 'moved', 'trashed', 'restored', 'trashed_again', 'purged', 'purged_delayed')
        observations = report.get('observations')
        labels = ['directory/' + state for state in states] + ['file/present']
        if not isinstance(observations, list) or [item.get('label') for item in observations] != labels:
            raise ProbeError('resume observation history mismatch')
        for item in observations:
            expected_id = samples['file'] if item['label'] == 'file/present' else samples['directory']
            positive = item['label'].split('/')[-1] in ('present', 'renamed', 'moved', 'restored')
            if (item.get('query_id') != expected_id or item.get('matching_present_id') is not positive
                    or positive and (item.get('file_id') != expected_id or item.get('state') is not True)):
                raise ProbeError('resume observation identity mismatch')
        for key in ('account_sha256', 'original_root_sha256'):
            if not isinstance(report.get(key), str) or not re.fullmatch('[0-9a-f]{64}', report[key]):
                raise ProbeError('invalid resume scope fingerprint')
        return samples, source_hash

    @classmethod
    def resume_file_rename(cls, client, root, report_path):
        root, path = decimal(root), Path(report_path)
        try:
            report = json.loads(path.read_text())
            samples, source_hash = cls.resume_history(report, root)
        except (OSError, ValueError, TypeError, KeyError, AttributeError):
            raise ProbeError('invalid resume report; no writes') from None
        if client.account() != report['account_sha256']:
            raise ProbeError('resume account changed; no writes')
        root_rows = client.listing(root)
        original = {i: row for i, row in root_rows.items() if i != samples['container']}
        if len(original) != report.get('original_root_count') or digest(original) != report['original_root_sha256']:
            raise ProbeError('resume original root changed; no writes')
        container = root_rows.get(samples['container'])
        if (not container or container['name'] != report['sample_prefix'] or container['kind'] != '0'
                or container['parent'] != root):
            raise ProbeError('resume container identity mismatch; no writes')
        container_rows = client.listing(samples['container'])
        if set(container_rows) != {samples['parent_a'], samples['parent_b']}:
            raise ProbeError('resume container contents changed; no writes')
        for label, key in (('a', 'parent_a'), ('b', 'parent_b')):
            row = container_rows[samples[key]]
            if row['name'] != label or row['kind'] != '0' or row['parent'] != samples['container']:
                raise ProbeError('resume parent identity mismatch; no writes')
        a_rows, b_rows = client.listing(samples['parent_a']), client.listing(samples['parent_b'])
        if set(a_rows) != {samples['file']} or b_rows:
            raise ProbeError('resume sample layout changed; no writes')
        source, source_rows = None, None
        queue, visited = [(root, original)], 0
        while queue and visited < 16 and source is None:
            parent, rows = queue.pop(0)
            visited += 1
            rows = client.listing(parent) if rows is None else rows
            for row in rows.values():
                if hashlib.sha256(row['id'].encode()).hexdigest() == source_hash:
                    source, source_rows = row, rows
                    break
            if source is None:
                queue.extend((row['id'], None) for row in rows.values()
                             if row['kind'] == '0' and len(queue) + visited < 16)
        if (source is None or source['kind'] != '1' or source['available'] != '1'
                or source['complete'] != '1' or not source['size']
                or not 0 < int(source['size']) <= 10 * 1024 * 1024
                or not isinstance(source['sha1'], str) or not re.fullmatch('[0-9A-Fa-f]{40}', source['sha1'])):
            raise ProbeError('resume source not established; no writes')
        file_row = a_rows[samples['file']]
        requested = report['receipts'][-1]['fields']['file_name']
        suffix = Path(source['name']).suffix
        if (not suffix or file_row['name'] != requested + suffix
                or file_row['parent'] != samples['parent_a']
                or any(file_row[k] != source[k] for k in ('kind', 'size', 'sha1', 'available', 'complete'))):
            raise ProbeError('resume rename/content mismatch; no writes')
        current_recycle = client.recycle()
        if any(receipt.get('recycle_record_id') in current_recycle for receipt in report['receipts']):
            raise ProbeError('resume directory recycle record remains; no writes')
        experiment = cls.__new__(cls)
        experiment.client, experiment.root, experiment.path = client, root, path
        experiment.report, experiment.prefix = report, report['sample_prefix']
        experiment.parents = dict(container=samples['container'], a=samples['parent_a'], b=samples['parent_b'])
        experiment.expected = {root: root_rows, samples['container']: container_rows,
                               samples['parent_a']: a_rows, samples['parent_b']: b_rows}
        if source['parent'] != root:
            experiment.expected[source['parent']] = source_rows
        experiment.owned = {samples['container']: container, **container_rows, samples['file']: file_row}
        experiment.records = {}
        experiment.guard()
        report['resume'] = dict(previous_stop=report['stopped_reason'], verified_at_unix=int(time.time()),
            retained_source_suffix=suffix, content_fields_match=True, original_root_preserved=True,
            rename_replayed=False, source_directories_visited=visited)
        experiment.save()
        return experiment

    def finish_sample(self, kind, sample):
        self.change(sample, 'move', self.parents['b'])
        if not self.observe(kind + '/moved', sample)['matching_present_id']:
            raise ProbeError('moved sample not present by ID')
        tid = self.trash(sample)
        self.observe(kind + '/trashed', sample, tid)
        self.recycle_action(tid, True)
        if not self.observe(kind + '/restored', sample)['matching_present_id']:
            raise ProbeError('restored sample lost original ID')
        tid = self.trash(sample)
        self.observe(kind + '/trashed_again', sample, tid)
        self.recycle_action(tid, False)
        self.observe(kind + '/purged', sample, tid)
        self.client.sleep(20)
        self.observe(kind + '/purged_delayed', sample, tid)

    def finish(self):
        samples = self.report['samples']
        status, body = self.client.request('/open/folder/get_info', [('file_id', samples['directory'])], token='vane-intentionally-invalid-token')
        self.report['invalid_token_control'] = facts(status, body)
        self.guard()
        current = {i: row for i, row in self.expected[self.root].items() if i != samples['container']}
        if len(current) != self.report['original_root_count'] or digest(current) != self.report['original_root_sha256']:
            raise ProbeError('original root entries changed')
        if self.expected[self.parents['a']] or self.expected[self.parents['b']] or self.records:
            raise ProbeError('samples or recycle records remain')
        self.report.pop('stopped_reason', None)
        self.report.update(completed=True, account_stable=True, original_root_preserved=True,
            finished_at_unix=int(time.time()), retained_empty_container=True)
        self.save()
        return self.report

    def run_resumed(self):
        sample = self.report['samples']['file']
        if not self.observe('file/renamed', sample)['matching_present_id']:
            raise ProbeError('resumed renamed sample not present by ID')
        self.finish_sample('file', sample)
        return self.finish()

    def run(self):
        self.report['account_sha256'] = self.client.account()
        self.expected[self.root] = self.client.listing(self.root)
        original = dict(self.expected[self.root])
        self.report['original_root_count'] = len(original)
        self.report['original_root_sha256'] = digest(original)
        self.save()
        self.client.recycle()  # Prove bounded record decoding before the first write.
        # Discover a small complete source without modifying or exporting its name.
        source = None
        queue = [(self.root, original)]
        visited = 0
        while queue and source is None and visited < 16:
            parent, rows = queue.pop(0)
            visited += 1
            if rows is None:
                rows = self.client.listing(parent)
            for row in rows.values():
                if row['kind'] == '1' and row['available'] == '1' and row['complete'] == '1' and row['size'] and 0 < int(row['size']) <= 10 * 1024 * 1024 and isinstance(row['sha1'], str) and re.fullmatch('[0-9A-Fa-f]{40}', row['sha1']):
                    source = row
                    break
            if source is None:
                for row in rows.values():
                    if row['kind'] == '0' and len(queue) + visited < 16:
                        queue.append((row['id'], None))
        if source is None:
            raise ProbeError('no bounded complete file source; no cloud writes made')
        container = self.mkdir(self.root, self.prefix)
        self.parents['container'] = container
        self.parents['a'] = self.mkdir(container, 'a')
        self.parents['b'] = self.mkdir(container, 'b')
        directory = self.mkdir(self.parents['a'], self.prefix + '-directory')
        dest = self.parents['a']
        before = dict(self.expected[dest])
        self.write('/open/ufile/copy', [('pid', dest), ('file_id', source['id']), ('nodupli', '1')])
        after = self.client.listing(dest)
        new = set(after) - set(before)
        if len(new) != 1 or any(after[i] != before[i] for i in before):
            raise ProbeError('copy receipt/list identity mismatch')
        file_id = new.pop()
        copied = after[file_id]
        if file_id == source['id'] or file_id in self.owned or any(copied[k] != source[k] for k in ('name', 'kind', 'size', 'sha1', 'available', 'complete')):
            raise ProbeError('copy content mismatch')
        self.expected[dest], self.owned[file_id] = after, copied
        self.report['receipts'][-1]['created_id'] = file_id
        # Hide original source identifiers/names from the report.
        self.report['receipts'][-1]['fields'] = {'pid': dest, 'source_id_sha256': hashlib.sha256(source['id'].encode()).hexdigest(), 'nodupli': '1'}
        self.report['samples'] = dict(directory=directory, file=file_id, container=container,
            parent_a=self.parents['a'], parent_b=self.parents['b'])
        self.save()
        for kind, sample in [('directory', directory), ('file', file_id)]:
            if not self.observe(kind + '/present', sample)['matching_present_id']:
                raise ProbeError('new sample not present by ID')
            self.change(sample, 'rename', self.renamed_name(kind, sample))
            if not self.observe(kind + '/renamed', sample)['matching_present_id']:
                raise ProbeError('renamed sample not present by ID')
            self.finish_sample(kind, sample)
        return self.finish()


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--token-file', required=True)
    parser.add_argument('--root-id', required=True)
    parser.add_argument('--report', required=True)
    parser.add_argument('--resume-file-rename', action='store_true',
                        help='verify the exact stopped file-rename checkpoint without replaying rename')
    args = parser.parse_args()
    experiment = None
    try:
        client = Client(private_file(args.token_file))
        if args.resume_file_rename:
            experiment = Experiment.resume_file_rename(client, args.root_id, args.report)
            report = experiment.run_resumed()
        else:
            experiment = Experiment(client, args.root_id, args.report)
            report = experiment.run()
        print(json.dumps(dict(completed=report['completed'], samples=report['samples'],
            observations=len(report['observations']), original_root_preserved=True,
            missing_semantics_verified=False, report=args.report)))
    except ProbeError as error:
        if experiment is not None:
            experiment.report['stopped_reason'] = str(error)
            experiment.save()
        print(str(error), file=sys.stderr)
        return 1
    except Exception:
        if experiment is not None:
            experiment.report['stopped_reason'] = 'controlled experiment stopped; sensitive details withheld'
            experiment.save()
        print('controlled experiment stopped; sensitive details withheld', file=sys.stderr)
        return 1
    return 0


if __name__ == '__main__':
    sys.exit(main())
