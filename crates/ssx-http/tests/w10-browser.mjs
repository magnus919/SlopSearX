import assert from 'node:assert/strict';
import { once } from 'node:events';
import { createInterface } from 'node:readline';
import { pathToFileURL } from 'node:url';

const [origin, issuer, client, journey, requestedWidth] = process.argv.slice(2);
const recovery = journey === 'recovery';
const width = recovery ? Number(requestedWidth) : 320;
const recoveryOperationTimeout = 10_000;

function recoveryPhase(phase) {
  console.error(`W10_RECOVERY_PHASE width=${width} phase=${phase} elapsed_ms=${Math.round(performance.now())}`);
}

async function recoveryStep(phase, run) {
  recoveryPhase(phase);
  let timer;
  try {
    const deadline = new Promise((_, reject) => {
      timer = setTimeout(() => {
        const error = new Error('browser recovery operation timed out');
        error.name = 'TimeoutError';
        reject(error);
      }, recoveryOperationTimeout);
    });
    return await Promise.race([run(), deadline]);
  } finally {
    clearTimeout(timer);
  }
}

function recoveryError(error) {
  let reason = 'error';
  if (error?.name === 'TimeoutError') reason = 'timeout';
  if (error?.name === 'AssertionError') reason = 'assertion';
  console.error(`W10_RECOVERY_ERROR width=${width} reason=${reason}`);
  process.exitCode = 1;
}
assert([320, 1280].includes(width));
const viewport = { width, height: width === 320 ? 640 : 800 };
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

async function recoveryDocument(page, heading) {
  assert(await page.getByRole('main').getByRole('heading', { name: heading, exact: true }).isVisible());
  assert.equal(await page.title(), `${heading} | SlopSearX`);
  assert.equal(await page.locator('html').getAttribute('lang'), 'en');
  assert.equal(await page.locator('meta[name="viewport"]').getAttribute('content'), 'width=device-width, initial-scale=1');
  assert(await page.evaluate(() => document.documentElement.clientWidth === document.documentElement.scrollWidth));
}

async function chooseWorkspace(page, workspace) {
  await recoveryDocument(page, 'Choose workspace');
  const button = page.getByRole('button', { name: workspace, exact: true });
  await reachByTab(page, button);
  assert(await button.evaluate(node => node.matches(':focus-visible')));
  await Promise.all([
    page.waitForURL(`${origin}/workflows`),
    button.press('Enter'),
  ]);
  await page.getByText(`Workspace: ${workspace}`, { exact: true }).waitFor();
}

async function submitByKeyboard(page, button, suffix) {
  await reachByTab(page, button);
  assert(await button.evaluate(node => node.matches(':focus-visible')));
  const [response] = await Promise.all([
    page.waitForResponse(value => value.request().method() === 'POST' && new URL(value.url()).pathname.endsWith(suffix)),
    button.press('Enter'),
  ]);
  return response;
}

async function expireActiveSession() {
  const commands = createInterface({ input: process.stdin });
  try {
    const acknowledged = once(commands, 'line');
    console.log('W10_CONTROL expire-active-session');
    const [reply] = await acknowledged;
    assert.equal(reply, 'expired');
  } finally {
    commands.close();
  }
}

