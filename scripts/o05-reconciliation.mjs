import { createHash } from 'node:crypto';
import { execFileSync } from 'node:child_process';
import { closeSync, constants, fstatSync, openSync, readSync, writeFileSync } from 'node:fs';
import { join, resolve } from 'node:path';
import { pathToFileURL } from 'node:url';
import { isDeepStrictEqual } from 'node:util';
import { validateFoundationEvidence } from './foundation-aggregation.mjs';

const X64 = 'x86_64-unknown-linux-gnu';
const RUN_PLANS = { runtime: ['F11', 'O05', 'W00', 'W03'], adapters: ['A02', 'A03'] };
const SOURCE_DIR = 'docs/rust-rewrite';
const REVIEW_PATH = 'o05/native-behavior-review.json';
const REVIEW_SHA256 = 'b6699a1f91cbf3eb7043179ceab7f21c57511fffc289888062154b57149f1a65';
const F01_PATH = 'inventory/python-disposition.json';
const A06_PATH = 'a06/source-regression-inventory.json';
const HTTP_PATH = 'o05/http-successors.json';
const COVERAGE_REVIEW_PATH = 'o05/coverage-handoff-review.json';
const COVERAGE_REVIEW_SHA256 = '19f945fe4bd4b4e06880daa6a6175088f30b9642f7afb62aa3afe497adeaee06';
const RESEARCH_REVIEW_PATH = 'o05/research-handoff-review.json';
const RESEARCH_REVIEW_SHA256 = 'f4a0ada89673e3ea2bbee1140191ad9343da68349e9f83365f63ba7d595cb453';
const RESEARCH_SOURCE = 'tests/test_research_coverage.py';
const CONFIG_REVIEW_PATH = 'o05/config-review.json';
const CONFIG_REVIEW_SHA256 = 'fe0e93229c7c243cf426277ec2177043154e071b73a0d6d069be078ca74f4c6b';
const CONFIG_SOURCE = 'tests/test_config.py';
const CONFIG_TEST_SOURCE = 'crates/ssx-config/tests/o05_config.rs';
const CONFIG_TEST = 'original_layered_configuration_predicates';
const CONFIG_ARGV = ['test', '--locked', '-p', 'ssx-config', '--test', 'o05_config',
  '--message-format=json-render-diagnostics', '--', '--include-ignored', '--show-output', '--color=never'];
const MERGER_REVIEW_PATH = 'o05/merger-review.json';
const MERGER_REVIEW_SHA256 = '2dedfbd526e16775726194505a6bae269f9ce60f881fe8a228563cd7517e3159';
const MERGER_SOURCE = 'tests/test_merger.py';
const MERGER_TEST_SOURCE = 'crates/ssx-application/tests/o05_merger.rs';
const MERGER_TEST = 'original_presence_ranking_predicates';
const MERGER_MARKER = 'O05_MERGER ';
const MERGER_ARGV = ['test', '--locked', '-p', 'ssx-application', '--test', 'o05_merger',
  '--message-format=json-render-diagnostics', '--', '--show-output', '--color=never'];
const RESEARCH_MARKER = 'W03_O05_RESEARCH ';
const COVERAGE_REPORT_FILES = {
  O07: 'O07.json',
  O08: 'O08-evaluation.json',
  O08Cases: 'O08-evaluation-cases.json',
  O08Finalization: 'O08-synthetic-finalization.json',
};
const COVERAGE_TEXT_FILES = {
  O07Exit: 'O07-full.exit', O08Exit: 'O08-evaluation.exit', O08TestLog: 'test.log',
};
const PROTECTED_FINALIZATION_TEST =
  'positive::evaluation::signed_evaluation_and_finalization_match_original_oracle_in_isolation';
const PLAN_REVIEW = {
  A02: { mapping: 'a02/coverage.json', rows: 'source_tests', id: 'source_test',
    testSource: 'crates/ssx-infra/tests/a02_packages.rs', target: 'a02_packages',
    corpus: 'a02/corpus.json', caseKey: 'id', caseList: 'corpus_cases',
    replay: 'source_bound_package_corpus_replays_through_registry_and_real_http' },
  A03: { mapping: 'a03/coverage.json', rows: 'source_regressions', id: 'source',
    testSource: 'crates/ssx-infra/tests/a03_community.rs', target: 'a03_community',
    corpus: 'a03/cases.json', caseKey: 'case', caseList: 'source_cases',
    replay: 'source_232_observations_replay_over_actual_f08_requests' },
  W00: { mapping: 'w00/coverage.json', rows: 'source_test_mappings', id: 'source_test',
    testSource: 'crates/ssx-infra/tests/w00.rs', target: 'w00' },
};

const COVERAGE_GAPS = {
  'test_coverage_band_companion.py': 'independent band ledger, pin and legacy-shape predicates need the native O08 grading/composition witnesses',
  'test_coverage_engine_replay.py': 'guarded parser replay, request matching and credential/header refusals need exact O07 case bindings',
  'test_coverage_frozen_pool_collect.py': 'sealed partial collection, lease, pacing and pool eligibility need each exact O07 collection witness',
  'test_coverage_frozen_resource_evidence.py': 'retained collector observations, resource counts and replacement controls need exact O07/O08 ledger witnesses',
  'test_coverage_gate_calculation.py': 'native independent assessor gate, thresholds, navigation and outcome precedence need exact O08 grading witnesses',
  'test_coverage_live_acquire.py': 'live-acquisition profiles, lease/deadline, retained failures and zero-dispatch controls need exact O07/O08 case joins',
  'test_coverage_pipeline_inputs.py': 'compiled native cards, pool identity and freshness/provenance refusals need exact O07 pipeline witnesses',
  'test_coverage_resource_evidence.py': 'capture/selector/answer/grade ledgers and unknown resources need phase-specific O07/O08 witnesses',
  'test_coverage_saved_corpus.py': 'saved corpus import, origin preservation and altered identity refusal need exact O07 import witnesses',
  'test_coverage_saved_method_materials.py': 'saved method binding and protocol allowlist decisions need matching O07/O08 authorization/context witnesses',
  'test_coverage_saved_resource_accounting.py': 'saved resource receipts and independently computed totals need exact O08 conservation witnesses',
  'test_coverage_stage_finalization.py': 'terminal stage closure, publication redaction and failed predecessor cases need O08 finalization witnesses',
  'test_coverage_stage_orchestration.py': 'registered stage dispatch and reuse ordering need exact O07/O08 orchestration witnesses',
  'test_coverage_study_acquire.py': 'provider selection, actual acquisition and resource boundaries need exact O07/O08 request witnesses',
  'test_coverage_study_core.py': 'frozen and saved study authority, retained pairs and source checks need individual O07/O08 predicate witnesses',
  'test_coverage_v2_snapshot_consumers.py': 'the V2 retained snapshot acceptance and refusal need an exact O07 consumer witness',
  'test_research_coverage.py': 'needs protected source-bound observations from the native research classifier, store and MCP runner',
};

function requireValue(condition, message) {
  if (!condition) throw new Error(message);
}

function single(records, predicate, label) {
  const matches = records.filter(predicate);
  requireValue(matches.length === 1, 'expected exactly one ' + label);
  return matches[0];
}

function unique(rows, key, label) {
  const result = new Map();
  for (const row of rows) {
    const name = key(row);
    requireValue(typeof name === 'string' && name.length > 0 && !result.has(name), 'invalid or duplicate ' + label);
    result.set(name, row);
  }
  return result;
}

