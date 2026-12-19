import assert from 'node:assert/strict';
import { execFile } from 'node:child_process';
import { promisify } from 'node:util';
import { digest, file } from './o05-portal-evidence.mjs';
import { fixtureProcess } from './o05-theme.mjs';

const formatterSchema = 'O05_PUBLIC_PORTAL_RENDERER_V1';
const title = 'A <script>alert("x")</script>';
const example = 'https://example.com/result';
const adviserQuery = 'jev-specialist-routing';
const cases = [
  { id: 'o05-empty', target: '/search?q=climate&engines=duckduckgo%2Cwikipedia', dispatch: ['duckduckgo', 'wikipedia'] },
  { id: 'o05-filters',
    target: '/search?q=valkey&categories=packages&language=en&time_range=month&safesearch=1&pageno=2',
    dispatch: ['crates', 'npm'] },
  { id: 'o05-provenance', target: '/search?q=climate', dispatch: ['brave', 'wikipedia'] },
  { id: 'o05-browser-result', target: '/search?q=valkey&categories=general&language=en&pageno=2', dispatch: ['brave', 'wikipedia'] },
  { id: 'o05-jev-auto', target: '/search?q=' + adviserQuery, dispatch: ['pubmed', 'wikipedia'], advice: true },
  { id: 'o05-jev-category', target: '/search?q=' + adviserQuery + '&categories=general', dispatch: ['wikipedia'] },
  { id: 'o05-jev-engine', target: '/search?q=' + adviserQuery + '&engines=wikipedia', dispatch: ['wikipedia'] },
];

async function links(page) {
  const pages = page.getByRole('navigation', { name: 'Search pages', exact: true });
  const json = page.getByRole('link', { name: 'Open JSON view ↗', exact: true });
  return {
    previous: await pages.getByRole('link', { name: 'Previous result page', exact: true }).getAttribute('href'),
    next: await pages.getByRole('link', { name: 'Try next result page', exact: true }).getAttribute('href'),
    json: await json.getAttribute('href'),
    jsonVisible: await json.isVisible(),
  };
}

async function viewport(page) {
  return page.evaluate(() => ({
    width: window.innerWidth, height: window.innerHeight, scrollWidth: document.documentElement.scrollWidth,
  }));
}

async function resultObservations(page) {
  const article = page.getByRole('article');
  assert.equal(await article.count(), 1);
  const heading = article.getByRole('heading', { name: title, exact: true });
  const disclosure = article.locator('details.result-explanation');
  const summary = disclosure.getByText('Why this result appeared', { exact: true });
  const presence = disclosure.getByText('Cross-source presence', { exact: false });
  const eligible = disclosure.getByText('structurally eligible', { exact: true });
  const display = {
    heading: { text: await heading.innerText(), visible: await heading.isVisible() },
    consensus: await article.getByText('Matched 2 sources', { exact: true }).isVisible(),
    research: await article.getByText('Research', { exact: true }).isVisible(),
    wikipedia: await article.getByText('Wikipedia', { exact: true }).first().isVisible(),
    scriptCount: await page.locator('script').count(),
    resultHref: await article.locator('a.result-link').getAttribute('href'),
    searchSummary: await page.getByRole('complementary', { name: 'Search summary', exact: true }).isVisible(),
    scope: await page.getByRole('combobox', { name: 'Scope', exact: true }).isVisible(),
    apply: await page.getByRole('button', { name: 'Apply filters', exact: true }).isVisible(),
    links: await links(page),
    initial: await viewport(page),
    before: { open: await disclosure.getAttribute('open'), presence: await presence.isVisible(), eligible: await eligible.isVisible() },
  };
  await summary.click();
  display.after = { open: await disclosure.getAttribute('open'), presence: await presence.isVisible(), eligible: await eligible.isVisible() };
  await page.setViewportSize({ width: 390, height: 844 });
  display.narrow = await viewport(page);
  return display;
}

