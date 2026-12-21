Keys and certificates for tests only, made with OpenSSL. They are used
nowhere else. The password of the encrypted files is `butter`.

- `ca.pem`: the authority that issued the client certificates.
- `client.pem` and `client.key`: an EC client certificate and its key;
  `client-encrypted.key` is the key encrypted (PKCS#8, AES-256);
  `client-combined.pem` holds both.
- `client.p12` (AES), `client-legacy.p12` (3DES and SHA-1),
  `client-rc2.p12` (RC2 for the certificate, 3DES for the key, as OpenSSL
  1.x made them) and `client-no-password.p12`: the same, as PKCS#12.
- `rsa.pem` and `rsa-pkcs1.key`: an RSA client certificate and its key in
  the older `RSA PRIVATE KEY` form.
- `other.key`: a key that belongs to no certificate here.