function same(actual, expected, label) {
  requireValue(isDeepStrictEqual(actual, expected), label + ' differs');
}

const sha256 = (raw) => createHash('sha256').update(raw).digest('hex');
const gitBlob = (raw) => createHash('sha1').update('blob ' + raw.length + '\0').update(raw).digest('hex');

function readBounded(file, maximum = 32 * 1024 * 1024) {
  const fd = openSync(file, constants.O_RDONLY | constants.O_NOFOLLOW | constants.O_NONBLOCK);
  try {
    const info = fstatSync(fd);
    requireValue(info.isFile() && info.size > 0 && info.size <= maximum, 'file size or kind invalid: ' + file);
    const storage = Buffer.alloc(info.size + 1);
    let offset = 0;
    while (offset < storage.length) {
      const count = readSync(fd, storage, offset, storage.length - offset);
      if (count === 0) break;
      offset += count;
    }
    const after = fstatSync(fd);
    requireValue(offset === info.size && after.size === info.size && after.mtimeMs === info.mtimeMs
      && after.ctimeMs === info.ctimeMs, 'file changed during read: ' + file);
    return storage.subarray(0, offset);
  } finally {
    closeSync(fd);
  }
}

function document(file) {
  const raw = readBounded(file);
  return { data: JSON.parse(raw), sha256: sha256(raw), bytes: raw.length };
}

function sameGitState(expected) {
  const git = (...args) => execFileSync('git', args, {
    encoding: 'utf8', maxBuffer: 8 * 1024 * 1024, env: { ...process.env, GIT_NO_LAZY_FETCH: '1' },
  });
  requireValue(git('rev-parse', 'HEAD').trim() === expected.sourceRevision, 'O05 source revision changed');
  requireValue(git('status', '--porcelain') === '', 'O05 checkout must be clean');
  const tree = git('rev-parse', 'HEAD^{tree}').trim();
  const records = (text, pattern) => {
    const rows = text.split('\0').filter(Boolean).map((line) => {
      const match = pattern.exec(line);
      requireValue(match, 'invalid O05 Git source identity');
      return { mode: match[1], git_blob: match[2], path: match[3] };
    });
    return unique(rows, (row) => row.path, 'Git source path');
  };
  const committed = records(git('ls-tree', '-rz', expected.sourceRevision), /^(\d+) blob ([a-f0-9]{40})\t(.+)$/s);
  const index = records(git('ls-files', '--stage', '-z'), /^(\d+) ([a-f0-9]{40}) 0\t(.+)$/s);
  const read = (file) => {
    const id = committed.get(file);
    requireValue(id && id.mode === '100644', 'expected committed O05 input: ' + file);
    same(index.get(file), id, 'stage-zero input ' + file);
    const raw = readBounded(file);
    requireValue(gitBlob(raw) === id.git_blob, 'O05 worktree bytes differ for ' + file);
    return { ...id, raw, sha256: sha256(raw) };
  };
  return { tree, read };
}

function envelope(report, plan, expected) {
  requireValue(report?.schema_version === 1 && report.plan_id === plan
    && report.source?.head === expected.sourceRevision
    && report.source.diff === '' && report.source.working_tree === ''
    && Array.isArray(report.source.files) && Array.isArray(report.commands)
    && typeof report.toolchain === 'string' && report.toolchain.split('\n').includes('host: ' + expected.target)
    && Number.isSafeInteger(report.started_unix_ms) && Number.isSafeInteger(report.finished_unix_ms)
    && report.started_unix_ms <= report.finished_unix_ms, 'stale/incomplete ' + plan + ' report');
  if (plan === 'O05') {
    requireValue(report.status === 'failed'
      && report.error === 'O05 remains incomplete. The scoped native replacement passed and unresolved rows remain.',
    'O05 scoped run is missing or did not reach its accepted incomplete terminal');
  } else {
    requireValue(report.status === 'passed' && report.error === null, plan + ' did not pass');
  }
}

export function expectedIdentity(identity, partition, expected, exactAttempt) {
  requireValue(identity.partition === partition && identity.source_revision === expected.sourceRevision
    && identity.target === X64 && identity.runner_arch === 'X64' && identity.run_id === expected.runId
    && typeof identity.run_attempt === 'string' && /^[1-9]\d*$/.test(identity.run_attempt) && Number.isSafeInteger(Number(identity.run_attempt))
    && (exactAttempt ? Number(identity.run_attempt) === expected.runAttempt : Number(identity.run_attempt) <= expected.runAttempt),
  'stale O05 ' + partition + ' partition identity');
}

function readPartition(root, partition, expected, exactAttempt) {
  const directory = join(root, 'partitions', partition);
  const identity = document(join(directory, 'identity.json'));
  expectedIdentity(identity.data, partition, expected, exactAttempt);
  const matches = (before, after) => {
    const first = readBounded(join(directory, before));
    const second = readBounded(join(directory, after));
    requireValue(first.equals(second), 'changed O05 ' + partition + ' source/index custody');
    return sha256(first);
  };
  return {
    directory, identity: identity.data, identity_sha256: identity.sha256,
    source_sha256z: matches('source-before.sha256z', 'source-after.sha256z'),
    index_sha256z: matches('stage-before.z', 'stage-after.z'),
  };
}

function partitionIdentity({ identity, identity_sha256, source_sha256z, index_sha256z }) {
  return { identity, identity_sha256, source_sha256z, index_sha256z };
}

export function joinPartitionReports(partition, reports, seal) {
  const source = partitionIdentity(partition);
  const expected = Object.fromEntries(Object.entries(reports).map(([plan, entry]) =>
    [plan, { sha256: entry.sha256, bytes: entry.bytes }]));
  same(seal, { schema: 'slopsearx-o05-partition/1', ...source, receipts: expected }, 'O05 partition receipt seal');
}

function runReports(root, partition, expected) {
  const reports = Object.fromEntries(RUN_PLANS[partition].map((plan) => {
    const receipt = document(join(root, plan + '.json'));
    envelope(receipt.data, plan, expected);
    return [plan, receipt];
  }));
  if (partition === 'runtime') {
    const directory = join(root, 'partitions', 'runtime', 'O07-operator');
    for (const [label, file] of Object.entries(COVERAGE_REPORT_FILES)) {
      reports[label] = document(join(directory, file));
    }
    for (const [label, file] of Object.entries(COVERAGE_TEXT_FILES)) {
      const raw = readBounded(join(directory, file), 256 * 1024);
      reports[label] = { data: raw.toString('utf8'), sha256: sha256(raw), bytes: raw.length };
    }
  }
  return reports;
}

function seal(root, partitionName, expected) {
  requireValue(Object.hasOwn(RUN_PLANS, partitionName), 'unexpected O05 producer partition');
  const partition = readPartition(root, partitionName, expected, true);
  const source = partitionIdentity(partition);
  const reports = runReports(root, partitionName, expected);
  const receipts = Object.fromEntries(Object.entries(reports).map(([plan, report]) =>
    [plan, { sha256: report.sha256, bytes: report.bytes }]));
  writeFileSync(join(partition.directory, 'o05-reconciliation-seal.json'),
    JSON.stringify({ schema: 'slopsearx-o05-partition/1', ...source, receipts }) + '\n', { flag: 'wx' });
}