async function observations(page, id) {
  switch (id) {
    case 'o05-filters': {
      const time = page.getByRole('combobox', { name: 'Time range', exact: true });
      return {
        time: { name: await time.getAttribute('name'), value: await time.inputValue(),
          selected: await time.locator('option:checked').innerText() },
        scope: await page.getByRole('combobox', { name: 'Scope', exact: true }).inputValue(),
        links: await links(page),
      };
    }
    case 'o05-provenance': {
      const rail = page.getByRole('complementary', { name: 'Search summary', exact: true });
      const json = rail.getByRole('link', { name: 'Open JSON view ↗', exact: true });
      const pages = page.getByRole('navigation', { name: 'Search pages', exact: true });
      const current = pages.locator('[aria-current="page"]');
      return { json: await json.getAttribute('href'), jsonVisible: await json.isVisible(),
        sourceStatus: await rail.getByText('Source status', { exact: true }).isVisible(),
        page: { sourceText: await current.textContent(), visible: await current.isVisible() },
        next: await pages.getByRole('link', { name: 'Try next result page', exact: true }).getAttribute('href') };
    }
    case 'o05-browser-result':
      return resultObservations(page);
    case 'o05-jev-auto':
    case 'o05-jev-category':
    case 'o05-jev-engine': {
      const specialist = page.getByText(/^Specialists added by Jev:/);
      const count = await specialist.count();
      return { count, text: count === 1 ? await specialist.innerText() : null,
        visible: count === 1 && await specialist.isVisible() };
    }
    default:
      return null;
  }
}

async function capture(browser, origin, spec) {
  const context = await browser.newContext({ viewport: { width: 1440, height: 900 }, serviceWorkers: 'block' });
  const url = origin + spec.target;
  try {
    const unexpected = [];
    let navigations = 0;
    await context.route('**/*', route => {
      const request = route.request();
      if (request.method() === 'GET' && request.url() === url && request.isNavigationRequest()) {
        navigations += 1;
        return route.continue({ headers: { ...request.headers(), 'x-request-id': spec.id } });
      }
      if (request.url() !== origin + '/favicon.ico') unexpected.push(new URL(request.url()).origin);
      return route.abort();
    });
    const page = await context.newPage();
    page.setDefaultTimeout(5000);
    page.setDefaultNavigationTimeout(10000);
    const errors = [];
    page.on('pageerror', error => errors.push(error.name));
    const response = await page.goto(url, { waitUntil: 'load' });
    assert.ok(response);
    assert.equal(response.request().redirectedFrom(), null);
    const body = await response.text();
    assert.ok(Buffer.byteLength(body) > 0 && Buffer.byteLength(body) < 256 * 1024);
    const seen = await observations(page, spec.id);
    assert.equal(navigations, 1);
    assert.deepEqual(unexpected, []);
    assert.deepEqual(errors, []);
    return { wire: { url: response.url(), method: response.request().method(), status: response.status(),
      contentType: response.headers()['content-type'], requestId: response.headers()['x-request-id'],
      sha256: digest(body), body }, browser: seen };
  } finally {
    await context.close();
  }
}

export async function executePortalClosure(browserModules, binary, root) {
  const formatter = await promisify(execFile)(binary, ['--o05-formatter'], {
    env: {}, timeout: 5000, maxBuffer: 1024 * 1024,
  });
  assert.equal(formatter.stderr, '');
  const browser = await browserModules.chromium.launch({ timeout: 20000 });
  try {
    const live = [];
    for (const spec of cases) {
      const { startup, origin, result, calls, terminal } = await fixtureProcess(
        { name: spec.id, mode: 'offline-t03-fixture', renderer: 'PublicPortal', args: [spec.id] },
        binary, 'dark', root, (origin, startup) => {
          assert.equal(startup.scenario, spec.id);
          assert.equal(startup.request_id, spec.id);
          assert.equal(startup.target, spec.target);
          return capture(browser, origin, spec);
        });
      const raw = (await file(calls, 64 * 1024)).toString('utf8');
      live.push({ id: spec.id, origin, startup, terminal, ...result, callLog: { sha256: digest(raw), raw } });
    }
    return { chromium: browser.version(), binarySha256: digest(await file(binary, 256 * 1024 ** 2)),
      formatter: { transport: 'direct-renderer', sha256: digest(formatter.stdout), raw: formatter.stdout }, live };
  } finally {
    await browser.close();
  }
}

