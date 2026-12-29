#!/bin/bash
set -euo pipefail

name="Interlinked Local Development"
keychain="$HOME/Library/Keychains/login.keychain-db"

identity() {
  /usr/bin/security find-identity -v -p codesigning "$keychain" |
    awk -F '"' -v name="$name" '$2 == name {split($1, fields, " "); print fields[2]}'
}

setup() {
  umask 077
  scratch=$(mktemp -d)
  trap 'rm -rf "$scratch"' EXIT
  if /usr/bin/security find-certificate -c "$name" "$keychain" >/dev/null 2>&1; then
    echo "An unusable certificate already exists. Check it in Keychain Access before retrying." >&2
    exit 1
  fi
  cat > "$scratch/openssl.cnf" <<CONFIG
[req]
distinguished_name = subject
prompt = no
x509_extensions = signing
[subject]
CN = $name
[signing]
basicConstraints = critical,CA:false
keyUsage = critical,digitalSignature
extendedKeyUsage = critical,codeSigning
CONFIG
  /usr/bin/openssl req -new -x509 -newkey rsa:3072 -sha256 -nodes -days 3652 \
    -config "$scratch/openssl.cnf" -keyout "$scratch/key.pem" -out "$scratch/cert.pem"
  password=$(/usr/bin/openssl rand -hex 32)
  /usr/bin/openssl pkcs12 -export -name "$name" -inkey "$scratch/key.pem" \
    -in "$scratch/cert.pem" -out "$scratch/signing.p12" -passout "pass:$password"
  /usr/bin/security import "$scratch/signing.p12" -k "$keychain" -f pkcs12 -P "$password" \
    -x -T /usr/bin/codesign >&2
  rm "$scratch/key.pem" "$scratch/signing.p12"
  /usr/bin/openssl x509 -in "$scratch/cert.pem" -noout -subject -fingerprint -sha256 >&2
  /usr/bin/security add-trusted-cert -r trustRoot -p codeSign -k "$keychain" "$scratch/cert.pem"
}

fingerprint=$(identity)
if [[ ${1:-} == --setup && -z $fingerprint ]]; then
  setup
  fingerprint=$(identity)
fi
if [[ ! $fingerprint =~ ^[0-9A-Fa-f]{40}$ ]]; then
  echo "Expected one valid '$name' identity. See docs/local-signing.md." >&2
  exit 1
fi
echo "$fingerprint"
