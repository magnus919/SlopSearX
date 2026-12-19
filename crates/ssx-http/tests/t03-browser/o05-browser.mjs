import assert from 'node:assert/strict';
import { readdir, realpath, writeFile } from 'node:fs/promises';
import { isAbsolute, join, resolve } from 'node:path';
import { bindThemeBehavior, digest, file, git, sourceIdentity, verifyPublicPortal } from './o05-portal-evidence.mjs';
import { executeTheme, networkBoundary, themeControls } from './o05-theme.mjs';
import { executePortalClosure, verifyPortalClosure } from './o05-portal-closure.mjs';

const [, , head, runId, attempt, evidence, target, buildLog, hostNetns, uid] = process.argv;
const fixturePaths = ['t02_fixture', 't03_fixture'].map(name => `crates/ssx-http/examples/${name}.rs`);
const browserRoot = 'crates/ssx-http/tests/t03-browser';
const themeSource = 'tests/test_native_html_theme_browser.py';
const themeBlob = '3ae3c76b87e0f4ce5662ec72024965a8d2e80043';
const themeSha = '8f783396281adef6e14699f107b516d7257d54ee16c7170ff05e46cd9fac944b';
const sourcePaths = [
  '.github/workflows/ci.yml',
  'Cargo.lock',
  'crates/ssx-http/src/html.rs',
  'crates/ssx-http/src/portal.rs',
  'crates/ssx-http/src/portal/style.css',
  'crates/ssx-http/src/portal/behavior.js',
  ...fixturePaths,
  'crates/ssx-http/examples/support/o05_portal.rs',
  ...['run.mjs', 'package.json', 'package-lock.json', 'o05-browser.mjs',
    'o05-theme.mjs', 'o05-portal-evidence.mjs', 'o05-portal-closure.mjs'].map(name => `${browserRoot}/${name}`),
  'crates/xtask/src/t03.rs',
  'docs/rust-rewrite/t03/CORE_DELIVERY.md',
  'docs/rust-rewrite/t03/source-assertions-v1.json',
  'docs/rust-rewrite/t03/source-successor-crosswalk-v1.json',
  'tests/test_formatter.py',
  'tests/test_portal_browser.py',
  themeSource,
];

async function toolPaths() {
  const dirs = process.env.PATH?.split(':');
  assert.deepEqual(dirs, [join(process.env.HOME, 'bin')], 'Expected an isolated tool PATH');
  for (const dir of dirs) {
    assert.ok(isAbsolute(dir));
    const tools = await readdir(dir);
    assert.ok(!tools.some(name => /^(python|pypy)(?:$|[0-9.])/i.test(name)));
    assert.deepEqual(tools, ['node']);
  }
  return dirs;
}

async function binaries() {
  const messages = (await file(buildLog, 16 * 1024 ** 2)).toString('utf8').trim().split('\n').map(line => JSON.parse(line));
  const finished = messages.filter(row => row.reason === 'build-finished');
  assert.equal(finished.length, 1);
  assert.equal(finished[0].success, true);
  const rows = messages.filter(row => row.reason === 'compiler-artifact' &&
    row.target.name === 't02_fixture' && row.target.kind.includes('example'));
  assert.equal(rows.length, 1);
  assert.equal(rows[0].target.src_path, resolve(fixturePaths[0]));
  const paths = ['t02_fixture', 't03_fixture'].map(name => join(target, 'debug/examples', name));
  assert.equal(rows[0].executable, paths[0]);
  return Promise.all(paths.map(async path => ({ path, sha256: digest(await file(path, 256 * 1024 ** 2)) })));
}

