//! Outbound TLS offers the hybrid post-quantum group first (see the `rustls`
//! dependency in the workspace `Cargo.toml`).
#![cfg(any(feature = "analytics", feature = "telegram", feature = "observability"))]

use rustls::NamedGroup;

#[test]
fn aws_lc_rs_provider_prefers_x25519mlkem768() {
    let provider = rustls::crypto::aws_lc_rs::default_provider();
    let first = provider.kx_groups.first().expect("kx groups").name();
    assert_eq!(first, NamedGroup::X25519MLKEM768);
}

#[test]
fn default_client_config_prefers_x25519mlkem768() {
    // Default-provider resolution, as reqwest does it. rustls 0.23.49 deprecates
    // `builder()` in favour of `builder_with_provider()`, but the deprecated path is
    // exactly the one that resolves the provider from crate features.
    #[expect(deprecated)]
    let config = rustls::ClientConfig::builder();
    let first = config.crypto_provider().kx_groups[0].name();
    assert_eq!(first, NamedGroup::X25519MLKEM768);
}
