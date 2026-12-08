# Test-only TLS fixtures

Everything here is for tests and is not secret. The keys were made only to sign these
certificates and protect nothing. Never use any of them for a real server.

- `test-only-ca.pem`: a CA the tests add as an extra trusted root.
- `test-only-good`: signed by that CA, valid for `server.test` and `127.0.0.1`.
- `test-only-wrongname`: signed by that CA, valid only for `other.test`.
- `test-only-selfsigned-a` and `-b`: two different self-signed certificates for `server.test`.
