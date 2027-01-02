//! The sealer turns the initiator password into what Safaricom expects: RSA (PKCS#1 v1.5)
//! under the public key of its certificate, base64 encoded. The certificate and key below are
//! a throwaway pair made only for these tests; they belong to nothing real.

use base64::Engine as _;
use isp_api::mpesa_sealer::{public_key_from_pem, seal_password};
use rsa::pkcs8::DecodePrivateKey;
use rsa::{Pkcs1v15Encrypt, RsaPrivateKey};

const TEST_CERTIFICATE: &str = "-----BEGIN CERTIFICATE-----
MIIDGTCCAgGgAwIBAgIUW+r/yqVvDUlJ9MPVCBoTdL+ho2MwDQYJKoZIhvcNAQEL
BQAwGzEZMBcGA1UEAwwQc3RlbWljLXRlc3Qtb25seTAgFw0yNzAxMDIwNzU0MDVa
GA8yMTI2MTIwOTA3NTQwNVowGzEZMBcGA1UEAwwQc3RlbWljLXRlc3Qtb25seTCC
ASIwDQYJKoZIhvcNAQEBBQADggEPADCCAQoCggEBAI5NL3JJ08qiwVdMcHlXu342
XUSuVjCzVfVM47Nw2dNi8+K719WmD/E0Tef/xZUU8ELwrTMyBRJEs3eRY3COejIE
3XKM7wofFcr6ogFIMfaXPMSru498GUJ1azq6+1QVMCkr8dwMrDZLbEZhz3uAIBSY
jTpMda/qsdZJuQbqhkdA1pNkQ5FwVfx/5K3BUYKIfJgkIdeI0PyZgEwIINxMzQ29
t62BAqxiXXk1rSABkn2kFeMnnRTZheSt4O7ECGmEZ3b9OhPIuMvoK9itiH9KPOGa
vJI8pUdzMT4ZlIr2Xy5bl8DNMMQGawGIvVaVcJ8RBsvaPZTvR7p+f9g762VfTt8C
AwEAAaNTMFEwHQYDVR0OBBYEFG+hi5pTpebuMxSMN0DpDYAawR/0MB8GA1UdIwQY
MBaAFG+hi5pTpebuMxSMN0DpDYAawR/0MA8GA1UdEwEB/wQFMAMBAf8wDQYJKoZI
hvcNAQELBQADggEBAID/17qCWCLLwuR9rB1wszB6+GNWe30bx/QbuaOGSdQazcxQ
p+G83KMayxlwZQvj4+1k6kGS+efBt9F5ZYFl3qrNS8qBUktX9Mf2NT7YKny2OXzL
9qJnE/2efv9/kwbcj86B8uebCZEPCl7IxApYM84cCuHyZP0TAGShPNBenKqWTQFl
pOHqz3lrvfBv1hyr7gO/J85mD/iXnzO0wU5oD+6D9fpB/7QNmrpHUUlR2YDCYWEP
Rt+PVD68Q6FjseczB1TFqSL7J6wsCUjC9ThNKKkSmdKmN3uw5GwEFly7SXAufcOY
zpjX1tgQ77W1gzlwaYc+avdN1JnxqZFFJtT/8zA=
-----END CERTIFICATE-----";
const TEST_KEY: &str = "-----BEGIN PRIVATE KEY-----
MIIEvQIBADANBgkqhkiG9w0BAQEFAASCBKcwggSjAgEAAoIBAQCOTS9ySdPKosFX
THB5V7t+Nl1ErlYws1X1TOOzcNnTYvPiu9fVpg/xNE3n/8WVFPBC8K0zMgUSRLN3
kWNwjnoyBN1yjO8KHxXK+qIBSDH2lzzEq7uPfBlCdWs6uvtUFTApK/HcDKw2S2xG
Yc97gCAUmI06THWv6rHWSbkG6oZHQNaTZEORcFX8f+StwVGCiHyYJCHXiND8mYBM
CCDcTM0NvbetgQKsYl15Na0gAZJ9pBXjJ50U2YXkreDuxAhphGd2/ToTyLjL6CvY
rYh/SjzhmrySPKVHczE+GZSK9l8uW5fAzTDEBmsBiL1WlXCfEQbL2j2U70e6fn/Y
O+tlX07fAgMBAAECggEABfXTq+zNsyoYAQkRmPOExeePBoZq08VfL1QWIXjzlrgJ
URDfHHLFLiwrqzD6XKEw4wzjpEZPEhHQlox/ZsKA+cFcaSTgCkN9DTBsQrN8bECv
aelrhLoE8NSsNhyI1F/C0aamjbn2KJwGH/iO0TRvo400NSHouAKTik8yMcj28NsF
YoSbFbKpRAkjbLpZUrfkasgdW1zdLfkHqqEuG0IjQoV3TlyIbxSqLDSk6/EJAyCS
8zS7ow83Fr7X5pKPIpuSuzofO4CgpQILsEfXyGPpsbvI0JK6OoB3jDmYtvjCnqTX
UAMcUjVTObfaxEnnq9XBKFhzAf5I3Zd2+It+c6oYWQKBgQDFIlHfbnsASoDzpGil
eFJcJ8MCfPLmfjDCIFtFJzNczZ3lVCZKmrgbCJcHbIeVIWIKYKiJaszT2zKrWMqu
3ctEx2nsXf+fh6Fq7ykq8CCLGad111bvAkXkljhBaG6QLJJXhSr+QyYiAUFyBnwU
uDg5oYOPA5OwrI6dyOskmGZV6wKBgQC4y0Fudcwd9CxRA5XYnLQb5k3l3GIy+O8S
UsQC7d9J88UAh3CngTIF7QvX6fHVbgQc4HBzFs4alfAZAmSgaH94Ca2/Jl0uwCe5
4yAyoz4EcVwkqBn00501FvCgBZNRWPETwupBrNW0zmBt5i+PCGGFoBHqfjZMjQUv
7nHKhC2p3QKBgBGl1+SDtHk7Mj4disy9b8oWOSwA2ZHu3BiU4vbW4o89TRRZqy/k
l/S7mSGuAplEKs25B3191SZmKiwSv9pVurvGimIBrD+w2a+EB5BzfMZXHpm7FGpD
LtSe6hxY6AT6KIOzRT0L7979c8lscTE9qLLoFan47QDVAdN4SCy3g/nPAoGBAI1z
2LQrK4HKRJoG+o8C9MNeeUZ4ehq2fpoyDKSJXSCInsYW5t7xgE8U8rnl9B4Bxtgr
3Sfbzwx+tXkPYeN/2gMStZLaVP3STRZ3i0/3sSNJetT8cFH+IhpfYvW7Dtd4E6Gi
1BpNqJBsYVf+mW0NZ0kYDF7JGdtjHxNfnG7+2s1pAoGAc+QwV+txnK1p4Rcia7i2
sPXqaIFJSKwYyH9vLbIM3jneUetKQ//bn4/hrOerApS1b7keTC5yoDUQf05BUa9x
cASNJaNF4cjVg/s0gQCed/TJkKBEmXp+2GsVn1lqrL+AZslB3rbMUItDwlf4wAoG
zc0Su9Y85c5bR2wLdgHCY2I=
-----END PRIVATE KEY-----";

