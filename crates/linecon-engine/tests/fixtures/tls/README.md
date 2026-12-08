# Test-only TLS fixtures

Everything here is for tests and is not secret. The keys were made only to sign these
certificates and protect nothing. Never use any of them for a real server.

- The test CA and the "good" and "wrongname" server certificates are not files. The tests make
  them when they start (the "good" one on the key in `test-only-good.key.pem`) (`tests/common/tls_server.rs`), valid for 30 days, because macOS turns
  down server certificates that live for years. "good" is valid for `server.test` and
  `127.0.0.1`, "wrongname" only for `other.test`.
- `test-only-selfsigned-a` and `-b`: two different self-signed certificates for `server.test`.
