import assert from 'node:assert/strict';
import { createHash } from 'node:crypto';
import { createServer as http } from 'node:http';
import { createServer as https } from 'node:https';
import { appendFileSync, existsSync, readFileSync } from 'node:fs';

const [directory] = process.argv.slice(2);
const input = (name) => readFileSync(`${directory}/${name}`);
const json = (name) => JSON.parse(input(name));
const hash = (data) => createHash('sha256').update(data).digest('hex');
const healthControl = existsSync(`${directory}/frozen-health-control.json`)
  ? json('frozen-health-control.json') : 'complete';
const scenarios = new Map();
for (const row of json('acquisition-wire.json')) {
  assert.equal(row.request.method, 'GET');
  const body = Buffer.from(row.outcome.body_base64, 'base64');
  assert.equal(hash(body), row.outcome.body_sha256);
  const url = new URL(row.request.url);
  const key = requestKey(url);
  assert.ok(!scenarios.has(key));
  scenarios.set(key, { row, body });
}

function requestKey(url) {
  const query = [...url.searchParams];
  query.sort(([a], [b]) => a.localeCompare(b));
  return JSON.stringify([url.hostname, url.pathname, query]);
}

function result(response, value, status = 200) {
  const data = Buffer.isBuffer(value) ? value : Buffer.from(JSON.stringify(value));
  response.writeHead(status, {
    'Content-Type': 'application/json',
    'Content-Length': data.length,
    Connection: 'close',
  });
  response.end(data);
}

function record(phase, id, request, response, requestUrl, status, requestFacts) {
  appendFileSync(`${directory}/wire.jsonl`, JSON.stringify({
    phase, id, request_url: requestUrl, request_sha256: hash(request),
    response_sha256: response === null ? null : hash(response),
    response_status: status,
    ...(phase === 'acquisition' ? requestFacts : {}),
  }) + '\n', { mode: 0o600 });
}

function exchange(response, phase, id, request, value, requestUrl, status = 200, requestFacts) {
  const raw = Buffer.isBuffer(value) ? value : Buffer.from(JSON.stringify(value));
  record(phase, id, request, raw, requestUrl, status, requestFacts);
  result(response, raw, status);
}

async function body(request) {
  const chunks = [];
  let total = 0;
  for await (const chunk of request) {
    total += chunk.length;
    assert.ok(total <= 384_000);
    chunks.push(chunk);
  }
  return Buffer.concat(chunks);
}

function selectorResponse(request, original) {
  const answers = {};
  const questions = Object.entries(request.questions);
  assert.ok(questions.length > 0 && request.model === 'jev-1.13.0');
  for (const [i, [id, question]] of questions.entries()) {
    if (original) {
      assert.equal(question.type, 'score');
      answers[id] = { type: 'score', score: 9 - (i % 10) };
    } else if (id.startsWith('score:')) {
      answers[id] = {
        type: 'score',
        score: 5,
        legend: Object.fromEntries(question.criteria.entries()),
        probabilities: Object.fromEntries(
          Array.from({ length: 10 }, (_, index) => [index, Number(index === 5)]),
        ),
        confidence: 1,
      };
    } else {
      assert.ok(id.startsWith('profile:'));
      answers[id] = {
        type: 'choice', choice: 'none', confidence: 1,
        probabilities: Object.fromEntries(
          Object.keys(question.criteria).map((key) => [key, Number(key === 'none')]),
        ),
      };
    }
  }
  return { model: request.model, answers, usage: { input_tokens: 12, output_tokens: 3 } };
}

let captureIndex = 0;
let selectorIndex = 0;
let answerIndex = 0;

