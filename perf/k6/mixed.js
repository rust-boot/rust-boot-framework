// S7: realistic mixed profile (see lib/workload.js mixedIteration).
// Usage: VUS=50 DURATION=2m k6 run perf/k6/mixed.js

import { firstItemId, optionsFor, setupToken, tokenClient } from './lib/common.js';
import { mixedIteration } from './lib/workload.js';

export const options = optionsFor('mixed');

export function setup() {
  const token = setupToken().accessToken;
  return { accessToken: token, sampleId: firstItemId(token) };
}

export default function (data) {
  const token = tokenClient(data.accessToken).get();
  mixedIteration(token, data.sampleId, `${Date.now()}`);
}