#[test]
fn a_sealed_password_opens_only_with_the_matching_key_and_is_fresh_each_time() {
    let first = seal_password(TEST_CERTIFICATE, "Init-Pass-9x").unwrap();
    let second = seal_password(TEST_CERTIFICATE, "Init-Pass-9x").unwrap();
    assert_ne!(first, second, "PKCS#1 v1.5 padding is random");
    assert!(!first.contains("Init-Pass-9x"));
    let key = RsaPrivateKey::from_pkcs8_pem(TEST_KEY).unwrap();
    for sealed in [&first, &second] {
        let raw = base64::engine::general_purpose::STANDARD
            .decode(sealed)
            .unwrap();
        assert_eq!(raw.len(), 256);
        let opened = key.decrypt(Pkcs1v15Encrypt, &raw).unwrap();
        assert_eq!(opened, b"Init-Pass-9x");
    }
}

#[test]
fn anything_that_is_not_an_rsa_certificate_is_refused_with_a_fixed_code() {
    assert!(public_key_from_pem(TEST_CERTIFICATE).is_ok());
    assert_eq!(
        seal_password("not a certificate", "x").unwrap_err(),
        "certificate_not_pem"
    );
    let broken = TEST_CERTIFICATE.replace("MI", "AA");
    assert!(seal_password(&broken, "x").is_err());
    let private_only = TEST_KEY;
    assert!(seal_password(private_only, "x").is_err());
    let huge = "A".repeat(20_000);
    assert_eq!(
        public_key_from_pem(&huge).unwrap_err(),
        "certificate_too_large"
    );
}
