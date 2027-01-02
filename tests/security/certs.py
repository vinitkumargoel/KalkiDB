"""Throwaway certificates of every kind, good and bad, for the tests of encrypted connections."""
import datetime
import os

from cryptography import x509
from cryptography.hazmat.primitives import hashes, serialization
from cryptography.hazmat.primitives.asymmetric import ec, ed25519, rsa
from cryptography.x509.oid import ExtendedKeyUsageOID, NameOID

NOW = datetime.datetime.now(datetime.timezone.utc)
DAY = datetime.timedelta(days=1)
SERVER, CLIENT = ExtendedKeyUsageOID.SERVER_AUTH, ExtendedKeyUsageOID.CLIENT_AUTH
ROLES = x509.ObjectIdentifier("1.3.6.1.4.1.34601.2.1.1")   # where MongoDB looks for roles in a certificate
MAKE = {"rsa": lambda: rsa.generate_private_key(65537, 2048), "ec": lambda: ec.generate_private_key(ec.SECP256R1()),
        "ec384": lambda: ec.generate_private_key(ec.SECP384R1()), "ed25519": ed25519.Ed25519PrivateKey.generate,
        "rsa4096": lambda: rsa.generate_private_key(65537, 4096), "rsa1024": lambda: rsa.generate_private_key(65537, 1024)}


def subject(*parts):
    """A name from ("CN", "x") pairs, in the order in which they are written into the certificate."""
    return x509.Name([x509.NameAttribute(getattr(NameOID, {"CN": "COMMON_NAME", "O": "ORGANIZATION_NAME", "OU": "ORGANIZATIONAL_UNIT_NAME",
                                                          "C": "COUNTRY_NAME", "L": "LOCALITY_NAME", "ST": "STATE_OR_PROVINCE_NAME",
                                                          "E": "EMAIL_ADDRESS"}[k]), v) for k, v in parts])


