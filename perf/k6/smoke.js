// Pre-flight check: one VU, one pass over every endpoint the matrix exercises.
// Usage: k6 run perf/k6/smoke.js
// Exit code is non-zero if any check fails (thresholds checks rate == 1).

import { check } from 'k6';
import { api, firstItemId, health, setupToken, tokenClient } from './lib/common.js';
import { crudCycle } from './lib/workload.js';

export const options = {
  vus: 1,
  iterations: 1,
  thresholds: {
    checks: ['rate==1'],
    http_req_failed: ['rate==0'],
  },
  summaryTrendStats: ['avg', 'min', 'med', 'max', 'p(90)', 'p(95)', 'p(99)'],
};

export function setup() {
  const token = setupToken().accessToken;
  return { accessToken: token, sampleId: firstItemId(token) };
}

export default function (data) {
  const client = tokenClient(data.accessToken);
  const token = client.get();

  const h = health();
  check(h, { 'health reports UP': (r) => r.status === 200 && r.json('status') === 'UP' });

  const me = api('GET', '/api/me', token, { tag: 'me', expected: [200] });
  check(me, { 'me has subject': (r) => r.status === 200 && r.json('subject') !== undefined });

  const list = api('GET', '/api/items', token, { tag: 'items_list', expected: [200] });
  check(list, { 'items list is an array': (r) => Array.isArray(r.json()) });

  const id = data.sampleId || 1;
  api('GET', `/api/items/${id}`, token, { tag: 'items_get', expected: [200] });

  crudCycle(token, `smoke-${Date.now()}`);
  api('GET', '/api/downstream/jwt/messages', token, { tag: 'downstream_jwt', expected: [200] });
  api('GET', '/api/downstream/mtls/messages', token, { tag: 'downstream_mtls', expected: [200] });

  console.log('smoke: all endpoints exercised');
}