export function completeTest(commands, args, name) {
  const run = single(commands, (record) => record.program === 'cargo' && isDeepStrictEqual(record.args, args), 'native run ' + name);
  requireValue(run.exit_code === 0 && typeof run.stdout === 'string', 'failed native run ' + name);
  const lines = run.stdout.split('\n');
  requireValue(lines.filter((line) => line === 'test ' + name + ' ... ok').length === 1
    && lines.filter((line) => /^test result: ok\. [1-9]\d* passed; 0 failed; 0 ignored;/.test(line)).length === 1
    && lines.filter((line) => line.startsWith('test result:')).length === 1,
  'native completion missing, partial, or duplicate: ' + name);
  return sha256(Buffer.from(run.stdout));
}

function argsFor(plan, name) {
  return name.startsWith('adapters::dockerhub::')
    ? ['test', '--locked', '-p', 'ssx-infra', '--lib', 'adapters::dockerhub::']
    : ['test', '--locked', '-p', 'ssx-infra', '--test', PLAN_REVIEW[plan].target];
}

const DIRECT_ADAPTER_SOURCE = 'crates/ssx-infra/tests/o05_community.rs';
const DIRECT_ADAPTER_ARGS = ['test', '--locked', '-p', 'ssx-infra', '--test', 'o05_community'];

export function completeDirectAdapterTest(report, row, nativeSource, nativeTests) {
  const test = row.direct_native_test;
  const sourceMatchesPlan = row.plan === 'A03'
    ? /^tests\/test_(adapters|capabilities|github|stackexchange_adapter|tier1_adapters)\.py::/.test(row.source)
    : row.plan === 'A02' && /^tests\/test_dockerhub\.py::/.test(row.source);
  requireValue(sourceMatchesPlan && ['equivalent', 'reviewed-split'].includes(row.scope)
    && typeof test === 'string' && /^o05_[a-z0-9_]+$/.test(test)
    && !row.cases && !row.native_tests, 'invalid direct O05 adapter witness');
  requireValue(single(nativeTests, (entry) => entry.path === DIRECT_ADAPTER_SOURCE,
    'direct O05 adapter test source').git_blob === nativeSource.git_blob,
  'direct O05 adapter test source changed');
  return { test, stdout_sha256: completeTest(report, DIRECT_ADAPTER_ARGS, test),
    source_git_blob: nativeSource.git_blob, producer: 'A03' };
}

export function completeDirectSavedTest(report, row, nativeSource, nativeTests) {
  const test = row.direct_native_test;
  requireValue(row.plan === 'W00' && ['equivalent', 'reviewed-split'].includes(row.scope)
    && /^tests\/test_(saved_valkey|workflow_recent_indexes)\.py::/.test(row.source)
    && typeof test === 'string' && /^o05_saved_[a-z0-9_]+$/.test(test)
    && !row.cases && !row.native_tests, 'invalid direct O05 saved witness');
  requireValue(single(nativeTests, (entry) => entry.path === PLAN_REVIEW.W00.testSource,
    'direct O05 saved test source').git_blob === nativeSource.git_blob, 'direct O05 saved test source changed');
  return { test, stdout_sha256: completeTest(report, argsFor('W00', test), test),
    source_git_blob: nativeSource.git_blob, producer: 'W00' };
}

function fixtureObservation(plan, row) {
  const response = plan === 'A02' ? row.expected : row.response;
  if (plan === 'A03') {
    requireValue(row.native_disposition === 'source_response' && row.source_exception === null,
      'A03 fixture did not execute the approved source-response branch');
  }
  return { ...response, params: row.params, result_titles: response.results.map((r) => r.title),
    result_positions: response.results.map((r) => r.position), result_urls: response.results.map((r) => r.url),
    requests: row.requests.map((request) => {
      const url = new URL(request.url);
      const query = Object.fromEntries(url.searchParams);
      requireValue(Object.keys(query).length === [...url.searchParams].length, 'fixture query has duplicate parameters');
      return { path: url.pathname, query, headers: request.headers };
    }) };
}

export function compareCase(plan, fixture, review) {
  const observed = fixtureObservation(plan, fixture);
  requireValue(Object.keys(review.properties).length > 0, 'fixture needs concrete assertions');
  for (const [property, expected] of Object.entries(review.properties)) {
    const actual = property.split('.').reduce((node, part) => (
      node != null && Object.hasOwn(node, part) ? node[part] : undefined), observed);
    if (isDeepStrictEqual(expected, { absent: true })) {
      requireValue(actual === undefined, 'fixture asserted field is present: ' + review.id + ':' + property);
    } else {
      same(actual, expected, 'fixture assertion ' + review.id + ':' + property);
    }
  }
}

export function originalHandoffDigest(raw, start, end) {
  const lines = raw.toString('utf8').split('\n');
  requireValue(Number.isInteger(start) && Number.isInteger(end) && start > 0 && end >= start && end < lines.length,
    'invalid A06 source span');
  const selected = lines.slice(start - 1, end);
  // A06 records AST source segments, which omit the initial class indentation and final newline.
  selected[0] = selected[0].trimStart();
  return sha256(selected.join('\n'));
}

function exactNativeSpans(raw, spans, name) {
  const lines = raw.toString('utf8').split('\n');
  requireValue(Array.isArray(spans) && spans.length > 0, 'native assertion spans missing for ' + name);
  let previousEnd = 0;
  for (const { start, end, sha256: pin } of spans) {
    requireValue(Number.isInteger(start) && Number.isInteger(end) && start > previousEnd && end >= start
      && end < lines.length && sha256(lines.slice(start - 1, end).join('\n') + '\n') === pin,
    'native assertion span changed: ' + name);
    previousEnd = end;
  }
}

function exactCoverageTest(commands, args, name, program = 'cargo') {
  const run = single(commands, (entry) => entry.program === program && isDeepStrictEqual(entry.args, args),
    'coverage cargo command ' + name);
  requireValue(run.exit_code === 0 && typeof run.stdout === 'string', 'coverage cargo command failed for ' + name);
  const lines = run.stdout.split('\n');
  const terminals = lines.filter((line) => line.startsWith('test result:'));
  const terminal = terminals.length === 1
    && /^test result: ok\. ([1-9]\d*) passed; 0 failed; (\d+) ignored; 0 measured; 0 filtered out; finished in [\d.]+s$/.exec(terminals[0]);
  const passed = lines.filter((line) => /^test .+ \.\.\. ok$/.test(line));
  const ignored = lines.filter((line) => /^test .+ \.\.\. ignored(?:, .*)?$/.test(line));
  requireValue(terminal && passed.length === Number(terminal[1]) && ignored.length === Number(terminal[2])
    && new Set(passed).size === passed.length && passed.includes('test ' + name + ' ... ok')
    && !ignored.some((line) => line.startsWith('test ' + name + ' ... ignored')), 'missing or partial exact execution ' + name);
  return { passed, ignored, lines, stdout_sha256: sha256(run.stdout) };
}

