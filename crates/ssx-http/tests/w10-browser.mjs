import assert from 'node:assert/strict';
import { pathToFileURL } from 'node:url';

const [origin, issuer, client, journey] = process.argv.slice(2);
const origins = new Set([origin, issuer]);
for (const allowed of origins) {
  const url = new URL(allowed);
  assert.equal(url.protocol, 'https:');
  assert.equal(url.hostname, '127.0.0.1');
}
async function reachByTab(page, target, limit = 12) {
  for (let step = 0; step < limit; step++) {
    await page.keyboard.press('Tab');
    if (await target.evaluate(node => document.activeElement === node)) return;
  }
  assert.fail('expected control was unreachable by keyboard');
}

async function readByKeyboard(page, link) {
  await reachByTab(page, link, 25);
  assert(await link.evaluate(node => node.matches(':focus-visible')));
  const destination = await link.evaluate(node => node.href);
  await link.press('Enter');
  await page.waitForURL(destination, { waitUntil: 'load' });
  const layout = await page.evaluate(() => ({
    viewport: document.documentElement.clientWidth,
    document: document.documentElement.scrollWidth,
    evidence: Array.from(document.querySelectorAll('pre'), node => [node.clientWidth, node.scrollWidth]),
  }));
  assert.equal(layout.document, layout.viewport, `horizontal overflow at ${new URL(destination).pathname}: ${JSON.stringify(layout)}`);
  assert(layout.evidence.every(([visible, total]) => visible === total), `evidence failed to reflow: ${JSON.stringify(layout)}`);
}

async function combinedIndex(page, origin) {
  const staged = page.getByRole('link', { name: 'Tied staged search' });
  await readByKeyboard(page, staged);
  assert(await page.getByRole('heading', { name: 'Execution budget' }).isVisible());
  assert(await page.getByRole('heading', { name: 'Search stages' }).isVisible());
  assert.match(await page.locator('pre').first().innerText(), /adapter_search_invocations/);
  await readByKeyboard(page, page.getByRole('link', { name: 'Return to workflows' }));

  const saved = page.getByRole('link', { name: 'Tied saved search' });
  await readByKeyboard(page, saved);
  assert(await page.getByRole('heading', { name: 'Retained reports' }).isVisible());
  assert(await page.getByRole('heading', { name: 'Workspace event inbox' }).isVisible());
  assert.match(await page.locator('pre').nth(1).innerText(), /Saved report <b>literal<\/b>/);
  assert.equal(await page.locator('b, script').count(), 0);
  assert(await page.getByRole('button', { name: 'Pause saved search' }).isVisible());
  await readByKeyboard(page, page.getByRole('link', { name: 'Return to workflows' }));

  await readByKeyboard(page, page.getByRole('link', { name: 'Next page' }));
  const cursorLocation = page.url();
  const research = page.getByRole('link', { name: 'Tied research <em>literal</em>' });
  await readByKeyboard(page, research);
  assert(await page.getByRole('heading', { name: 'Tied research <em>literal</em>' }).isVisible());
  assert(await page.getByRole('heading', { name: 'Subquestion evidence' }).isVisible());
  assert.match(await page.locator('pre').last().innerText(), /Capture <img src=x> & retained text/);
  assert.equal(await page.locator('img, em, script, a[href^="javascript:"]').count(), 0);
  await page.goto(cursorLocation);
  await readByKeyboard(page, page.getByRole('link', { name: 'Dependency dossier for pypi:fixture-package' }));
  assert(await page.getByRole('heading', { name: 'Package and repository identity' }).isVisible());
  assert(await page.getByRole('heading', { name: 'Advisory leads' }).isVisible());
  assert.match(await page.locator('pre').last().innerText(), /not confirmed affected-version findings/);
  assert.equal(await page.getByRole('button', { name: 'Pause saved search' }).count(), 0);

  const change = page.getByRole('link', { name: 'Change workspace' });
  await reachByTab(page, change);
  await change.press('Enter');
  const tenant = page.getByRole('button', { name: 'Tenant B' });
  await reachByTab(page, tenant);
  await tenant.press('Enter');
  await page.getByRole('link', { name: 'Other workspace' }).waitFor();
  const denied = await page.goto(cursorLocation);
  assert.equal(denied.status(), 404);
  assert(await page.getByRole('heading', { name: 'Not found or unavailable' }).isVisible());
  assert.equal(new URL(page.url()).origin, origin);
}

