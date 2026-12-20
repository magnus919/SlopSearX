import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import test from 'node:test';
import { compareCase, completeTest, expectedIdentity, joinPartitionReports } from '../o05-reconciliation.mjs';

const expected = { sourceRevision: 'a'.repeat(40), target: 'x86_64-unknown-linux-gnu', runId: '42', runAttempt: 3 };
const identity = { partition: 'runtime', source_revision: expected.sourceRevision, target: expected.target,
  runner_arch: 'X64', run_id: expected.runId, run_attempt: '2' };

test('exact native completion requires the right executable and a closed passing output', () => {
  const args = ['test', '--locked', '-p', 'ssx-infra', '--test', 'w00'];
  const name = 'deletion_with_missing_index_forces_authoritative_quota_repair';
  const terminal = 'test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured;';
  const command = { program: 'cargo', args, exit_code: 0, stdout: 'test ' + name + ' ... ok\n' + terminal };
  assert.match(completeTest([command], args, name), /^[a-f0-9]{64}$/);
  for (const changed of [
    { ...command, args: [...args, '--', '--list'] },
    { ...command, stdout: terminal },
    { ...command, stdout: command.stdout.replace('0 ignored', '1 ignored') },
    { ...command, stdout: command.stdout.replace('... ok', '... ignored') },
    { ...command, stdout: command.stdout + '\n' + command.stdout },
    { ...command, exit_code: 1 },
  ]) assert.throws(() => completeTest([changed], args, name));
  assert.throws(() => completeTest([command, command], args, name));
});

test('rerun can reuse only producer evidence from the same SHA and the same workflow run', () => {
  expectedIdentity(identity, 'runtime', expected, false);
  assert.throws(() => expectedIdentity(identity, 'runtime', expected, true), /stale/);
  for (const changed of [
    { ...identity, source_revision: 'b'.repeat(40) },
    { ...identity, run_id: '41' },
    { ...identity, run_attempt: '4' },
    { ...identity, run_attempt: 2 },
    { ...identity, target: 'aarch64-unknown-linux-gnu' },
    { ...identity, partition: 'adapters' },
  ]) assert.throws(() => expectedIdentity(changed, 'runtime', expected, false), /stale/);
});

test('a current producer seal commits to the exact evidence set and bytes', () => {
  const producer = { identity, identity_sha256: 'b'.repeat(64),
    source_sha256z: 'c'.repeat(64), index_sha256z: 'd'.repeat(64) };
  const proof = { W00: { sha256: 'e'.repeat(64), bytes: 2000 }, O05: { sha256: 'f'.repeat(64), bytes: 6000 } };
  const sealed = { schema: 'slopsearx-o05-partition/1', ...producer, receipts: proof };
  joinPartitionReports(producer, proof, sealed);
  const rejected = [
    { O05: proof.O05 }, { ...proof, A02: proof.W00 }, { ...proof, W00: { ...proof.W00, bytes: 2001 } },
    { ...proof, W00: { ...proof.W00, sha256: '0'.repeat(64) } },
  ];
  for (const substitution of rejected) assert.throws(() => joinPartitionReports(producer, substitution, sealed), /seal/);
  assert.throws(() => joinPartitionReports({ ...producer, identity: { ...identity, run_attempt: '3' } }, proof, sealed), /seal/);
});

test('a mapped case must satisfy every reviewed predicate, independent of its name', () => {
  const sample = { native_disposition: 'source_response', source_exception: null,
    response: { status: 'ok', results: [{ title: 'wanted' }] },
    requests: [{ url: 'https://example.invalid/a?site=expected', headers: { 'x-api-key': 'synthetic' } }] };
  const review = { id: 'sample', properties: { status: 'ok', 'results.length': 1, 'results.0.title': 'wanted',
    'requests.0.query.site': 'expected', 'requests.0.query.key': { absent: true }, 'requests.0.headers.x-api-key': 'synthetic' } };
  compareCase('A03', sample, review);
  for (const alter of [
    (doc) => { doc.native_disposition = 'typed_config_bound_refusal'; },
    (doc) => { doc.source_exception = 'old behavior raised'; },
    (doc) => { doc.response.status = 'error'; },
    (doc) => { doc.response.results[0].title = 'wrong'; },
    (doc) => { doc.requests[0].url += '&key='; },
    (doc) => { doc.requests[0].url += '&site=wrong'; },
    (doc) => { delete doc.requests[0].headers['x-api-key']; },
  ]) {
    const wrong = structuredClone(sample);
    alter(wrong);
    assert.throws(() => compareCase('A03', wrong, review));
  }
  assert.throws(() => compareCase('A03', sample, { ...review, properties: {} }), /concrete assertions/);
});

test('all committed corpus predicates independently replay the reviewed capture bytes', () => {
  const fixture = (name) => JSON.parse(readFileSync(new URL('../../docs/rust-rewrite/' + name, import.meta.url), 'utf8'));
  const review = fixture('o05/native-behavior-review.json');
  const entries = {
    A02: new Map(fixture('a02/corpus.json').cases.map((row) => [row.id, row])),
    A03: new Map(fixture('a03/cases.json').cases.map((row) => [row.case, row])),
  };
  for (const row of review.reviews) for (const caseReview of row.cases ?? []) {
    assert.ok(entries[row.plan].has(caseReview.id));
    compareCase(row.plan, entries[row.plan].get(caseReview.id), caseReview);
  }
});