export function coverageExecution(receipts, selector, file) {
  const o07 = selector.plan === 'O07';
  requireValue(o07 || selector.plan === 'O08', 'unreviewed coverage producer');
  requireValue(file.sha256 === selector.sha256, 'O05 native source drift: ' + selector.path);
  const report = receipts[selector.plan].data;
  const identity = single(report.source.files, (row) => row.path === selector.path, 'native coverage source identity');
  requireValue(identity.git_blob === file.git_blob, 'coverage receipt source mismatch: ' + selector.path);
  let flag = '--bin';
  let cargoTarget = 'ssx-coverage-evidence';
  if (o07) {
    const target = /^(integration|bin):([a-z][a-z0-9_-]*)$/.exec(selector.target);
    requireValue(target, 'invalid O07 coverage target');
    flag = target[1] === 'integration' ? '--test' : '--bin';
    cargoTarget = target[2];
  }
  const args = ['test', '--locked', '--offline', '-p', 'ssx-infra', flag, cargoTarget];
  const result = exactCoverageTest(report.commands, args, selector.name);
  if (o07) {
    const target = single(report.commands, (row) => row.O07_selected_test_target?.target === selector.target,
      'O07 exact selected target').O07_selected_test_target;
    requireValue(target.active_platform === 'linux' && target.test_output_sha256 === result.stdout_sha256
      && target.linked_source_sha256[selector.path] === file.sha256, 'O07 selected target was substituted');
    same(target.completed_test_lines.slice().sort(), result.passed.slice().sort(), 'O07 replay target completion lines');
  }
  return { plan: selector.plan, ...(o07 ? { target: selector.target } : {}), test: selector.name, source: selector.path, source_git_blob: file.git_blob,
    source_sha256: file.sha256, stdout_sha256: result.stdout_sha256, receipt_sha256: receipts[selector.plan].sha256 };
}

export function coverageProducer(receipts, sourceRevision) {
  const o07 = receipts.O07.data;
  const o08 = receipts.O08.data;
  for (const [plan, report, status] of [['O07', o07, 'passed'], ['O08', o08, 'evaluation-passed']]) {
    requireValue(report.schema_version === 1 && report.plan_id === plan && report.status === status && report.error === null
      && report.source.head === sourceRevision && report.source.working_tree === ''
      && Array.isArray(report.source.files) && Array.isArray(report.commands)
      && receipts[plan + 'Exit'].data === '0\n', 'stale or incomplete ' + plan + ' producer');
  }
  requireValue(o08.acceptance_complete === false && typeof o07.toolchain === 'string'
    && o07.toolchain.split('\n').includes('host: ' + X64), 'coverage receipt scope or platform changed');
  same(o08.source.files, o07.source.files, 'O07 and O08 source snapshot');
  const cases = receipts.O08Cases.data;
  const finalization = receipts.O08Finalization.data;
  const binding = single(o08.commands, (row) => row.evaluation && row.selector_binary_sha256, 'protected O08 evaluation binding');
  same(binding.evaluation, cases, 'protected O08 case file');
  requireValue(cases.schema === 'slopsearx-o08-synthetic-evaluation-proof/1' && cases.status === 'passed'
    && cases.source_revision === sourceRevision && cases.production_authority === false
    && cases.non_loopback_ipv4_denied === true && cases.non_loopback_ipv6_denied === true
    && cases.independent_closeout === true && /^[a-f0-9]{64}$/.test(cases.binary_sha256)
    && cases.binary_sha256 === binding.selector_binary_sha256 && finalization.binary_sha256 === cases.binary_sha256
    && finalization.source_revision === sourceRevision && finalization.issuer_authenticated === true
    && finalization.production_authority === false, 'protected O08 closeout identity or isolation differs');
  const testOutput = receipts.O08TestLog.data.split('\n');
  const line = 'test ' + PROTECTED_FINALIZATION_TEST + ' ... ok';
  const index = testOutput.indexOf(line);
  const start = testOutput.slice(0, index).findLastIndex((row) => row.startsWith('running '));
  const end = testOutput.findIndex((row, position) => position > index && row.startsWith('test result:'));
  const assertions = testOutput.slice(start, end).filter((row) => /^test .+ \.\.\. /.test(row));
  requireValue(index >= 0 && index === testOutput.lastIndexOf(line) && start >= 0 && end > index
    && testOutput[start] === 'running 1 test' && isDeepStrictEqual(assertions, [line])
    && /^test result: ok\. 1 passed; 0 failed; 0 ignored; 0 measured; \d+ filtered out; finished in [\d.]+s$/.test(testOutput[end]),
  'protected O08 finalization exact case missing or incomplete');
  return { cases, finalization };
}

export function coverageObservations(actual, expected, label) {
  requireValue(expected && Object.keys(expected).length > 0, 'concrete coverage observations required: ' + label);
  for (const [path, value] of Object.entries(expected)) {
    const result = path.split('.').reduce((entry, field) => (
      entry != null && Object.hasOwn(entry, field) ? entry[field] : undefined), actual);
    same(result, value, 'coverage observation ' + label + ' ' + path);
  }
}

function reconcileCoverageHandoffs(checkout, identity, receipts, frozen, gaps) {
  const review = checkout.read(SOURCE_DIR + '/' + COVERAGE_REVIEW_PATH);
  requireValue(review.sha256 === COVERAGE_REVIEW_SHA256, 'coverage handoff review differs');
  const map = JSON.parse(review.raw);
  requireValue(map.schema === 'slopsearx-o05-coverage-handoff-review/1', 'unknown coverage handoff review');
  for (const plan of ['O07', 'O08']) identity(plan, SOURCE_DIR + '/' + COVERAGE_REVIEW_PATH);
  const protectedCases = coverageProducer(receipts, receipts.O05.data.source.head);
  identity('O08', 'crates/ssx-infra/tests/coverage_operator_positive/evaluation.rs');
  const oracleFile = identity('O08', map.oracle.path);
  requireValue(oracleFile.sha256 === map.oracle.sha256, 'coverage oracle bytes differ');
  const oracle = JSON.parse(oracleFile.raw);
  const selectors = new Map(Object.entries(map.selectors).map(([id, selector]) => {
    const file = identity(selector.plan, selector.path);
    return [id, { file, execution: coverageExecution(receipts, selector, file) }];
  }));
  const reviews = unique(map.reviews, (row) => row.source, 'reviewed coverage handoff');
  for (const [name, reason] of Object.entries(map.deferred)) {
    requireValue(frozen.has(name) && !reviews.has(name) && typeof reason === 'string' && reason.length > 20,
      'invalid deferred coverage handoff ' + name);
  }
  const completed = [];
  const remaining = [];
  for (const handoff of gaps) {
    const row = reviews.get(handoff.source);
    if (!row) {
      remaining.push({ ...handoff, reason: map.deferred[handoff.source] ?? handoff.reason });
      continue;
    }
    reviews.delete(handoff.source);
    const original = frozen.get(handoff.source);
    const current = checkout.read(handoff.path);
    const sourceSpan = row.source_span ?? { start: original.line, end: original.end_line };
    requireValue(current.git_blob === row.source_git_blob
      && sourceSpan.end - sourceSpan.start === original.end_line - original.line
      && originalHandoffDigest(current.raw, sourceSpan.start, sourceSpan.end) === handoff.source_function_sha256,
    'A06 coverage source or assertion span drifted: ' + handoff.source);
    const witness = selectors.get(row.selector);
    requireValue(witness && Array.isArray(row.predicates) && row.predicates.length > 0
      && row.predicates.every((value) => typeof value === 'string' && value.length > 20),
      'coverage handoff is missing reviewed predicates: ' + handoff.source);
    exactNativeSpans(witness.file.raw, row.native_spans, handoff.source);
    if (row.oracle_observations) coverageObservations(oracle, row.oracle_observations, handoff.source);
    if (row.protected_observations) coverageObservations(protectedCases, row.protected_observations, handoff.source);
    completed.push({ ...handoff, status: 'reviewed-equivalent', reason: row.review_note,
      source_git_blob: current.git_blob, source_span: sourceSpan,
      execution: [witness.execution], native_spans: row.native_spans, predicates: row.predicates,
      oracle_observations: row.oracle_observations ?? null, protected_observations: row.protected_observations ?? null,
      ...(row.protected_observations ? { protected_test_log_sha256: receipts.O08TestLog.sha256 } : {}) });
  }
  requireValue(reviews.size === 0, 'coverage review has a node outside the frozen A06/O05 inventory');
  return { completed, remaining, review_sha256: review.sha256 };
}

