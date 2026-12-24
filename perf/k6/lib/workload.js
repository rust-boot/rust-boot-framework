// Shared workload operations used by mixed.js and soak.js.

import { api } from './common.js';

export function listItems(token) {
  return api('GET', '/api/items', token, { tag: 'items_list', expected: [200] });
}

export function getItem(token, sampleId) {
  return api('GET', `/api/items/${sampleId || 1}`, token, {
    tag: 'items_get',
    expected: [200],
  });
}

export function callJwt(token) {
  return api('GET', '/api/downstream/jwt/messages', token, {
    tag: 'downstream_jwt',
    expected: [200],
  });
}

export function callMtls(token) {
  return api('GET', '/api/downstream/mtls/messages', token, {
    tag: 'downstream_mtls',
    expected: [200],
  });
}

export function me(token) {
  return api('GET', '/api/me', token, { tag: 'me', expected: [200] });
}

// POST -> PUT -> DELETE, balanced so the items table stays bounded.
export function crudCycle(token, label) {
  const created = api('POST', '/api/items', token, {
    tag: 'items_create',
    expected: [201],
    body: { name: `perf-${label}`, description: 'k6 crud cycle', quantity: 1 },
  });
  if (created.status !== 201) return;
  const id = created.json('id');
  if (id === undefined || id === null) return;

  api('PUT', `/api/items/${id}`, token, {
    tag: 'items_update',
    expected: [200],
    body: { name: `perf-${label}-updated`, description: 'k6 crud cycle', quantity: 2 },
  });
  api('DELETE', `/api/items/${id}`, token, {
    tag: 'items_delete',
    expected: [204],
  });
}

// One iteration of the mixed profile (S7):
//   30% list, 25% get by id, 10% crud cycle, 15% downstream-jwt,
//   10% downstream-mtls, 10% /api/me
export function mixedIteration(token, sampleId, label) {
  const r = Math.random();
  if (r < 0.30) return listItems(token);
  if (r < 0.55) return getItem(token, sampleId);
  if (r < 0.65) return crudCycle(token, label);
  if (r < 0.80) return callJwt(token);
  if (r < 0.90) return callMtls(token);
  return me(token);
}
