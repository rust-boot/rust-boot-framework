#!/usr/bin/env bash
#
# Generates the self-signed PKI used by the sample:
#   - ca.crt / ca.key                          : local demo CA (trust anchor)
#   - downstream-mtls.crt / .key               : TLS server certificate for the mTLS downstream mock
#   - client.crt / client.key                  : client certificate used by the Spring Boot backend
#   - client-keystore.p12                      : PKCS#12 bundle (client key + cert + CA chain) loaded by the backend
#
# These are DEV certificates only. Never reuse them outside this sample.
#
set -euo pipefail
cd "$(dirname "$0")"

DAYS=3650
KEYSTORE_PASSWORD="changeit"

echo "==> CA"
openssl genrsa -out ca.key 4096
openssl req -x509 -new -nodes -key ca.key -sha256 -days "$DAYS" \
  -subj "/CN=acme-demo-ca/O=ACME Demo" -out ca.crt

echo "==> mTLS downstream server certificate"
openssl genrsa -out downstream-mtls.key 2048
openssl req -new -key downstream-mtls.key -out downstream-mtls.csr \
  -subj "/CN=downstream-mtls/O=ACME Demo"
cat > downstream-mtls.ext <<'EOF'
basicConstraints = CA:FALSE
keyUsage = digitalSignature, keyEncipherment
extendedKeyUsage = serverAuth
subjectAltName = DNS:downstream-mtls, DNS:localhost, IP:127.0.0.1
EOF
openssl x509 -req -in downstream-mtls.csr -CA ca.crt -CAkey ca.key -CAcreateserial \
  -days "$DAYS" -sha256 -extfile downstream-mtls.ext -out downstream-mtls.crt

echo "==> Backend client certificate (mTLS)"
openssl genrsa -out client.key 2048
openssl req -new -key client.key -out client.csr \
  -subj "/CN=acme-backend/O=ACME Demo"
cat > client.ext <<'EOF'
basicConstraints = CA:FALSE
keyUsage = digitalSignature, keyEncipherment
extendedKeyUsage = clientAuth
subjectAltName = DNS:acme-backend
EOF
openssl x509 -req -in client.csr -CA ca.crt -CAkey ca.key -CAcreateserial \
  -days "$DAYS" -sha256 -extfile client.ext -out client.crt

echo "==> PKCS#12 keystore for Spring Boot (password: $KEYSTORE_PASSWORD)"
openssl pkcs12 -export \
  -name acme-backend \
  -inkey client.key \
  -in client.crt \
  -certfile ca.crt \
  -out client-keystore.p12 \
  -passout "pass:$KEYSTORE_PASSWORD"

rm -f ./*.csr ./*.ext ./*.srl
chmod 644 ca.crt downstream-mtls.crt downstream-mtls.key client.crt client.key client-keystore.p12

echo
echo "Generated:"
ls -1 ca.crt ca.key downstream-mtls.crt downstream-mtls.key client.crt client.key client-keystore.p12
