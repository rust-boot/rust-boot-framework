'use strict';

/**
 * downstream-mtls
 *
 * HTTPS mock REST service that enforces mutual TLS: the client must present a certificate
 * signed by the local demo CA (certs/ca.crt). On top of transport authentication it also
 * accepts the relayed OAuth2 access token in the Authorization header and validates the
 * JWT against the Keycloak JWKS endpoint.
 */

const https = require('node:https');
const fs = require('node:fs');
const crypto = require('node:crypto');

const PORT = Number(process.env.PORT || 8443);
const SERVICE_NAME = process.env.SERVICE_NAME || 'downstream-mtls';
const JWKS_URL = process.env.JWKS_URL || 'http://keycloak:8080/realms/acme/protocol/openid-connect/certs';
const EXPECTED_ISSUER = process.env.ISSUER || 'http://localhost:8081/realms/acme';
const CLOCK_SKEW_SECONDS = 30;

const TLS_KEY = process.env.TLS_KEY || '/certs/downstream-mtls.key';
const TLS_CERT = process.env.TLS_CERT || '/certs/downstream-mtls.crt';
const TLS_CA = process.env.TLS_CA || '/certs/ca.crt';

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

const secureData = [
  { id: 1, text: 'Hello from downstream-mtls — mutual TLS enforced.' },
  { id: 2, text: 'The backend presented a client certificate signed by the demo CA.' },
  { id: 3, text: 'The relayed JWT was re-validated against Keycloak JWKS.' },
];

function sendJson(response, status, body) {
  const payload = JSON.stringify(body);
  response.writeHead(status, {
    'Content-Type': 'application/json',
    'Content-Length': Buffer.byteLength(payload),
  });
  response.end(payload);
}

function clientCertificateInfo(socket) {
  try {
    const certificate = socket.getPeerCertificate();
    return {
      authorized: socket.authorized === true,
      subject: certificate && certificate.subject ? certificate.subject : null,
      issuer: certificate && certificate.issuer ? certificate.issuer : null,
      fingerprint256: certificate && certificate.fingerprint256 ? certificate.fingerprint256 : null,
    };
  } catch (error) {
    return { authorized: false, error: error.message };
  }
}

const server = https.createServer(
  {
    key: fs.readFileSync(TLS_KEY),
    cert: fs.readFileSync(TLS_CERT),
    ca: fs.readFileSync(TLS_CA),
    requestCert: true,
    // The handshake is allowed to complete without a certificate so the app can answer
    // with a meaningful JSON 403 instead of an opaque TLS failure.
    rejectUnauthorized: false,
  },
  async (request, response) => {
    if (request.url === '/health') {
      sendJson(response, 200, { status: 'UP', service: SERVICE_NAME });
      return;
    }

    if (!request.socket.authorized) {
      sendJson(response, 403, {
        error: 'client certificate required',
        detail: 'present a certificate signed by the demo CA (certs/ca.crt)',
        receivedCertificate: Boolean(request.socket.getPeerCertificate() && request.socket.getPeerCertificate().raw),
      });
      return;
    }

    if (request.method === 'GET' && request.url.startsWith('/api/messages')) {
      const authorization = request.headers.authorization || '';
      if (!authorization.startsWith('Bearer ')) {
        sendJson(response, 401, { error: 'missing bearer token', clientCertificate: clientCertificateInfo(request.socket) });
        return;
      }
      try {
        const { payload } = await validateJwt(authorization.slice('Bearer '.length));
        sendJson(response, 200, {
          service: SERVICE_NAME,
          transport: 'mutual-tls',
          auth: 'client-certificate + authorization-jwt',
          clientCertificate: clientCertificateInfo(request.socket),
          jwt: {
            subject: payload.sub,
            username: payload.preferred_username,
            issuer: payload.iss,
            roles: (payload.realm_access && payload.realm_access.roles) || [],
          },
          data: secureData,
        });
      } catch (error) {
        sendJson(response, 401, { error: 'invalid token', detail: error.message });
      }
      return;
    }

    sendJson(response, 404, { error: 'not found' });
  },
);

server.listen(PORT, '0.0.0.0', () => {
  console.log(`${SERVICE_NAME} listening on port ${PORT} (mutual TLS required)`);
});
