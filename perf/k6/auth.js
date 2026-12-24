// S1: JWT verification + middleware + principal construction via /api/me.
// The JWKS document is cached in-process (TTL 1h), so this measures per-request
// verification/authorization, not Keycloak round-trips.
// Usage: VUS=50 DURATION=2m k6 run perf/k6/auth.js

import { api, optionsFor, setupToken, tokenClient } from './lib/common.js';

export const options = optionsFor('auth');

export function setup() {
  return setupToken();
}

export default function (data) {
  const token = tokenClient(data.accessToken).get();
  api('GET', '/api/me', token, { tag: 'me', expected: [200] });
}