class Certificates:
    """Makes certificates into a directory. `files[name]` is a PEM file with the key and the certificate."""
    def __init__(self, home):
        self.home, self.keys, self.certs, self.files = home, {}, {}, {}
        os.makedirs(home, exist_ok=True)

    def path(self, name):
        return os.path.join(self.home, name)

    def write(self, name, *parts):
        with open(self.path(name), "wb") as f:
            f.write(b"".join(parts))
        self.files[name.removesuffix(".pem")] = self.path(name)
        return self.path(name)

    def pem(self, name):
        return self.certs[name].public_bytes(serialization.Encoding.PEM)

    def key_pem(self, name, password=None):
        lock = serialization.BestAvailableEncryption(password) if password else serialization.NoEncryption()
        return self.keys[name].private_bytes(serialization.Encoding.PEM, serialization.PrivateFormat.PKCS8, lock)

    def make(self, name, parts, by=None, kind="rsa", ca=False, usage=(SERVER, CLIENT), start=-1, end=30, hosts=("localhost",), roles=None, chain=(), depth=None, more=()):
        """`by`: who signs it, itself if None. `start` and `end` in days from now. `chain`: certificates to add to the file. `more`: (extension, critical) pairs."""
        self.keys[name] = key = MAKE[kind]()
        signer, issuer = (self.keys[by], self.certs[by].subject) if by else (key, subject(*parts))
        b = x509.CertificateBuilder().subject_name(subject(*parts)).issuer_name(issuer).public_key(key.public_key())
        b = b.serial_number(x509.random_serial_number()).not_valid_before(NOW + start * DAY).not_valid_after(NOW + end * DAY)
        b = b.add_extension(x509.BasicConstraints(ca, depth), critical=True)
        b = b.add_extension(x509.SubjectKeyIdentifier.from_public_key(key.public_key()), critical=False)
        b = b.add_extension(x509.AuthorityKeyIdentifier.from_issuer_public_key(signer.public_key()), critical=False)
        if ca:
            b = b.add_extension(x509.KeyUsage(False, False, False, False, False, True, True, False, False), critical=True)
        elif usage:
            b = b.add_extension(x509.ExtendedKeyUsage(usage), critical=False)
        if hosts and not ca:
            b = b.add_extension(x509.SubjectAlternativeName([x509.DNSName(h) for h in hosts]), critical=False)
        if roles:
            b = b.add_extension(x509.UnrecognizedExtension(ROLES, roles_der(roles)), critical=False)
        for extension, critical in more:
            b = b.add_extension(extension, critical)
        self.certs[name] = b.sign(signer, None if isinstance(signer, ed25519.Ed25519PrivateKey) else hashes.SHA256())
        if ca:
            self.write(name + ".pem", self.pem(name))
        else:
            self.write(name + ".pem", self.key_pem(name), self.pem(name), *(self.pem(c) for c in chain))
        return self.files[name]

    def revoke(self, name, *gone, by="ca", end=30, bare=False, start=-1, place=None):
        """A list of certificates that no longer count. `bare`: without the number and the signer's key that RFC 5280 asks for. `place`: it is only for those that name this address."""
        b = x509.CertificateRevocationListBuilder().issuer_name(self.certs[by].subject).last_update(NOW + start * DAY).next_update(NOW + end * DAY)
        if not bare:
            b = b.add_extension(x509.CRLNumber(1), critical=False)
            b = b.add_extension(x509.AuthorityKeyIdentifier.from_issuer_public_key(self.keys[by].public_key()), critical=False)
        if place:
            b = b.add_extension(x509.IssuingDistributionPoint([x509.UniformResourceIdentifier(place)], None, False, False, None, False, False), critical=True)
        for g in gone:
            b = b.add_revoked_certificate(x509.RevokedCertificateBuilder().serial_number(self.certs[g].serial_number).revocation_date(NOW - DAY / 2).build())
        return self.write(name + ".pem", b.sign(self.keys[by], hashes.SHA256()).public_bytes(serialization.Encoding.PEM))


def der(tag, body):
    """One DER element of less than 64 KB."""
    n = len(body)
    return bytes([tag]) + (bytes([n]) if n < 128 else bytes([0x82]) + n.to_bytes(2, "big")) + body


def roles_der(roles):
    """A SET of SEQUENCE {role, db}, both UTF8String."""
    return der(0x31, b"".join(sorted(der(0x30, der(0x0C, r.encode()) + der(0x0C, d.encode())) for r, d in roles)))