async function browserRecovery(page, context) {
  recoveryPhase('initial-sign-in');
  const rejected = await page.goto(`${origin}/auth/callback?error=access_denied`);
  assert.equal(rejected.status(), 401);
  await recoveryDocument(page, 'Sign-in failed');
  const tryAgain = page.getByRole('link', { name: 'Try again', exact: true });
  await reachByTab(page, tryAgain);
  assert(await tryAgain.evaluate(node => node.matches(':focus-visible')));
  await Promise.all([
    page.waitForURL(`${origin}/auth/tenant`),
    tryAgain.press('Enter'),
  ]);
  await chooseWorkspace(page, 'Tenant A');

  recoveryPhase('pause-and-replay');
  const savedTitle = 'Saved <script>literal</script> & text';
  const savedLink = page.getByRole('link', { name: savedTitle, exact: true });
  await readByKeyboard(page, savedLink);
  assert(await page.getByRole('heading', { name: savedTitle, exact: true }).isVisible());
  assert.equal(await page.locator('script').count(), 0);
  const savedUrl = page.url();
  const pause = page.getByRole('button', { name: 'Pause saved search' });
  const submission = await pause.evaluate(button => {
    const form = button.form;
    return { destination: form.action, fields: Object.fromEntries(new FormData(form)) };
  });
  assert.equal(new URL(submission.destination).origin, origin);
  const [, paused] = await Promise.all([
    page.waitForURL(`${origin}/workflows`),
    submitByKeyboard(page, pause, '/pause'),
  ]);
  assert.equal(paused.status(), 303);
  await savedLink.waitFor();
  const duplicate = await context.request.post(submission.destination, {
    form: submission.fields, headers: { origin }, maxRedirects: 0, timeout: recoveryOperationTimeout,
  });
  assert.equal(duplicate.status(), 303);
  assert.equal(duplicate.headers().location, '/workflows');

  const stale = await recoveryStep('stale-tab-open', async () => {
    const tab = await context.newPage();
    await tab.goto(savedUrl);
    return tab;
  });
  const staleResume = stale.getByRole('button', { name: 'Resume saved search' });
  await recoveryStep('stale-form-ready', () => staleResume.waitFor());
  await recoveryStep('workspace-tab-activate', () => page.bringToFront());
  await recoveryStep('select-other-workspace', async () => {
    await readByKeyboard(page, page.getByRole('link', { name: 'Change workspace' }));
    await chooseWorkspace(page, 'Tenant B');
    await readByKeyboard(page, page.getByRole('link', { name: 'Other workspace' }));
    assert.equal(await page.getByRole('button', { name: /Pause|Resume saved search/ }).count(), 0);
  });
  await recoveryStep('stale-tab-activate', () => stale.bringToFront());
  const forbidden = await recoveryStep('stale-form-submit', async () => {
    const destination = await staleResume.evaluate(button => button.form.action);
    assert.equal(new URL(destination).origin, origin);
    const response = await submitByKeyboard(stale, staleResume, '/resume');
    assert.equal(response.url(), destination);
    assert.equal(response.status(), 403);
    assert.equal(response.headers().location, undefined);
    return response;
  });
  await recoveryStep('stale-denial-terminal', async () => {
    // A response event can precede body and document completion under routing.
    const [failure] = await Promise.all([
      forbidden.finished(),
      stale.waitForURL(forbidden.url(), { waitUntil: 'load' }),
    ]);
    assert.equal(failure, null);
    assert.deepEqual(await forbidden.json(), {
      type: 'about:blank', title: 'Action unavailable', status: 403,
    });
  });
  await recoveryStep('stale-tab-close', () => stale.close());
  await recoveryStep('recovery-tab-activate', () => page.bringToFront());

  recoveryPhase('denied-object-recovery');
  const unavailable = await page.goto(savedUrl);
  assert.equal(unavailable.status(), 404);
  await recoveryDocument(page, 'Not found or unavailable');
  await readByKeyboard(page, page.getByRole('link', { name: 'Return to workflows' }));
  await readByKeyboard(page, page.getByRole('link', { name: 'Change workspace' }));
  await chooseWorkspace(page, 'Tenant A');
  await readByKeyboard(page, savedLink);

  const resume = page.getByRole('button', { name: 'Resume saved search' });
  assert(await resume.isVisible());
  recoveryPhase('expire-session-handshake');
  await expireActiveSession();
  recoveryPhase('expired-form-redirect');
  const [, expired] = await Promise.all([
    page.waitForURL(url => url.origin === origin && url.pathname === '/auth/login' &&
      url.searchParams.get('return_to') === '/workflows' && url.searchParams.get('recover') === '1'),
    submitByKeyboard(page, resume, '/resume'),
  ]);
  assert.equal(expired.status(), 303);
  assert.match(expired.headers()['content-security-policy'], /form-action 'self'/);
  const login = new URL(expired.headers().location, origin);
  assert.equal(login.origin, origin);
  assert.equal(login.pathname, '/auth/login');
  // Reauthentication returns to the index without revisiting the POST route.
  assert.equal(login.searchParams.get('return_to'), '/workflows');
  assert.equal(login.searchParams.get('recover'), '1');
  await page.waitForURL(login.href);
  await recoveryDocument(page, 'Sign in again');
  recoveryPhase('reauthentication');
  const reauthenticate = page.getByRole('link', { name: 'Continue to sign in' });
  const nextLogin = new URL(await reauthenticate.evaluate(link => link.href));
  assert.equal(nextLogin.origin, origin);
  assert.equal(nextLogin.pathname, '/auth/login');
  assert.equal(nextLogin.searchParams.get('recover'), null);
  assert.equal(nextLogin.searchParams.get('return_to'), '/workflows');
  await reachByTab(page, reauthenticate);
  assert(await reauthenticate.evaluate(link => link.matches(':focus-visible')));
  await Promise.all([
    page.waitForURL(`${origin}/auth/tenant`),
    reauthenticate.press('Enter'),
  ]);
  await chooseWorkspace(page, 'Tenant A');
  await readByKeyboard(page, savedLink);
  assert(await page.getByRole('status').filter({ hasText: /^Paused$/ }).isVisible());

  recoveryPhase('sign-out-and-return');
  const [, logout] = await Promise.all([
    page.waitForURL(`${origin}/`),
    submitByKeyboard(page, page.getByRole('button', { name: 'Sign out' }), '/auth/logout'),
  ]);
  assert.equal(logout.status(), 303);
  assert(!(await context.cookies(origin)).some(cookie => cookie.name === '__Host-slopsearx_session'));
  await Promise.all([
    page.waitForURL(`${origin}/auth/tenant`),
    page.goto(`${origin}/workflows`),
  ]);
  await recoveryDocument(page, 'Choose workspace');
  await chooseWorkspace(page, 'Tenant A');
  return {
    viewport, browser_keyboard_submission: true, duplicate: duplicate.status(),
    forbidden: forbidden.status(), expired: expired.status(), logout: logout.status(),
    sign_in_recovery: true, expired_form_sign_in: true, form_policy_preserved: true, workspace_isolation: true, accessible_recovery_documents: true,
  };
}

