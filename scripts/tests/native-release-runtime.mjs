// Exercises only the native executables in the already managed archive install.
import assert from 'node:assert/strict';
import { spawn } from 'node:child_process';
import { createHash } from 'node:crypto';
import { createReadStream } from 'node:fs';
import { mkdir, readFile, readlink, realpath, writeFile } from 'node:fs/promises';
import { createServer } from 'node:http';
import { createConnection } from 'node:net';
import { basename, isAbsolute, join } from 'node:path';
import { setTimeout as delay } from 'node:timers/promises';

const [installed, scratch, valkey, revision, target, version, archive] = process.argv.slice(2);
const bin = join(installed, 'bin');
const names = ['ssx', 'ssx-atom-parser', 'ssx-gateway', 'ssx-healthcheck', 'ssx-html-parser', 'ssx-mcp', 'ssx-server', 'ssx-worker'];
const children = new Set();
const listeners = new Set();
const loopback = '127.0.0.1';
const maxOutput = 256 * 1024;
const query = 'archivefixture';
const articleTitle = 'Managed archive article';
const htmlTitle = 'Managed archive HTML';
const atomTitle = 'Managed archive Atom';

function bounded(promise, name, ms = 7000) {
  let timer;
  return Promise.race([
    promise,
    new Promise((_, reject) => {
      timer = setTimeout(() => reject(new Error(name + ' deadline exceeded')), ms);
    }),
  ]).finally(() => clearTimeout(timer));
}

async function digest(path) {
  const hasher = createHash('sha256');
  for await (const chunk of createReadStream(path)) hasher.update(chunk);
  return hasher.digest('hex');
}

function socketError(host) {
  return new Promise((resolve) => {
    const socket = createConnection({ host, port: 9 });
    const end = (result) => {
      socket.destroy();
      resolve(result);
    };
    socket.once('error', (error) => end(error.code));
    socket.once('connect', () => end('connected'));
    socket.setTimeout(300, () => end('timed out'));
  });
}

async function verifyIsolation() {
  const uid = Number(process.env.SSX_ARCHIVE_RUNNER_UID);
  assert.ok(Number.isInteger(uid) && uid > 0 && process.getuid() === uid, 'unprivileged runner identity');
  const denied = new Set(['EACCES', 'EPERM']);
  if (process.platform === 'linux') {
    assert.notEqual(await readlink('/proc/self/ns/net'), process.env.SSX_ARCHIVE_HOST_NETNS);
    assert.ok(process.env.SSX_ARCHIVE_HOST_NETNS, 'host namespace identity');
    const interfaces = (await readFile('/proc/net/dev', 'utf8')).trimEnd().split('\n').slice(2);
    assert.deepEqual(interfaces.map((line) => line.split(':')[0].trim()), ['lo']);
    const routes = (await readFile('/proc/net/route', 'utf8')).trim().split('\n').slice(1);
    assert.ok(routes.every((line) => line.split(/\s+/)[0] === 'lo'), 'loopback routes only');
    const status = await readFile('/proc/self/status', 'utf8');
    for (const field of ['CapEff', 'CapPrm', 'CapAmb', 'CapBnd']) {
      assert.match(status, new RegExp('^' + field + ':\\s*0+$', 'm'));
    }
    assert.match(status, /^NoNewPrivs:\s*1$/m);
    denied.add('ENETUNREACH');
  } else {
    assert.equal(process.platform, 'darwin');
  }
  const [ipv4, ipv6] = await Promise.all([socketError('203.0.113.1'), socketError('2001:db8::1')]);
  assert.ok(denied.has(ipv4) && denied.has(ipv6), 'IPv4 and IPv6 external sockets must be denied by the OS');
  return { policy: process.platform === 'linux' ? 'private-linux-network-namespace' : 'macos-seatbelt', uid, ipv4, ipv6 };
}