def everything(home):
    """All certificates that the tests use."""
    c = Certificates(home)
    c.make("ca", [("O", "harness"), ("CN", "authority")], ca=True)
    c.make("other_ca", [("O", "elsewhere"), ("CN", "authority")], ca=True)
    c.make("same_name_ca", [("O", "harness"), ("CN", "authority")], ca=True)
    c.make("middle", [("O", "harness"), ("CN", "in between")], by="ca", ca=True)
    c.make("old_ca", [("O", "harness"), ("CN", "old authority")], ca=True, start=-60, end=-2)
    server = [("O", "servers"), ("OU", "db"), ("CN", "localhost")]
    c.make("server", server, by="ca")
    c.make("server_next", [("O", "servers"), ("OU", "db"), ("CN", "next")], by="ca")
    c.make("server_member", [("O", "servers"), ("OU", "db"), ("CN", "member two")], by="ca")
    c.make("server_ec", server, by="ca", kind="ec")
    c.make("server_ec384", server, by="ca", kind="ec384")
    c.make("server_rsa4096", server, by="ca", kind="rsa4096")
    c.make("server_ed25519", server, by="ca", kind="ed25519")
    c.make("server_expired", server, by="ca", start=-60, end=-2)
    c.make("server_future", server, by="ca", start=2)
    c.make("server_client_only", server, by="ca", usage=(CLIENT,))
    c.make("server_middle", server, by="middle", chain=("middle",))
    c.make("server_self", server)
    c.make("server_no_name", server, by="ca", hosts=())
    person = [("O", "people"), ("OU", "one"), ("CN", "client")]
    c.make("client", person, by="ca")
    c.make("client_ec", [("CN", "curve")], by="ca", kind="ec")
    c.make("client_ec384", [("CN", "curve 384")], by="ca", kind="ec384")
    c.make("client_ed25519", [("CN", "edwards")], by="ca", kind="ed25519")
    c.make("client_rsa4096", [("CN", "long")], by="ca", kind="rsa4096")
    c.make("client_only", [("CN", "client only")], by="ca", usage=(CLIENT,))
    c.make("client_server_only", [("CN", "server only")], by="ca", usage=(SERVER,))
    c.make("client_no_usage", [("CN", "no usage")], by="ca", usage=())
    c.make("client_no_hosts", [("CN", "no hosts")], by="ca", hosts=())
    c.make("client_other", person, by="other_ca")
    c.make("client_forged", person, by="same_name_ca")
    c.make("client_self", person)
    c.make("client_expired", person, by="ca", start=-60, end=-2)
    c.make("client_future", person, by="ca", start=2)
    c.make("client_revoked", [("CN", "revoked")], by="ca")
    c.make("client_middle", [("CN", "behind the middle")], by="middle", chain=("middle",))
    c.make("client_no_middle", [("CN", "middle missing")], by="middle")
    c.make("client_by_client", [("CN", "signed by a client")], by="client", chain=("client",))
    c.make("client_reader", [("CN", "roles inside")], by="ca", roles=[("read", "t"), ("readWrite", "u")])
    c.make("client_root", [("CN", "root inside")], by="ca", roles=[("root", "admin")])
    c.make("client_other_root", [("CN", "root inside")], by="other_ca", roles=[("root", "admin")])
    c.make("client_member", [("O", "servers"), ("OU", "db"), ("CN", "a member")], by="ca")
    names = {"comma": "Smith, Jo", "plus": "a+b", "quote": 'say "hi"', "backslash": "a\\b", "angle": "<a>;b", "hash": "#5", "spaces": "  inside  out  ",
             "accents": "Zoë Å", "chinese": "数据库", "equals": "a=b", "emoji": "🐦", "long": "x" * 64, "slash": "a/b"}
    for k, v in names.items():
        c.make("name_" + k, [("O", "people"), ("CN", v)], by="ca", kind="ec")
    c.make("name_order", [("C", "NL"), ("ST", "Here"), ("L", "Town"), ("O", "people"), ("OU", "a"), ("OU", "b"), ("CN", "deep")], by="ca", kind="ec")
    c.make("name_email", [("CN", "mail"), ("E", "someone@example.org")], by="ca", kind="ec")
    c.revoke("crl", "client_revoked")
    c.revoke("crl_empty")
    c.revoke("crl_bare", "client_revoked", bare=True)
    c.revoke("crl_old", "client_revoked", end=-.5)
    c.revoke("crl_other", by="other_ca")
    c.write("server_locked.pem", c.key_pem("server", b"open sesame"), c.pem("server"))
    c.write("server_cert_first.pem", c.pem("server"), c.key_pem("server"))
    c.write("server_no_key.pem", c.pem("server"))
    c.write("server_no_cert.pem", c.key_pem("server"))
    c.write("server_wrong_key.pem", c.key_pem("client"), c.pem("server"))
    c.write("server_words.pem", b"some notes\n", c.key_pem("server"), b"more notes\n", c.pem("server"))
    c.write("server_cut.pem", c.key_pem("server"), c.pem("server")[:400])
    c.write("both_ca.pem", c.pem("ca"), c.pem("other_ca"))
    c.write("empty.pem", b"")
    c.write("garbage.pem", os.urandom(3000))
    return c
