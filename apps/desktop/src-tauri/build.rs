use base64::{engine::general_purpose::STANDARD, Engine};

fn main() {
    // This is the only signing input the build is allowed to embed. Reject a
    // misconfigured secret before passing anything to rustc or its logs.
    println!("cargo:rerun-if-env-changed=OPENSUI_UPDATER_PUBLIC_KEY");
    let key = std::env::var("OPENSUI_UPDATER_PUBLIC_KEY").unwrap_or_default();
    if !key.is_empty() {
        let valid = STANDARD
            .decode(&key)
            .ok()
            .and_then(|bytes| String::from_utf8(bytes).ok())
            .is_some_and(|text| {
                text.starts_with("untrusted comment: minisign public key")
                    && text.lines().count() == 2
                    && minisign_verify::PublicKey::decode(&text).is_ok()
            });
        assert!(valid, "Expected a Tauri updater public key");
    }
    println!("cargo:rustc-env=OPENSUI_PINNED_UPDATER_KEY={key}");
    tauri_build::build();
}