function start(path, args, env, keepInput = false) {
  const child = spawn(path, args, { cwd: scratch, env, stdio: [keepInput ? 'pipe' : 'ignore', 'pipe', 'pipe'] });
  const process = { child, name: basename(path), stdout: '', stderr: '', completion: null, error: null };
  children.add(process);
  const capture = (stream) => (chunk) => {
    if (process[stream].length + chunk.length > maxOutput) {
      process.error = new Error(process.name + ' exceeded its output bound');
      child.kill('SIGKILL');
    } else {
      process[stream] += chunk.toString('utf8');
    }
  };
  child.stdout.on('data', capture('stdout'));
  child.stderr.on('data', capture('stderr'));
  child.once('error', (error) => { process.error = error; });
  process.done = new Promise((resolve) => {
    child.once('close', (code, signal) => {
      children.delete(process);
      process.completion = { code, signal };
      resolve(process.completion);
    });
  });
  return process;
}

async function finish(process, expectedCode = 0) {
  const actual = await bounded(process.done, process.name);
  if (process.error) throw process.error;
  assert.deepEqual(actual, { code: expectedCode, signal: null }, process.name + ' exit');
  return process.stdout;
}

async function stop(process) {
  assert.ok(process.child.kill('SIGTERM'), process.name + ' SIGTERM');
  await finish(process);
}

async function ready(process, predicate) {
  const deadline = Date.now() + 7000;
  while (Date.now() < deadline) {
    if (process.error) throw process.error;
    assert.equal(process.completion, null, process.name + ' exited before readiness');
    const line = process.stdout.split('\n').slice(0, -1).find(predicate);
    if (line) return line;
    await delay(25);
  }
  throw new Error(process.name + ' readiness deadline exceeded');
}

function localUrl(address) {
  assert.match(address, /^127\.0\.0\.1:\d+$/);
  return new URL('http://' + address);
}

async function listen(handler) {
  const server = createServer(handler);
  listeners.add(server);
  await bounded(new Promise((resolve, reject) => {
    server.once('error', reject);
    server.listen(0, loopback, resolve);
  }), 'loopback listener');
  return server;
}

async function freePort() {
  const server = await listen((_, response) => response.end());
  const port = server.address().port;
  await new Promise((resolve, reject) => server.close((error) => error ? reject(error) : resolve()));
  listeners.delete(server);
  return port;
}

async function request(base, path, options) {
  const url = new URL(path, base);
  assert.equal(url.hostname, loopback);
  return fetch(url, { ...options, redirect: 'error', signal: AbortSignal.timeout(4000) });
}

async function json(base, path) {
  const response = await request(base, path);
  assert.equal(response.status, 200, path + ' response');
  return response.json();
}

function upstream(seen) {
  return (request, response) => {
    const url = new URL(request.url, 'http://' + loopback);
    const action = url.searchParams.get('action');
    const key = url.pathname === '/wiki' ? 'wiki:' + action : url.pathname;
    const expectedQuery = {
      'wiki:opensearch': ['search', query],
      'wiki:query': ['titles', articleTitle],
      '/html': ['q', query],
      '/atom': ['search_query', 'all:' + query],
    }[key];
    const body = {
      'wiki:opensearch': [query, [articleTitle], [], []],
      'wiki:query': { query: { pages: { '1': { title: articleTitle, extract: 'Private archive fixture text' } } } },
      '/html': '<html><body><div class="g"><a href="https://fixture.invalid/html"><h3>' + htmlTitle + '</h3></a><span class="st">Private archive fixture text</span></div></body></html>',
      '/atom': '<feed xmlns="http://www.w3.org/2005/Atom"><entry><id>https://arxiv.org/abs/2301.00001</id><updated>2025-01-01T00:00:00Z</updated><published>2025-01-01T00:00:00Z</published><title>' + atomTitle + '</title><summary>Private archive fixture text</summary><author><name>Fixture Author</name></author></entry></feed>',
    }[key];
    if (request.method !== 'GET' || !expectedQuery || url.searchParams.get(expectedQuery[0]) !== expectedQuery[1]) {
      seen.push('unexpected');
      response.writeHead(404).end();
      return;
    }
    seen.push(key);
    const types = { '/html': 'text/html', '/atom': 'application/atom+xml' };
    response.writeHead(200, { 'content-type': types[key] || 'application/json' });
    response.end(typeof body === 'string' ? body : JSON.stringify(body));
  };
}

