#!/usr/bin/env bash
# Makes the certificates of the transfer cases, in tls/. They protect nothing: the key is public,
# and no program outside these cases trusts them. The key of the authority is thrown away, so
# every run replaces the whole set.
#
# The server's certificate also names GitHub's hosts: the cases for the Manager's default source
# reach a server on this machine through a proxy, and must not need a switch in the product.
#
# Usage: gen_tls.sh   (needs openssl 3)
set -euo pipefail
out="$(cd "$(dirname "$0")" && pwd)/tls"
work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT
cd "$work"
cat > ca.cnf <<'CNF'
[ca]
default_ca = test
[test]
database = index.txt
new_certs_dir = .
rand_serial = yes
default_md = sha256
policy = any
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
subjectAltName = DNS:localhost, IP:127.0.0.1, DNS:github.com, DNS:api.github.com, DNS:release-assets.githubusercontent.com
[other_name]
basicConstraints = critical, CA:FALSE
extendedKeyUsage = serverAuth
subjectKeyIdentifier = hash
authorityKeyIdentifier = keyid
subjectAltName = DNS:other.invalid
CNF
: > index.txt

key() { openssl genpkey -algorithm EC -pkeyopt ec_paramgen_curve:P-256 -out "$1.key"; }
request() { openssl req -new -config ca.cnf -key "$1.key" -subj "/CN=TEST ONLY $1" -out "$1.csr"; }
# certificate <name> <request> <extensions> <end> <signer's options ...>
certificate() {
  openssl ca -batch -notext -config ca.cnf -in "$2.csr" -extensions "$3" -startdate 20000101000000Z \
    -enddate "$4" -out "$1.pem" "${@:5}"
  { echo "TEST ONLY: made by gen_tls.sh, trusted by nothing."; cat "$1.pem"; } > "$out/$1.pem"
}

for name in ca other-ca server; do key "$name"; request "$name"; done
end=29991231235959Z
certificate ca ca authority "$end" -selfsign -keyfile ca.key
certificate other-ca other-ca authority "$end" -selfsign -keyfile other-ca.key
certificate server server server "$end" -cert ca.pem -keyfile ca.key
certificate expired server server 20010101000000Z -cert ca.pem -keyfile ca.key
certificate wrong-name server other_name "$end" -cert ca.pem -keyfile ca.key
{ echo "TEST ONLY: a public key for local tests. It protects nothing."; cat server.key; } > "$out/test-only-server.key.pem"