export function researchExecution(report, selector, file, expected) {
  requireValue(file.sha256 === selector.sha256, 'O05 research native source drift: ' + selector.path);
  const argv = ['TZ=America/New_York', 'cargo', 'test', '--locked', '-p', selector.package, '--test',
    selector.target, '--', '--test-threads=1', '--show-output'];
  const { passed, ignored, lines, stdout_sha256 } = exactCoverageTest(report.commands, argv, selector.name, 'env');
  requireValue(passed.length === selector.count && ignored.length === 0, 'partial W03 research suite: ' + selector.name);
  const header = single(lines.map((line, index) => ({ line, index })),
    (entry) => entry.line === '---- ' + selector.name + ' stdout ----', 'W03 research output block');
  const after = lines.findIndex((line, index) => index > header.index && (line.startsWith('---- ') || line === 'successes:'));
  requireValue(after > header.index, 'unclosed W03 research output block');
  const markers = lines.map((line, index) => ({ line, index })).filter(({ line }) => line.startsWith(RESEARCH_MARKER));
  const observations = unique(markers.map(({ line, index }) => {
    requireValue(index > header.index && index < after && line.length <= 2048, 'misplaced or oversized research observation');
    return JSON.parse(line.slice(RESEARCH_MARKER.length));
  }), (row) => row.case, 'W03 research observation');
  requireValue(observations.size === expected.size, 'incomplete W03 research observations');
  for (const [id, observed] of observations) {
    requireValue(expected.has(id), 'unexpected research observation: ' + id);
    same(observed, { case: id, observed: expected.get(id) }, 'W03 research observed ' + id);
  }
  return { plan: 'W03', program: 'env', argv, test: selector.name, source: selector.path,
    source_git_blob: file.git_blob, source_sha256: file.sha256, stdout_sha256, observations };
}

function reconcileResearchHandoffs(checkout, identity, receipt, frozen, gaps) {
  const review = identity('W03', SOURCE_DIR + '/' + RESEARCH_REVIEW_PATH);
  requireValue(review.sha256 === RESEARCH_REVIEW_SHA256, 'research handoff review differs');
  const map = JSON.parse(review.raw);
  requireValue(map.schema === 'slopsearx-o05-research-handoff-review/1', 'unknown research handoff review');
  same(Object.keys(map.selectors).sort(), ['domain', 'mcp', 'store'], 'research native producer inventory');
  const linked = map.linked_sources.map((path) => {
    const file = identity('W03', path);
    return { path, git_blob: file.git_blob, sha256: file.sha256 };
  });
  const reviews = unique(map.reviews, (row) => row.source, 'reviewed research handoff');
  const witnesses = new Map(Object.entries(map.selectors).map(([id, selector]) => {
    const cases = unique([...map.reviews, ...map.controls].filter((row) => row.selector === id),
      (row) => row.case, 'reviewed research predicate');
    const expected = new Map([...cases].map(([name, row]) => [name, row.expected]));
    return [id, researchExecution(receipt.data, selector, identity('W03', selector.path), expected)];
  }));
  const original = checkout.read(RESEARCH_SOURCE);
  const completed = [];
  const remaining = [];
  for (const handoff of gaps) {
    const row = reviews.get(handoff.source);
    if (handoff.path !== RESEARCH_SOURCE || !row) {
      remaining.push(handoff);
      continue;
    }
    reviews.delete(handoff.source);
    const frozenRow = frozen.get(handoff.source);
    requireValue(original.git_blob === row.source_git_blob
      && originalHandoffDigest(original.raw, frozenRow.line, frozenRow.end_line) === handoff.source_function_sha256,
    'A06 research source or assertion span drifted: ' + handoff.source);
    const { observations, ...execution } = witnesses.get(row.selector);
    const caseResult = observations.get(row.case);
    requireValue(caseResult && Array.isArray(row.predicates) && row.predicates.length > 0
      && row.predicates.every((predicate) => typeof predicate === 'string' && predicate.length > 20),
    'missing research predicates: ' + handoff.source);
    completed.push({ ...handoff, status: 'reviewed-equivalent', reason: 'native research and same-runtime receipt verified',
      source_git_blob: original.git_blob, source_span: { start: frozenRow.line, end: frozenRow.end_line },
      execution, predicates: row.predicates, observation: caseResult });
  }
  requireValue(reviews.size === 0, 'research review has an unowned or unfrozen original node');
  const controls = map.controls.map(({ selector, case: name }) => witnesses.get(selector).observations.get(name));
  return { completed, remaining, review_sha256: review.sha256, receipt_sha256: receipt.sha256, linked_sources: linked, controls };
}

function nativeObservationExecution(commands, expected, source, { test, path, argv, marker, role }) {
  const { passed, ignored, lines, stdout_sha256 } = exactCoverageTest(commands, argv, test);
  requireValue(passed.length === 1 && ignored.length === 0, 'unexpected O05 native observation suite inventory');
  const header = single(lines.map((line, index) => ({ line, index })),
    ({ line }) => line === '---- ' + test + ' stdout ----', 'O05 native observation output block').index;
  const after = lines.findIndex((line, index) => index > header && line === 'successes:');
  requireValue(after > header, 'unclosed O05 native observation output block');
  const markers = lines.map((line, index) => ({ line, index })).filter(({ line }) => line.startsWith(marker));
  const observations = unique(markers.map(({ line, index }) => {
    requireValue(index > header && index < after && line.length <= 2048, 'misplaced or oversized native observation');
    return JSON.parse(line.slice(marker.length));
  }), (row) => row.case, 'O05 native observation observation');
  same([...observations.keys()].sort(), [...expected.keys()].sort(), 'O05 native observation observation inventory');
  for (const [name, observed] of expected) {
    same(observations.get(name), { case: name, observed }, 'O05 observed ' + name);
  }
  const witness = single(commands, (row) => row.role === role, 'O05 native observation executable proof');
  requireValue(witness.stdout_sha256 === stdout_sha256 && /^[a-f0-9]{64}$/.test(witness.test_executable_sha256),
    'O05 native observation test receipt differs');
  return {
    execution: { test: test, program: 'cargo', argv: argv, stdout_sha256,
      test_executable_sha256: witness.test_executable_sha256, source: path,
      source_git_blob: source.git_blob, source_sha256: source.sha256 },
    observations,
  };
}

export function mergerExecution(commands, expected, source) {
  return nativeObservationExecution(commands, expected, source, { test: MERGER_TEST, path: MERGER_TEST_SOURCE,
    argv: MERGER_ARGV, marker: MERGER_MARKER, role: 'o05-executed-native-merger' });
}

export function configExecution(commands, expected, source) {
  return nativeObservationExecution(commands, expected, source, { test: CONFIG_TEST, path: CONFIG_TEST_SOURCE,
    argv: CONFIG_ARGV, marker: 'O05_CONFIG ', role: 'o05-executed-native-config' });
}

