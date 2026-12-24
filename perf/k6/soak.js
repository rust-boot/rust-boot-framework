// S8: long steady-state soak for memory/FD/thread leak detection.
// Same mixed profile as mixed.js; defaults to a 30m hold.
// Usage: VUS=25 DURATION=30m RAMP=30s k6 run perf/k6/soak.js

import { firstItemId, optionsFor, setupToken, tokenClient } from './lib/common.js';
import { mixedIteration } from './lib/workload.js';

export const options = optionsFor('soak', { duration: '30m', ramp: '30s' });

export function setup() {
  const token = setupToken().accessToken;
  return { accessToken: token, sampleId: firstItemId(token) };
}

export default function (data) {
  const token = tokenClient(data.accessToken).get();
  mixedIteration(token, data.sampleId, `${Date.now()}`);
}
