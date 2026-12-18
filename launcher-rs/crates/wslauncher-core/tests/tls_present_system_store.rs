//! Linux: a system store with at least one usable certificate keeps the platform verifier (so a company
//! root certificate still works). No network is used.
//!
//! The certificate below is a synthetic, self-signed test root made only for this test (its key was thrown
//! away); it names nothing real. It is the only test of this file (its own process), because the choice is
//! made once per run and an environment variable is shared by every thread.
#![cfg(target_os = "linux")]

use ureq::tls::RootCerts;

const SYNTHETIC_ROOT: &str = "-----BEGIN CERTIFICATE-----
MIIBijCCATCgAwIBAgIUXI6yCin9Y0h2O19hKh6RlQ/GOj4wCgYIKoZIzj0EAwIw
KjEoMCYGA1UEAwwfV1MgTGF1bmNoZXIgc3ludGhldGljIHRlc3Qgcm9vdDAgFw0y
NjEyMTcxNzUwNTFaGA8yMTI2MTEyMzE3NTA1MVowKjEoMCYGA1UEAwwfV1MgTGF1
bmNoZXIgc3ludGhldGljIHRlc3Qgcm9vdDBZMBMGByqGSM49AgEGCCqGSM49AwEH
A0IABNgLK02OvZTjIRnDGGRuMP05zyk7dXgXnOvn/4KAms852FjpwVZ1Dxu63NPl
zQbgHNWe/SAtbWsFDH/QumR7ZpKjMjAwMB0GA1UdDgQWBBQGPsaI0fGalgM6HAoA
QWcejwyWEDAPBgNVHRMBAf8EBTADAQH/MAoGCCqGSM49BAMCA0gAMEUCIEWbdgu+
YRt26/Vw74iovd4RPacPBq7pdCClN8qQ7G9oAiEAulrKShZJAGH4KVV8xGCfF3AD
Pw6KHeKEjTgbx1RVD9o=
-----END CERTIFICATE-----
";

#[test]
fn a_system_store_with_a_certificate_keeps_the_platform_verifier() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("roots.pem");
    std::fs::write(&file, SYNTHETIC_ROOT).unwrap();
    std::env::set_var("SSL_CERT_FILE", &file);
    std::env::remove_var("SSL_CERT_DIR");

    assert!(matches!(
        wslauncher_core::net::platform_tls().root_certs(),
        RootCerts::PlatformVerifier
    ));
}
