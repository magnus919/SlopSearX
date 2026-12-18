// Prepares an unpublished, version-only source fixture for the archive lifecycle.
import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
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
const versions = new Map(before.filter(({ inherits }) => inherits).map(({ name, version }) => [name, version]));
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
assert.deepEqual([...selected].sort(), [...versions.keys()].sort(), 'all inherited workspace lock rows');
writeFileSync(manifestPath, replacement);
writeFileSync(lockPath, fixtureLock);

const expected = before.map((pkg) => pkg.inherits ? { ...pkg, version: fixtureVersion } : pkg);
assert.deepEqual(workspaceVersions(), expected);
console.log(JSON.stringify({ release_version: releaseVersion, fixture_version: fixtureVersion, packages: [...selected].sort() }));
