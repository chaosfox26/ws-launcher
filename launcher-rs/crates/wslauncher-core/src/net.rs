//! Shared TLS setup for every HTTP agent of the launcher (the mirror downloads, the CDN probe and the
//! GitHub requests of the Proton manager).
//!
//! The agents trust the operating system's certificate store (ureq's `platform-verifier`) instead of
//! only the roots that are built into the program. On Windows that is the Windows store, so a company
//! or security-product root certificate that inspects HTTPS is accepted, as the C# launcher's
//! `HttpClient` did. On Linux it is the system's CA bundle. Not run on Windows here (no Windows host).
//!
//! Linux fallback: the platform verifier refuses every HTTPS connection when the system has no usable CA
//! certificate at all (rustls-platform-verifier 0.7.1 fails with "No CA certificates were loaded from the
//! system"). On Linux, when the system store is empty, the agents use the roots built into the program
//! instead (as before the platform verifier was turned on), and one line says so on stderr. A system with
//! at least one readable certificate keeps the platform verifier, so a company root certificate still works.
//!
//! The system proxy of Windows needs no code: ureq's `win-system-proxy` feature (Windows build only)
//! makes the default agent configuration read it when no `HTTPS_PROXY` variable is set.

use ureq::tls::{RootCerts, TlsConfig};

/// The TLS configuration every agent uses: rustls, with the operating system's certificate verifier
/// (on Linux, the built-in roots when the system has no certificate at all, see the module text).
pub fn platform_tls() -> TlsConfig {
    TlsConfig::builder().root_certs(system_roots()).build()
}

/// The roots every agent trusts. Windows: always the system verifier.
#[cfg(not(target_os = "linux"))]
fn system_roots() -> RootCerts {
    RootCerts::PlatformVerifier
}

/// The roots every agent trusts. Linux: the system verifier, or the built-in roots when the system store
/// has no certificate. The system store is read once for the whole run, and the fallback is said once.
#[cfg(target_os = "linux")]
fn system_roots() -> RootCerts {
    use std::sync::OnceLock;
    static CHOICE: OnceLock<bool> = OnceLock::new();
    let use_system = *CHOICE.get_or_init(|| {
        let found = system_certificate_count();
        let use_system = choose_roots(found) == RootChoice::System;
        if !use_system {
            eprintln!("{FALLBACK_NOTE}");
        }
        use_system
    });
    if use_system {
        RootCerts::PlatformVerifier
    } else {
        RootCerts::WebPki
    }
}

/// How many usable CA certificates the system store holds. This is the same loader the platform verifier
/// uses (same bundle files and the same SSL_CERT_FILE / SSL_CERT_DIR variables), and a certificate counts
/// only when rustls can parse it, as the verifier does (`add_parsable_certificates`). So a store that holds
/// only broken certificates counts as empty here, as it is for the verifier, and the built-in roots are
/// used instead of every HTTPS request failing.
#[cfg(target_os = "linux")]
fn system_certificate_count() -> usize {
    let mut store = rustls::RootCertStore::empty();
    let (parsed, _skipped) =
        store.add_parsable_certificates(rustls_native_certs::load_native_certs().certs);
    parsed
}

/// Which roots to trust.
#[cfg(any(target_os = "linux", test))]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RootChoice {
    /// The operating system's certificates (platform verifier).
    System,
    /// The roots built into the program (WebPki).
    BuiltIn,
}

/// The one line said when the built-in roots are used.
#[cfg(any(target_os = "linux", test))]
const FALLBACK_NOTE: &str = "NOTE: This system has no usable CA certificates (none installed, or none that can be read), so the launcher trusts the certificate roots built into the program for HTTPS.";

/// The choice for a system store that holds `system_certificates` certificates. Kept apart from the
/// reading of the store so a test can inject any count.
#[cfg(any(target_os = "linux", test))]
fn choose_roots(system_certificates: usize) -> RootChoice {
    if system_certificates == 0 {
        RootChoice::BuiltIn
    } else {
        RootChoice::System
    }
}

