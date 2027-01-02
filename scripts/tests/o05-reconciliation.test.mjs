import assert from 'node:assert/strict';
import { createHash } from 'node:crypto';
import { readFileSync } from 'node:fs';
import test from 'node:test';
import {
  compareCase, completeDirectAdapterTest, completeDirectSavedTest, completeTest, coverageExecution, coverageObservations, coverageProducer, expectedIdentity,
  joinPartitionReports, mergerExecution, originalHandoffDigest, reconcileConfig, reconcileConfigAliases, researchExecution,
} from '../o05-reconciliation.mjs';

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

test('each direct adapter witness requires its own passing A03 test', () => {
  const read = (path) => readFileSync(new URL('../../' + path, import.meta.url), 'utf8');
  const review = JSON.parse(read('docs/rust-rewrite/o05/native-behavior-review.json'));
  const rows = review.reviews.filter((row) => row.plan !== 'W00' && row.direct_native_test !== undefined);
  const names = rows.map((row) => row.direct_native_test);
  assert.equal(rows.length, 25);
  assert.equal(new Set(names).size, rows.length);
  const path = 'crates/ssx-infra/tests/o05_community.rs';
  const rust = read(path);
  const gate = read('crates/xtask/src/a03.rs');
  const actual = [...rust.matchAll(/#\[(?:tokio::)?test\]\n(?:async )?fn (o05_[a-z0-9_]+)\(\)/g)]
    .map((match) => match[1]);
  const inventory = gate.match(/const O05_TESTS: &\[&str\] = &\[([\s\S]*?)\];/)[1];
  const registered = [...inventory.matchAll(/"(o05_[a-z0-9_]+)"/g)].map((match) => match[1]);
  assert.deepEqual(actual.sort(), names.slice().sort());
  assert.deepEqual(registered.sort(), names.slice().sort());
  const args = ['test', '--locked', '-p', 'ssx-infra', '--test', 'o05_community'];
  const terminal = 'test result: ok. 25 passed; 0 failed; 0 ignored; 0 measured;';
  for (const [index, row] of rows.entries()) {
    const name = names[index];
    const span = row.source_span;
    const original = read(row.source.split('::')[0]).split('\n');
    assert.equal(createHash('sha256').update(original.slice(span.start - 1, span.end).join('\n') + '\n')
      .digest('hex'), span.sha256, row.source);
    const command = { program: 'cargo', args, exit_code: 0, stdout: 'test ' + name + ' ... ok\n' + terminal };
    const source = { git_blob: 'a'.repeat(40) };
    const sources = [{ path, ...source }];
    assert.equal(completeDirectAdapterTest([command], row, source, sources).test, name);
    assert.throws(() => completeDirectAdapterTest([{
      ...command, stdout: command.stdout.replace(name, names[(index + 1) % names.length]),
    }], row, source, sources), /native completion missing/);
    assert.throws(() => completeDirectAdapterTest([command], {
      ...row, cases: [{ id: 'unrelated-capture' }],
    }, source, sources), /invalid direct O05 adapter witness/);
    assert.throws(() => completeDirectAdapterTest([command], {
      ...row, plan: row.plan === 'A02' ? 'A03' : 'A02',
    }, source, sources), /invalid direct O05 adapter witness/);
    assert.throws(() => completeDirectAdapterTest([command], row, { git_blob: 'b'.repeat(40) },
      sources), /adapter test source changed/);
    assert.throws(() => completeDirectAdapterTest([{
      ...command, args: [...args.slice(0, -1), 'a03_community'],
    }], row, source, sources), /expected exactly one native run/);
  }
});

test('direct saved witnesses require the exact private-Valkey test source and completion', () => {
  const read = (path) => readFileSync(new URL('../../' + path, import.meta.url), 'utf8');
  const review = JSON.parse(read('docs/rust-rewrite/o05/native-behavior-review.json'));
  const rows = review.reviews.filter((row) => row.plan === 'W00' && row.direct_native_test !== undefined);
  assert.equal(rows.length, 7);
  const names = rows.map((row) => row.direct_native_test).sort();
  assert.equal(new Set(names).size, rows.length);
  const path = 'crates/ssx-infra/tests/w00.rs';
  const rust = read(path);
  assert.deepEqual([...rust.matchAll(/#\[tokio::test\]\nasync fn (o05_saved_[a-z0-9_]+)\(\)/g)]
    .map((match) => match[1]).sort(), names);
  const gate = read('crates/xtask/src/w00.rs');
  const inventory = gate.match(/const INFRA_TESTS: &\[&str\] = &\[([\s\S]*?)\];/)[1];
  assert.deepEqual([...inventory.matchAll(/"(o05_saved_[a-z0-9_]+)"/g)].map((match) => match[1]).sort(), names);
  const source = { git_blob: 'b'.repeat(40) };
  const sources = [{ path, ...source }];
  const args = ['test', '--locked', '-p', 'ssx-infra', '--test', 'w00'];
  for (const row of rows) {
    const span = row.source_span;
    const original = read(row.source.split('::')[0]).split('\n');
    assert.equal(createHash('sha256').update(original.slice(span.start - 1, span.end).join('\n') + '\n')
      .digest('hex'), span.sha256, row.source);
    const name = row.direct_native_test;
    const terminal = 'test result: ok. 37 passed; 0 failed; 0 ignored; 0 measured;';
    const command = { program: 'cargo', args, exit_code: 0, stdout: 'test ' + name + ' ... ok\n' + terminal };
    assert.equal(completeDirectSavedTest([command], row, source, sources).producer, 'W00');
    assert.throws(() => completeDirectSavedTest([command], row, source, [{ ...sources[0], git_blob: 'c'.repeat(40) }]),
      /saved test source changed/);
    assert.throws(() => completeDirectSavedTest([{
      ...command, args: [...args.slice(0, -1), 'o05_community'],
    }], row, source, sources), /expected exactly one native run/);
    assert.throws(() => completeDirectSavedTest([{ ...command, stdout: terminal }], row, source, sources),
      /native completion missing/);
    assert.throws(() => completeDirectSavedTest([command], {
      ...row, source: 'tests/test_saved_searches.py::test_tenant_isolation_and_grant',
    }, source, sources), /invalid direct O05 saved witness/);
  }
});

test('all reviewed coverage rows preserve the exact A06 assertion spans', () => {
  const read = (path) => readFileSync(new URL('../../' + path, import.meta.url));
  const fixture = (path) => JSON.parse(read('docs/rust-rewrite/' + path));
  const map = fixture('o05/coverage-handoff-review.json');
  const original = fixture('a06/source-regression-inventory.json').cross_surface_handoffs
    .filter((row) => row.owner === 'O05');
  assert.equal(original.length, 201);
  assert.equal(map.reviews.length, 44);
  const o07 = fixture('o07/o07-command-evidence-ledger.json');
  const registered = read('crates/xtask/src/o07.rs').toString('utf8');
  for (const selector of Object.values(map.selectors).filter(({ plan }) => plan === 'O07')) {
    assert.ok(o07.entries.some((entry) => entry.required_o07_tests.some(({ name, source, target }) =>
      name === selector.name && source === selector.path && target === selector.target)), selector.name);
    assert.equal(registered.split('"' + selector.name + '"').length, 2, selector.name);
  }
  assert.equal(new Set(map.reviews.map((row) => row.source)).size, map.reviews.length);
  const sha = (raw) => createHash('sha256').update(raw).digest('hex');
  const gitBlob = (raw) => createHash('sha1').update('blob ' + raw.length + '\0').update(raw).digest('hex');
  const oracle = read(map.oracle.path);
  assert.equal(sha(oracle), map.oracle.sha256);
  for (const row of map.reviews) {
    const item = original.find(({ source_identity: source }) => source === row.source);
    assert.ok(item);
    const raw = read(item.path);
    assert.equal(gitBlob(raw), row.source_git_blob);
    const span = row.source_span ?? { start: item.line, end: item.end_line };
    assert.equal(span.end - span.start, item.end_line - item.line, row.source);
    assert.equal(originalHandoffDigest(raw, span.start, span.end), item.function_sha256, row.source);
    const changed = raw.toString('utf8').split('\n');
    changed[span.start] += ' # changed';
    assert.notEqual(originalHandoffDigest(Buffer.from(changed.join('\n')), span.start, span.end), item.function_sha256);
    const selector = map.selectors[row.selector];
    const source = read(selector.path);
    assert.equal(sha(source), selector.sha256);
    const lines = source.toString('utf8').split('\n');
    for (const span of row.native_spans) {
      assert.equal(sha(lines.slice(span.start - 1, span.end).join('\n') + '\n'), span.sha256);
    }
    if (row.oracle_observations) coverageObservations(JSON.parse(oracle), row.oracle_observations, row.source);
  }
  for (const name of Object.keys(map.deferred)) {
    assert.ok(original.some((row) => row.source_identity === name));
    assert.ok(!map.reviews.some((row) => row.source === name));
  }
});

test('coverage joins require the exact command, tested source and selected passing case', () => {
  const sha = (raw) => createHash('sha256').update(raw).digest('hex');
  const file = { sha256: sha('current bytes'), git_blob: '3'.repeat(40) };
  const selector = { plan: 'O07', target: 'integration:coverage_engine_replay', name: 'replays_original_classification', path: 'crates/fixture.rs', sha256: file.sha256 };
  const complete = 'test ' + selector.name + ' ... ok';
  const terminal = 'test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.05s';
  const execution = { program: 'cargo', args: ['test', '--locked', '--offline', '-p', 'ssx-infra', '--test', 'coverage_engine_replay'],
    stdout: 'running 1 test\n' + complete + '\n' + terminal + '\n', exit_code: 0 };
  const target = { O07_selected_test_target: { target: 'integration:coverage_engine_replay', active_platform: 'linux',
    linked_source_sha256: { [selector.path]: file.sha256 }, completed_test_lines: [complete],
    test_output_sha256: sha(execution.stdout) } };
  const evidence = { O07: { sha256: sha('O07'), data: { source: { files: [{ path: selector.path, git_blob: file.git_blob }] },
    commands: [execution, target] } } };
  assert.equal(coverageExecution(evidence, selector, file).stdout_sha256, sha(execution.stdout));
  for (const change of [
    (data) => { data.commands.pop(); },
    (data) => { data.commands[0].stdout = data.commands[0].stdout.replace(complete, 'test other ... ok'); },
    (data) => { data.commands[0].stdout = data.commands[0].stdout.replace(complete, complete + '\n' + complete); },
    (data) => { data.commands[0].stdout = data.commands[0].stdout.replace('0 ignored', '1 ignored'); },
    (data) => { data.commands[0].args.push('--', '--list'); },
    (data) => { data.commands[0].exit_code = 2; },
    (data) => { data.source.files[0].git_blob = 'b'.repeat(40); },
    (data) => { data.commands[1].O07_selected_test_target.linked_source_sha256[selector.path] = 'f'.repeat(64); },
    (data) => { data.commands[1].O07_selected_test_target.test_output_sha256 = 'f'.repeat(64); },
    (data) => { data.commands[1].O07_selected_test_target.active_platform = 'macos'; },
  ]) {
    const changed = structuredClone(evidence);
    change(changed.O07.data);
    assert.throws(() => coverageExecution(changed, selector, file));
  }
  assert.throws(() => coverageExecution(evidence, selector, { ...file, sha256: sha('substitute') }), /source drift/);

  const other = structuredClone(evidence);
  other.O07.data.commands[0].args[6] = 'ssx-coverage-replay';
  other.O07.data.commands[0].args[5] = '--bin';
  other.O07.data.commands[1].O07_selected_test_target.target = 'bin:ssx-coverage-replay';
  assert.equal(coverageExecution(other, { ...selector, target: 'bin:ssx-coverage-replay' }, file).target,
    'bin:ssx-coverage-replay');
  assert.throws(() => coverageExecution(other, selector, file), /coverage cargo command/);
  assert.throws(() => coverageExecution(other, { ...selector, target: 'bin:../ssx-coverage-replay' }, file),
    /invalid O07 coverage target/);

  const unit = structuredClone(evidence);
  unit.O08 = unit.O07;
  delete unit.O07;
  unit.O08.data.commands = [{
    ...execution, args: ['test', '--locked', '--offline', '-p', 'ssx-infra', '--bin', 'ssx-coverage-evidence'],
    stdout: execution.stdout.replace(terminal,
      'test unrelated ... ignored, requires a different fixture\n' + terminal.replace('0 ignored', '1 ignored')),
  }];
  assert.equal(coverageExecution(unit, { ...selector, plan: 'O08' }, file).plan, 'O08');
  unit.O08.data.commands[0].stdout = unit.O08.data.commands[0].stdout.replace(complete, 'test ' + selector.name + ' ... ignored');
  assert.throws(() => coverageExecution(unit, { ...selector, plan: 'O08' }, file), /exact execution/);
});

test('protected coverage files must belong to the successful exact producer and case', () => {
  const head = '1'.repeat(40);
  const binary = '2'.repeat(64);
  const source = { head, working_tree: '', files: [{ path: 'crates/fixture.rs', git_blob: '3'.repeat(40) }] };
  const cases = { schema: 'slopsearx-o08-synthetic-evaluation-proof/1', source_revision: head, status: 'passed',
    binary_sha256: binary, production_authority: false, non_loopback_ipv4_denied: true,
    non_loopback_ipv6_denied: true, independent_closeout: true, exact_deadline_refused: true };
  const finalization = { source_revision: head, binary_sha256: binary, issuer_authenticated: true, production_authority: false,
    independent_finalization: { status: 'gates-pass-awaiting-independent-decision', admission_created: false } };
  const passed = 'test positive::evaluation::signed_evaluation_and_finalization_match_original_oracle_in_isolation ... ok';
  const terminal = 'test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 9 filtered out; finished in 0.25s';
  const fixture = {
    O07: { data: { schema_version: 1, plan_id: 'O07', status: 'passed', error: null, source,
      toolchain: 'rustc\nhost: x86_64-unknown-linux-gnu\n', commands: [] } },
    O08: { data: { schema_version: 1, plan_id: 'O08', status: 'evaluation-passed', error: null, acceptance_complete: false,
      source: structuredClone(source), commands: [{ evaluation: structuredClone(cases), selector_binary_sha256: binary }] } },
    O07Exit: { data: '0\n' }, O08Exit: { data: '0\n' },
    O08Cases: { data: cases }, O08Finalization: { data: finalization },
    O08TestLog: { data: 'running 1 test\n' + passed + '\n' + terminal + '\n' },
  };
  const witness = coverageProducer(fixture, head);
  coverageObservations(witness, { 'cases.exact_deadline_refused': true,
    'finalization.independent_finalization.admission_created': false }, 'exact closeout');
  for (const change of [
    (copy) => { copy.O08.data.source.head = 'a'.repeat(40); },
    (copy) => { copy.O08.data.source.files[0].git_blob = 'f'.repeat(40); },
    (copy) => { copy.O08.data.status = 'failed'; },
    (copy) => { copy.O08.data.acceptance_complete = true; },
    (copy) => { copy.O07Exit.data = '1\n'; },
    (copy) => { copy.O08Cases.data.exact_deadline_refused = false; },
    (copy) => { copy.O08Finalization.data.binary_sha256 = '5'.repeat(64); },
    (copy) => { copy.O08Finalization.data.issuer_authenticated = false; },
    (copy) => { copy.O08TestLog.data = 'running 1 test\n' + passed; },
    (copy) => { copy.O08TestLog.data = copy.O08TestLog.data.replace(passed, passed + '\ntest other ... ok'); },
    (copy) => { copy.O08TestLog.data = copy.O08TestLog.data.replace('0 ignored', '1 ignored'); },
  ]) {
    const changed = structuredClone(fixture);
    change(changed);
    assert.throws(() => coverageProducer(changed, head));
  }
  assert.throws(() => coverageObservations(witness, { 'cases.missing': null }, 'unknown is distinct from absent'));
  assert.throws(() => coverageObservations(witness, { 'finalization.independent_finalization.admission_created': true }, 'changed side effect'));
});

test('research review accounts for the 17 exact source nodes and current native test bytes', () => {
  const read = (path) => readFileSync(new URL('../../' + path, import.meta.url));
  const doc = (path) => JSON.parse(read('docs/rust-rewrite/' + path));
  const map = doc('o05/research-handoff-review.json');
  const rows = doc('a06/source-regression-inventory.json').cross_surface_handoffs
    .filter((row) => row.path === 'tests/test_research_coverage.py' && row.owner === 'O05');
  const original = read('tests/test_research_coverage.py');
  const gitBlob = createHash('sha1').update('blob ' + original.length + '\0').update(original).digest('hex');
  assert.equal(rows.length, 17);
  assert.deepEqual(map.reviews.map((row) => row.source).sort(), rows.map((row) => row.source_identity).sort());
  const native = doc('w03/native-tests.json');
  for (const selector of Object.values(map.selectors)) {
    const suite = native.suites.find((entry) => entry.target === selector.target && entry.package === selector.package);
    assert.ok(suite.tests.includes(selector.name));
    assert.equal(suite.tests.length, selector.count);
    assert.equal(suite.path, selector.path);
    assert.equal(createHash('sha256').update(read(selector.path)).digest('hex'), selector.sha256);
  }
  for (const originalCase of rows) {
    const review = map.reviews.find((row) => row.source === originalCase.source_identity);
    assert.equal(review.source_git_blob, gitBlob);
    assert.equal(originalHandoffDigest(original, originalCase.line, originalCase.end_line), originalCase.function_sha256);
  }
});

test('research evidence rejects missing, changed, duplicated, misplaced and partial observations', () => {
  const sha = 'd'.repeat(64);
  const file = { sha256: sha, git_blob: 'a'.repeat(40) };
  const selector = { name: 'case', count: 2, package: 'ssx-mcp', target: 'w03', path: 'crates/fixture.rs', sha256: sha };
  const args = ['TZ=America/New_York', 'cargo', 'test', '--locked', '-p', 'ssx-mcp', '--test',
    'w03', '--', '--test-threads=1', '--show-output'];
  const marker = 'W03_O05_RESEARCH {"case":"coverage-results","observed":{"bucket":"empty","result_count":0}}';
  const stdout = [
    'test case ... ok', 'test other ... ok', 'successes:', '---- case stdout ----', marker,
    'successes:', 'test result: ok. 2 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.1s', '',
  ].join('\n');
  const command = { program: 'env', args, exit_code: 0, stdout };
  const expected = new Map([['coverage-results', { bucket: 'empty', result_count: 0 }]]);
  const execute = (entry, source = file) => researchExecution({ commands: [entry] }, selector, source, expected);
  assert.equal(execute(command).observations.get('coverage-results').observed.bucket, 'empty');
  for (const changed of [
    { ...command, program: 'cargo' },
    { ...command, args: [...args.slice(0, -1), '--list'] },
    { ...command, exit_code: 1 },
    { ...command, stdout: stdout.replace(marker, '') },
    { ...command, stdout: stdout.replace('"empty"', '"failed"') },
    { ...command, stdout: stdout.replace('"result_count":0', '"result_count":false') },
    { ...command, stdout: stdout.replace(marker, marker + '\n' + marker) },
    { ...command, stdout: stdout.replace('---- case stdout ----', '---- other stdout ----') },
    { ...command, stdout: stdout.replace('0 ignored', '1 ignored') },
    { ...command, stdout: stdout + marker },
  ]) assert.throws(() => execute(changed));
  assert.throws(() => execute(command, { ...file, sha256: 'f'.repeat(64) }), /source drift/);
});

test('merger credit requires exact observed values and test completion', () => {
  const name = 'original_presence_ranking_predicates';
  const args = ['test', '--locked', '-p', 'ssx-application', '--test', 'o05_merger',
    '--message-format=json-render-diagnostics', '--', '--show-output', '--color=never'];
  const marker = 'O05_MERGER {"case":"dedup","observed":{"count":1}}';
  const stdout = ['test ' + name + ' ... ok', '---- ' + name + ' stdout ----', marker, 'successes:',
    'test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.00s'].join('\n');
  const command = { program: 'cargo', args, exit_code: 0, stdout };
  const source = { git_blob: 'a'.repeat(40), sha256: 'b'.repeat(64) };
  const witness = (out) => ({ role: 'o05-executed-native-merger',
    stdout_sha256: createHash('sha256').update(out).digest('hex'), test_executable_sha256: 'c'.repeat(64) });
  const expected = new Map([['dedup', { count: 1 }]]);
  assert.deepEqual(mergerExecution([command, witness(stdout)], expected, source).observations.get('dedup'),
    { case: 'dedup', observed: { count: 1 } });
  for (const altered of [
    stdout.replace(marker, ''),
    stdout.replace(marker, marker + '\n' + marker),
    stdout.replace(marker, marker.replace('"count":1', '"count":2')),
    stdout.replace(marker, '') + '\n' + marker,
    stdout.replace('0 filtered out', '1 filtered out'),
  ]) assert.throws(() => mergerExecution([{ ...command, stdout: altered }, witness(altered)], expected, source));
  assert.throws(() => mergerExecution([command, witness('different run')], expected, source));
});

test('configuration review joins all original methods only to the exact native runtime evidence', () => {
  const directory = new URL('../../', import.meta.url);
  const read = (path) => {
    const raw = readFileSync(new URL(path, directory));
    return { raw, sha256: createHash('sha256').update(raw).digest('hex'),
      git_blob: createHash('sha1').update('blob ' + raw.length + '\0').update(raw).digest('hex') };
  };
  const reviewPath = 'docs/rust-rewrite/o05/config-review.json';
  const review = JSON.parse(read(reviewPath).raw);
  const baseline = { current_source_identities: { 'tests/test_config.py': review.original_git_blob } };
  const args = ['test', '--locked', '-p', 'ssx-config', '--test', 'o05_config',
    '--message-format=json-render-diagnostics', '--', '--include-ignored', '--show-output', '--color=never'];
  const markers = review.cases.map((row) => 'O05_CONFIG ' + JSON.stringify({ case: row.case, observed: row.expected }));
  const name = 'original_layered_configuration_predicates';
  const stdout = ['test ' + name + ' ... ok', '---- ' + name + ' stdout ----', ...markers, 'successes:',
    'test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.00s'].join('\n');
  const witness = (out) => ({ role: 'o05-executed-native-config',
    stdout_sha256: createHash('sha256').update(out).digest('hex'), test_executable_sha256: 'a'.repeat(64) });
  const run = (out, attestation = witness(out), identity = (_, path) => read(path), checkout = { read }, argv = args) =>
    reconcileConfig(checkout, identity, [{ program: 'cargo', args: argv, exit_code: 0, stdout: out }, attestation], baseline);
  assert.equal(run(stdout).length, 13);
  assert.throws(() => run(stdout, undefined, undefined, undefined, args.filter((arg) => arg !== '--include-ignored')),
    /expected exactly one coverage cargo command original_layered_configuration_predicates/);
  const defaultPathCases = [
    'test_defaults_only', 'test_env_var_global_settings', 'test_engine_api_key_from_env',
    'test_huggingface_token_alias_from_env', 'test_censys_api_secret_from_env',
  ];
  const absent = (expected) => expected?.missing ?? expected;
  assert.deepEqual(review.cases.filter((row) => absent(row.expected)?.input === 'no-argument-default-file-absent')
    .map((row) => row.case), defaultPathCases);
  for (const row of review.cases.filter((row) => defaultPathCases.includes(row.case))) {
    const wrongPath = { ...absent(row.expected), input: 'explicit-missing-file' };
    const observed = row.expected.missing ? { ...row.expected, missing: wrongPath } : wrongPath;
    const rejected = stdout.replace(
      'O05_CONFIG ' + JSON.stringify({ case: row.case, observed: row.expected }),
      'O05_CONFIG ' + JSON.stringify({ case: row.case, observed }),
    );
    assert.throws(() => run(rejected), /O05 observed/);
  }
  for (const altered of [
    stdout.replace(markers[0], ''),
    stdout.replace(markers[0], markers[0] + '\n' + markers[0]),
    stdout.replace(markers[0], markers[0].replace('5000', '4999')),
    stdout.replace(markers[0], '') + '\n' + markers[0],
    stdout.replace('0 ignored', '1 ignored'),
    stdout.replace('"value":731', '"value":300'),
  ]) assert.throws(() => run(altered));
  assert.throws(() => run(stdout, witness('a different execution')), /receipt differs/);
  assert.throws(() => run(stdout, witness(stdout), (_, path) => (
    path.endsWith('o05_config.rs') ? { ...read(path), sha256: '0'.repeat(64) } : read(path)
  )), /native configuration test differs/);
  assert.throws(() => run(stdout, witness(stdout), undefined, { read: (path) => {
    const original = read(path);
    return { ...original, raw: Buffer.from(original.raw.toString().replace('5_000', '4_000')) };
  } }), /assertion span changed/);
});

test('the proved configuration method supersedes the same historical partial alias only', () => {
  const directory = new URL('../../', import.meta.url);
  const from = (path) => JSON.parse(readFileSync(new URL(`docs/rust-rewrite/o05/${path}`, directory)));
  const old = from('native-behavior-review.json').reviews.find((row) =>
    row.source === 'tests/test_config.py::TestLoadConfig.test_huggingface_token_alias_from_env');
  const map = from('config-review.json');
  const row = map.cases.find((item) => item.case === 'test_huggingface_token_alias_from_env');
  const proved = [{ ...row, status: 'equivalent', plan: 'O05', source_blob: map.original_git_blob }];
  const prior = { ...old, source_blob: map.original_git_blob };
  assert.equal(prior.plan, 'A03');
  const unrelated = { ...prior, source: 'tests/test_adapters.py::TestFoo.test_other' };
  const remainingConfig = { ...prior, source: 'tests/test_config.py::TestLoadConfig.test_other' };
  assert.deepEqual(reconcileConfigAliases(proved, [prior, unrelated, remainingConfig]), {
    partial: [unrelated, remainingConfig],
    superseded: [{ ...prior, superseded_by: row.source }],
  });
  assert.throws(() => reconcileConfigAliases(proved, [{ ...prior, source_blob: 'drift' }]), /alias source differs/);
  assert.throws(() => reconcileConfigAliases(proved, [{
    ...prior, source_span: { ...prior.source_span, end: prior.source_span.end - 1 },
  }]), /alias source differs/);
});
