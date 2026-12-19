import assert from 'node:assert/strict';
import { spawn } from 'node:child_process';
import { readFile, lstat, readlink } from 'node:fs/promises';
import { createConnection } from 'node:net';
import { networkInterfaces } from 'node:os';
import { join } from 'node:path';
import { createInterface } from 'node:readline';

const defaults = ['dark', 'darker'];
const viewport = { width: 390, height: 844 };
const toggle = {
  dark: { name: 'Use darker mode', label: 'Darker mode', pressed: 'false', background: 'rgb(25, 26, 24)' },
  darker: { name: 'Use dark mode', label: 'Dark mode', pressed: 'true', background: 'rgb(11, 12, 11)' },
};
const other = theme => theme === 'dark' ? 'darker' : 'dark';
const storageKey = 'slopsearx-theme';
const fixtures = [
  { name: 't02_fixture', mode: 'offline-t02-fixture', args: ['stdin', 'contract'] },
  { name: 't03_fixture', mode: 'offline-t03-fixture', args: ['contract'], renderer: 'PublicPortal' },
];

async function timeout(work, ms, label) {
  let timer;
  try {
    return await Promise.race([
      work,
      new Promise((_, reject) => { timer = setTimeout(() => reject(new Error(label)), ms); }),
    ]);
  } finally {
    clearTimeout(timer);
  }
}

function denied(host, family) {
  return new Promise((resolve, reject) => {
    const socket = createConnection({ host, family, port: 9 });
    socket.once('connect', () => {
      socket.destroy();
      reject(new Error(`Unexpected IPv${family} egress`));
    });
    socket.once('error', ({ code }) => {
      if (['ENETUNREACH', 'EHOSTUNREACH', 'EACCES', 'EPERM'].includes(code)) {
        resolve({ host, family, code });
      } else {
        reject(new Error(`IPv${family} egress denial is unproven: ${code}`));
      }
    });
    socket.setTimeout(2000, () => socket.destroy(new Error(`IPv${family} denial probe timed out`)));
  });
}

export async function networkBoundary(hostNetns, expectedUid) {
  assert.equal(process.platform, 'linux');
  assert.ok(Number.isSafeInteger(expectedUid) && expectedUid > 0);
  assert.equal(process.getuid(), expectedUid);
  assert.equal(process.geteuid(), expectedUid);
  const status = await readFile('/proc/self/status', 'utf8');
  for (const name of ['CapInh', 'CapPrm', 'CapEff', 'CapBnd', 'CapAmb']) {
    assert.match(status, new RegExp(`^${name}:\\s+0+$`, 'm'));
  }
  assert.match(status, /^NoNewPrivs:\s+1$/m);
  const netns = await readlink('/proc/self/ns/net');
  assert.match(hostNetns, /^net:\[\d+\]$/);
  assert.match(netns, /^net:\[\d+\]$/);
  assert.notEqual(netns, hostNetns);
  const devices = (await readFile('/proc/self/net/dev', 'utf8')).trim().split('\n').slice(2)
    .map(row => row.split(':')[0].trim());
  assert.deepEqual(devices, ['lo']);
  const interfaces = networkInterfaces();
  assert.deepEqual(Object.keys(interfaces), ['lo']);
  assert.ok(interfaces.lo.every(row => row.internal));
  assert.ok(interfaces.lo.some(row => row.address === '127.0.0.1'));
  assert.ok(interfaces.lo.some(row => row.address === '::1'));
  const egress = await Promise.all([denied('192.0.2.1', 4), denied('2001:db8::1', 6)]);
  return { netns, hostNetns, uid: expectedUid, interfaces: ['lo'], egress };
}