assert.match(head, /^[a-f0-9]{40}$/);
assert.match(runId, /^[1-9]\d*$/);
assert.match(attempt, /^[1-9]\d*$/);
for (const path of [evidence, target, buildLog, process.env.HOME, process.env.TMPDIR, process.env.PLAYWRIGHT_BROWSERS_PATH]) {
  assert.ok(isAbsolute(path));
  assert.equal(await realpath(path), path);
}
const isolation = await networkBoundary(hostNetns, Number(uid));
const pythonFreePath = await toolPaths();
const sources = await sourceIdentity(sourcePaths, head);
const original = sources.find(item => item.path === themeSource);
assert.equal(original.gitBlob, themeBlob, 'The reviewed Python theme case changed');
assert.equal(original.sha256, themeSha);
assert.equal(git('status', '--porcelain=v1', '--untracked-files=no').toString(), '');
const before = await binaries();
const existing = await verifyPublicPortal(evidence, head, before[1].sha256, sources);
const installed = JSON.parse(await file(resolve(browserRoot, 'node_modules/playwright-core/package.json')));
const lock = JSON.parse(await file(resolve(browserRoot, 'package-lock.json')));
assert.equal(installed.name, 'playwright-core');
assert.equal(installed.version, lock.packages['node_modules/playwright-core'].version);
const modules = await import('playwright-core');
const theme = await executeTheme(modules, before.map(item => item.path), process.env.TMPDIR);
const controls = themeControls(theme);
bindThemeBehavior(existing, theme);
const closure = await executePortalClosure(modules, before[1].path, process.env.TMPDIR);
const diagnosticPath = 'O05-portal-diagnostic.json';
const diagnostic = Buffer.from(JSON.stringify({
  schema: 'O05_PUBLIC_PORTAL_DIAGNOSTIC_V1', status: 'unverified-diagnostic',
  source: { head }, github: { runId, attempt }, observations: closure,
}) + '\n');
assert.ok(diagnostic.byteLength <= 2 * 1024 ** 2);
await writeFile(join(evidence, diagnosticPath), diagnostic, { flag: 'wx' });
const { mapping: remaining, controls: closureControls } = verifyPortalClosure(
  closure, { rows: existing.claims }, before[1].sha256);
for (const claim of existing.claims) {
  const disposition = remaining.get(claim.id);
  if (!disposition) continue;
  assert.equal(claim.disposition, 'observed-counterpart-fixture-equivalence-open');
  claim.priorCandidateWitness = claim.witness;
  Object.assign(claim, disposition);
}
const open = existing.sourceCases.flatMap(sourceCase => sourceCase.open);
assert.equal(open.length, remaining.size);
assert(open.every(id => remaining.has(id)));
for (const sourceCase of existing.sourceCases.filter(sourceCase => sourceCase.open.length)) {
  const split = sourceCase.open.filter(id => remaining.get(id).disposition === 'reviewed-split-witness');
  sourceCase.status = split.length ? 'covered-with-reviewed-split' : 'covered-for-scoped-behavior';
  if (split.length) sourceCase.reviewedSplit = split;
  sourceCase.open = [];
}
existing.closure = { ...closure, controls: closureControls, diagnostic: {
  path: diagnosticPath, sha256: digest(diagnostic), bytes: diagnostic.byteLength,
} };
assert.deepEqual(await sourceIdentity(sourcePaths, head), sources);
assert.deepEqual(await binaries(), before);
assert.deepEqual(await toolPaths(), pythonFreePath);
assert.equal(git('status', '--porcelain=v1', '--untracked-files=no').toString(), '');
const proof = {
  plan: 'O05', scope: 'public portal browser successors', status: 'passed',
  source: { head, tree: git('rev-parse', 'HEAD^{tree}').toString().trim(), inputs: sources },
  github: { runId, attempt, job: 'native-t03-browser' },
  isolation, pythonFreePath, binaries: before,
  theme: { sourceCase: themeSource + '::test_native_theme_storage_accessibility_and_painted_background',
    sourceCaseStatus: 'covered', playwrightVersion: installed.version, ...theme, controls },
  publicPortal: existing,
  pending: ['Full O05 inventory outside this public portal scope', 'W10 workflow browser reconciliation', 'Required CI switch in O09'],
};
await writeFile(join(evidence, 'O05-browser.json'), JSON.stringify(proof, null, 2) + '\n', { flag: 'wx' });
console.log(`O05 exact native theme case: ${theme.matrix.length} fixtures, ${theme.matrix.reduce((count, item) =>
  count + item.contexts.flatMap(context => context.rows).length, 0)} browser observations. Public portal: ${existing.claims.length} audited assertions, ${existing.sourceCases.filter(row => row.open.length === 0).length} supported source cases.`);
