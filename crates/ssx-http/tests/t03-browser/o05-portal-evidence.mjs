import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import { lstat, realpath, readFile } from 'node:fs/promises';
import { basename, dirname, isAbsolute, join, relative, resolve } from 'node:path';
import { gzipSync } from 'node:zlib';

const manifestPath = 'docs/rust-rewrite/t03/source-assertions-v1.json';
const crosswalkPath = 'docs/rust-rewrite/t03/source-successor-crosswalk-v1.json';
const browserRunner = 'crates/ssx-http/tests/t03-browser/run.mjs';
const engines = ['chromium', 'firefox', 'webkit'];
const mediaIds = ['F:L828', 'F:L829', 'F:L830', 'F:L831'];
const exact = new Set([
  ...mediaIds,
  'F:L532', 'F:L533', 'F:L535', 'F:L548', 'F:L549', 'F:L551', 'F:L569',
  'F:L583', 'F:L584', 'F:L585', 'F:L598', 'F:L599', 'F:L600', 'F:L601',
  'F:L602', 'F:L603', 'F:L642', 'F:L645', 'F:L646',
  'F:L665', 'F:L696', 'F:L697', 'F:L729', 'F:L732', 'F:L733', 'F:L747',
  'F:L748', 'F:L778', 'F:L779', 'F:L801', 'F:L809', 'F:L810',
  'B:L52', 'B:L53', 'B:L56', 'B:L57', 'B:L60', 'B:L95', 'B:L96', 'B:L100',
  'B:L101', 'B:L103',
]);
const reviewed = new Set([
  // T03 CORE_DELIVERY.md retains the review and exact evidence constraints.
  'F:L534', 'F:L550', 'F:L727', 'F:L730', 'F:L731', 'F:L736',
  'F:L746', 'F:L792', 'F:L802', 'F:L803', 'F:L808',
]);
const scriptOnly = new Set(['F:L536', 'F:L537']);

export const digest = bytes => createHash('sha256').update(bytes).digest('hex');
const array = (value, label) => {
  assert.ok(Array.isArray(value), `${label} missing`);
  return value;
};
const one = (items, matches, label) => {
  const found = array(items, label).filter(matches);
  assert.equal(found.length, 1, `Expected exactly one ${label}`);
  return found[0];
};

export async function file(path, maxBytes = 2 * 1024 ** 2) {
  const stat = await lstat(path);
  assert.ok(stat.isFile() && stat.size > 0 && stat.size <= maxBytes, `Invalid evidence file: ${basename(path)}`);
  assert.equal(await realpath(path), path);
  const bytes = await readFile(path);
  assert.equal(bytes.length, stat.size);
  return bytes;
}

export function git(...args) {
  return execFileSync('/usr/bin/git', args, { maxBuffer: 8 * 1024 ** 2 });
}

export async function sourceIdentity(paths, head) {
  assert.equal(git('rev-parse', 'HEAD').toString().trim(), head);
  const identities = [];
  for (const path of paths) {
    const stage = git('ls-files', '--stage', '--', path).toString().trim().split(/\s+/);
    assert.deepEqual([stage.length, stage[0], stage[2], stage[3]], [4, '100644', '0', path]);
    const blob = git('rev-parse', `HEAD:${path}`).toString().trim();
    assert.equal(stage[1], blob, `Uncommitted source at ${path}`);
    const bytes = await file(resolve(path));
    assert.deepEqual(bytes, git('cat-file', 'blob', blob), `Working source drift at ${path}`);
    identities.push({ path, gitBlob: blob, sha256: digest(bytes), bytes: bytes.length });
  }
  return identities;
}

function inside(root, candidate) {
  assert.equal(resolve(candidate), candidate, 'Evidence path is not absolute and canonical');
  const suffix = relative(root, candidate);
  assert.ok(suffix && suffix !== '..' && !suffix.startsWith('../') && !isAbsolute(suffix),
    'Evidence path escaped the owned T03 directory');
  return suffix;
}

async function rawReceipt(root, binding, limit) {
  const path = binding.path ?? binding.receipt;
  const name = inside(root, path);
  const bytes = await file(path, limit);
  const sha256 = digest(bytes);
  assert.equal(sha256, binding.sha256, `T03 artifact digest differs for ${name}`);
  if (binding.bytes !== undefined) assert.equal(bytes.length, binding.bytes);
  return { proof: { path: name, sha256 }, data: JSON.parse(bytes) };
}

function testExecution(stdout, test) {
  assert.equal(stdout.split('\n').filter(line => line.startsWith(`test ${test} ... `)).length, 1);
}