async function chromiumContext(browser, origin, storage, use) {
  const context = await browser.newContext({ viewport, serviceWorkers: 'block' });
  const foreign = [];
  try {
    await context.route('**/*', route => {
      if (new URL(route.request().url()).origin === origin) return route.continue();
      foreign.push(new URL(route.request().url()).origin);
      return route.abort();
    });
    if (storage === 'blocked') {
      await context.addInitScript(() => {
        Object.defineProperty(window, 'localStorage', {
          configurable: true, get() { throw new Error('blocked'); },
        });
      });
    } else if (storage !== null) {
      await context.addInitScript(({ key, value }) => localStorage.setItem(key, value), {
        key: storageKey, value: storage,
      });
    }
    const page = await context.newPage();
    page.setDefaultTimeout(5000);
    const errors = [];
    page.on('pageerror', error => errors.push(error.message));
    const response = await page.goto(origin + '/', { waitUntil: 'load' });
    const wire = [navigation(response, origin)];
    const rows = await use(page, wire);
    assert.deepEqual(foreign, []);
    assert.deepEqual(errors, []);
    return { storage, wire, rows };
  } finally {
    await context.close();
  }
}

function navigation(response, origin) {
  assert.ok(response, 'native landing response is missing');
  assert.equal(response.url(), origin + '/');
  assert.equal(response.status(), 200);
  const contentType = response.headers()['content-type'];
  assert.match(contentType, /^text\/html(?:;|$)/);
  return { url: response.url(), status: response.status(), contentType };
}

async function observe(page, phase, expected) {
  const name = toggle[expected].name;
  const button = page.getByRole('button', { name, exact: true });
  const visible = await button.isVisible();
  assert.ok(visible, `Visible theme button missing at ${phase}`);
  return {
    phase,
    ...await page.locator('html').evaluate(html => ({
      defaultTheme: html.getAttribute('data-default-theme'),
      theme: html.getAttribute('data-theme'),
      viewport: { width: window.innerWidth, height: window.innerHeight },
      background: getComputedStyle(document.body).backgroundColor,
    })),
    visible,
    name: await button.getAttribute('aria-label'),
    label: await button.innerText(),
    pressed: await button.getAttribute('aria-pressed'),
    stored: await page.evaluate(key => {
      try { return window.localStorage.getItem(key); } catch { return 'blocked'; }
    }, storageKey),
  };
}

function expectedContexts(theme) {
  const next = other(theme);
  return [
    { storage: null, visits: 2, rows: [
      ['initial', theme, null], ['toggle', next, next], ['reload', next, next],
    ] },
    { storage: next, visits: 1, rows: [['override', next, next]] },
    { storage: 'light', visits: 1, rows: [['invalid', theme, 'light']] },
    { storage: 'blocked', visits: 1, rows: [
      ['blocked-initial', theme, 'blocked'], ['blocked-toggle', next, 'blocked'],
    ] },
  ];
}

export function validateTheme(proof) {
  assert.deepEqual(proof.matrix.map(one => [one.fixture, one.theme]),
    fixtures.flatMap(({ name }) => defaults.map(theme => [name, theme])));
  for (const result of proof.matrix) {
    const { fixture, theme, origin, startup, contexts, terminal } = result;
    const spec = fixtures.find(item => item.name === fixture);
    const expected = expectedContexts(theme);
    assert.equal(startup.mode, spec.mode);
    assert.equal(startup.renderer, spec.renderer);
    assert.match(origin, /^http:\/\/127\.0\.0\.1:[1-9]\d{0,4}$/);
    assert.equal(startup.address, origin.slice('http://'.length));
    assert.deepEqual(terminal, { code: 0, signal: null, dispatchedBytes: 0 });
    assert.equal(contexts.length, expected.length);
    for (const [index, context] of contexts.entries()) {
      const expectedContext = expected[index];
      assert.equal(context.storage, expectedContext.storage);
      assert.equal(context.wire.length, expectedContext.visits);
      for (const wire of context.wire) {
        assert.equal(wire.url, origin + '/');
        assert.equal(wire.status, 200);
        assert.match(wire.contentType, /^text\/html(?:;|$)/);
      }
      assert.deepEqual(context.rows, expectedContext.rows.map(([phase, mode, stored]) => ({
        phase, defaultTheme: theme, theme: mode, viewport, visible: true, ...toggle[mode], stored,
      })), `${fixture} ${theme}: invalid theme or storage observation`);
    }
  }
}

