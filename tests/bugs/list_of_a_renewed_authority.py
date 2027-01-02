"""An authority was renewed with a new key under the same name. A client that the old key signed and its list names stays out, also if it shows the certificate in which the old key signs
the new one, and whether or not the certificates say which key signed them."""
import ssl
from lab import *
from door_lab import check, done
sys.path.insert(0, os.path.join(os.path.dirname(os.path.dirname(os.path.abspath(servers.__file__))), "security"))
try:
    from certs import CLIENT, DAY, MAKE, NOW, Certificates, hashes, serialization, subject, x509
except ImportError:
    skip("needs: pip install cryptography")

certs = Certificates(f"{HOME}/certs")
pem = lambda c: c.public_bytes(serialization.Encoding.PEM)
NAME = subject(("O", "Co"), ("CN", "Company CA"))
old, new = MAKE["ec"](), MAKE["ec"]()


def sign(name, key, by, ca, says, own=True):
    """`says`: with the number of the key that signed it. `own`: with that of its own."""
    b = x509.CertificateBuilder().subject_name(name).issuer_name(NAME).public_key(key.public_key()).serial_number(x509.random_serial_number())
    b = b.not_valid_before(NOW - DAY).not_valid_after(NOW + 30 * DAY).add_extension(x509.BasicConstraints(ca, None), critical=True)
    if says:
        b = b.add_extension(x509.AuthorityKeyIdentifier.from_issuer_public_key(by.public_key()), critical=False)
    if ca and own:
        b = b.add_extension(x509.SubjectKeyIdentifier.from_public_key(key.public_key()), critical=False)
    b = b.add_extension(x509.KeyUsage(False, False, False, False, False, True, True, False, False), critical=True) if ca else b.add_extension(x509.ExtendedKeyUsage([CLIENT]), critical=False)
    return b.sign(by, hashes.SHA256())


def revoked(key, *gone):
    b = x509.CertificateRevocationListBuilder().issuer_name(NAME).last_update(NOW - DAY).next_update(NOW + 30 * DAY)
    for c in gone:
        b = b.add_revoked_certificate(x509.RevokedCertificateBuilder().serial_number(c.serial_number).revocation_date(NOW - DAY / 2).build())
    return pem(b.add_extension(x509.AuthorityKeyIdentifier.from_issuer_public_key(key.public_key()), critical=False).sign(key, hashes.SHA256()))


def enters(port, file, old_protocol):
    x = ssl.SSLContext(ssl.PROTOCOL_TLS_CLIENT)
    x.check_hostname, x.verify_mode = False, ssl.CERT_NONE
    if old_protocol:
        x.maximum_version = ssl.TLSVersion.TLSv1_2
    x.load_cert_chain(file)
    try:
        with x.wrap_socket(socket.create_connection(("127.0.0.1", port), 10)) as s:
            b = bson.encode({"hello": 1, "$db": "admin"})
            s.sendall((21 + len(b)).to_bytes(4, "little") + bytes(8) + (2013).to_bytes(4, "little") + bytes(5) + b)
            return bool(s.recv(4))
    except OSError:
        return False


certs.make("server", [("CN", "localhost")], kind="ec")
n = 0
for says, own in ((False, True), (True, True), (True, False)):
    bob, ann = ((c, k) for k in (MAKE["ec"](), MAKE["ec"]()) for c in [sign(subject(("O", "Clients"), ("CN", f"c{says}")), k, old, False, says)])
    between = sign(NAME, new, old, True, True, own)
    for inside in (False, True):
        n += 1
        ca = certs.write(f"ca{n}.pem", pem(sign(NAME, old, old, True, True)), pem(sign(NAME, new, new, True, True)), *([pem(between)] if inside else []))
        s = Server("--tlsMode", "requireTLS", "--tlsCertificateKeyFile", certs.files["server"], "--tlsCAFile", ca, "--tlsCRLFile", certs.write(f"crl{n}.pem", revoked(old, bob[0]), revoked(new)))
        for who, (c, k), want in (("the revoked one", bob, False), ("the other", ann, True)):
            key = k.private_bytes(serialization.Encoding.PEM, serialization.PrivateFormat.PKCS8, serialization.NoEncryption())
            files = [certs.write(f"{n}{want}.pem", key, pem(c)), certs.write(f"{n}{want}more.pem", key, pem(c), pem(between))]
            got = [enters(s.port, f, o) for f in files for o in (False, True)]
            check(got == [want] * 4, f"{who}, key numbers {says} {own}, the certificate between the keys {'in the file' if inside else 'shown'}: {got}")
        s.kill()
done()