export function reconcileConfig(checkout, identity, commands, baseline) {
  const review = identity('O05', SOURCE_DIR + '/' + CONFIG_REVIEW_PATH);
  requireValue(review.sha256 === CONFIG_REVIEW_SHA256, 'O05 configuration behavior map differs');
  const map = JSON.parse(review.raw);
  requireValue(map.schema === 'slopsearx-o05-config-review/1', 'unknown O05 configuration review');
  const original = checkout.read(CONFIG_SOURCE);
  const native = identity('O05', CONFIG_TEST_SOURCE);
  requireValue(original.git_blob === map.original_git_blob
    && baseline.current_source_identities[CONFIG_SOURCE] === original.git_blob, 'O05 original configuration source differs');
  requireValue(native.sha256 === map.native_source_sha256, 'O05 native configuration test differs');
  const cases = unique(map.cases, (row) => row.case, 'reviewed O05 configuration case');
  unique(map.cases, (row) => row.source, 'reviewed O05 configuration source node');
  requireValue(cases.size === 13, 'O05 configuration case inventory differs');
  const { execution, observations } = configExecution(commands, new Map(
    [...cases].map(([name, row]) => [name, row.expected])), native);
  const lines = original.raw.toString('utf8').split('\n');
  return map.cases.map((row) => {
    const [path, className, method] = row.source.split('::');
    requireValue(row.source === [CONFIG_SOURCE, className, row.case].join('::')
      && path === CONFIG_SOURCE && method === row.case, 'O05 configuration source node substitution');
    exactNativeSpans(original.raw, [row.source_span], row.source);
    const declaration = lines.slice(0, row.source_span.start - 1).findLast((line) => line.startsWith('class '));
    requireValue(declaration === 'class ' + className + ':'
      && lines[row.source_span.start - 1].startsWith('    def ' + method + '('),
    'O05 configuration span belongs to a different source node');
    return { source: row.source, source_blob: original.git_blob, source_span: row.source_span,
      plan: 'O05', status: 'equivalent', execution: [execution], reason: row.reason,
      observation: observations.get(row.case), source_map_sha256: review.sha256 };
  });
}

function configSourceIdentity(source) {
  const prefix = CONFIG_SOURCE + '::';
  if (!source.startsWith(prefix)) return null;
  const method = /^(Test\w+)(?:::|\.)(test_\w+)$/.exec(source.slice(prefix.length));
  requireValue(method, 'invalid O05 configuration source identity: ' + source);
  return prefix + method[1] + '::' + method[2];
}

export function reconcileConfigAliases(proved, earlierPartial) {
  const bySource = unique(proved, (row) => configSourceIdentity(row.source), 'proved configuration source method');
  const partial = [];
  const superseded = [];
  for (const row of earlierPartial) {
    const current = bySource.get(configSourceIdentity(row.source));
    if (!current) {
      partial.push(row);
      continue;
    }
    requireValue(row.status === 'partial' && current.status === 'equivalent'
      && row.source_blob === current.source_blob && isDeepStrictEqual(row.source_span, current.source_span),
    'historical configuration alias source differs: ' + row.source);
    superseded.push({ ...row, superseded_by: current.source });
  }
  return { partial, superseded };
}

function reconcileMerger(checkout, identity, commands, baseline) {
  const review = identity('O05', SOURCE_DIR + '/' + MERGER_REVIEW_PATH);
  requireValue(review.sha256 === MERGER_REVIEW_SHA256, 'O05 merger behavior map differs');
  const map = JSON.parse(review.raw);
  requireValue(map.schema === 'slopsearx-o05-merger-review/1', 'unknown O05 merger behavior map');
  const original = checkout.read(MERGER_SOURCE);
  const native = identity('O05', MERGER_TEST_SOURCE);
  requireValue(original.git_blob === map.original_git_blob
    && baseline.current_source_identities[MERGER_SOURCE] === original.git_blob, 'O05 original merger source differs');
  requireValue(native.sha256 === map.native_source_sha256, 'O05 native merger test differs');
  const cases = unique(map.cases, (row) => row.case, 'reviewed O05 merger case');
  unique(map.cases, (row) => row.source, 'reviewed O05 merger source node');
  requireValue(cases.size === 11, 'O05 merger case inventory differs');
  const { execution, observations } = mergerExecution(commands, new Map(
    [...cases].map(([name, row]) => [name, row.expected])), native);
  return map.cases.map((row) => {
    requireValue(row.source.startsWith(MERGER_SOURCE + '::') && row.source.endsWith('::' + row.case),
      'O05 merger source node substitution');
    exactNativeSpans(original.raw, [row.source_span], row.source);
    return { source: row.source, source_blob: original.git_blob, source_span: row.source_span,
      plan: 'O05', status: 'equivalent', execution: [execution],
      reason: 'Exact original presence-ranking predicates reproduced through native ranking.',
      observation: observations.get(row.case), source_map_sha256: review.sha256 };
  });
}

function normalizePaths(rows) {
  return rows.map((row) => row.path).sort();
}