export async function fixtureProcess(spec, binary, theme, root, use) {
  const calls = join(root, `${spec.name}-${theme}.calls`);
  const child = spawn(binary, [calls, theme, ...spec.args], {
    stdio: ['pipe', 'pipe', 'pipe'], env: {},
  });
  const exited = new Promise(resolve => {
    child.once('error', error => resolve({ error: error.code }));
    child.once('close', (code, signal) => resolve({ code, signal }));
  });
  child.stdin.on('error', () => {});
  child.stderr.resume();
  const lines = createInterface({ input: child.stdout });
  let joined;
  try {
    const startupLine = await timeout(Promise.race([
      new Promise(resolve => lines.once('line', resolve)),
      exited.then(outcome => { throw new Error(`Fixture exited before readiness: ${JSON.stringify(outcome)}`); }),
    ]), 5000, 'Fixture readiness timed out');
    const startup = JSON.parse(startupLine);
    assert.match(startup.address, /^127\.0\.0\.1:[1-9]\d{0,4}$/);
    assert.equal(startup.mode, spec.mode);
    if (spec.renderer) assert.equal(startup.renderer, spec.renderer);
    const origin = `http://${startup.address}`;
    const result = await use(origin, startup);
    child.stdin.end('STOP\n');
    joined = await timeout(exited, 5000, 'Fixture did not join after STOP');
    const stat = await lstat(calls);
    assert.ok(stat.isFile());
    return { origin, startup, result, calls, terminal: { ...joined, dispatchedBytes: stat.size } };
  } finally {
    lines.close();
    if (!joined) {
      child.stdin.destroy();
      child.kill('SIGKILL');
      await timeout(exited, 5000, 'Fixture did not join after termination');
    }
  }
}

async function fixtureCase(browser, spec, binary, theme, root) {
  const { origin, startup, result: contexts, terminal } = await fixtureProcess(
    spec, binary, theme, root, async origin => {
      const next = other(theme);
      const activate = async (page, mode) => page.getByRole('button', { name: toggle[mode].name, exact: true }).click();
      const contexts = [];
      contexts.push(await chromiumContext(browser, origin, null, async (page, wire) => {
        const initial = await observe(page, 'initial', theme);
        await activate(page, theme);
        const toggled = await observe(page, 'toggle', next);
        wire.push(navigation(await page.reload({ waitUntil: 'load' }), origin));
        return [initial, toggled, await observe(page, 'reload', next)];
      }));
      contexts.push(await chromiumContext(browser, origin, next, async page => [await observe(page, 'override', next)]));
      contexts.push(await chromiumContext(browser, origin, 'light', async page => [await observe(page, 'invalid', theme)]));
      contexts.push(await chromiumContext(browser, origin, 'blocked', async page => {
        const initial = await observe(page, 'blocked-initial', theme);
        await activate(page, theme);
        return [initial, await observe(page, 'blocked-toggle', next)];
      }));
      return contexts;
    });
  return { fixture: spec.name, theme, origin, startup, contexts, terminal };
}

export async function executeTheme(browserModules, binaries, runRoot) {
  const { chromium } = browserModules;
  const browser = await chromium.launch({ timeout: 20000 });
  try {
    const matrix = [];
    for (const [index, spec] of fixtures.entries()) {
      for (const theme of defaults) {
        matrix.push(await fixtureCase(browser, spec, binaries[index], theme, runRoot));
      }
    }
    const proof = { chromium: browser.version(), matrix };
    validateTheme(proof);
    return proof;
  } finally {
    await browser.close();
  }
}

export function themeControls(proof) {
  const controls = [
    ['missing fresh context', mutant => mutant.matrix[0].contexts.pop()],
    ['wrong default branch', mutant => { mutant.matrix[0].contexts[0].rows[0].defaultTheme = 'darker'; }],
    ['forged background', mutant => { mutant.matrix[1].contexts[1].rows[0].background = 'rgb(0, 0, 0)'; }],
    ['missing persisted value', mutant => { mutant.matrix[2].contexts[0].rows[2].stored = null; }],
    ['incorrect ARIA state', mutant => { mutant.matrix[3].contexts[3].rows[1].pressed = 'true'; }],
    ['nonzero dispatch', mutant => { mutant.matrix[2].terminal.dispatchedBytes = 1; }],
  ];
  return controls.map(([name, mutate]) => {
    const mutant = structuredClone(proof);
    mutate(mutant);
    assert.throws(() => validateTheme(mutant), { name: 'AssertionError' });
    return name;
  });
}
