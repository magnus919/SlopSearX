import assert from 'node:assert/strict';
import { spawn } from 'node:child_process';
import { once } from 'node:events';
import { createReadStream, createWriteStream } from 'node:fs';
import { mkdir, readFile, writeFile } from 'node:fs/promises';
import { createHash } from 'node:crypto';
import { createServer, Socket } from 'node:net';
import { join } from 'node:path';
import { createInterface } from 'node:readline';
import { setTimeout as delay } from 'node:timers/promises';

// These functions execute inside the browser. Keep the viewport geometry
// with the PNG so a successful navigation alone cannot qualify a screenshot.
function elementVisibility(element) {
  const style = getComputedStyle(element);
  const targetOpacity = Number(style.opacity);
  let effectiveOpacity = targetOpacity;
  for (let ancestor = element.parentElement; ancestor; ancestor = ancestor.parentElement) {
    effectiveOpacity *= Number(getComputedStyle(ancestor).opacity);
  }
  return {
    visible: style.visibility === 'visible' && effectiveOpacity > 0,
    target_opacity: targetOpacity,
    effective_opacity: effectiveOpacity,
  };
}

function screenshotFrame({ targets, focus }) {
  const viewport = { width: document.documentElement.clientWidth, height: innerHeight };
  const scroll = { x: scrollX, y: scrollY };
  const active = document.activeElement;
  const observations = targets.map(selector => {
    const element = document.querySelector(selector);
    if (!element) return { selector, visible: false };
    const { left, top, right, bottom, width, height } = element.getBoundingClientRect();
    const inViewport = width > 0 && height > 0 && left >= 0 && top >= 0
      && right <= viewport.width && bottom <= viewport.height;
    const points = inViewport
      ? [.25, .5, .75].map(part => {
        const x = left + width * part;
        const y = top + height / 2;
        return { x, y, clear: element.contains(document.elementFromPoint(x, y)) };
      })
      : [];
    const visibility = elementVisibility(element);
    return {
      selector,
      bounds: { left, top, right, bottom, width, height },
      ...visibility,
      visible: inViewport && visibility.visible && points.every(point => point.clear),
      points,
      text: element.innerText.trim(),
      semantics: ['role', 'aria-label', 'aria-current', 'aria-invalid', 'aria-describedby']
        .map(name => [name, element.getAttribute(name)]),
    };
  });
  return {
    viewport, scroll, targets: observations,
    active: { tag: active?.localName, id: active?.id, name: active?.getAttribute('name') },
    focus_preserved: !focus || active?.matches(focus) === true,
  };
}

function withTransparentAncestor(ancestor, sample) {
  const previousStyle = ancestor.getAttribute('style');
  try {
    ancestor.style.setProperty('opacity', '0', 'important');
    return sample();
  } finally {
    if (previousStyle === null) ancestor.removeAttribute('style');
    else ancestor.setAttribute('style', previousStyle);
  }
}

function waitForResultEntry(done) {
  const card = document.querySelector('#result-1');
  const animation = card?.getAnimations().find(animation => animation.animationName === 'rise');
  if (!animation) return done(Boolean(card));

  let timer;
  const timeout = new Promise(resolve => { timer = setTimeout(() => resolve(false), 2500); });
  Promise.race([animation.finished.then(() => true, () => false), timeout]).then(settled => {
    clearTimeout(timer);
    done(settled);
  });
}

function stableScreenshotFrame(before, after) {
  if (!before || !after.focus_preserved || !after.targets.every(target => target.visible)) return false;
  const close = (a, b) => Math.abs(a - b) <= .5;
  return before.viewport.width === after.viewport.width && before.viewport.height === after.viewport.height
    && close(before.scroll.x, after.scroll.x) && close(before.scroll.y, after.scroll.y)
    && before.targets.every((target, i) => target.selector === after.targets[i].selector
      && target.text === after.targets[i].text
      && JSON.stringify(target.semantics) === JSON.stringify(after.targets[i].semantics)
      && Object.keys(target.bounds).every(edge => close(target.bounds[edge], after.targets[i].bounds[edge])));
}

