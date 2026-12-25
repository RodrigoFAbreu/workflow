#!/usr/bin/env bash
# Makes the certificates of the HTTPS tests, in testdata/tls. They protect nothing: the key
# is public, and no program outside the tests trusts them. The keys of the two authorities
# are thrown away, so every run replaces the whole set.
#
# Usage: tools/gen_test_certs.sh   (needs openssl 3; tested with 3.0)
set -euo pipefail
out="$(cd "$(dirname "$0")/.." && pwd)/testdata/tls"
work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT
cd "$work"
mkdir db
: > db/index.txt
cat > ca.cnf <<'CNF'
[ca]
default_ca = test
[test]
database = db/index.txt
new_certs_dir = db
rand_serial = yes
default_md = sha256
policy = any
email_in_dn = no
default_days = 1
unique_subject = no
[any]
commonName = supplied
[req]
distinguished_name = dn
[dn]
[authority]
basicConstraints = critical, CA:TRUE
keyUsage = critical, keyCertSign, cRLSign
subjectKeyIdentifier = hash
[server]
basicConstraints = critical, CA:FALSE
keyUsage = critical, digitalSignature
extendedKeyUsage = serverAuth
subjectKeyIdentifier = hash
authorityKeyIdentifier = keyid
subjectAltName = DNS:localhost, IP:127.0.0.1, IP:0:0:0:0:0:0:0:1
[other_name]
basicConstraints = critical, CA:FALSE
extendedKeyUsage = serverAuth
subjectAltName = DNS:other.test
[self_signed]
basicConstraints = critical, CA:TRUE
subjectAltName = DNS:localhost, IP:127.0.0.1
CNF
start=20000101000000Z end=29991231235959Z

key() { openssl genpkey -algorithm EC -pkeyopt ec_paramgen_curve:P-256 -out "$1"; }
request() { openssl req -new -config ca.cnf -key "$1" -subj "/CN=$2" -out "$3"; }
# authority <name> <common name>
authority() {
  key "$1.key"
  request "$1.key" "$2" "$1.csr"
  openssl ca -batch -notext -config ca.cnf -selfsign -keyfile "$1.key" -in "$1.csr" \
    -extensions authority -startdate "$start" -enddate "$end" -out "$1.pem"
}
# issue <name> <extensions> <end>
issue() {
  openssl ca -batch -notext -config ca.cnf -cert ca.pem -keyfile ca.key -in server.csr \
    -extensions "$2" -startdate "$start" -enddate "$3" -out "$1.pem"
}

authority ca "TEST ONLY workflow-platform CA"
authority unknown-ca "TEST ONLY workflow-platform unknown CA"
key server.key
request server.key "TEST ONLY server" server.csr
issue server server "$end"
issue expired server 20010101000000Z
issue wrong-name other_name "$end"
openssl ca -batch -notext -config ca.cnf -selfsign -keyfile server.key -in server.csr \
  -extensions self_signed -startdate "$start" -enddate "$end" -out self-signed.pem

for cert in ca unknown-ca server expired wrong-name self-signed; do
  { echo "TEST ONLY: made by tools/gen_test_certs.sh, trusted by nothing."; cat "$cert.pem"; } \
    > "$out/$cert.pem"
done
{ echo "TEST ONLY: a public key pair for local tests. It protects nothing."; cat server.key; } \
  > "$out/test-only-server.key.pem"
