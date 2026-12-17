import assert from 'node:assert/strict';
import { createServer as createHttp } from 'node:http';
import { createServer as createHttps } from 'node:https';
import { appendFileSync, readFileSync } from 'node:fs';

const [key, cert, calls] = process.argv.slice(2);
const model = 'jev-1.13.0';

function writeJson(response, status, value) {
  const body = JSON.stringify(value);
  response.writeHead(status, {
    'Content-Type': 'application/json',
    'Content-Length': Buffer.byteLength(body),
    Connection: 'close',
  });
  response.end(body);
}

async function advice(request, response) {
  assert.equal(request.method, 'POST');
  assert.equal(request.url, '/v1/systemone');
  assert.match(request.headers.host, /^api\.typesafe\.ai(?::443)?$/);
  assert.ok(request.headers.authorization === 'Bearer o04-private-jev');
  const buffers = [];
  let bytes = 0;
  for await (const chunk of request) {
    bytes += chunk.length;
    assert.ok(bytes <= 128_000);
    buffers.push(chunk);
  }
  const decoded = JSON.parse(Buffer.concat(buffers).toString('utf8'));
  assert.equal(decoded.model, model);
  const questions = Object.entries(decoded.questions);
  assert.ok(questions.length > 0);
  const kind = questions[0][1].type;
  assert.ok(questions.every(([, question]) => question.type === kind));
  if (kind === 'noul') {
    assert.deepEqual(questions.map(([id]) => id), ['openalex']);
    appendFileSync(calls, 'routing\n');
    if (decoded.state.user_query === 'jev-routing-error') {
      writeJson(response, 503, {});
    } else {
      writeJson(response, 200, { model, answers: { openalex: { noul: 0.9 } } });
    }
    return;
  }

  assert.equal(kind, 'score');
  const candidates = decoded.state.candidates;
  assert.deepEqual(questions.map(([id]) => id), candidates.map(({ id }) => id));
  assert.equal(candidates.length, 2);
  appendFileSync(calls, 'reranking\n');
  if (decoded.state.query === 'jev-rerank-error') {
    writeJson(response, 503, {});
  } else {
    writeJson(response, 200, {
      model,
      answers: Object.fromEntries(candidates.map(({ id, title }) => [
        id, { type: 'score', score: title === 'O04 OpenAlex publication' ? 9 : 1 },
      ])),
    });
  }
}

const provider = createHttps({ key: readFileSync(key), cert: readFileSync(cert) },
  (request, response) => advice(request, response).catch((error) => {
    response.destroy();
    process.stderr.write('Jev fixture rejected a request: ' + (error.code ?? error.name) + '\n');
    process.exitCode = 1;
    provider.close();
    adapters.close();
  }));
const adapters = createHttp((request, response) => {
  const url = new URL(request.url, 'http://localhost');
  if (url.pathname === '/works') {
    writeJson(response, 200, { results: [{
      id: 'https://openalex.org/W1',
      title: 'O04 OpenAlex publication',
      publication_date: '2024-02-29',
    }] });
  } else if (url.pathname === '/w/api.php' && url.searchParams.get('action') === 'opensearch') {
    writeJson(response, 200, ['fixture', ['O04 Wikipedia article'], [], []]);
  } else if (url.pathname === '/w/api.php' && url.searchParams.get('action') === 'query') {
    writeJson(response, 200, { query: { pages: {
      1: { title: 'O04 Wikipedia article', extract: 'A deterministic fixture result.' },
    } } });
  } else {
    writeJson(response, 404, {});
  }
});
function listen(server, port) {
  return new Promise((resolve, reject) => {
    server.once('error', reject);
    server.listen(port, '127.0.0.1', () => resolve(server.address().port));
  });
}

await listen(provider, 443);
const port = await listen(adapters, 0);
console.log(JSON.stringify({ adapters: '127.0.0.1:' + port }));