function verifyExchange(spec, shown) {
  assert.equal(shown.id, spec.id);
  assert.match(shown.origin, /^http:\/\/127\.0\.0\.1:[1-9]\d{0,4}$/);
  assert.deepEqual(shown.startup, {
    address: shown.origin.slice(7), mode: 'offline-t03-fixture', renderer: 'PublicPortal',
    scenario: spec.id, request_id: spec.id, target: spec.target,
  });
  const { wire, terminal, callLog } = shown;
  assert.deepEqual(terminal, { code: 0, signal: null, dispatchedBytes: Buffer.byteLength(callLog.raw) });
  assert.equal(wire.url, shown.origin + spec.target);
  assert.equal(wire.method, 'GET');
  assert.equal(wire.status, 200);
  assert.equal(wire.requestId, spec.id, 'echoed response request ID');
  assert.match(wire.contentType, /^text\/html(?:;|$)/);
  assert.equal(wire.sha256, digest(wire.body));
  assert.equal(callLog.sha256, digest(callLog.raw));
  const log = callLog.raw.trim().split('\n').map(line => JSON.parse(line));
  assert.deepEqual(log.pop(), { kind: 'exchange', request_id: spec.id, response_id: spec.id,
    target: spec.target, status: 200 });
  assert(log.every(row => row.request_id === spec.id), 'dispatch log request ID');
  const query = new URL(spec.target, shown.origin).searchParams;
  const attempts = log.filter(row => row.kind === 'adviser-request');
  const accepted = log.filter(row => row.kind === 'advice');
  assert.deepEqual(attempts, spec.advice
    ? [{ kind: 'adviser-request', request_id: spec.id, method: 'POST', path: '/advice' }] : [],
    'adviser endpoint attempts');
  assert.deepEqual(accepted, spec.advice
    ? [{ kind: 'advice', request_id: spec.id, query: adviserQuery, specialist: 'pubmed' }] : [],
    'accepted adviser request');
  if (spec.advice) assert.deepEqual(log.slice(0, 2), [attempts[0], accepted[0]]);
  const dispatch = log.filter(row => row.kind === 'engine');
  assert.equal(log.length, dispatch.length + attempts.length + accepted.length);
  assert.deepEqual(dispatch.map(row => row.engine).sort(), spec.dispatch);
  for (const row of dispatch) {
    assert.equal(row.query, query.get('q'));
    assert.deepEqual(row.engines, query.get('engines')?.split(',') ?? null);
    assert.deepEqual(row.categories, query.get('categories')?.split(',') ?? ['general']);
    assert.equal(row.page, Number(query.get('pageno') ?? '1'));
    assert.equal(row.time_range, query.get('time_range'));
    assert.equal(row.language, query.get('language') ?? 'en');
    assert.equal(row.safesearch, Number(query.get('safesearch') ?? '0'));
  }
  return { kind: 'raw-native-http', requestId: spec.id, target: spec.target,
    bodySha256: wire.sha256, dispatchSha256: callLog.sha256 };
}

function link(href, origin, expected) {
  assert.match(href, /^\/search\?/);
  const url = new URL(href, origin);
  assert.equal(url.origin, origin);
  assert.equal(url.pathname, '/search');
  assert.equal(url.hash, '');
  assert.deepEqual([...url.searchParams].sort(), Object.entries(expected).sort());
}

function resultCard(body) {
  const cards = body.split('<article ').slice(1);
  assert.equal(cards.length, 1);
  const [card] = cards[0].split('</article>', 1);
  assert.match(card.split('>', 1)[0], /\bdata-result-card\b/);
  return card;
}

function literal(body, row) {
  const e = row.expectation;
  assert(['contains', 'does_not_contain'].includes(e.kind), row.id);
  assert.equal(body.includes(e.value), e.kind === 'contains', row.id);
}