async function inboxJourney(page) {
  const saved = page.getByRole('link', { name: 'Saved <script>literal</script> & text' });
  await readByKeyboard(page, saved);
  const inbox = page.getByRole('region', { name: 'Workspace event inbox' });
  const events = inbox.getByRole('listitem');
  const next = inbox.getByRole('link', { name: 'Next event page' });
  for (const [first, last] of [[2, 21], [22, 41], [42, 43]]) {
    assert.equal(await events.count(), last - first + 1);
    assert.match(await events.first().innerText(), new RegExp(`event-${String(first).padStart(3, '0')}`));
    assert.match(await events.last().innerText(), new RegExp(`event-${String(last).padStart(3, '0')}`));
    if (last < 43) await readByKeyboard(page, next);
  }
  assert.equal(await next.count(), 0);
}

async function openResearch(page, name) {
  await readByKeyboard(page, page.getByRole('link', { name, exact: true }));
  assert(await page.getByRole('heading', { name, exact: true }).isVisible());
  assert.equal(await page.locator('em, b, script').count(), 0);
}

async function researchActions(page, finished) {
  await openResearch(page, 'Retry fixture <em>literal</em>');
  assert.match(await page.locator('pre').last().innerText(), /Prior retry <b>literal<\/b>/);
  if (finished) {
    assert.equal(await page.getByRole('status').innerText(), 'succeeded');
    assert.match(await page.locator('pre').last().innerText(), /Fresh retry <script>literal<\/script>/);
    assert.equal(await page.getByRole('button', { name: 'Retry research' }).count(), 0);
  } else {
    const retry = page.getByRole('button', { name: 'Retry research' });
    await reachByTab(page, retry);
    assert(await retry.evaluate(node => node.matches(':focus-visible')));
    const accepted = page.waitForResponse(response => response.request().method() === 'POST' && response.url().endsWith('/retry'));
    await retry.press('Enter');
    assert.equal((await accepted).status(), 303);
    await page.getByRole('status').filter({ hasText: /^queued$/ }).waitFor();
    assert.match(await page.locator('pre').last().innerText(), /Prior retry <b>literal<\/b>/);
  }
  await readByKeyboard(page, page.getByRole('link', { name: 'Return to workflows' }));
  await openResearch(page, 'Cancel fixture');
  const cancel = page.getByRole('button', { name: 'Cancel research' });
  if (finished) {
    assert.equal(await page.getByRole('status').innerText(), 'cancelled');
  } else {
    await reachByTab(page, cancel);
    assert(await cancel.evaluate(node => node.matches(':focus-visible')));
    const accepted = page.waitForResponse(response => response.request().method() === 'POST' && response.url().endsWith('/cancel'));
    await cancel.press('Enter');
    assert.equal((await accepted).status(), 303);
    await page.getByRole('status').filter({ hasText: /^Cancellation requested\./ }).waitFor();
    assert(await page.getByRole('status').filter({ hasText: /^queued$/ }).isVisible());
  }
  assert.equal(await cancel.count(), 0);
}

