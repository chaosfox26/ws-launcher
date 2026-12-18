//! Linux: a system store whose certificates cannot be read at all is as useless to the platform verifier
//! as an empty one (it fails with "No CA certificates were loaded from the system"), so the program must
//! trust the roots built into it. No network is used.
//!
//! The file holds one PEM block that is not a certificate (the text is not DER). It is the only test of
//! this file (its own process), because the choice is made once per run and an environment variable is
//! shared by every thread.
#![cfg(target_os = "linux")]

use ureq::tls::RootCerts;

#[test]
fn a_system_store_of_only_unreadable_certificates_uses_the_built_in_roots() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("roots.pem");
    std::fs::write(
        &file,
        "-----BEGIN CERTIFICATE-----\nc3ludGhldGljIHN0YW5kLWluLCBub3QgYSByZWFsIGNlcnRpZmljYXRl\n-----END CERTIFICATE-----\n",
    )
    .unwrap();
    std::env::set_var("SSL_CERT_FILE", &file);
    std::env::remove_var("SSL_CERT_DIR");

    assert!(
        matches!(
            wslauncher_core::net::platform_tls().root_certs(),
            RootCerts::WebPki
        ),
        "a store without one readable certificate must fall back to the built-in roots"
    );
}