function browserPredicate(row, observed) {
  assert(['equals', 'truthy'].includes(row.expectation.kind), row.id);
  assert.equal(observed, row.expectation.value, row.id);
}

function verifyRenderer(formatter) {
  assert.equal(formatter.transport, 'direct-renderer');
  assert.equal(digest(formatter.raw), formatter.sha256);
  const report = JSON.parse(formatter.raw);
  assert.equal(report.schema, formatterSchema);
  assert.equal(report.producer, 'PublicPortal');
  assert.equal(report.transport, 'direct-renderer');
  const { jev, pagination, explanation } = report;
  assert.deepEqual(jev.request, { query: 'query' });
  assert.deepEqual(jev.discovery, { engines: [{ name: 'pubmed', display_name: 'PubMed' }] });
  assert.deepEqual(jev.added, ['pubmed', '<script>bad</script>']);
  assert.deepEqual(pagination.request, { query: 'climate', page: '1' });
  assert.deepEqual(pagination.result, { url: 'https://docs.example.com/guide', title: 'A useful guide' });
  assert.deepEqual(pagination.cases.map(row => row.has_more), [null, false, true]);
  assert.deepEqual(explanation.request, { query: 'climate' });
  assert.equal(explanation.ranking, 'tier_then_reciprocal_rank_fusion_k60');
  assert.deepEqual(explanation.result, {
    url: 'https://docs.example.com/guide', tier: 1, engines: ['brave', 'wikipedia'],
  });
  const [unknown, last, more] = pagination.cases;
  for (const variant of pagination.cases) {
    assert(resultCard(variant.html).includes('>A useful guide</a></h2>'));
  }
  assert.match(unknown.html, /aria-label="Try next result page"/);
  assert(!last.html.includes('aria-label="Try next result page"') && !last.html.includes('aria-label="Next result page"'));
  assert(!more.html.includes('aria-label="Try next result page"'));
  const next = more.html.match(/aria-label="Next result page" href="([^"]+)"/);
  assert(next);
  link(next[1].replaceAll('&amp;', '&'), 'http://127.0.0.1:1',
    { q: 'climate', language: 'en', safesearch: '0', pageno: '2' });
  assert(!explanation.html.includes('Cross-source presence'));
  return report;
}

