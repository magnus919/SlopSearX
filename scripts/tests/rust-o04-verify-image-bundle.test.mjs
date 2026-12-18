// Exercise the promotion preflight without Docker or network access.
import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import { appendFileSync, mkdirSync, mkdtempSync, readFileSync, rmSync, symlinkSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { dirname, join } from 'node:path';
import { test } from 'node:test';
import { fileURLToPath } from 'node:url';
import { verifyBundle } from '../rust-o04-verify-image-bundle.mjs';

const revision = 'a'.repeat(40);
const version = '2.7.1';
const reference = 'ssx-worker:' + revision;
const validator = fileURLToPath(new URL('../rust-o04-verify-image-bundle.mjs', import.meta.url));
const encode = (value) => Buffer.from(JSON.stringify(value));
const fingerprint = (raw) => createHash('sha256').update(raw).digest('hex');

function fixture(context) {
  const directory = mkdtempSync(join(tmpdir(), 'o04-image-bundle-'));
  context.after(() => rmSync(directory, { recursive: true, force: true }));
  const tree = join(directory, 'members');
  mkdirSync(tree);
  const archive = join(directory, 'image.tar.gz');

  function writeBundle({
    mode = 'native', reported = version, tag = reference, label = version, legacy = false,
    duplicate = false, duplicateSourceKey = false, alternateIndex = false, symlinkManifest = false,
  } = {}) {
    rmSync(tree, { recursive: true, force: true });
    mkdirSync(tree);
    const config = encode({
      os: 'linux', architecture: 'amd64',
      config: { Labels: {
        'org.opencontainers.image.version': label,
        'org.opencontainers.image.revision': revision,
      } },
    });
    const imageHex = fingerprint(config);
    const image = 'sha256:' + imageHex;
    const configName = legacy ? imageHex + '.json' : 'blobs/sha256/' + imageHex;
    const compatibility = encode([{ RepoTags: [tag], Config: configName, Layers: ['layer.tar'] }]);
    const members = [[configName, config], ['manifest.json', compatibility], ['layer.tar', Buffer.from('synthetic layer')]];
    if (!legacy) {
      const selected = alternateIndex ? 'sha256:' + '0'.repeat(64) : image;
      const manifest = encode({ schemaVersion: 2, config: { digest: selected } });
      const manifestDigest = fingerprint(manifest);
      members.push(
        ['blobs/sha256/' + manifestDigest, manifest],
        ['index.json', encode({ schemaVersion: 2, manifests: [{ digest: 'sha256:' + manifestDigest }] })],
      );
    }
    for (const [name, contents] of members) {
      const file = join(tree, name);
      mkdirSync(dirname(file), { recursive: true });
      writeFileSync(file, contents);
    }
    if (symlinkManifest) {
      rmSync(join(tree, 'manifest.json'));
      symlinkSync(configName, join(tree, 'manifest.json'));
    }
    const names = members.map(([name]) => name);
    if (duplicate) names.push('manifest.json');
    execFileSync('tar', ['-czf', archive, '-C', tree, '--', ...names]);

    const sourceData = { source_sha: revision, architecture: 'amd64', image_id: image };
    const source = duplicateSourceKey
      ? Buffer.from('{"source_sha":"' + revision + '",' + JSON.stringify(sourceData).slice(1))
      : encode(sourceData);
    writeFileSync(join(directory, 'source.json'), source);
    const archiveHash = fingerprint(readFileSync(archive));
    writeFileSync(join(directory, 'bundle.json'), encode({
      source_sha: revision, reference, image_id: image,
      platform: 'linux/amd64', version, archive_sha256: archiveHash, source_receipt_sha256: fingerprint(source),
      qualification: { mode, version_output: mode === 'native' ? 'ssx-worker ' + reported : '' },
    }));
    return [image, 'sha256:' + archiveHash];
  }

  return {
    directory, writeBundle,
    verify: (mode = 'native') => verifyBundle(directory, 'worker', 'amd64', revision, version, mode),
  };
}

test('both single-image formats require exact identity', async (context) => {
  const bundle = fixture(context);
  for (const legacy of [true, false]) {
    const expected = bundle.writeBundle({ legacy });
    assert.deepEqual(await bundle.verify(), expected);
    const cli = execFileSync(process.execPath, [validator, bundle.directory, 'worker', 'amd64', revision, version, 'native']);
    assert.equal(cli.toString(), expected.join(' ') + '\n');
  }
});

test('fixture receipts cannot qualify native binaries', async (context) => {
  const bundle = fixture(context);
  const expected = bundle.writeBundle({ mode: 'fixture' });
  assert.deepEqual(await bundle.verify('fixture'), expected);
  await assert.rejects(bundle.verify(), /binary qualification differs/);
});

test('a mismatched binary version is rejected', async (context) => {
  const bundle = fixture(context);
  bundle.writeBundle({ reported: '2.7.0' });
  await assert.rejects(bundle.verify(), /binary qualification differs/);
});

test('serialized image substitutions are rejected even with fresh digests', async (context) => {
  const bundle = fixture(context);
  for (const [change, reason] of [
    [{ tag: 'ssx-worker:incorrect' }, /qualified reference/],
    [{ label: '2.7.0' }, /release labels differ/],
    [{ duplicate: true }, /archive inventory/],
    [{ alternateIndex: true }, /different image config/],
    [{ symlinkManifest: true }, /archive inventory|invalid image archive metadata member/],
    [{ duplicateSourceKey: true }, /duplicate JSON key/],
  ]) {
    bundle.writeBundle(change);
    await assert.rejects(bundle.verify(), reason);
  }
});

test('changed raw archive and receipt hashes are rejected', async (context) => {
  const bundle = fixture(context);
  for (const [artifact, reason] of [
    ['source.json', /source receipt identity differs/],
    ['image.tar.gz', /image archive digest differs/],
  ]) {
    bundle.writeBundle();
    appendFileSync(join(bundle.directory, artifact), '\n');
    await assert.rejects(bundle.verify(), reason);
  }
});