async function secure(request, response) {
  const url = new URL(request.url, `https://${request.headers.host}`);
  if (url.hostname === 'candidate.example') {
    assert.equal(request.headers.authorization, 'Bearer o07-synthetic-capture');
    if (url.pathname === '/health') {
      assert.equal(request.method, 'GET');
      assert.equal(captureIndex++, 0);
      if (healthControl === 'health-failure') {
        exchange(response, 'capture', 'health', Buffer.alloc(0), { status: 'synthetic-unavailable' }, undefined, 503);
        return;
      }
      if (healthControl === 'health-no-ack') {
        record('capture', 'health', Buffer.alloc(0), null, undefined, null);
        response.destroy();
        return;
      }
      const health = { status: 'ok', runtime: json('candidate-identity.json').runtime };
      exchange(response, 'capture', 'health', Buffer.alloc(0), health);
      return;
    }
    assert.equal(request.method, 'POST');
    assert.equal(url.pathname, '/v2/scrape');
    const operation = json('capture-wire.json')[captureIndex++ - 1];
    const raw = await body(request);
    assert.equal(hash(raw), operation.request.body_sha256);
    assert.ok(new URL(JSON.parse(raw).url).protocol === 'https:');
    exchange(response, 'capture', operation.operation_id, raw, {
      success: true, data: { markdown: `Synthetic evidence for ${operation.operation_id}.` },
    });
  } else if (url.hostname === 'api.typesafe.ai') {
    assert.equal(request.headers.authorization, 'Bearer o07-synthetic-selector');
    assert.equal(request.method, 'POST');
    assert.equal(url.pathname, '/v1/systemone');
    const operation = json('selector-wire.json')[selectorIndex++];
    const raw = await body(request);
    assert.equal(hash(raw), operation.request_body_sha256);
    exchange(response, 'selector', operation.operation_id, raw,
      selectorResponse(JSON.parse(raw), operation.parser_mode === 'original-v1'));
  } else {
    assert.equal(request.method, 'GET');
    assert.equal(request.headers.authorization, undefined);
    assert.ok(request.url.startsWith('/') && !request.url.startsWith('//'));
    const requestUrl = `https://${request.headers.host}${request.url}`;
    const key = requestKey(url);
    const scenario = scenarios.get(key);
    assert.ok(scenario, `unexpected acquisition request to ${url.hostname}`);
    scenarios.delete(key);
    const requestBody = await body(request);
    const requestHeaders = [];
    for (let index = 0; index < request.rawHeaders.length; index += 2) {
      requestHeaders.push([request.rawHeaders[index].toLowerCase(), request.rawHeaders[index + 1]]);
    }
    const requestFacts = {
      request_method: request.method,
      request_headers: requestHeaders,
      request_body_sha256: hash(requestBody),
    };
    assert.equal(requestBody.length, 0);
    if (scenario.row.outcome.disconnect_after_receive === true) {
      record('acquisition', scenario.row.scenario_id, Buffer.from(requestUrl), null, requestUrl, null, requestFacts);
      response.destroy();
      return;
    }
    exchange(response, 'acquisition', scenario.row.scenario_id,
      Buffer.from(requestUrl), scenario.body, requestUrl, scenario.row.outcome.status_code, requestFacts);
  }
}

async function answer(request, response) {
  assert.equal(request.method, 'POST');
  assert.equal(request.url, '/v1/chat/completions');
  assert.equal(request.headers.authorization, 'Bearer o07-synthetic-answer');
  const operation = json('answer-wire.json')[answerIndex++];
  const raw = await body(request);
  assert.equal(hash(raw), operation.request_body_sha256);
  const wire = JSON.parse(raw);
  let content = { ready: true };
  if (operation.kind !== 'readiness') {
    const { critical_checks: checks, sources } = JSON.parse(wire.messages[1].content);
    const evidence = healthControl === 'grader' ? sources?.[0]?.passages?.[0]?.evidence_id : null;
    content = { facets: checks.map(({ id }, index) => ({
      facet_id: id,
      conclusion: healthControl === 'grader' ? `Synthetic evidence for ${operation.arm}.` : 'Synthetic evidence.',
      claims: index === 0 && evidence
        ? [{ text: 'A synthetic cited claim.', evidence_ids: [evidence] }] : [],
    })) };
  }
  exchange(response, 'answer', operation.operation_id, raw, {
    choices: [{ message: { content: JSON.stringify(content) } }], usage: { prompt_tokens: 12 },
  });
}

const checked = (handler) => (request, response) => handler(request, response).catch((error) => {
  response.destroy();
  process.stderr.write(`O07 synthetic wire rejected a request: ${error.message}\n`);
  process.exit(1);
});
const secureServer = https({ key: input('leaf.key'), cert: input('leaf.pem') }, checked(secure));
const answerServer = http(checked(answer));
await Promise.all([
  new Promise((resolve) => secureServer.listen(443, '127.0.0.1', resolve)),
  new Promise((resolve) => answerServer.listen(0, '127.0.0.1', resolve)),
]);
console.log(JSON.stringify({ answer_port: answerServer.address().port }));
