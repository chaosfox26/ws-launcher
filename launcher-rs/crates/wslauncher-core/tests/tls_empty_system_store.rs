//! Linux: a system with no CA certificate must not make every HTTPS request fail. The program then trusts
//! the roots built into it (ureq's WebPki roots). No network is used.
//!
//! The test points the certificate loader at an empty folder through SSL_CERT_DIR, which is the same
//! switch the platform verifier reads. It is the only test of this file (its own process), because the
//! choice is made once per run and an environment variable is shared by every thread.
#![cfg(target_os = "linux")]

use ureq::tls::RootCerts;

#[test]
fn an_empty_system_store_makes_the_agents_use_the_built_in_roots() {
    let empty = tempfile::tempdir().unwrap();
    std::env::remove_var("SSL_CERT_FILE");
    std::env::set_var("SSL_CERT_DIR", empty.path());

    let tls = wslauncher_core::net::platform_tls();
    assert!(
        matches!(tls.root_certs(), RootCerts::WebPki),
        "an empty system store must fall back to the built-in roots"
    );
    // The choice is kept for the whole run: asking again gives the same answer.
    assert!(matches!(
        wslauncher_core::net::platform_tls().root_certs(),
        RootCerts::WebPki
    ));
}