function validateLedger(manifest, crosswalk) {
  const ids = manifest.rows.map(row => row.id);
  assert.equal(ids.length, 98);
  assert.equal(new Set(ids).size, ids.length);
  assert.deepEqual(crosswalk.rows.map(row => row.id), ids);
  assert.ok([...exact, ...reviewed, ...scriptOnly].every(id => ids.includes(id)));
  assert.equal(manifest.excluded_source_functions.length, 1);
  const [excluded] = manifest.excluded_source_functions;
  assert.equal(excluded.function, 'test_workflow_console_real_server_browser_journey');
  assert.equal(excluded.owner_plan_id, 'W10');
  assert.equal(excluded.source_assertion_count, 20);
  for (const [index, row] of manifest.rows.entries()) {
    assert.equal(row.original_assertion_accepted, false);
    const mapping = crosswalk.rows[index];
    assert.equal(mapping.original_assertion_accepted, false);
    assert.equal(mapping.links.length, 1);
  }
}

function assertSource(row) {
  assert.equal(digest(row.source.assertion), row.source.assertion_sha256);
}

function assertLiteral(actual, expected) {
  assert.ok(['contains', 'does_not_contain'].includes(expected.kind));
  assert.equal(typeof expected.value, 'string');
  assert.equal(typeof actual, 'string');
  assert.equal(actual.includes(expected.value), expected.kind === 'contains');
}

function selectProof(row) {
  if (scriptOnly.has(row.id)) return 'observed-implementation-literal';
  if (exact.has(row.id)) return 'exact-behavior';
  if (reviewed.has(row.id)) return 'reviewed-native-counterpart';
  return 'observed-counterpart-fixture-equivalence-open';
}

function verifyMediaCard(response, rows) {
  assert.equal(response.id, 'state-media');
  assert.equal(response.method, 'GET');
  assert.equal(response.target, '/search?q=media&categories=general');
  assert.equal(response.status, 200);
  assert.equal(response.engine_call_delta, 2);
  assert.match(response.headers['content-type'], /^text\/html(?:;|$)/);
  const cards = response.body.split('<article ').slice(1).map(part => part.split('</article>', 1)[0]);
  const card = one(cards, part => part.split('>', 1)[0].includes('data-result-card')
    && part.includes('>Vulnerability result</a></h2>'), 'Vulnerability result card');
  for (const row of rows) assertLiteral(card, row.expectation);
}

function verifyViewport(receipt, expected) {
  const row = one(receipt.observations, row => row.label === expected, 'T03 viewport sample');
  assert.equal(row.css_width, 390);
  assert.equal(row.css_height, 844);
  assert.equal(row.horizontal_overflow, false);
  assert.ok(row.scroll_width <= 390);
  return row;
}