function reconcile(proof, manifest) {
  const source = new Map(manifest.rows.map(row => [row.id, row]));
  const mapping = new Map();
  const add = (id, disposition, witness) => {
    assert(source.has(id) && !mapping.has(id), id);
    mapping.set(id, { disposition, witness });
  };
  assert.match(proof.chromium, /^\d+(?:\.\d+)+$/);
  assert.match(proof.binarySha256, /^[a-f0-9]{64}$/);
  assert.deepEqual(proof.live.map(row => row.id), cases.map(spec => spec.id));
  const raw = new Map(proof.live.map((shown, index) => [shown.id, verifyExchange(cases[index], shown)]));
  const live = id => proof.live.find(row => row.id === id);
  const renderer = verifyRenderer(proof.formatter);
  const renderWitness = variant => ({ kind: 'direct-renderer', variant, renderer: renderer.producer,
    stdoutSha256: proof.formatter.sha256 });
  const addLiterals = (ids, text, witness) => {
    for (const id of ids) {
      literal(text, source.get(id));
      add(id, 'exact-behavior', witness);
    }
  };

  const jevRaw = renderer.jev.html;
  const jevNote = source.get('F:L560').expectation.value;
  assert.equal(jevNote, 'Specialists added by Jev: pubmed, &lt;script&gt;bad&lt;/script&gt;');
  assert(jevRaw.includes(jevNote.replace('pubmed,', 'PubMed,')));
  add('F:L560', 'reviewed-native-counterpart', { ...renderWitness('jev'),
    reason: 'Configured PubMed label replaces the lowercase legacy engine key. Hostile fallback text is still escaped.' });
  addLiterals(['F:L561'], jevRaw, renderWitness('jev'));
  addLiterals(['F:L680', 'F:L681'], renderer.pagination.cases[1].html, renderWitness('has-more-false'));
  addLiterals(['F:L688', 'F:L689'], renderer.pagination.cases[2].html, renderWitness('has-more-true'));
  const details = resultCard(renderer.explanation.html).split('<details class="result-explanation">');
  assert.equal(details.length, 2);
  addLiterals(['F:L726'], renderer.explanation.html, renderWitness('result-explanation'));
  addLiterals(['F:L728', 'F:L734', 'F:L735'], details[1].split('</details>', 1)[0], renderWitness('result-explanation'));

  const empty = live('o05-empty').wire.body;
  assert(resultCard(empty).includes('>A result</a></h2>'));
  addLiterals(['F:L615', 'F:L616', 'F:L617'], empty, raw.get('o05-empty'));

  const filters = live('o05-filters');
  const filterScope = { q: 'valkey', categories: 'packages', language: 'en', safesearch: '1', time_range: 'month' };
  assert.deepEqual(filters.browser.time, { name: 'time_range', value: 'month', selected: 'Past month' });
  assert.equal(filters.browser.scope, 'packages');
  link(filters.browser.links.previous, filters.origin, { ...filterScope, pageno: '1' });
  link(filters.browser.links.next, filters.origin, { ...filterScope, pageno: '3' });
  for (const href of [filters.browser.links.previous, filters.browser.links.next]) assert(filters.wire.body.includes(href.replaceAll('&', '&amp;')));
  addLiterals(['F:L643', 'F:L644', 'F:L647', 'F:L648'], filters.wire.body, raw.get(filters.id));

  const provenance = live('o05-provenance');
  const card = resultCard(provenance.wire.body);
  assert(card.includes('>A useful guide</a></h2>') && card.includes('href="https://docs.example.com/guide"'));
  assert(card.includes('>Brave</span>') && card.includes('>Wikipedia</span>'));
  const provenanceScope = { q: 'climate', language: 'en', safesearch: '0' };
  link(provenance.browser.json, provenance.origin, { ...provenanceScope, pageno: '1', format: 'json' });
  link(provenance.browser.next, provenance.origin, { ...provenanceScope, pageno: '2' });
  assert(provenance.browser.jsonVisible && provenance.browser.sourceStatus);
  // F:L670 is a raw HTML predicate. CSS renders the visible current-page label in uppercase.
  assert.deepEqual(provenance.browser.page, { sourceText: 'Page 1 · more may be available', visible: true });
  addLiterals(['F:L662', 'F:L663', 'F:L664', 'F:L666', 'F:L673'], '<article ' + card, raw.get(provenance.id));
  addLiterals(['F:L667', 'F:L668', 'F:L669', 'F:L670', 'F:L671', 'F:L672'], provenance.wire.body, raw.get(provenance.id));

  const browserCase = live('o05-browser-result');
  const b = browserCase.browser;
  assert.equal(b.heading.text, title);
  assert.equal(b.resultHref, example);
  assert(resultCard(browserCase.wire.body).includes('A &lt;script&gt;alert(&quot;x&quot;)&lt;/script&gt;'));
  assert.equal(b.before.open, null);
  assert.equal(b.after.open, '');
  assert.deepEqual([b.before.presence, b.before.eligible], [false, false]);
  assert.deepEqual([b.initial.width, b.initial.height, b.narrow.width, b.narrow.height], [1440, 900, 390, 844]);
  const browserScope = { q: 'valkey', categories: 'general', language: 'en', safesearch: '0' };
  link(b.links.previous, browserCase.origin, { ...browserScope, pageno: '1' });
  link(b.links.next, browserCase.origin, { ...browserScope, pageno: '3' });
  link(b.links.json, browserCase.origin, { ...browserScope, pageno: '2', format: 'json' });
  assert(b.links.jsonVisible && b.searchSummary && b.scope && b.apply);
  for (const [id, observed] of [
    ['B:L91', b.heading.visible], ['B:L92', b.consensus], ['B:L93', b.research],
    ['B:L94', b.wikipedia], ['B:L98', Boolean(b.links.previous)], ['B:L99', Boolean(b.links.next)],
    ['B:L102', b.scriptCount], ['B:L106', b.after.presence], ['B:L107', b.after.eligible],
    ['B:L109', b.narrow.scrollWidth <= b.narrow.width],
  ]) {
    browserPredicate(source.get(id), observed);
    add(id, 'exact-behavior', { ...raw.get(browserCase.id), kind: 'raw-native-http-and-chromium', observed });
  }

  const auto = live('o05-jev-auto');
  const configuredLabel = 'Specialists added by Jev: PubMed';
  assert.deepEqual(auto.browser, { count: 1, text: configuredLabel, visible: true });
  assert(auto.wire.body.includes(configuredLabel));
  const suppressed = [live('o05-jev-category'), live('o05-jev-engine')];
  for (const state of suppressed) {
    assert.deepEqual(state.browser, { count: 0, text: null, visible: false });
    assert(!state.wire.body.includes('Specialists added by Jev:'));
  }
  assert(!browserCase.wire.body.includes('Specialists added by Jev:'));
  assert.equal(source.get('B:L97').expectation.expression, "page.get_by_text('Specialists added by Jev: pubmed').is_visible()");
  browserPredicate(source.get('B:L97'), auto.browser.visible);
  add('B:L97', 'reviewed-split-witness', {
    kind: 'raw-native-http-and-chromium',
    reason: 'Automatic scope admits configured PubMed. Explicit category and explicit engine scope suppress the adviser. The injected legacy general-scope-plus-advice page is unreachable through native HTTP.',
    automatic: raw.get(auto.id),
    suppressed: suppressed.map(state => raw.get(state.id)),
    originalCategoryResult: raw.get(browserCase.id),
  });
  assert.equal(mapping.size, 39);
  return mapping;
}

