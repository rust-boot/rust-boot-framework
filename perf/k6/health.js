// S0: raw server + actuator health (no auth, includes the SQLite ping).
// Usage: VUS=50 DURATION=2m k6 run perf/k6/health.js

import { health, optionsFor } from './lib/common.js';

export const options = optionsFor('health');

export default function () {
  health();
}
