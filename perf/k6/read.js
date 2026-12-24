// S2 + S3: SQLite/SeaORM read path.
//   70% GET /api/items        (list, full table)
//   30% GET /api/items/{id}  (primary-key lookup)
// Usage: VUS=100 DURATION=2m k6 run perf/k6/read.js

import { api, firstItemId, optionsFor, setupToken, tokenClient } from './lib/common.js';

export const options = optionsFor('read');

export function setup() {
  const token = setupToken().accessToken;
  return { accessToken: token, sampleId: firstItemId(token) };
}

export default function (data) {
  const token = tokenClient(data.accessToken).get();
  if (Math.random() < 0.7) {
    api('GET', '/api/items', token, { tag: 'items_list', expected: [200] });
  } else {
    api('GET', `/api/items/${data.sampleId || 1}`, token, {
      tag: 'items_get',
      expected: [200],
    });
  }
}