let browser;
try {
  if (recovery) recoveryPhase('browser-launch');
  const { chromium } = await import(pathToFileURL(client));
  browser = await chromium.launch({ headless: true, ...(recovery && { timeout: recoveryOperationTimeout }) });
  if (recovery) recoveryPhase('browser-setup');
  const context = await browser.newContext({ ignoreHTTPSErrors: true, viewport });
  if (recovery) {
    context.setDefaultTimeout(recoveryOperationTimeout);
    context.setDefaultNavigationTimeout(recoveryOperationTimeout);
  }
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
  if (recovery) {
    let formActionBlocked = false;
    page.on('console', message => {
      if (message.type() === 'error' && message.text().includes('form-action')) formActionBlocked = true;
    });
    const receipt = await browserRecovery(page, context);
    assert.deepEqual(errors, []);
    assert.deepEqual(unexpected, []);
    assert.equal(formActionBlocked, false);
    console.log(`W10_RECOVERY ${JSON.stringify({ ...receipt, chromium: browser.version() })}`);
  } else {
    await page.goto(`${origin}/workflows`);
    const tenant = page.getByRole('button', { name: 'Tenant A' });
    await reachByTab(page, tenant);
    await tenant.press('Enter');
  }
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
  } else if (journey !== 'recovery') {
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
  if (journey !== 'recovery') console.log(`W10 ${journey === 'index' ? 'combined' : journey === 'inbox' ? 'inbox' : journey === 'inbox-ack' || journey?.startsWith('research-') || journey?.startsWith('compose-') ? journey : 'saved'} Chromium journey passed, Chromium ${browser.version()}, viewport 320x640 CSS px`);
} catch (error) {
  if (!recovery) throw error;
  recoveryError(error);
} finally {
  if (browser) {
    try {
      if (recovery) {
        await recoveryStep('browser-close', () => browser.close());
        recoveryPhase('browser-closed');
      } else {
        await browser.close();
      }
    } catch (error) {
      if (!recovery) throw error;
      recoveryError(error);
    }
  }
}
