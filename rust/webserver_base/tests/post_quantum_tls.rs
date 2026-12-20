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