export function reviewedSources(checkout, receipts) {
  const get = (relative) => checkout.read(SOURCE_DIR + '/' + relative);
  const identity = (plan, relative) => {
    const file = checkout.read(relative);
    const row = single(receipts[plan].data.source.files, (r) => r.path === relative, plan + ' source identity for ' + relative);
    requireValue(row.git_blob === file.git_blob, plan + ' used different bytes for ' + relative);
    return file;
  };
  const review = get(REVIEW_PATH);
  requireValue(review.sha256 === REVIEW_SHA256, 'reviewed source-to-behavior map differs');
  const assignment = JSON.parse(review.raw);
  requireValue(assignment.schema === 'slopsearx-o05-behavior-review/1', 'unknown O05 behavior review');
  const f01 = JSON.parse(identity('O05', SOURCE_DIR + '/' + F01_PATH).raw);
  const a06 = JSON.parse(identity('O05', SOURCE_DIR + '/' + A06_PATH).raw);
  const modules = unique(f01.files.filter((row) => row.path.startsWith('tests/') && row.path.endsWith('.py')),
    (row) => row.path, 'F01 test module');
  const prior = receipts.O05.data.commands;
  const baseline = single(prior, (row) => row.role === 'o05-coverage-reconciliation', 'O05 residual report');
  same(normalizePaths(baseline.python_tests.modules), [...modules.keys()].sort(), 'F01/O05 module inventory');
  same(baseline.python_tests.wire_clients.slice().sort(), f01.client_only_files.slice().sort(), 'F01 optional client lanes');
  requireValue(f01.client_only_files.includes('tests/test_native_html_theme_browser.py'), 'F01 theme reference missing');
  const residualRows = a06.cross_surface_handoffs.filter((row) => row.owner === 'O05').map((row) => ({
    source: row.source_identity, path: row.path, source_function_sha256: row.function_sha256, line: row.line, end_line: row.end_line,
  }));
  const frozenResiduals = unique(residualRows, (row) => row.source, 'A06 handoff');
  const recorded = unique(baseline.source_handoffs.a06_residuals, (row) => row.source, 'existing O05 handoff');
  same([...recorded.keys()].sort(), [...frozenResiduals.keys()].sort(), 'A06/O05 residual inventory');
  const a06Gaps = [...frozenResiduals.values()].map((row) => {
    const old = recorded.get(row.source);
    requireValue(old.source_function_sha256 === row.source_function_sha256 && old.path === row.path,
      'A06/O05 frozen node identity differs');
    const reason = COVERAGE_GAPS[row.path.split('/').at(-1)];
    requireValue(reason && modules.has(row.path), 'unreviewed A06/O05 evidence category: ' + row.path);
    return { source: row.source, path: row.path, source_function_sha256: row.source_function_sha256,
      status: 'unresolved', reason };
  });
  const http = single(prior, (row) => row.role === 'o05-executed-native-http-replacements', 'separate O05 HTTP proof');
  const httpMap = identity('O05', SOURCE_DIR + '/' + HTTP_PATH);
  requireValue(http.assignment_map.sha256 === httpMap.sha256 && http.assignment_map.git_blob === httpMap.git_blob
    && http.assignment_map.index_stage === 0 && http.case_scope.deferred.length === 0, 'separate HTTP assignments changed');
  same(http.case_scope.completed.map((row) => row.source_node).sort(),
    JSON.parse(httpMap.raw).cases.map((row) => row.source_node).sort(), 'separate HTTP source case identities');
  const resolvedSave = single(prior, (row) => row.role === 'o05-executed-native-replacement', 'separate saved-index proof');
  single(prior, (row) => row.role === 'o05-python-free-path', 'Python-free O05 runtime receipt');
  const f11 = single(receipts.F11.data.commands, (row) => row.plan_id === 'F11' && row.corpus_sha256, 'F11 corpus replay receipt');
  const f11Manifest = JSON.parse(identity('F11', SOURCE_DIR + '/f11/manifest.json').raw);
  requireValue(f11.status === 'passed' && f11.runtime === 'native only' && f11.corpus_sha256 === f11Manifest.goldens_sha256,
    'F11 retained replay diverges from its exact corpus');

  const reviewed = unique(assignment.reviews, (row) => row.source, 'reviewed original source node');
  const files = new Map();
  const completed = [];
  const deferred = [];
  for (const [plan, config] of Object.entries(PLAN_REVIEW)) {
    const mappingFile = identity(plan, SOURCE_DIR + '/' + config.mapping);
    const mappings = JSON.parse(mappingFile.raw)[config.rows].filter((row) => plan !== 'W00' || row.scope === 'W00');
    const sourceTests = unique(mappings, (row) => row[config.id], plan + ' reviewed source mapping');
    const nativeSource = identity(plan, config.testSource);
    const corpus = config.corpus ? identity(plan, SOURCE_DIR + '/' + config.corpus) : null;
    const cases = corpus ? unique(JSON.parse(corpus.raw).cases, (row) => row[config.caseKey], plan + ' captured case') : new Map();
    const report = receipts[plan].data.commands;
    const runtime = plan === 'W00' ? single(report, (row) => row.native_saved_acceptance, 'W00 native Valkey proof').native_saved_acceptance : null;
    if (runtime) {
      requireValue(runtime.backend === 'private disposable Valkey8.1.10' && runtime.provider_calls === 0,
        'W00 did not use the accepted isolated Valkey');
    }
    if (plan === 'A02') {
      const status = single(report, (row) => row.contract === 'A02', 'A02 corpus proof');
      requireValue(status.status === 'passed' && status.corpus_sha256 === corpus.sha256
        && status.coverage_sha256 === mappingFile.sha256, 'A02 corpus identity differs');
      same([...status.cases].sort(), [...cases.keys()].sort(), 'A02 actual replay case inventory');
    }
    const nativeTests = plan === 'A03'
      ? single(report, (row) => row.A03_native_sources, 'A03 native source proof').A03_native_sources
      : plan === 'A02' ? single(report, (row) => row.contract === 'A02', 'A02 native source record').native_identity
      : runtime.native_identity_sources;
    requireValue(single(nativeTests, (r) => r.path === config.testSource, plan + ' native test path').git_blob === nativeSource.git_blob,
      'native test binary source identity changed');
    for (const [name, mapping] of sourceTests) {
      const row = reviewed.get(name);
      requireValue(row && row.plan === plan && typeof row.reason === 'string' && row.reason.length > 30,
        'missing behavior review for ' + name);
      reviewed.delete(name);
      const [sourcePath] = name.split('::');
      requireValue(modules.has(sourcePath), 'unclassified original source: ' + sourcePath);
      if (!files.has(sourcePath)) files.set(sourcePath, checkout.read(sourcePath));
      const old = files.get(sourcePath);
      const { start, end, sha256: spanDigest } = row.source_span;
      const lines = old.raw.toString('utf8').split('\n');
      requireValue(Number.isInteger(start) && Number.isInteger(end) && start > 0 && end >= start && end < lines.length
        && sha256(Buffer.from(lines.slice(start - 1, end).join('\n') + '\n')) === spanDigest,
      'reviewed original assertion span changed: ' + name);
      const result = { source: name, source_blob: old.git_blob, source_span: row.source_span, plan, reason: row.reason };
      if (row.status === 'partial') {
        requireValue(!row.native_tests && !row.cases && row.direct_native_test === undefined, 'partial review must not claim executable credit');
        deferred.push({ ...result, status: 'partial' });
        continue;
      }
      requireValue(row.status === 'reviewed' && ['equivalent', 'reviewed-split'].includes(row.scope),
        'unknown behavior review disposition');
      if (row.direct_native_test !== undefined) {
        let execution;
        if (plan === 'W00') {
          execution = completeDirectSavedTest(report, row, nativeSource, nativeTests);
        } else {
          const directSource = identity('A03', DIRECT_ADAPTER_SOURCE);
          const directReport = receipts.A03.data.commands;
          const directTests = single(directReport, (entry) => entry.A03_native_sources,
            'A03 direct native source proof').A03_native_sources;
          execution = completeDirectAdapterTest(directReport, row, directSource, directTests);
        }
        completed.push({ ...result, status: row.scope, execution: [execution], cases: [],
          source_map_sha256: review.sha256 });
        continue;
      }
      if (plan === 'W00') {
        requireValue(row.native_tests.length > 0 && row.native_tests.every((test) => mapping.native_tests.includes(test)),
          'Valkey proof substituted for ' + name);
      } else {
        same(row.native_tests, [mapping.native_test, mapping.supplemental_native_test].filter(Boolean), 'native selector for ' + name);
        same(row.cases.map((c) => c.id), mapping[config.caseList], 'captured cases for ' + name);
        requireValue((mapping.native_test === config.replay) === (row.cases.length > 0), 'corpus witness required for ' + name);
      }
      const caseProof = row.cases.map((item) => {
        const fixture = cases.get(item.id);
        requireValue(fixture, 'missing witness ' + item.id);
        compareCase(plan, fixture, item);
        return { case_id: item.id, assertion_properties: Object.keys(item.properties), fixture_sha256: sha256(Buffer.from(JSON.stringify(fixture))) };
      });
      const executions = row.native_tests.map((test) => ({
        test, stdout_sha256: completeTest(report, argsFor(plan, test), test),
        source_git_blob: test.startsWith('adapters::dockerhub::')
          ? identity('A02', 'crates/ssx-infra/src/adapters/dockerhub.rs').git_blob : nativeSource.git_blob,
      }));
      completed.push({ ...result, status: row.scope, execution: executions, cases: caseProof, source_map_sha256: mappingFile.sha256 });
    }
  }
  requireValue(reviewed.size === 0, 'behavior review contains a source case outside the frozen maps');
  const coverage = reconcileCoverageHandoffs(checkout, identity, receipts, frozenResiduals, a06Gaps);
  const research = reconcileResearchHandoffs(checkout, identity, receipts.W03, frozenResiduals, coverage.remaining);
  requireValue(modules.get(MERGER_SOURCE)?.migration_owner === 'O05', 'O05 merger source ownership differs');
  requireValue(modules.get(CONFIG_SOURCE)?.migration_owner === 'O05', 'O05 configuration source ownership differs');
  const config = reconcileConfig(checkout, identity, prior, baseline);
  const configAliases = reconcileConfigAliases(config, deferred);
  completed.push(...coverage.completed, ...research.completed, ...reconcileMerger(checkout, identity, prior, baseline),
    ...config);
  const F11_MODULES = new Set(['tests/test_rank_fusion.py', 'tests/test_retrieval_handoff.py',
    'tests/test_scholarly.py', 'tests/test_scholarly_arxiv_html_identity.py']);
  const moduleRows = [...modules.entries()].map(([path, row]) => {
    const inPath = (proof) => proof.source.startsWith(path + '::');
    const executed = completed.filter(inPath).map((proof) => proof.source);
    const partial = configAliases.partial.filter(inPath).map((proof) => proof.source);
    const residual = research.remaining.filter(inPath).map((proof) => proof.source);
    const configReconciled = path === CONFIG_SOURCE && executed.length === config.length
      && partial.length === 0 && residual.length === 0;
    const replacement = ['tests/test_server.py', 'tests/test_searxng_api_contract.py'].includes(path) ? 'separate native HTTP case receipts'
      : ['tests/test_native_html_theme_browser.py', 'tests/test_portal_browser.py'].includes(path) ? 'separate hosted T03 browser receipts'
        : path === 'tests/test_workflow_recent_indexes.py' ? 'separate existing W10 saved-index proof' : null;
    const status = f01.client_only_files.includes(path) ? 'retained-wire-client'
      : configReconciled ? 'reconciled'
        : executed.length > 0 || partial.length > 0 ? 'partially-reconciled'
        : replacement ? 'separate-coverage' : 'unresolved';
    return { path, classification: row.classification, disposition: row.disposition, status, owner: row.migration_owner,
      verified_cases: executed,
      partially_joined_cases: partial, a06_handoffs: residual, accepted_separate_scope: replacement,
      reason: configReconciled ? 'all thirteen original configuration source cases have verified successors'
        : executed.length > 0 ? 'the approved source-node subset is proved; remaining module assertions have no closure here'
        : partial.length > 0 ? 'the listed native witnesses lack at least one original predicate'
          : replacement ? 'the separate gate keeps case-level custody; this join grants no new credit'
            : residual.length > 0 ? COVERAGE_GAPS[path.split('/').at(-1)]
              : F11_MODULES.has(path) ? 'F11 corpus passed, but the original callable and served fixture IDs lack reviewed joins'
                : 'requires original predicates and qualifying current native evidence from ' + row.migration_owner };
  });
  return {
    review_sha256: review.sha256, modules: moduleRows, proved: completed, partial: configAliases.partial,
    superseded_partial: configAliases.superseded,
    remaining_handoffs: research.remaining,
    coverage_handoffs: { review_sha256: coverage.review_sha256, proved: coverage.completed.length + research.completed.length,
      inventory: frozenResiduals.size, unresolved: research.remaining.length },
    research_handoffs: { review_sha256: research.review_sha256, receipt_sha256: research.receipt_sha256,
      proved: research.completed.length, unresolved: research.remaining.filter((row) => row.path === RESEARCH_SOURCE).length,
      linked_sources: research.linked_sources, controls: research.controls },
    separately_qualified: { http_map_sha256: httpMap.sha256, http_cases: http.case_scope.completed,
      saved_case: resolvedSave.source_case, portal_browser: 'independently retained protected T03 execution',
      f11: { corpus_sha256: f11.corpus_sha256, reason: 'no reviewed legacy source-node evidence join for the protected corpus' } },
    future_receipt_contract: {
      source: 'exact original source identity and digest plus current native revision and tree', execution: 'qualified current partition/run and case terminal',
      predicates: 'behavior observations joined to original predicates with explicit partial outcomes; plans and command labels alone carry no credit',
      o07: 'partitions/runtime/O07-operator/O07.json', o08: 'phase-specific verification receipts in the matching O07-operator artifact',
    },
  };
}

