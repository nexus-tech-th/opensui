use std::collections::BTreeMap;

use chrono::Utc;
use opensui_acp::{AcpAgentLaunch, AcpDistributionKind, AcpRegistryManager, InstalledAcpAgent};

fn install_record(agent_id: &str, install_dir: std::path::PathBuf) -> InstalledAcpAgent {
    InstalledAcpAgent {
        agent_id: agent_id.into(),
        active: AcpAgentLaunch {
            version: "1.0.0".into(),
            distribution_kind: AcpDistributionKind::Binary,
            program: "demo-agent".into(),
            args: vec![],
            env: BTreeMap::new(),
            install_dir: Some(install_dir),
            checksum_verified: true,
            observed_sha256: None,
        },
        previous: None,
        updated_at: Utc::now(),
    }
}

#[test]
fn uninstall_removes_only_contained_install_directory_and_installed_record() {
    let tmp = tempfile::tempdir().unwrap();
    let manager = AcpRegistryManager::new(tmp.path());
    let registry = manager.registry_dir();
    let install_dir = registry.join("agents/demo-agent/1.0.0");
    std::fs::create_dir_all(&install_dir).unwrap();
    std::fs::write(install_dir.join("agent-binary"), b"binary").unwrap();
    std::fs::create_dir_all(&registry).unwrap();
    let mut installed = std::collections::HashMap::new();
    installed.insert(
        "demo-agent".to_string(),
        install_record("demo-agent", install_dir.clone()),
    );
    std::fs::write(
        registry.join("installed.json"),
        serde_json::to_string_pretty(&installed).unwrap(),
    )
    .unwrap();

    assert!(manager.uninstall_agent("demo-agent").unwrap());
    assert!(!install_dir.exists());
    let remaining: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(registry.join("installed.json")).unwrap())
            .unwrap();
    assert!(remaining.as_object().unwrap().is_empty());
    assert!(!manager.uninstall_agent("demo-agent").unwrap());
}

#[cfg(unix)]
#[test]
fn uninstall_rejects_symlink_install_dir_escape_before_deleting_anything() {
    let tmp = tempfile::tempdir().unwrap();
    let manager = AcpRegistryManager::new(tmp.path());
    let registry = manager.registry_dir();
    std::fs::create_dir_all(&registry).unwrap();
    let outside = tmp.path().join("outside");
    std::fs::create_dir_all(&outside).unwrap();
    std::fs::write(outside.join("keep.txt"), b"keep").unwrap();
    let link = registry.join("agents/escape-agent/1.0.0");
    std::fs::create_dir_all(link.parent().unwrap()).unwrap();
    std::os::unix::fs::symlink(&outside, &link).unwrap();
    let mut installed = std::collections::HashMap::new();
    installed.insert(
        "escape-agent".to_string(),
        install_record("escape-agent", link),
    );
    std::fs::write(
        registry.join("installed.json"),
        serde_json::to_string_pretty(&installed).unwrap(),
    )
    .unwrap();

    let err = manager
        .uninstall_agent("escape-agent")
        .unwrap_err()
        .to_string();
    assert!(err.contains("escapes registry root"), "{err}");
    assert!(outside.join("keep.txt").is_file());
}

#[test]
fn override_update_supports_disable_pin_clear_and_atomic_reset() {
    let tmp = tempfile::tempdir().unwrap();
    let manager = AcpRegistryManager::new(tmp.path());
    let updated = manager
        .update_agent_override("demo-agent", Some(true), Some(Some("2.3.4".into())), false)
        .unwrap()
        .unwrap();
    assert!(updated.disabled);
    assert_eq!(updated.pinned_version.as_deref(), Some("2.3.4"));

    let raw = std::fs::read_to_string(manager.registry_dir().join("overrides.json")).unwrap();
    assert!(raw.contains("\"disabled\": true"), "{raw}");
    assert!(raw.contains("2.3.4"), "{raw}");

    let cleared = manager
        .update_agent_override("demo-agent", None, Some(None), false)
        .unwrap()
        .unwrap();
    assert!(cleared.pinned_version.is_none());
    assert!(cleared.disabled);

    let removed = manager
        .update_agent_override("demo-agent", None, None, true)
        .unwrap();
    assert!(removed.is_some());
    assert!(manager
        .update_agent_override("demo-agent", None, None, false)
        .unwrap()
        .is_none());
}

#[test]
fn auto_install_on_use_is_runtime_toggleable() {
    let tmp = tempfile::tempdir().unwrap();
    let manager = AcpRegistryManager::new(tmp.path());
    manager.set_auto_install_on_use(false);
    assert!(!manager.auto_install_on_use());
    manager.set_auto_install_on_use(true);
    assert!(manager.auto_install_on_use());
}
