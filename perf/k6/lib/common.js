// Shared helpers for the sample-rust-boot k6 scenarios.
//
// Environment overrides (all optional):
//   BASE_URL            backend base URL                 (http://localhost:8080)
//   KEYCLOAK_URL        Keycloak base URL                (http://localhost:8081)
//   KEYCLOAK_REALM      realm                            (acme)
//   KEYCLOAK_CLIENT_ID  public PKCE client               (acme-web)
//   PERF_USERNAME       demo user                        (admin)
//   PERF_PASSWORD       demo password                     (admin)
//   VUS                   target virtual users           (10)
//   DURATION              steady-state hold per stage    (2m)
//   RAMP                  ramp-up per stage              (5s)

import http from 'k6/http';
import { check } from 'k6';
import { Trend } from 'k6/metrics';
import encoding from 'k6/encoding';

export const BASE_URL = (__ENV.BASE_URL || 'http://localhost:8080').replace(/\/+$/, '');
export const KEYCLOAK_URL = (__ENV.KEYCLOAK_URL || 'http://localhost:8081').replace(/\/+$/, '');
export const REALM = __ENV.KEYCLOAK_REALM || 'acme';
export const CLIENT_ID = __ENV.KEYCLOAK_CLIENT_ID || 'acme-web';
export const USERNAME = __ENV.PERF_USERNAME || 'admin';
export const PASSWORD = __ENV.PERF_PASSWORD || 'admin';

// One Trend per endpoint so the JSON summary carries per-operation latency
// percentiles without relying on k6's URL-name grouping.
export const trends = {
  health: new Trend('ep_health_ms', true),
  me: new Trend('ep_me_ms', true),
  items_list: new Trend('ep_items_list_ms', true),
  items_get: new Trend('ep_items_get_ms', true),
  items_create: new Trend('ep_items_create_ms', true),
  items_update: new Trend('ep_items_update_ms', true),
  items_delete: new Trend('ep_items_delete_ms', true),
  downstream_jwt: new Trend('ep_downstream_jwt_ms', true),
  downstream_mtls: new Trend('ep_downstream_mtls_ms', true),
};

// ramping-vus stage on 0 -> VUS (ramp) -> VUS (hold). Thresholds are
// informational in matrix runs (run-matrix.sh passes --no-thresholds); they
// still appear in the summary.
export function optionsFor(name, defaults = {}) {
  const vus = Number(__ENV.VUS || defaults.vus || 10);
  const duration = __ENV.DURATION || defaults.duration || '2m';
  const ramp = __ENV.RAMP || defaults.ramp || '5s';

  const scenarios = {};
  scenarios[name] = {
    executor: 'ramping-vus',
    startVUs: 0,
    stages: [
      { duration: ramp, target: vus },
      { duration: duration, target: vus },
    ],
    gracefulRampDown: '10s',
  };

  return {
    scenarios,
    thresholds: {
      http_req_failed: ['rate<0.01'],
      checks: ['rate>0.99'],
    },
    summaryTrendStats: ['avg', 'min', 'med', 'max', 'p(90)', 'p(95)', 'p(99)'],
  };
}

function jwtExp(token) {
  try {
    const part = token.split('.')[1];
    if (!part) return 0;
    const padded = part.replace(/-/g, '+').replace(/_/g, '/') +
      '='.repeat((4 - (part.length % 4)) % 4);
    const payload = JSON.parse(encoding.b64decode(padded, 'std', 's'));
    return payload.exp || 0;
  } catch (_e) {
    return 0;
  }
}

export function fetchToken() {
  const res = http.post(
    `${KEYCLOAK_URL}/realms/${REALM}/protocol/openid-connect/token`,
    {
      grant_type: 'password',
      client_id: CLIENT_ID,
      username: USERNAME,
      password: PASSWORD,
    },
    { tags: { endpoint: 'keycloak_token', name: 'keycloak_token' }, timeout: '15s' },
  );
  if (res.status !== 200) {
    throw new Error(`token request failed: HTTP ${res.status} ${res.body}`);
  }
  return res.json('access_token');
}

// Default setup() payload: one token fetched once, shared by all VUs.
export function setupToken() {
  return { accessToken: fetchToken() };
}

// Per-VU token holder. setup() fetches one token; a VU only asks Keycloak
// again when that token is within 120s of expiry (soak runs outlive the
// realm's 1800s accessTokenLifespan).
export function tokenClient(initialToken) {
  let token = initialToken || '';
  let exp = jwtExp(token);
  return {
    get() {
      const now = Math.floor(Date.now() / 1000);
      if (!token || (exp > 0 && now >= exp - 120)) {
        token = fetchToken();
        exp = jwtExp(token);
      }
      return token;
    },
  };
}

export function authHeaders(token) {
  return { Authorization: `Bearer ${token}`, Accept: 'application/json' };
}

// Authenticated API request + status check + endpoint latency trend.
// `expected` defaults to any 2xx.
export function api(method, path, token, opts = {}) {
  const { body, tag, expected } = opts;
  const headers = authHeaders(token);
  if (body !== undefined) headers['Content-Type'] = 'application/json';

  // `name` overrides k6's default URL grouping so id-bearing paths such as
  // PUT /api/items/123 never explode metric cardinality.
  const metricName = tag || `${method} ${path}`;
  const res = http.request(
    method,
    `${BASE_URL}${path}`,
    body === undefined ? null : JSON.stringify(body),
    {
      headers,
      tags: { endpoint: metricName, name: metricName },
      timeout: '20s',
    },
  );

  const ok = expected
    ? expected.includes(res.status)
    : res.status >= 200 && res.status < 300;
  check(res, {
    [`${tag || method + ' ' + path}: status ${res.status} acceptable`]: () => ok,
  });
  if (tag && trends[tag]) trends[tag].add(res.timings.duration);
  return res;
}

// Public actuator health probe (no bearer).
export function health(token) {
  const res = http.get(`${BASE_URL}/actuator/health`, {
    headers: token ? authHeaders(token) : {},
    tags: { endpoint: 'health', name: 'health' },
    timeout: '10s',
  });
  check(res, { 'health: status 200': (r) => r.status === 200 });
  trends.health.add(res.timings.duration);
  return res;
}

// First existing item id (for read-by-id workloads), or null.
export function firstItemId(token) {
  const res = api('GET', '/api/items', token, { tag: 'items_list', expected: [200] });
  if (res.status !== 200) return null;
  const items = res.json();
  return Array.isArray(items) && items.length > 0 ? items[0].id : null;
}