export async function verifyPublicPortal(evidenceRoot, head, fixtureSha, identities) {
  const receiptBytes = await file(join(evidenceRoot, 'T03.json'), 96 * 1024 ** 2);
  const t03 = JSON.parse(receiptBytes);
  assert.equal(t03.plan_id, 'T03');
  assert.equal(t03.status, 'passed');
  assert.equal(t03.source.head, head);
  assert.equal(t03.source.working_tree, '');
  assert.equal(t03.source.diff, '');
  const manifest = JSON.parse(await file(resolve(manifestPath)));
  const crosswalk = JSON.parse(await file(resolve(crosswalkPath)));
  validateLedger(manifest, crosswalk);

  const commands = array(t03.commands, 'T03 commands');
  const role = name => one(commands, row => row.role === name, name);
  const source = role('source-successor-crosswalk');
  const suite = role('native-browser-acceptance');
  const http = role('actual-http-inventory');
  const budgets = role('compact-formatter-budgets');
  const sourceSha = suite.source_sha256;
  assert.match(sourceSha, /^[a-f0-9]{64}$/);
  for (const role of [source, http, budgets]) assert.equal(role.source_sha256, sourceSha);
  for (const input of identities.filter(row => [manifestPath, crosswalkPath, browserRunner,
    '.github/workflows/ci.yml'].includes(row.path))) {
    const current = one(suite.source_inputs, row => row.path === input.path, input.path);
    assert.equal(current.sha256, input.sha256);
    assert.equal(current.bytes, input.bytes);
    const t03Source = one(t03.source.files, row => row.path === input.path, input.path);
    assert.equal(t03Source.git_blob, input.gitBlob);
  }
  assert.equal(source.evidence.sha256, digest(await file(resolve(crosswalkPath))));
  assert.equal(source.evidence.source_inventory_sha256, digest(await file(resolve(manifestPath))));
  assert.equal(source.evidence.original_assertions_accepted, 0);
  assert.equal(source.evidence.row_count, 98);
  assert.equal(source.negative_controls.all_rejected, true);
  assert.equal(suite.server_binary.sha256, fixtureSha);
  const run = suite.evidence_directory;
  inside(evidenceRoot, run);
  assert.equal(await realpath(run), run);
  assert.equal(http.evidence.child_exit_success, true);
  assert.equal(http.evidence.child_joined, true);

  const command = one(commands, row => row.program === 'cargo' && row.args?.includes('--nocapture')
    && row.args?.includes('t03'), 'executed native T03 HTTP suite');
  assert.equal(command.exit_code, 0);
  assert.equal(command.cleanup.waited, true);
  assert.equal(command.cleanup.tree_retired, true);
  assert.match(command.stdout, /test result: ok\. 11 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out;/);
  for (const name of suite.http_tests) testExecution(command.stdout, name);

  const clientSha = digest(await file(resolve(browserRunner)));
  const browser = new Map();
  for (const scenario of ['contract', 'source-availability']) {
    const rows = [];
    for (const engine of engines) {
      const entry = one(suite.browser_scenarios, row => row.scenario === scenario && row.engine === engine,
        `${engine} ${scenario}`);
      assert.equal(entry.source_sha256, sourceSha);
      assert.equal(entry.startup.binary_sha256, fixtureSha);
      assert.equal(entry.startup.startup.scenario, scenario);
      assert.equal(entry.terminal.child_joined, true);
      assert.equal(entry.terminal.child_exit_success, true);
      assert.equal(entry.terminal.tree_retired, true);
      const { proof, data } = await rawReceipt(run, entry.browser.completion);
      for (const key of ['schema', 'scenario', 'browser', 'client_sha256', 'base_url',
        'browser_closed', 'completed', 'failures', 'skipped', 'unexpected_requests',
        'search_summary_visible', 'artifacts']) {
        assert.deepEqual(data[key], entry.browser.receipt[key], `T03 browser projection: ${key}`);
      }
      assert.equal(data.schema, 'T03_BROWSER_V2');
      assert.equal(data.scenario, scenario);
      assert.equal(data.browser.name, engine);
      assert.equal(data.browser_closed, true);
      assert.equal(data.client_sha256, clientSha);
      assert.deepEqual(data.failures, []);
      assert.deepEqual(data.skipped, []);
      assert.deepEqual(data.unexpected_requests, []);
      assert.equal(data.base_url, `http://${entry.startup.startup.address}`);
      const viewportArtifact = one(data.artifacts, row => row.kind === 'viewport-observations', 'viewport artifact');
      const viewports = await rawReceipt(run, viewportArtifact);
      rows.push({ engine, proof, data, viewports });
    }
    browser.set(scenario, rows);
  }

  const mediaRows = manifest.rows.filter(row => mediaIds.includes(row.id));
  assert.deepEqual(mediaRows.map(row => row.id), mediaIds);
  const retainedMedia = one(http.evidence.http_receipts, item => item.group === 'states'
    && item.binding.id === 'state-media', 'state-media');
  const media = await rawReceipt(run, retainedMedia.binding);
  assert.deepEqual(media.data, retainedMedia.observation);
  verifyMediaCard(media.data, mediaRows);

  const claims = [];
  for (const [index, row] of manifest.rows.entries()) {
    const [link] = crosswalk.rows[index].links;
    assertSource(row);
    let witness;
    if (link.kind === 'retained_http_literal_observation') {
      const comparison = one(http.evidence.retained_formatter_assertions, item => item.id === row.id, row.id);
      assert.deepEqual(comparison.comparison, row.expectation);
      assert.deepEqual(comparison.source, row.source);
      assert.equal(comparison.result, true);
      const retained = one(http.evidence.http_receipts, item => item.group === link.receipt_group
        && item.binding.id === link.binding_id, link.binding_id);
      assert.deepEqual(comparison.receipt, retained.binding);
      const { proof, data } = await rawReceipt(run, comparison.receipt);
      assert.deepEqual(data, retained.observation);
      assert.equal(data.status, retained.binding.status);
      assert.equal(data.engine_call_delta, retained.binding.engine_call_delta);
      assertLiteral(data.body, row.expectation);
      testExecution(command.stdout, link.producer_test);
      witness = { kind: 'raw-http-predicate', completion: link.producer_test, ...proof };
    } else if (link.kind === 'current_media_candidate') {
      assert.ok(mediaIds.includes(row.id));
      testExecution(command.stdout, link.test);
      witness = { kind: 'raw-http-media-card', completion: link.test, ...media.proof };
    } else if (link.kind === 'native_browser_journey') {
      const rows = browser.get(link.scenario);
      assert.ok(rows);
      const receipts = rows.map(({ engine, data, proof, viewports }) => {
        assert.equal(data.completed.filter(name => name === link.journey).length, 1, row.id);
        if (row.id === 'B:L96' || row.id === 'F:L673') assert.equal(data.search_summary_visible, true);
        const label = link.journey === 'compact-landing' ? 'compact-landing-390x844'
          : link.journey === 'viewport-narrow' ? 'narrow-390x844' : null;
        const viewport = label ? verifyViewport(viewports.data, label) : null;
        const view = viewport ? { ...viewports.proof, sample: viewport } : null;
        return { engine, ...proof, viewport: view };
      });
      witness = { kind: 'raw-named-browser-completion', scenario: link.scenario, journey: link.journey, receipts };
    } else if (link.kind === 'direct_formatter_receipt') {
      const observation = one(http.evidence.source_availability_assertions,
        item => item.source_assertion_id === row.id, row.id);
      assert.equal(observation.source_assertion_sha256, row.source.assertion_sha256);
      assert.equal(observation.original_assertion_accepted, false);
      assert.equal(observation.source_predicate.observed, true);
      assert.equal(observation.source_predicate.kind, row.expectation.kind);
      if (row.expectation.kind === 'minimum') {
        assert.equal(row.expectation.subject, "output.count('Google')");
        assert.equal(observation.source_predicate.frozen_value, 'Google');
      } else {
        assert.equal(observation.source_predicate.frozen_value, row.expectation.value);
      }
      const wire = one(http.evidence.http_receipts, item =>
        item.binding.sha256 === observation.candidate_http_comparison.receipt_sha256, 'source availability live wire');
      const formatter = join(dirname(wire.binding.receipt), observation.formatter_receipt.filename);
      const { proof, data } = await rawReceipt(run, { path: formatter, sha256: observation.formatter_receipt.sha256 });
      assert.equal(data.schema, 'T03_DIRECT_FORMATTER_INPUT_RECEIPT_V1');
      assert.equal(data.renderer, 'PublicPortal::search');
      assert.ok(data.source_assertion_ids.includes(row.id));
      assert.equal(data.input.responsive_engine_count, 1);
      assert.equal(data.input.request.query, 'climate');
      assert.equal(data.input.response.partial, true);
      assert.deepEqual(data.input.response.empty_engines, [['duckduckgo', 'no results']]);
      assert.deepEqual(data.input.response.engine_outcomes, [
        { engine: 'google', status: 'blocked', result_count: 0 },
        { engine: 'reddit', status: 'rate_limited', result_count: 0 },
        { engine: 'example', status: 'ok', result_count: 1 },
      ]);
      if (row.expectation.kind === 'minimum') {
        assert.ok(data.output.html.split('Google').length - 1 >= row.expectation.value);
      } else {
        assertLiteral(data.output.html, row.expectation);
      }
      testExecution(command.stdout, link.test);
      const live = await rawReceipt(run, wire.binding);
      const { value: liveLiteral } = observation.candidate_http_comparison;
      assert.ok(live.data.body.includes(liveLiteral));
      witness = {
        kind: 'raw-native-formatter-predicate', completion: link.test, ...proof,
        separateLiveFixture: { ...live.proof, literal: liveLiteral },
      };
    } else if (link.kind === 'direct_size_receipt') {
      const sample = one(budgets.evidence.assertions, item => item.id === row.id, row.id);
      assert.deepEqual(sample.source, row.source);
      assert.equal(sample.limit_bytes, link.limit_bytes);
      const { proof, data } = await rawReceipt(run, budgets.evidence.binding);
      assert.equal(digest(data.html), budgets.evidence.html_sha256);
      assert.equal(budgets.evidence.gzip_level, 9);
      const actual = row.id === 'F:L802' ? Buffer.byteLength(data.html)
        : gzipSync(Buffer.from(data.html), { level: 9 }).length;
      assert.ok(sample.actual_bytes > 0 && sample.actual_bytes <= link.limit_bytes);
      assert.ok(actual > 0 && actual <= link.limit_bytes);
      if (row.id === 'F:L802') assert.equal(actual, sample.actual_bytes);
      testExecution(command.stdout, link.test);
      witness = { kind: 'raw-native-formatter-budget', completion: link.test, ...proof, actual, limit: link.limit_bytes };
    } else {
      assert.ok(['direct_renderer_test', 'direct_size_assertion'].includes(link.kind));
      assert.ok(suite.http_tests.includes(link.test));
      testExecution(command.stdout, link.test);
      if (link.kind === 'direct_size_assertion') {
        const chromium = browser.get('contract')[0].data;
        const asset = chromium.budgets.css_js_uncompressed_bytes;
        assert.equal(asset.limit, row.expectation.value);
        assert.equal(asset.pass, true);
        assert.ok(asset.observed > 0 && asset.observed <= asset.limit);
      }
      witness = { kind: 'native-test-completion', completion: link.test, helper: link.helper ?? null };
    }
    claims.push({
      id: row.id, function: row.source.function, sourcePath: row.source.path,
      sourceAssertionSha256: row.source.assertion_sha256, expectation: row.expectation,
      relation: link.relation, disposition: selectProof(row), witness,
    });
  }

  const grouped = new Map();
  for (const claim of claims) {
    const key = `${claim.sourcePath}::${claim.function}`;
    if (!grouped.has(key)) grouped.set(key, []);
    grouped.get(key).push(claim);
  }
  const sourceCases = manifest.functions.map(original => {
    const name = `${original.source_path}::${original.function}`;
    const rows = grouped.get(name);
    assert.equal(rows?.length, original.source_assertion_count);
    const deferred = rows.filter(row => !['exact-behavior', 'reviewed-native-counterpart'].includes(row.disposition));
    return {
      name, sourceFunctionSha256: original.source_function_sha256,
      assertions: rows.map(row => row.id),
      status: deferred.length ? 'partial' : 'covered-for-scoped-behavior',
      open: deferred.map(row => row.id),
    };
  });
  assert.equal(grouped.size, sourceCases.length);
  const controls = [
    ['missing mapping', draft => { draft.rows.pop(); }],
    ['substituted source row', draft => { draft.rows[0].id = draft.rows[1].id; }],
    ['historical acceptance forgery', draft => { draft.rows[0].original_assertion_accepted = true; }],
  ].map(([name, mutate]) => {
    const draft = structuredClone(crosswalk);
    mutate(draft);
    assert.throws(() => validateLedger(manifest, draft), { name: 'AssertionError' });
    return name;
  });
  assert.throws(() => inside(run, join(run, '..', 'T03.json')), { name: 'AssertionError' });
  controls.push('receipt outside the consumed T03 run');
  const sample = http.evidence.retained_formatter_assertions[0].receipt;
  await assert.rejects(rawReceipt(run, { ...sample, sha256: '0'.repeat(64) }), { name: 'AssertionError' });
  controls.push('forged raw wire digest');
  assert.throws(() => verifyMediaCard({ ...media.data, target: '/search?q=partial&categories=general' }, mediaRows),
    { name: 'AssertionError' });
  controls.push('unrelated media request');
  const alt = 'alt="Vulnerability result"';
  const splitMedia = media.data.body.replace(alt, 'alt="Other result"')
    + `<article data-result-card><img ${alt}></article>`;
  assert.throws(() => verifyMediaCard({ ...media.data, body: splitMedia }, mediaRows), { name: 'AssertionError' });
  controls.push('media metadata on a different card');

  return { t03: { sha256: digest(receiptBytes), sourceSha }, claims, sourceCases,
    excluded: manifest.excluded_source_functions, controls };
}


export function bindThemeBehavior(portal, theme) {
  const reasons = new Map([
    ['F:L536', 'An unset or unavailable stored preference leaves the configured default visible.'],
    ['F:L537', 'A storage exception leaves the theme control operable and changes its live presentation.'],
  ]);
  const publicFixture = theme.matrix.filter(item => item.fixture === 't03_fixture');
  assert.deepEqual(publicFixture.map(item => item.theme), ['dark', 'darker']);
  for (const [id, reason] of reasons) {
    const claim = one(portal.claims, row => row.id === id, id);
    assert.equal(claim.disposition, 'observed-implementation-literal');
    claim.disposition = 'redundancy-proven-by-theme-case';
    claim.behavioralWitness = {
      reason,
      fixture: 't03_fixture',
      themes: publicFixture.map(item => item.theme),
      phases: id === 'F:L536' ? ['initial', 'blocked-initial'] : ['blocked-initial', 'blocked-toggle'],
    };
  }
  for (const sourceCase of portal.sourceCases) {
    sourceCase.open = sourceCase.open.filter(id => !reasons.has(id));
    if (!sourceCase.open.length) sourceCase.status = 'covered-for-scoped-behavior';
  }
}