async function composition(page, finished) {
  const question = 'Research fixture <em>literal</em>';
  if (!finished) {
    await readByKeyboard(page, page.getByRole('link', { name: 'Staged fixture <b>literal</b>' }));
    assert.match(await page.locator('pre').last().innerText(), /Captured staged <script>literal<\/script>/);
    assert.equal(await page.locator('b,script').count(), 0);
    const input = page.getByRole('textbox', { name: 'Research question' });
    const strategy = page.getByRole('combobox', { name: 'Strategy' });
    const start = page.getByRole('button', { name: 'Start research from this evidence' });
    await reachByTab(page, input);
    assert(await input.evaluate(node => node.required && node.maxLength > 0 && node.matches(':focus-visible')));
    await page.keyboard.type(question);
    await page.keyboard.press('Tab');
    assert(await strategy.evaluate(node => node === document.activeElement && node.matches(':focus-visible')));
    assert.deepEqual(await strategy.locator('option').evaluateAll(options => options.map(option => option.value)),
      ['triangulate', 'broad', 'fresh', 'counterevidence']);
    await strategy.selectOption('broad');
    assert.equal(await strategy.inputValue(), 'broad');
    await page.keyboard.press('Tab');
    assert(await start.evaluate(node => node === document.activeElement && node.matches(':focus-visible')));
    const accepted = page.waitForResponse(response => response.request().method() === 'POST' && response.url().endsWith('/compose'));
    await start.press('Enter');
    assert.equal((await accepted).status(), 303);
    await page.getByRole('link', { name: question }).waitFor();
  }
  await openResearch(page, question);
  assert.equal(await page.getByRole('status').innerText(), finished ? 'succeeded' : 'queued');
  assert.match(await page.locator('main').innerText(), /derived_from|composable-staged/);
}

const { chromium } = await import(pathToFileURL(client));
const browser = await chromium.launch({ headless: true });
try {
  const context = await browser.newContext({ ignoreHTTPSErrors: true, viewport: { width: 320, height: 640 } });
  const unexpected = [];
  await context.route('**/*', route => {
    const url = new URL(route.request().url());
    if (origins.has(url.origin)) return route.continue();
    unexpected.push(url.origin);
    return route.abort();
  });
  const page = await context.newPage();
  const errors = [];
  page.on('pageerror', error => errors.push(error.message));
  await page.goto(`${origin}/workflows`);
  const tenant = page.getByRole('button', { name: 'Tenant A' });
  await reachByTab(page, tenant);
  await tenant.press('Enter');
  if (journey === 'index') {
    await combinedIndex(page, origin);
  } else if (journey === 'inbox') {
    await inboxJourney(page);
  } else if (journey === 'research-submit' || journey === 'research-finished') {
    await researchActions(page, journey === 'research-finished');
  } else if (journey === 'compose-submit' || journey === 'compose-finished') {
    await composition(page, journey === 'compose-finished');
  } else if (journey === 'inbox-ack') {
    const saved = page.getByRole('link', { name: 'Saved <script>literal</script> & text' });
    await readByKeyboard(page, saved);
    const inbox = page.getByRole('region', { name: 'Workspace event inbox' });
    const button = inbox.getByRole('button', { name: 'Acknowledge displayed events' });
    assert.equal(await inbox.getByRole('listitem').count(), 1);
    assert.equal(await inbox.getByRole('link', { name: 'Next event page' }).count(), 0);
    await reachByTab(page, button);
    assert(await button.evaluate(node => node.matches(':focus-visible')));
    await button.press('Enter');
    await saved.waitFor();
    await readByKeyboard(page, saved);
    assert.equal(await inbox.getByRole('listitem').count(), 0);
    assert.equal(await button.count(), 0);
  } else {
    const result = page.getByRole('link', { name: 'Saved <script>literal</script> & text' });
    await reachByTab(page, result);
    await result.press('Enter');
    assert.equal(await page.getByRole('status').innerText(), 'Active');
    assert.equal(await page.locator('script').count(), 0);
    const pause = page.getByRole('button', { name: 'Pause saved search' });
    await reachByTab(page, pause);
    assert(await pause.evaluate(node => node.matches(':focus-visible')));
    assert(await page.evaluate(() => document.documentElement.scrollWidth === document.documentElement.clientWidth));
    await pause.press('Enter');
    await result.waitFor();
    await reachByTab(page, result);
    await result.press('Enter');
    assert.equal(await page.getByRole('status').innerText(), 'Paused');
    assert(await page.getByRole('button', { name: 'Resume saved search' }).isVisible());
  }
  assert.deepEqual(errors, []);
  assert.deepEqual(unexpected, []);
  console.log(`W10 ${journey === 'index' ? 'combined' : journey === 'inbox' ? 'inbox' : journey === 'inbox-ack' || journey?.startsWith('research-') || journey?.startsWith('compose-') ? journey : 'saved'} Chromium journey passed, Chromium ${browser.version()}, viewport 320x640 CSS px`);
} finally {
  await browser.close();
}
