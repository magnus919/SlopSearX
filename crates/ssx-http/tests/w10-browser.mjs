import assert from 'node:assert/strict';
import { pathToFileURL } from 'node:url';

const [origin, issuer, client] = process.argv.slice(2);
const origins = new Set([origin, issuer]);
for (const allowed of origins) {
  const url = new URL(allowed);
  assert.equal(url.protocol, 'https:');
  assert.equal(url.hostname, '127.0.0.1');
}
async function reachByTab(page, target) {
  for (let step = 0; step < 12; step++) {
    await page.keyboard.press('Tab');
    if (await target.evaluate(node => document.activeElement === node)) return;
  }
  assert.fail('expected control was unreachable by keyboard');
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
  assert.deepEqual(errors, []);
  assert.deepEqual(unexpected, []);
  console.log(`W10 saved Chromium journey passed, Chromium ${browser.version()}, viewport 320x640 CSS px`);
} finally {
  await browser.close();
}
