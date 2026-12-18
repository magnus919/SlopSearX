// Prepares an unpublished, version-only source fixture for the archive lifecycle.
import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import { readFileSync, writeFileSync } from 'node:fs';
import { isAbsolute, join } from 'node:path';

const [source, releaseVersion] = process.argv.slice(2);
const fixtureVersion = '0.0.0-o04-archive-fixture.1';
assert.equal(process.argv.length, 4);
assert.ok(isAbsolute(source));
assert.match(releaseVersion, /^\d+\.\d+\.\d+(?:[+-][0-9A-Za-z.-]+)?$/);
assert.ok(releaseVersion.split(/[+-]/)[0] !== '0.0.0', 'fixture must precede the canonical release');

function workspaceVersions() {
  const { packages, workspace_members: members } = JSON.parse(execFileSync(
    'cargo', ['metadata', '--locked', '--offline', '--no-deps', '--format-version', '1'],
    { cwd: source, encoding: 'utf8' },
  ));
  return packages.filter(({ id }) => members.includes(id)).map(({ name, version, manifest_path }) => {
    const [section] = readFileSync(manifest_path, 'utf8').match(/^\[package\]\n(?:(?!\[)[^\n]*\n)*/m) ?? [];
    assert.ok(section, 'workspace package manifest must have a package section');
    return { name, version, inherits: /^version\.workspace = true$/m.test(section) };
  }).sort((left, right) => left.name.localeCompare(right.name));
}

const before = workspaceVersions();
const budgetName = 'ssx-owned-budget';
const budgetPath = 'crates/ssx-owned-budget/Cargo.toml';
const budget = before.find(({ name }) => name === budgetName);
assert.ok(budget?.inherits && budget.version === releaseVersion, 'original owned-budget version');
const libxml = readFileSync(join(source, 'vendor/libxml/Cargo.toml'), 'utf8');
const libxmlBudget = [
  '[dependencies.ssx-owned-budget]',
  'path = "../../crates/ssx-owned-budget"',
  'version = "=' + budget.version + '"',
  '',
].join('\n');
assert.ok(libxml.includes(libxmlBudget), 'keep the pinned vendored dependency on its original version');
const budgetManifest = readFileSync(join(source, budgetPath), 'utf8');
const inheritedBudgetVersion = /^version\.workspace = true$/m;
assert.match(budgetManifest, inheritedBudgetVersion);
const fixedBudgetManifest = budgetManifest.replace(inheritedBudgetVersion, 'version = "' + budget.version + '"');

const versions = new Map(before.filter(({ inherits, name }) => inherits && name !== budgetName)
  .map(({ name, version }) => [name, version]));
assert.ok(versions.size > 0 && [...versions.values()].every((version) => version === releaseVersion));
for (const name of ['ssx-cli', 'ssx-server', 'ssx-worker', 'ssx-mcp', 'ssx-gateway', 'ssx-healthcheck', 'ssx-infra', 'ssx-http']) {
  assert.ok(versions.has(name), name + ' must inherit the release version');
}

const manifestPath = join(source, 'Cargo.toml');
const manifest = readFileSync(manifestPath, 'utf8');
const section = /^(\[workspace\.package\]\n(?:(?!\[)[^\n]*\n)*?version = )"([^"]+)"$/m;
assert.equal(manifest.match(section)?.[2], releaseVersion);
const replacement = manifest.replace(section, (_, prefix) => prefix + '"' + fixtureVersion + '"');

const lockPath = join(source, 'Cargo.lock');
const lock = readFileSync(lockPath, 'utf8');
const selected = new Set();
const separator = '\n[[package]]\n';
const fixtureLock = lock.split(separator).map((entry) => {
  const row = entry.match(/^name = "([^"]+)"\nversion = "([^"]+)"/);
  if (!row) return entry;
  const [header, name, version] = row;
  if (!versions.has(name) || /^source = /m.test(entry)) return entry;
  assert.equal(version, releaseVersion, name + ' lock version');
  assert.ok(!selected.has(name), 'duplicate workspace lock row for ' + name);
  selected.add(name);
  return 'name = "' + name + '"\nversion = "' + fixtureVersion + '"' + entry.slice(header.length);
}).join(separator);
assert.deepEqual([...selected].sort(), [...versions.keys()].sort(), 'all versioned workspace lock rows');
const budgetRows = lock.split(separator).filter((row) => row.startsWith('name = "' + budgetName + '"\n'));
assert.equal(budgetRows.length, 1, 'one original owned-budget lock row');
const [budgetRow] = budgetRows;
assert.ok(budgetRow.startsWith('name = "' + budgetName + '"\nversion = "' + budget.version + '"\n'));
assert.ok(fixtureLock.split(separator).includes(budgetRow), 'owned-budget lock row must stay byte-identical');
writeFileSync(manifestPath, replacement);
writeFileSync(lockPath, fixtureLock);
writeFileSync(join(source, budgetPath), fixedBudgetManifest);

const expected = before.map((pkg) => {
  if (pkg.name === budgetName) return { ...pkg, inherits: false };
  return pkg.inherits ? { ...pkg, version: fixtureVersion } : pkg;
});
assert.deepEqual(workspaceVersions(), expected);
console.log(JSON.stringify({
  release_version: releaseVersion,
  fixture_version: fixtureVersion,
  packages: [...selected].sort(),
  retained_dependency: {
    name: budgetName, version: budget.version, manifest: budgetPath,
    lock_row_sha256: createHash('sha256').update(budgetRow).digest('hex'),
  },
}));