function waitForScreenshotFrame(spec, done) {
  const deadlineMs = 2500;
  const anchor = document.querySelector(spec.anchor);
  if (!anchor) {
    done({ stable: false, error: 'missing screenshot target ' + spec.anchor, frames: [] });
    return;
  }
  let frameId;
  let samples = [];
  let framesObserved = 0;
  let last;
  const center = () => {
    const box = anchor.getBoundingClientRect();
    window.scrollTo({ left: 0, top: scrollY + box.top + (box.height - innerHeight) / 2, behavior: 'instant' });
  };
  const finish = stable => {
    clearTimeout(timer);
    cancelAnimationFrame(frameId);
    done({ stable, deadline_ms: deadlineMs, frames_observed: framesObserved, frames: samples, last });
  };
  const timer = setTimeout(() => finish(false), deadlineMs);
  const observe = () => {
    last = screenshotFrame(spec);
    framesObserved += 1;
    if (last.focus_preserved && last.targets.every(target => target.visible)) {
      // Compare to the first sample too, so slow drift cannot qualify.
      if (!stableScreenshotFrame(samples[0], last)) samples = [];
      samples.push(last);
      if (samples.length === 3) return finish(true);
    } else {
      samples = [];
      center();
    }
    frameId = requestAnimationFrame(observe);
  };
  center();
  frameId = requestAnimationFrame(observe);
}

const [fixturePath, evidence] = process.argv.slice(2);
assert(fixturePath && evidence, 'usage: node safari.mjs FIXTURE EVIDENCE_DIR');
await mkdir(evidence, { recursive: true });
const receipt = {
  revision: process.env.GITHUB_SHA,
  driver: '/usr/bin/safaridriver',
  client_sha256: createHash('sha256').update(await readFile(new URL(import.meta.url))).digest('hex'),
  cases: [],
  screenshots: {},
};

function start(command, args, name) {
  const child = spawn(command, args);
  const exited = once(child, 'exit');
  child.stderr.pipe(createWriteStream(join(evidence, name + '.stderr')));
  return { child, exited };
}

async function retire({ child, exited }, graceful) {
  const hardStop = setTimeout(() => child.kill('SIGKILL'), 8000);
  try {
    if (child.exitCode === null && child.signalCode === null) {
      if (graceful) child.stdin.end('STOP\n');
      else child.kill('SIGTERM');
    }
    return await exited;
  } finally {
    clearTimeout(hardStop);
  }
}

async function loopbackPort() {
  const socket = createServer().listen(0, '127.0.0.1');
  await once(socket, 'listening');
  const { port } = socket.address();
  await new Promise((resolve, reject) => socket.close(error => error ? reject(error) : resolve()));
  return port;
}

async function stopped(port) {
  const socket = new Socket();
  try {
    await new Promise((resolve, reject) => {
      socket.once('connect', () => reject(new Error('loopback port still open: ' + port)));
      socket.once('error', error => error.code === 'ECONNREFUSED' ? resolve() : reject(error));
      socket.setTimeout(1000, () => reject(new Error('loopback close check timed out')));
      socket.connect(port, '127.0.0.1');
    });
  } finally {
    socket.destroy();
  }
}

async function command(origin, path, method = 'GET', body) {
  const response = await fetch(origin + path, {
    method,
    headers: { 'content-type': 'application/json' },
    body: body === undefined ? undefined : JSON.stringify(body),
    signal: AbortSignal.timeout(20_000),
  });
  const result = await response.json();
  assert(response.ok, method + ' ' + path + ': ' + JSON.stringify(result.value));
  return result.value;
}