export function verifyPortalClosure(proof, manifest, fixtureSha) {
  assert.equal(proof.binarySha256, fixtureSha);
  const mapping = reconcile(proof, manifest);
  const controls = [
    ['unbound response request ID', candidate => {
      candidate.live[0].wire.requestId = cases[1].id;
    }, /echoed response request ID/],
    ['engine dispatch assigned to another request', candidate => {
      const log = candidate.live[0].callLog;
      log.raw = log.raw.replace(cases[0].id, 'o05-other');
      assert.equal(Buffer.byteLength(log.raw), candidate.live[0].terminal.dispatchedBytes);
      log.sha256 = digest(log.raw);
    }, /dispatch log request ID/],
    ['unaccepted adviser request on explicit scope', candidate => {
      const shown = candidate.live[5];
      const log = shown.callLog;
      const attempt = { kind: 'adviser-request', request_id: shown.id, method: 'POST', path: '/advice' };
      log.raw = JSON.stringify(attempt) + '\n' + log.raw;
      log.sha256 = digest(log.raw);
      shown.terminal.dispatchedBytes = Buffer.byteLength(log.raw);
    }, /adviser endpoint attempts/],
    ['missing explicit-scope suppression', candidate => {
      candidate.live[5].browser = candidate.live[4].browser;
    }],
    ['hidden current pagination label', candidate => {
      candidate.live[2].browser.page.visible = false;
    }],
    ['swapped native pagination targets', candidate => {
      const links = candidate.live[1].browser.links;
      [links.previous, links.next] = [links.next, links.previous];
    }],
    ['consensus text outside the proved result card', candidate => {
      const wire = candidate.live[2].wire;
      wire.body = wire.body.replace('Matched 2 sources', 'Unrelated label') + '<p>Matched 2 sources</p>';
      wire.sha256 = digest(wire.body);
    }],
    ['formatter promoted to HTTP evidence', candidate => {
      candidate.formatter.transport = 'raw-native-http';
    }],
  ].map(([name, mutate, diagnostic]) => {
    const candidate = structuredClone(proof);
    mutate(candidate);
    const expected = { name: 'AssertionError' };
    if (diagnostic) expected.message = diagnostic;
    assert.throws(() => reconcile(candidate, manifest), expected);
    return name;
  });
  return { mapping, controls };
}
