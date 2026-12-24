// S4: write path — POST -> PUT -> DELETE per iteration (bounded table).
// Requires a user with acme-admin (default perf user admin/admin).
// Usage: VUS=25 DURATION=2m k6 run perf/k6/write.js

import exec from 'k6/execution';
import { optionsFor, setupToken, tokenClient } from './lib/common.js';
import { crudCycle } from './lib/workload.js';

export const options = optionsFor('write');

export function setup() {
  return setupToken();
}

export default function (data) {
  const token = tokenClient(data.accessToken).get();
  const label = `${Date.now()}-${exec.vu.idInTest}-${exec.scenario.iterationInTest}`;
  crudCycle(token, label);
}
