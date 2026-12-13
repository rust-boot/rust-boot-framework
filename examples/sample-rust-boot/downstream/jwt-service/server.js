'use strict';

/**
 * downstream-jwt
 *
 * Plain-HTTP mock REST service. It accepts an OAuth2 access token in the
 * "Authorization: Bearer ..." header, validates the JWT signature against the Keycloak
 * JWKS endpoint (no external dependencies, only node:crypto), and returns sample data.
 */

const http = require('node:http');
const crypto = require('node:crypto');

const PORT = Number(process.env.PORT || 8081);
const SERVICE_NAME = process.env.SERVICE_NAME || 'downstream-jwt';
const JWKS_URL = process.env.JWKS_URL || 'http://keycloak:8080/realms/acme/protocol/openid-connect/certs';
const EXPECTED_ISSUER = process.env.ISSUER || 'http://localhost:8081/realms/acme';
const CLOCK_SKEW_SECONDS = 30;

let jwksCache = { fetchedAt: 0, keys: [] };

async function getSigningKeys() {
  const fresh = jwksCache.keys.length > 0 && Date.now() - jwksCache.fetchedAt < 5 * 60 * 1000;
  if (fresh) {
    return jwksCache.keys;
  }
  const response = await fetch(JWKS_URL);
  if (!response.ok) {
    throw new Error(`unable to fetch JWKS (${response.status})`);
  }
  const body = await response.json();
  jwksCache = { fetchedAt: Date.now(), keys: body.keys || [] };
  return jwksCache.keys;
}

function decodeJsonSegment(segment) {
  const json = Buffer.from(segment.replace(/-/g, '+').replace(/_/g, '/'), 'base64').toString('utf8');
  return JSON.parse(json);
}

async function validateJwt(token) {
  const parts = token.split('.');
  if (parts.length !== 3) {
    throw new Error('malformed JWT');
  }
  const [encodedHeader, encodedPayload, encodedSignature] = parts;
  const header = decodeJsonSegment(encodedHeader);
  const payload = decodeJsonSegment(encodedPayload);

  if (payload.iss !== EXPECTED_ISSUER) {
    throw new Error(`unexpected token issuer: ${payload.iss}`);
  }
  const now = Math.floor(Date.now() / 1000);
  if (typeof payload.exp !== 'number' || payload.exp + CLOCK_SKEW_SECONDS < now) {
    throw new Error('token expired');
  }

  const keys = await getSigningKeys();
  const jwk = keys.find((candidate) => candidate.kid === header.kid);
  if (!jwk) {
    throw new Error(`no JWKS key for kid ${header.kid}`);
  }
  if (jwk.kty !== 'RSA') {
    throw new Error(`unsupported key type: ${jwk.kty}`);
  }

  const publicKey = crypto.createPublicKey({ key: jwk, format: 'jwk' });
  const verifier = crypto.createVerify('RSA-SHA256');
  verifier.update(`${encodedHeader}.${encodedPayload}`);
  const signature = Buffer.from(encodedSignature.replace(/-/g, '+').replace(/_/g, '/'), 'base64');
  if (!verifier.verify(publicKey, signature)) {
    throw new Error('invalid JWT signature');
  }

  return { header, payload };
}

const messages = [
  { id: 1, text: 'Hello from downstream-jwt — a plain HTTP mock.' },
  { id: 2, text: 'Authorization is enforced with the relayed JWT, verified against Keycloak JWKS.' },
  { id: 3, text: 'No client certificate is required for this downstream.' },
];

function sendJson(response, status, body) {
  const payload = JSON.stringify(body);
  response.writeHead(status, {
    'Content-Type': 'application/json',
    'Content-Length': Buffer.byteLength(payload),
  });
  response.end(payload);
}

const server = http.createServer(async (request, response) => {
  if (request.url === '/health') {
    sendJson(response, 200, { status: 'UP', service: SERVICE_NAME });
    return;
  }

  if (request.method === 'GET' && request.url.startsWith('/api/messages')) {
    const authorization = request.headers.authorization || '';
    if (!authorization.startsWith('Bearer ')) {
      sendJson(response, 401, { error: 'missing bearer token' });
      return;
    }
    try {
      const { payload } = await validateJwt(authorization.slice('Bearer '.length));
      sendJson(response, 200, {
        service: SERVICE_NAME,
        transport: 'plain-http',
        auth: 'authorization-jwt',
        jwt: {
          subject: payload.sub,
          username: payload.preferred_username,
          issuer: payload.iss,
          roles: (payload.realm_access && payload.realm_access.roles) || [],
        },
        data: messages,
      });
    } catch (error) {
      sendJson(response, 401, { error: 'invalid token', detail: error.message });
    }
    return;
  }

  sendJson(response, 404, { error: 'not found' });
});

server.listen(PORT, '0.0.0.0', () => {
  console.log(`${SERVICE_NAME} listening on port ${PORT}`);
});