async function gatewayDenial(mcp, env) {
  let seen = 0;
  let denial = 0;
  const forwarding = await listen(async (incoming, reply) => {
    try {
      assert.equal(incoming.method, 'POST');
      assert.equal(incoming.url, '/mcp');
      assert.equal(incoming.headers.authorization, undefined);
      let body = '';
      for await (const chunk of incoming) {
        body += chunk;
        assert.ok(body.length < 32768);
      }
      assert.equal(JSON.parse(body).method, 'initialize');
      seen += 1;
      const response = await request(mcp, '/mcp', {
        method: 'POST',
        headers: { accept: 'application/json, text/event-stream', 'content-type': 'application/json' },
        body,
      });
      denial = response.status;
      reply.writeHead(denial, { 'content-type': 'application/json' }).end(await response.text());
    } catch {
      reply.writeHead(500).end();
    }
  });
  const remote = localUrl(loopback + ':' + forwarding.address().port);
  const gateway = start(join(bin, 'ssx-gateway'), ['--remote', new URL('/mcp', remote).href], env, true);
  assert.equal(await finish(gateway, 1), '');
  assert.match(gateway.stderr, /Could not connect to the remote MCP server/);
  assert.equal(seen, 1, 'gateway sent one initialize to the owned peer');
  assert.equal(denial, 401, 'actual MCP denied missing authorization');
}

