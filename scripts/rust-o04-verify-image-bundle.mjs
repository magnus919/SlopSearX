// Authenticate a component bundle before allowing Docker to load its archive.
import { spawnSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import { createReadStream } from 'node:fs';
import { join, resolve } from 'node:path';
import { pathToFileURL } from 'node:url';

const maxMetadataBytes = 1024 * 1024;
const maxArchiveMembers = 4096;
const imageDigest = /^sha256:[0-9a-f]{64}$/;
const text = new TextDecoder('utf-8', { fatal: true });

function require(condition, message) {
  if (!condition) throw new Error(message);
}

function readCommand(command, args, maxBuffer, failure, input) {
  const result = spawnSync(command, args, {
    env: { ...process.env, LC_ALL: 'C', TAR_OPTIONS: '' },
    input, maxBuffer, timeout: 30000,
  });
  require(result.status === 0 && !result.stderr.length, failure);
  return result.stdout;
}

function uniqueJson(raw) {
  const value = JSON.parse(text.decode(raw));
  // Compare the streamed path events before and after JSON object materialization.
  // A duplicate key disappears during materialization, including empty containers.
  const paths = (data) => text.decode(readCommand('jq', ['-c', '--stream', '[length, .[0]]'],
    4 * maxMetadataBytes, 'image bundle JSON paths could not be verified', data)).split('\n').sort();
  const original = paths(raw);
  const normalized = paths(JSON.stringify(value));
  require(original.length === normalized.length && original.every((path, i) => path === normalized[i]),
    'duplicate JSON key');
  return value;
}

function digest(raw) {
  return 'sha256:' + createHash('sha256').update(raw).digest('hex');
}

async function receipt(path) {
  const chunks = [];
  for await (const chunk of createReadStream(path, { start: 0, end: maxMetadataBytes })) chunks.push(chunk);
  const raw = Buffer.concat(chunks);
  require(raw.length <= maxMetadataBytes, 'bundle receipt is too large');
  return [uniqueJson(raw), digest(raw)];
}

function archiveIdentity(path, reference, image, arch, revision, version) {
  const inventoryError = 'ambiguous, unsafe, or oversized image archive inventory';
  function list(flags) {
    const listing = text.decode(readCommand('tar', [flags, path], maxMetadataBytes, inventoryError));
    require(listing.endsWith('\n'), inventoryError);
    return listing.slice(0, -1).split('\n');
  }
  const paths = list('-tzf');
  const types = list('-tvzf');
  require(paths.length === types.length && paths.length <= maxArchiveMembers, inventoryError);
  const members = new Map();
  for (const [index, name] of paths.entries()) {
    const normalized = name.replace(/\/$/, '');
    require(/^[A-Za-z0-9_.-]+(?:\/[A-Za-z0-9_.-]+)*\/?$/.test(name)
      && !normalized.split('/').some((part) => part === '.' || part === '..')
      && !members.has(normalized) && types[index].endsWith(' ' + name), inventoryError);
    members.set(normalized, types[index][0]);
  }

  function metadata(name, expected) {
    // Name came from the checked regular-member inventory. GNU/BSD tar writes
    // only the bounded member content to stdout; nothing is extracted to disk.
    require(members.get(name) === '-', 'invalid image archive metadata member');
    const raw = readCommand('tar', ['-xOzf', path, '--', name], maxMetadataBytes,
      'invalid image archive metadata member');
    require(raw.length > 0, 'invalid image archive metadata member');
    if (expected) require(digest(raw) === expected, 'image archive metadata digest differs');
    return uniqueJson(raw);
  }

  const images = metadata('manifest.json');
  const tags = images?.[0]?.RepoTags;
  require(Array.isArray(images) && images.length === 1
    && Array.isArray(tags) && tags.length === 1 && tags[0] === reference,
  'image archive must carry exactly the qualified reference');
  const configName = images[0].Config;
  const imageHex = image.slice(7);
  require(configName === imageHex + '.json' || configName === 'blobs/sha256/' + imageHex,
    'image archive selects an unexpected image config');
  const config = metadata(configName, image);
  const labels = config?.config?.Labels;
  require(config?.os === 'linux' && config?.architecture === arch
    && labels?.['org.opencontainers.image.revision'] === revision
    && labels?.['org.opencontainers.image.version'] === version, 'image archive config platform or release labels differ');
  // Docker can save both compatibility and OCI metadata. Both selectors must
  // lead to the same single image config.
  if (members.has('index.json')) {
    const index = metadata('index.json');
    const manifests = index?.manifests;
    require(index?.schemaVersion === 2 && Array.isArray(manifests) && manifests.length === 1,
      'image archive OCI index is ambiguous');
    const selected = manifests[0]?.digest;
    require(typeof selected === 'string' && imageDigest.test(selected), 'invalid OCI manifest digest');
    const manifest = metadata('blobs/sha256/' + selected.slice(7), selected);
    require(manifest?.schemaVersion === 2 && manifest?.config?.digest === image,
      'image archive OCI index selects a different image config');
  }
}

export async function verifyBundle(directory, service, arch, revision, version, mode) {
  require(mode === 'native' || mode === 'fixture', 'invalid image qualification mode');
  const name = 'ssx-' + service;
  const reference = name + ':' + revision;
  const [bundle] = await receipt(join(directory, 'bundle.json'));
  const [source, sourceDigest] = await receipt(join(directory, 'source.json'));
  const image = bundle?.image_id;
  require(typeof image === 'string' && imageDigest.test(image)
    && bundle.source_sha === revision && source?.source_sha === revision && bundle.reference === reference
    && source?.image_id === image && bundle.platform === 'linux/' + arch && source?.architecture === arch
    && 'sha256:' + bundle.source_receipt_sha256 === sourceDigest, 'bundle or source receipt identity differs');
  const output = mode === 'native' ? name + ' ' + version : '';
  const qualification = bundle.qualification;
  require(bundle.version === version && qualification && Object.keys(qualification).length === 2
    && qualification.mode === mode && qualification.version_output === output,
  'bundle release version or binary qualification differs');

  const archive = join(directory, 'image.tar.gz');
  const hash = createHash('sha256');
  for await (const chunk of createReadStream(archive)) hash.update(chunk);
  const archiveHash = 'sha256:' + hash.digest('hex');
  require('sha256:' + bundle.archive_sha256 === archiveHash, 'image archive digest differs');
  archiveIdentity(archive, reference, image, arch, revision, version);
  return [image, archiveHash];
}

if (process.argv[1] && pathToFileURL(resolve(process.argv[1])).href === import.meta.url) {
  try {
    require(process.argv.length === 8, 'expected directory, service, architecture, revision, version, and mode');
    console.log((await verifyBundle(...process.argv.slice(2))).join(' '));
  } catch (error) {
    console.error('Qualified image bundle rejected: ' + error.message);
    process.exitCode = 1;
  }
}