/// A failed request in the player's words when the server's certificate was refused, otherwise `raw` itself.
/// ureq hands rustls' own text through (`io: invalid peer certificate: UnknownIssuer`); the player gets a
/// sentence that says what happened and what to check, and the technical text stays at the end for whoever
/// helps. The detail comes from the server's certificate, so control characters are dropped and it is cut.
pub(crate) fn plain_request_text(raw: String) -> String {
    let Some(at) = raw.find("invalid peer certificate") else {
        return raw;
    };
    let detail: String = raw[at..]
        .trim_end_matches('.')
        .chars()
        .filter(|c| !c.is_control())
        .take(300)
        .collect();
    let lower = detail.to_ascii_lowercase();
    let what = if lower.contains("unknownissuer") {
        "This computer does not trust the security certificate of that server, because no authority it knows signed it. Check the address. On a work, school or public network, that network may be replacing secure connections."
    } else if lower.contains("not valid for name") || lower.contains("notvalidforname") {
        "The security certificate of that server is made out for a different name than the one in the address. Check the address."
    } else if lower.contains("not valid yet") || lower.contains("notvalidyet") {
        "The security certificate of that server is not valid yet. Check the date and time of this computer."
    } else if lower.contains("expired") {
        "The security certificate of that server has run out. If the date and time of this computer are right, the server's owner has to renew it."
    } else if lower.contains("revoked") {
        "The security certificate of that server was withdrawn by the authority that signed it."
    } else {
        "This computer did not accept the security certificate of that server."
    };
    format!("{what} (Technical detail: {detail}.)")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_empty_system_store_selects_the_built_in_roots() {
        assert_eq!(choose_roots(0), RootChoice::BuiltIn);
    }

    #[test]
    fn a_system_store_with_certificates_keeps_the_platform_verifier() {
        assert_eq!(choose_roots(1), RootChoice::System);
        assert_eq!(choose_roots(140), RootChoice::System);
    }

    #[test]
    fn the_fallback_note_is_one_plain_line() {
        assert!(!FALLBACK_NOTE.contains('\n'));
        assert!(FALLBACK_NOTE.starts_with("NOTE: "));
    }

    /// The shared config follows the real choice: the platform verifier unless this Linux system has an
    /// empty store (the machine running the test decides, so both answers are accepted, but they must
    /// match what the system store holds).
    #[test]
    fn the_shared_tls_config_matches_what_the_system_store_holds() {
        #[cfg(not(target_os = "linux"))]
        assert!(matches!(
            platform_tls().root_certs(),
            RootCerts::PlatformVerifier
        ));
        #[cfg(target_os = "linux")]
        match choose_roots(system_certificate_count()) {
            RootChoice::System => assert!(matches!(
                platform_tls().root_certs(),
                RootCerts::PlatformVerifier
            )),
            RootChoice::BuiltIn => {
                assert!(matches!(platform_tls().root_certs(), RootCerts::WebPki))
            }
        }
    }
    #[test]
    fn a_refused_certificate_is_said_in_plain_words_with_the_detail_kept() {
        let unknown =
            plain_request_text("io: invalid peer certificate: UnknownIssuer.".to_string());
        assert!(
            unknown.starts_with("This computer does not trust the security certificate"),
            "{unknown}"
        );
        assert!(
            unknown.ends_with("(Technical detail: invalid peer certificate: UnknownIssuer.)"),
            "{unknown}"
        );
        assert!(!unknown.contains("io:"), "{unknown}");
        let name = plain_request_text(
            "io: invalid peer certificate: certificate not valid for name \"localhost\"; certificate is only valid for IpAddress(127.0.0.1)".to_string(),
        );
        assert!(
            name.contains("different name than the one in the address"),
            "{name}"
        );
        assert!(name.contains("\"localhost\""), "{name}");
    }

    #[test]
    fn a_certificate_that_ran_out_and_one_not_valid_yet_are_told_apart() {
        let old = plain_request_text("io: invalid peer certificate: certificate expired: verification time 5 (UNIX), but certificate is not valid after 3 (UNIX)".to_string());
        let young = plain_request_text("io: invalid peer certificate: certificate not valid yet: verification time 3 (UNIX), but certificate is not valid before 5 (UNIX)".to_string());
        assert!(old.contains("has run out"), "{old}");
        assert!(young.contains("is not valid yet"), "{young}");
        let revoked = plain_request_text("io: invalid peer certificate: Revoked".to_string());
        assert!(revoked.contains("withdrawn"), "{revoked}");
        let other = plain_request_text("io: invalid peer certificate: BadSignature".to_string());
        assert!(other.starts_with("This computer did not accept"), "{other}");
    }

    #[test]
    fn other_failures_come_back_unchanged() {
        for raw in [
            "io: Connection refused (os error 111)",
            "timed out reading response",
            "",
        ] {
            assert_eq!(plain_request_text(raw.to_string()), raw);
        }
    }

    #[test]
    fn the_detail_of_a_hostile_certificate_has_no_control_characters_and_is_cut() {
        let hostile = format!(
            "io: invalid peer certificate: certificate not valid for name \"a\nb\"; {}",
            "x".repeat(2000)
        );
        let text = plain_request_text(hostile);
        assert!(!text.contains('\n'), "{text:?}");
        assert!(text.chars().count() < 700, "{}", text.chars().count());
    }
}