async function smoke() {
  assert.equal(process.argv.length, 9);
  assert.ok([installed, scratch, valkey, archive].every(isAbsolute), 'explicit absolute archive inputs');
  assert.match(revision, /^[a-f0-9]{40}$/);
  assert.match(target, /^(x86_64-unknown-linux-gnu|aarch64-unknown-linux-gnu|aarch64-apple-darwin)$/);
  assert.equal(target.startsWith('x86_64') ? 'x64' : 'arm64', process.arch);
  assert.equal(target.endsWith('-darwin') ? 'darwin' : 'linux', process.platform);
  assert.equal(basename(archive), 'slopsearx-' + version + '-' + target + '.tar.gz');
  assert.equal(basename(installed), 'current');
  assert.equal(await readlink(installed), 'releases/' + version, 'managed current link');
  assert.equal(basename(await realpath(installed)), version, 'resolved archive version');
  const egress = await verifyIsolation();

  const home = join(scratch, 'home');
  await mkdir(home, { mode: 0o700 });
  const env = { PATH: bin, HOME: home, TMPDIR: scratch, XDG_CONFIG_HOME: home, LC_ALL: 'C' };
  const ownedValkeyPort = await freePort();
  const valkeyHash = await digest(valkey);
  const store = start(valkey, ['--bind', loopback, '--port', String(ownedValkeyPort), '--save', '', '--appendonly', 'no', '--dir', scratch], env);
  await ready(store, (line) => /Ready to accept connections/.test(line));
  const ownedUpstreamRequests = [];
  const fixture = await listen(upstream(ownedUpstreamRequests));
  const provider = localUrl(loopback + ':' + fixture.address().port);
  const routes = { wikipedia: '/wiki', google: '/html', arxiv: '/atom' };
  const config = join(scratch, 'fixture.yml');
  const settings = {
    enable_suggestions: false,
    engines: Object.fromEntries(Object.entries(routes).map(([name, path]) =>
      [name, { enabled: true, base_url: new URL(path, provider).href, max_results: 1 }])),
  };
  await writeFile(config, JSON.stringify(settings), { flag: 'wx', mode: 0o600 });
  const written = JSON.parse(await readFile(config, 'utf8'));
  assert.deepEqual(written, settings);
  assert.deepEqual(Object.keys(written.engines), Object.keys(routes));
  assert.ok(Object.values(written.engines).every((engine) => new URL(engine.base_url).origin === provider.origin));
  const settingsEnv = {
    ...env,
    SLOPSEARX_CONFIG: config,
    VALKEY_URL: 'redis://' + loopback + ':' + ownedValkeyPort + '/0',
    MCP_NATIVE_ENGINES: 'wikipedia',
    MCP_NATIVE_TENANTS: 'archive-fixture',
  };
  const serverArgs = ['--listen', loopback + ':8080', '--engine', 'wikipedia', '--engine', 'google', '--engine', 'arxiv'];
  const refused = start(join(bin, 'ssx-server'), serverArgs, { ...env, SLOPSEARX_CONFIG: config });
  assert.equal(await finish(refused, 1), '');
  assert.match(refused.stderr, /VALKEY_URL is required for native search/);
  assert.deepEqual(ownedUpstreamRequests, []);
  const httpServer = start(join(bin, 'ssx-server'), serverArgs, settingsEnv);
  const addressLine = await ready(httpServer, (line) => line.startsWith('{"address"'));
  const http = localUrl(JSON.parse(addressLine).address);
  assert.equal(http.port, '8080');
  assert.equal(await (await request(http, '/healthz')).text(), 'OK');
  assert.equal((await json(http, '/health')).valkey_connected, true);
  assert.equal((await json(http, '/openapi.json')).info.version, version);
  await finish(start(join(bin, 'ssx-healthcheck'), [], env));

  const cli = (args) => finish(start(join(bin, 'ssx'), args, { ...env, SSX_URL: http.href }));
  assert.equal(JSON.parse(await cli(['config', '--json'])).version, version, 'installed server version');
  for (const [engine, title] of [['wikipedia', articleTitle], ['google', htmlTitle], ['arxiv', atomTitle]]) {
    const response = JSON.parse(await cli(['search', '--json', '--engines', engine, query]));
    assert.deepEqual(response.results.map((result) => result.title), [title], engine + ' installed result');
  }
  const exactRequests = ['wiki:opensearch', 'wiki:query', '/html', '/atom'];
  assert.deepEqual(ownedUpstreamRequests, exactRequests, 'only the four owned fixture requests');

  const workerAddress = loopback + ':' + await freePort();
  const worker = start(join(bin, 'ssx-worker'), ['research', '--readiness-listen', workerAddress], {
    ...settingsEnv, MCP_GRANT_RESEARCH: '1',
  });
  await ready(worker, (line) => line.includes('"ready":true'));
  await finish(start(join(bin, 'ssx-worker'), ['check-readiness', workerAddress], env));

  const mcpPort = await freePort();
  const mcp = localUrl(loopback + ':' + mcpPort);
  const mcpServer = start(join(bin, 'ssx-mcp'), [], {
    ...settingsEnv,
    MCP_HOST: loopback,
    MCP_PORT: String(mcpPort),
    MCP_NATIVE_OAUTH_AUTHORITY: 'archive-fixture',
    MCP_OAUTH_ISSUER_URL: mcp.href,
  });
  const mcpLine = await ready(mcpServer, (line) => line.startsWith('{"address"'));
  assert.equal(JSON.parse(mcpLine).address, mcp.host);
  const unauthenticated = await request(mcp, '/mcp');
  assert.equal(unauthenticated.status, 401);
  await unauthenticated.arrayBuffer();
  await gatewayDenial(mcp, env);

  await stop(mcpServer);
  await stop(worker);
  await stop(httpServer);
  await stop(store);
  assert.deepEqual(ownedUpstreamRequests, exactRequests);
  const binaries = Object.fromEntries(await Promise.all(names.map(async (name) => [name, await digest(join(bin, name))])));
  const receipt = {
    source_revision: revision, target, version,
    archive: { name: basename(archive), sha256: await digest(archive) },
    binaries, valkey_sha256: valkeyHash, fixture_sha256: await digest(new URL(import.meta.url)),
    isolation: egress, owned_upstream_requests: ownedUpstreamRequests,
    server: { health: 'passed', readiness: 'passed', release_version: version, sigterm_exit: 0 },
    worker: { readiness: 'passed', sigterm_exit: 0 },
    mcp: { anonymous_status: 401, sigterm_exit: 0 },
    client: { wiki: 'passed', native_html: 'passed', native_atom: 'passed' },
    gateway: { initialize_requests: 1, unauthenticated_status: 401, exit: 1 },
    status: 'passed',
  };
  return receipt;
}

async function cleanup() {
  for (const listener of listeners) {
    listener.closeAllConnections();
    listener.close();
  }
  for (const process of children) {
    process.child.kill('SIGKILL');
  }
  await bounded(Promise.all([...children].map((process) => process.done)), 'archive cleanup', 4000);
}

const interrupted = () => {
  void cleanup().finally(() => process.exit(1));
};
process.once('SIGINT', interrupted);
process.once('SIGTERM', interrupted);
let receipt;
try {
  receipt = await smoke();
} finally {
  await cleanup();
  process.removeListener('SIGINT', interrupted);
  process.removeListener('SIGTERM', interrupted);
}
console.log(JSON.stringify(receipt, null, 2));
