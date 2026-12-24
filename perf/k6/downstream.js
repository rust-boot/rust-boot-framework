// S5 + S6: outbound calls (reqwest pool + context propagation).
//   DOWNSTREAM=jwt   -> only /api/downstream/jwt/messages
//   DOWNSTREAM=mtls  -> only /api/downstream/mtls/messages
//   DOWNSTREAM=mix   -> 50/50 (default)
// Usage: DOWNSTREAM=jwt VUS=50 DURATION=2m k6 run perf/k6/downstream.js

import { optionsFor, setupToken, tokenClient } from './lib/common.js';
import { callJwt, callMtls } from './lib/workload.js';

const MODE = __ENV.DOWNSTREAM || 'mix';

export const options = optionsFor('downstream');

export function setup() {
  return setupToken();
}

export default function (data) {
  const token = tokenClient(data.accessToken).get();
  if (MODE === 'jwt') {
    callJwt(token);
  } else if (MODE === 'mtls') {
    callMtls(token);
  } else if (Math.random() < 0.5) {
    callJwt(token);
  } else {
    callMtls(token);
  }
}