function verify(root, expected) {
  const attempts = validateFoundationEvidence(root, expected);
  const checkout = sameGitState(expected);
  const receipts = {};
  const proofs = {};
  for (const name of Object.keys(RUN_PLANS)) {
    const partition = readPartition(root, name, expected, false);
    requireValue(Number(partition.identity.run_attempt) === attempts.get(name), 'O05 partition attempt mismatch');
    const reports = runReports(root, name, expected);
    const sealDocument = document(join(partition.directory, 'o05-reconciliation-seal.json'));
    joinPartitionReports(partition, reports, sealDocument.data);
    Object.assign(receipts, reports);
    proofs[name] = { ...sealDocument.data, seal_sha256: sealDocument.sha256 };
  }
  same(proofs.runtime.source_sha256z, proofs.adapters.source_sha256z, 'O05 producer source bytes');
  same(proofs.runtime.index_sha256z, proofs.adapters.index_sha256z, 'O05 producer index bytes');
  const reconciliation = reviewedSources(checkout, receipts);
  const current = sameGitState(expected);
  same(current.tree, checkout.tree, 'O05 tree after comparison');
  const result = {
    schema: 'slopsearx-o05-reconciliation/1', completion: 'incomplete',
    source: expected.sourceRevision, tree: checkout.tree, target: expected.target,
    run_id: expected.runId, assembly_attempt: expected.runAttempt, partitions: proofs, ...reconciliation,
  };
  writeFileSync(join(root, 'O05-reconciliation.json'), JSON.stringify(result, null, 2) + '\n', { flag: 'wx' });
  console.log('O05 joined ' + result.proved.length + ' reviewed cases; ' + result.partial.length
    + ' candidate cases and ' + result.remaining_handoffs.length + ' exact A06 handoffs remain open.');
}

function main([operation, root, target, partition, ...extra]) {
  requireValue(extra.length === 0 && target === X64 && typeof root === 'string'
    && (operation === 'seal' || (operation === 'verify' && partition === undefined)), 'invalid O05 reconciliation command');
  const { GITHUB_SHA: sourceRevision, GITHUB_RUN_ID: runId, GITHUB_RUN_ATTEMPT: attempt, RUNNER_ARCH: runnerArch } = process.env;
  requireValue(/^[a-f0-9]{40}$/.test(sourceRevision) && /^[1-9]\d*$/.test(runId)
    && /^[1-9]\d*$/.test(attempt) && Number.isSafeInteger(Number(attempt)) && runnerArch === 'X64',
  'O05 requires protected x64 run identity');
  const expected = { sourceRevision, target, runId, runAttempt: Number(attempt), runnerArch };
  if (operation === 'seal') seal(root, partition, expected);
  else verify(root, expected);
}

if (process.argv[1] && import.meta.url === pathToFileURL(resolve(process.argv[1])).href) {
  try {
    main(process.argv.slice(2));
  } catch (error) {
    console.error('O05 evidence rejected: ' + error.message);
    process.exitCode = 1;
  }
}