const adapterCallsPath = join(evidence, 'adapter-calls.jsonl');
const fixture = start(fixturePath, [adapterCallsPath, 'dark', 'contract'], 'fixture');
let fixtureUrl;
let driver;
let driverPort;
let session;
try {
  const lines = createInterface({ input: fixture.child.stdout });
  let readyLine;
  try {
    [readyLine] = await once(lines, 'line', { signal: AbortSignal.timeout(15_000) });
  } finally {
    lines.close();
    fixture.child.stdout.resume();
  }
  const ready = JSON.parse(readyLine);
  assert.match(ready.address, /^127\.0\.0\.1:[1-9][0-9]{0,4}$/);
  assert.equal(ready.mode, 'offline-t03-fixture');
  assert.equal(ready.renderer, 'PublicPortal');
  assert.equal(ready.scenario, 'contract');
  fixtureUrl = new URL('http://' + ready.address);
  receipt.fixture = ready;
  const binary = createHash('sha256');
  for await (const chunk of createReadStream(fixturePath)) binary.update(chunk);
  receipt.fixture_sha256 = binary.digest('hex');

  driverPort = await loopbackPort();
  const driverUrl = 'http://127.0.0.1:' + driverPort;
  driver = start('/usr/bin/safaridriver', ['--port', String(driverPort)], 'safaridriver');
  driver.child.stdout.resume();
  let available = false;
  for (let attempt = 0; attempt < 30 && !available; attempt += 1) {
    try {
      available = (await command(driverUrl, '/status')).ready;
    } catch (error) {
      if (error.cause?.code !== 'ECONNREFUSED') throw error;
    }
    if (!available) await delay(200);
  }
  assert(available, 'native Safari driver did not become ready');
  const opened = await command(driverUrl, '/session', 'POST', {
    capabilities: { alwaysMatch: { browserName: 'safari' } },
  });
  session = '/session/' + opened.sessionId;
  const browser = opened.capabilities;
  assert.equal(browser.browserName.toLowerCase(), 'safari');
  receipt.browser = { name: browser.browserName, version: browser.browserVersion };
  const call = (path, method, body) => command(driverUrl, session + path, method, body);
  const navigate = path => call('/url', 'POST', { url: new URL(path, fixtureUrl).href });
  const execute = script => call('/execute/sync', 'POST', { script, args: [] });
  const element = selector => call('/element', 'POST', {
    using: 'css selector', value: selector,
  }).then(value => value['element-6066-11e4-a52e-4f735466cecf']);
  const observe = (fn, ...args) => call('/execute/sync', 'POST', {
    script: 'return (' + fn.toString() + ')(...arguments);', args,
  });
  const press = value => call('/actions', 'POST', {
    actions: [{ type: 'key', id: 't03-keyboard', actions: [
      { type: 'keyDown', value }, { type: 'keyUp', value },
    ] }],
  });
  const visibilityDeclarations = [elementVisibility, withTransparentAncestor].map(fn => fn.toString()).join('\n');
  const observeRendered = (fn, args = [], ancestor = null) => call('/execute/sync', 'POST', {
    script: visibilityDeclarations + `
      const [args, ancestor] = arguments;
      const sample = () => (${fn.toString()})(...args);
      return ancestor ? withTransparentAncestor(document.querySelector(ancestor), sample) : sample();
    `,
    args: [args, ancestor],
  });
  const frameDeclaration = visibilityDeclarations + '\n' + screenshotFrame.toString() + '\n';
  const settleResult = async () => {
    const settled = await call('/execute/async', 'POST', {
      script: '(' + waitForResultEntry.toString() + ')(arguments[arguments.length - 1]);', args: [],
    });
    assert(settled, 'Safari result did not finish its entry animation');
  };
  const screenshot = async (name, framing) => {
    let frame;
    if (framing) {
      frame = await call('/execute/async', 'POST', {
        script: frameDeclaration + 'const stableScreenshotFrame = (' + stableScreenshotFrame.toString()
          + '); (' + waitForScreenshotFrame.toString() + ')(...arguments);',
        args: [framing],
      });
      (receipt.screenshot_framing ??= {})[name] = { ...framing, ...frame };
      assert(frame.stable && frame.frames.length === 3, 'Safari screenshot did not settle: ' + name);
    }
    const png = Buffer.from(await call('/screenshot'), 'base64');
    assert(png.length > 24 && png.subarray(0, 8).equals(Buffer.from('89504e470d0a1a0a', 'hex')));
    assert.equal(png.subarray(12, 16).toString('ascii'), 'IHDR');
    const filename = name + '.png';
    const dimensions = { width: png.readUInt32BE(16), height: png.readUInt32BE(20) };
    assert(dimensions.width > 0 && dimensions.height > 0, 'empty Safari screenshot');
    await writeFile(join(evidence, filename), png, { flag: 'wx' });
    receipt.screenshots[name] = {
      filename, bytes: png.length, dimensions, sha256: createHash('sha256').update(png).digest('hex'),
    };
    if (frame) {
      const after = await call('/execute/sync', 'POST', {
        script: frameDeclaration + 'return screenshotFrame(arguments[0]);',
        args: [framing],
      });
      receipt.screenshot_framing[name].after_capture = after;
      assert(stableScreenshotFrame(frame.frames.at(-1), after), 'Safari screenshot frame moved: ' + name);
    }
  };
  const paginationFraming = {
    anchor: 'nav.pagination',
    targets: [
      'nav.pagination a[aria-label="Previous result page"]',
      'nav.pagination [aria-current="page"]',
      'nav.pagination a[aria-label="Try next result page"]',
    ],
  };

  async function resultsPage(query, page) {
    let observation;
    for (let attempt = 0; attempt < 30; attempt += 1) {
      observation = await execute(`
        return {
          href: location.href,
          title: document.querySelector('#results-title')?.textContent.trim(),
          page: document.querySelector('[aria-current="page"]')?.textContent.trim(),
        };
      `);
      const url = new URL(observation.href);
      if (url.origin === fixtureUrl.origin && url.pathname === '/search'
          && url.searchParams.get('q') === query && observation.title === query
          && observation.page?.split(' ')[1] === String(page)) return url;
      await delay(200);
    }
    assert.fail('Safari did not render the expected results page: ' + JSON.stringify(observation));
  }

  await navigate('/');
  const query = await element('#portal-query');
  assert.equal(await execute('return document.activeElement.id'), 'portal-query');
  await call('/element/' + query + '/value', 'POST', { text: 'keyboard\uE007' });
  await resultsPage('keyboard', 1);
  await screenshot('keyboard-search');
  receipt.cases.push('keyboard-search');

  // Safari can display today's date in an untouched native control.
  const unboundedQuery = 'safari-untouched-dates';
  await navigate('/search?q=' + unboundedQuery + '&engines=openalex&pageno=2');
  await resultsPage(unboundedQuery, 2);
  if (!await execute("return document.querySelector('.scope-panel').open")) {
    const disclosure = await element('.scope-panel summary');
    await call('/element/' + disclosure + '/click', 'POST', {});
  }
  const dateControls = await execute(`
    const form = document.querySelector('.scope-apply').form;
    const data = new FormData(form);
    return ['date_from', 'date_to'].map(name => {
      const { type, value, defaultValue } = form.elements.namedItem(name);
      return { name, type, value, defaultValue, submitted: data.getAll(name) };
    });
  `);
  receipt.untouched_dates = { controls: dateControls };
  assert.deepEqual(dateControls, ['date_from', 'date_to'].map(name => ({
    name, type: 'date', value: '', defaultValue: '', submitted: [''],
  })));
  await screenshot('untouched-date-controls');

  const applyFilters = await element('.scope-apply');
  await call('/element/' + applyFilters + '/click', 'POST', {});
  const unboundedResults = await resultsPage(unboundedQuery, 1);
  assert.equal(unboundedResults.searchParams.get('engines'), 'openalex');
  const bounds = ['date_from', 'date_to'].map(name => unboundedResults.searchParams.get(name));
  receipt.untouched_dates.navigation_bounds = bounds;
  assert(bounds.every(value => value === null || value === ''), 'Safari submitted an untouched date');
  const unboundedCalls = (await readFile(adapterCallsPath, 'utf8')).trim().split('\n')
    .map(line => JSON.parse(line))
    .filter(request => request.query === unboundedQuery)
    .map(({ engine, page, date_from, date_to }) => ({ engine, page, date_from, date_to }));
  assert.deepEqual(unboundedCalls, [2, 1].map(page => ({
    engine: 'openalex', page, date_from: null, date_to: null,
  })));
  receipt.cases.push('untouched-date-controls');

  await navigate('/search?q=valkey&categories=general');
  await resultsPage('valkey', 1);
  const next = await element('a[aria-label="Try next result page"]');
  await call('/element/' + next + '/click', 'POST', {});
  const pageTwo = await resultsPage('valkey', 2);
  assert.equal(pageTwo.searchParams.get('categories'), 'general');
  assert.equal(pageTwo.searchParams.get('pageno'), '2');
  await screenshot('pagination-page-two', paginationFraming);
  await call('/back', 'POST', {});
  assert.equal((await resultsPage('valkey', 1)).searchParams.get('pageno'), null);
  await call('/forward', 'POST', {});
  assert.equal((await resultsPage('valkey', 2)).searchParams.get('pageno'), '2');
  receipt.cases.push('pagination-history');

  // WebDriver sizes the outer window. Qualify only the content size Safari reports.
  async function sizeViewport(width, height) {
    const sample = { requested: { width, height }, attempts: [] };
    for (let attempt = 0; attempt < 3; attempt += 1) {
      const window = await call('/window/rect');
      const content = await execute(`
        return {
          width: innerWidth, height: innerHeight,
          clientWidth: document.documentElement.clientWidth,
          scrollWidth: Math.max(document.documentElement.scrollWidth, document.body.scrollWidth),
          availableWidth: screen.availWidth, availableHeight: screen.availHeight,
          devicePixelRatio,
          visualViewportScale: visualViewport?.scale ?? null,
        };
      `);
      sample.attempts.push({ window, content });
      if (content.width === width && content.height === height) break;
      if (attempt === 2) break;
      await call('/window/rect', 'POST', {
        width: window.width + width - content.width,
        height: window.height + height - content.height,
      });
      await delay(200);
    }
    return sample;
  }

  receipt.viewports = [];
  for (const [width, height] of [[1440, 900], [390, 844], [320, 640]]) {
    if (width === 320) {
      await navigate('/search?q=long&categories=general');
      await resultsPage('long', 1);
    }
    receipt.viewports.push(await sizeViewport(width, height));
    await screenshot('viewport-' + width + 'x' + height);
  }
  for (const viewport of receipt.viewports) {
    checkViewport(viewport);
    receipt.cases.push('viewport-' + viewport.requested.width + 'x' + viewport.requested.height);
  }

  function checkViewport({ requested, attempts }) {
    const { content } = attempts.at(-1);
    const size = requested.width + 'x' + requested.height;
    assert.equal(content.width + 'x' + content.height, size, 'Safari content viewport ' + size);
    assert(content.scrollWidth <= content.clientWidth, 'Safari horizontal overflow at ' + size);
    return content;
  }

  // Measure the compact layout at half of the desktop CSS viewport. Safari's
  // page-zoom setting is outside this measurement.
  await sizeViewport(1280, 900);
  await navigate('/search?q=desktop-reflow&categories=general');
  await resultsPage('desktop-reflow', 1);
  receipt.reflow = {
    method: 'desktop-and-half-css-viewport',
    desktop: await sizeViewport(1280, 900),
    compact: [],
  };
  const desktop = checkViewport(receipt.reflow.desktop);
  receipt.reflow.desktop.search_panel_position = await observe(
    () => getComputedStyle(document.querySelector('.search-panel')).position,
  );
  assert.equal(receipt.reflow.desktop.search_panel_position, 'sticky');
  await screenshot('reflow-reference-1280x900');

  const focusedControl = () => observeRendered(() => {
    const control = document.activeElement;
    return {
      tag: control.localName, id: control.id, name: control.getAttribute('name'),
      ...elementVisibility(control),
      focusVisible: control.matches(':focus-visible'),
      outline: getComputedStyle(control).outlineStyle,
    };
  });
  const focusSequence = ['categories', 'time_range', 'safesearch'];
  receipt.focus_order = [];
  // Start at the query. Every transition under test is a real Safari Tab;
  // Safari settings may include buttons and disclosures among those fields.
  await execute("document.querySelector('#portal-query').focus()");
  const firstFocus = await focusedControl();
  receipt.focus_order.push(firstFocus);
  assert.equal(firstFocus.id, 'portal-query');
  assert(firstFocus.visible, 'Safari focused query is rendered');
  const visitedFields = [];
  for (let step = 0; step < 8 && visitedFields.length < focusSequence.length; step += 1) {
    await press('\uE004');
    const active = await focusedControl();
    receipt.focus_order.push(active);
    if (active.tag === 'select') {
      assert.equal(active.name, focusSequence[visitedFields.length], 'Safari filter focus order');
      assert(active.visible && active.focusVisible && active.outline !== 'none', 'Safari keyboard focus style');
      visitedFields.push(active.name);
    }
  }
  assert.deepEqual(visitedFields, focusSequence);
  await screenshot('keyboard-filter-order');
  receipt.cases.push('keyboard-filter-order');

  function compactTarget(target) {
    const node = document.querySelector(target);
    if (!node) return null;
    node.scrollIntoView({ block: 'center', inline: 'nearest', behavior: 'auto' });
    const box = node.getBoundingClientRect();
    const bounds = {
      top: box.top, bottom: box.bottom, left: box.left, right: box.right,
      width: box.width, height: box.height,
    };
    const points = [...node.getClientRects()].filter(rect => rect.width > 0 && rect.height > 0)
      .flatMap(rect => [.25, .5, .75].map(portion => {
        const x = rect.left + rect.width * portion;
        const y = rect.top + rect.height / 2;
        return { x, y, clear: node.contains(document.elementFromPoint(x, y)) };
      }));
    return {
      bounds, ...elementVisibility(node), points,
      text: node.textContent.trim(), width: document.documentElement.clientWidth,
      height: innerHeight,
    };
  }

  for (const [width, height] of [[640, 450], [320, 640]]) {
    const layout = { viewport: await sizeViewport(width, height) };
    receipt.reflow.compact.push(layout);
    const compact = checkViewport(layout.viewport);
    if (width === 640) {
      assert.equal(compact.width * 2, desktop.width);
      assert.equal(compact.height * 2, desktop.height);
    }

    const search = 'compact-' + width;
    const edited = 'edited-' + width;
    await navigate('/search?q=' + search + '&categories=general');
    await resultsPage(search, 1);
    layout.search_panel_position = await observe(
      () => getComputedStyle(document.querySelector('.search-panel')).position,
    );
    assert.equal(layout.search_panel_position, 'static');
    await screenshot('reflow-' + width + '-initial');

    const input = await element('#portal-query');
    await call('/element/' + input + '/clear', 'POST', {});
    await call('/element/' + input + '/value', 'POST', { text: edited + '\uE007' });
    await resultsPage(edited, 1);
    layout.edited_viewport = await sizeViewport(width, height);
    checkViewport(layout.edited_viewport);
    await settleResult();

    // Sample rendered boxes, including actual hit-testing, so a sticky form
    // obscuring a card or pager cannot pass based only on scrollWidth.
    layout.targets = {};
    for (const [name, selector] of [
      ['query', '#portal-query'],
      ['source', '#result-1 .result-source-line'],
      ['engine', '#result-1 .result-meta .result-pill'],
      ['result', '#result-1 .result-link'],
      ['next', 'a[aria-label="Try next result page"]'],
    ]) {
      const box = await observeRendered(compactTarget, [selector]);
      layout.targets[name] = box;
      assert(box?.visible && box.bounds.width > 0 && box.bounds.height > 0, name + ' is visible at ' + width);
      assert(box.bounds.left >= 0 && box.bounds.right <= box.width, name + ' fits the compact width');
      assert(box.bounds.top >= 0 && box.bounds.bottom <= box.height, name + ' fits the visible height');
      assert(box.points.length > 0 && box.points.every(point => point.clear), name + ' is unobscured at ' + width);
      if (width === 320 && name === 'result') {
        const hidden = await observeRendered(compactTarget, [selector], '.results-list');
        layout.transparent_result_control = hidden;
        assert(hidden.target_opacity > 0 && hidden.points.length > 0 && hidden.points.every(point => point.clear));
        assert.equal(hidden.effective_opacity, 0);
        assert.equal(hidden.visible, false, 'a transparent ancestor must fail compact target visibility');
      }
    }
    assert.equal(layout.targets.source.text, 'example.org', 'result site attribution');
    assert.equal(layout.targets.engine.text, 'alpha', 'result engine attribution');
    layout.live_results = await observe(() => document.querySelector('.results-list').getAttribute('aria-live'));
    assert.equal(layout.live_results, 'polite');

    // Start the shortcut at a non-editable control. Capture the trusted link
    // activation while suppressing the external navigation in the fixture.
    layout.link = await observe(() => {
      document.querySelector('a.brand').focus();
      const link = document.querySelector('#result-1 .result-link');
      link.addEventListener('click', event => {
        event.preventDefault();
        window.t03SafariActivation = { href: link.href, trusted: event.isTrusted };
      }, { once: true });
      return { href: link.href, target: link.target, rel: link.rel };
    });
    assert.equal(new URL(layout.link.href).protocol, 'https:');
    assert.equal(layout.link.target, '_blank');
    assert(layout.link.rel.split(/\s+/).includes('noopener'));
    await press('j');
    layout.result_focused = await observe(() => document.activeElement === document.querySelector('#result-1 .result-link'));
    assert(layout.result_focused, 'j must focus the result link');
    layout.result_focus_style = await focusedControl();
    assert(layout.result_focus_style.focusVisible && layout.result_focus_style.outline !== 'none',
      'result link must retain a keyboard focus indicator');
    await execute("document.activeElement.scrollIntoView({block:'center', behavior:'auto'})");
    await press('\uE007');
    layout.activation = await observe(() => window.t03SafariActivation ?? null);
    assert.deepEqual(layout.activation, { href: layout.link.href, trusted: true });
    await screenshot('reflow-' + width + '-focused-result');

    const compactNext = await element('a[aria-label="Try next result page"]');
    await call('/element/' + compactNext + '/click', 'POST', {});
    const nextUrl = await resultsPage(edited, 2);
    assert.equal(nextUrl.searchParams.get('categories'), 'general');
    layout.next_page = { page: nextUrl.searchParams.get('pageno'), query: nextUrl.searchParams.get('q') };
    await screenshot('reflow-' + width + '-pagination', paginationFraming);
    receipt.cases.push('compact-reflow-' + width);
  }

  await navigate('/search?q=safari-repair&safesearch=2&categories=general');
  const errorSemantics = () => {
    const alert = document.querySelector('#portal-error');
    const field = document.querySelector('select[name="safesearch"]');
    return {
      role: alert?.getAttribute('role'),
      live: alert?.getAttribute('aria-live'),
      atomic: alert?.getAttribute('aria-atomic'),
      text: alert?.innerText,
      visible: alert?.getClientRects().length > 0 && elementVisibility(alert).visible,
      hidden_ancestor: !!alert?.closest('[aria-hidden="true"], [inert], [aria-live="off"]'),
      field_invalid: field?.getAttribute('aria-invalid'),
      field_descriptions: field?.getAttribute('aria-describedby')?.split(/\s+/),
      repair_focused: document.activeElement === field,
      repair_disclosed: field?.closest('details').open,
    };
  };
  receipt.error_semantics = await observeRendered(errorSemantics);
  const announced = receipt.error_semantics;
  assert.equal(announced.role, 'alert');
  assert([null, 'assertive'].includes(announced.live));
  assert([null, 'true'].includes(announced.atomic));
  assert.match(announced.text, /Field: safesearch/);
  assert(announced.visible && !announced.hidden_ancestor);
  assert.equal(announced.field_invalid, 'true');
  assert.deepEqual(announced.field_descriptions, ['portal-error', 'strict-safesearch-note']);
  assert(announced.repair_focused && announced.repair_disclosed);
  receipt.transparent_alert_control = await observeRendered(errorSemantics, [], '.results-shell:has(> #portal-error)');
  assert.equal(receipt.transparent_alert_control.text, announced.text);
  assert.equal(receipt.transparent_alert_control.visible, false, 'a transparent ancestor must hide the alert');
  const loggedCalls = (await readFile(adapterCallsPath, 'utf8')).trim().split('\n').map(line => JSON.parse(line));
  assert(!loggedCalls.some(request => request.query === 'safari-repair'));
  const repair = 'select[name="safesearch"]';
  const repairLabel = 'label.scope-field:has(> ' + repair + ')';
  await screenshot('invalid-safesearch-recovery', {
    anchor: repairLabel, targets: [repairLabel, repair], focus: repair,
  });
  receipt.transparent_ancestor_control = await observeRendered(
    screenshotFrame, [{ targets: [repair], focus: repair }], 'details:has(' + repair + ')',
  );
  const transparent = receipt.transparent_ancestor_control;
  const [transparentTarget] = transparent.targets;
  assert(transparent.focus_preserved && transparentTarget.target_opacity > 0);
  assert.equal(transparentTarget.points.length, 3);
  assert(transparentTarget.points.every(point => point.clear));
  assert.equal(transparentTarget.effective_opacity, 0);
  assert.equal(transparentTarget.visible, false, 'Safari accepted a target with a transparent ancestor');
  await screenshot('invalid-safesearch-alert', {
    anchor: '#portal-error', targets: ['#portal-error', '#portal-error p'], focus: repair,
  });
  const [recovery, alert] = ['invalid-safesearch-recovery', 'invalid-safesearch-alert'];
  const recoveryY = receipt.screenshot_framing[recovery].after_capture.scroll.y;
  const alertY = receipt.screenshot_framing[alert].after_capture.scroll.y;
  if (Math.abs(recoveryY - alertY) > .5) {
    assert.notEqual(receipt.screenshots[recovery].sha256, receipt.screenshots[alert].sha256,
      'distinct Safari scroll positions produced the same error screenshot');
  }
  receipt.cases.push('invalid-filter-announcement');

  // Frame the full snippet in the desktop viewport before taking its screenshot.
  const snippetViewport = await sizeViewport(1440, 900);
  const { content: snippetContent } = snippetViewport.attempts.at(-1);
  assert.equal(snippetContent.width + 'x' + snippetContent.height, '1440x900');
  await navigate('/search?q=malicious&categories=general');
  await resultsPage('malicious', 1);
  await settleResult();
  const escapedResult = () => {
    const card = document.querySelector('article[data-result-card]');
    const content = card?.querySelector('.result-content');
    const highlight = content?.querySelector('strong');
    const bounds = content?.getBoundingClientRect();
    return {
      visible: bounds?.height > 0 && bounds.top >= 0 && bounds.bottom <= innerHeight
        && elementVisibility(content).visible,
      text: content?.innerText,
      highlight: highlight?.innerText,
      unexpectedElements: content?.querySelectorAll('img,svg,em').length,
      title: card?.querySelector('h2')?.innerText,
      unsafeLinks: card?.querySelectorAll('.result-link, .result-action').length,
    };
  };
  receipt.escaped_result = await observeRendered(escapedResult);
  assert.deepEqual(receipt.escaped_result, {
    visible: true,
    text: 'safe match <svg onload=alert(1)> <em onclick=alert(1)>unsafe</em>',
    highlight: 'safe match',
    unexpectedElements: 0,
    title: '<img src=x onerror=alert(1)> & source',
    unsafeLinks: 0,
  });
  receipt.transparent_snippet_control = await observeRendered(escapedResult, [], '.results-list');
  assert.deepEqual(receipt.transparent_snippet_control, { ...receipt.escaped_result, visible: false });
  await screenshot('escaped-result-snippet');
  receipt.cases.push('escaped-result-snippet');
  assert.deepEqual(receipt.cases, [
    'keyboard-search', 'untouched-date-controls', 'pagination-history',
    'viewport-1440x900', 'viewport-390x844', 'viewport-320x640',
    'keyboard-filter-order', 'compact-reflow-640', 'compact-reflow-320',
    'invalid-filter-announcement', 'escaped-result-snippet',
  ]);
} catch (error) {
  receipt.error = error.message;
  throw error;
} finally {
  try {
    if (session) {
      await command('http://127.0.0.1:' + driverPort, session, 'DELETE');
      receipt.session_closed = true;
    }
  } finally {
    try {
      if (driver) {
        await retire(driver, false);
        await stopped(driverPort);
        receipt.driver_port_closed = true;
      }
    } finally {
      try {
        const [code, signal] = await retire(fixture, true);
        receipt.fixture_exit = { code, signal };
        assert.equal(code, 0, 'fixture did not stop gracefully');
        if (fixtureUrl) {
          await stopped(Number(fixtureUrl.port));
          receipt.fixture_port_closed = true;
        }
      } finally {
        await writeFile(join(evidence, 'safari.json'), JSON.stringify(receipt, null, 2) + '\n');
      }
    }
  }
}
