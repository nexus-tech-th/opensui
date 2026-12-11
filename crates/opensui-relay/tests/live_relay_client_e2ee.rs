use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use opensui_connect::identity::{
    DeviceIdentityV1, DevicePlatform, IdentityKeypair, RevocationRecord,
};
use opensui_connect::pairing::{
    parse_pairing_qr_uri, PairingEngine, PairingPostCommitStage, PairingSessionConfig,
};
use opensui_connect::relay_client::{
    BoxedConnectFuture, PairingApprovalDecision, PairingApprovalHandler, RelayClient,
    RelayClientConfig, RelayPeerClient, RelayRpcHandler,
};
use opensui_connect::repo::ConnectRepository;
use opensui_connect::ConnectError;
use opensui_db::Database;
use opensui_relay::{build_app, RelayState};
use tokio::net::TcpListener;

async fn start_relay() -> (SocketAddr, tokio::task::JoinHandle<()>) {
    let state = RelayState::new("epoch-live-client-e2e");
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let app = build_app(state);
    let server = tokio::spawn(async move {
        axum::serve(
            listener,
            app.into_make_service_with_connect_info::<SocketAddr>(),
        )
        .await
        .unwrap();
    });
    (addr, server)
}

fn device_identity(identity: &IdentityKeypair, device_id: &str) -> DeviceIdentityV1 {
    DeviceIdentityV1 {
        device_id: device_id.to_string(),
        label: "Field Test iPhone".to_string(),
        platform: DevicePlatform::Ios,
        app_version: "0.1.0-test".to_string(),
        noise_public_key: identity.noise_public_key_b64(),
        signing_public_key: identity.signing_public_key_b64(),
    }
}

fn assert_not_visible(haystack: &[u8], plaintext: &[u8]) {
    assert!(
        !haystack
            .windows(plaintext.len())
            .any(|window| window == plaintext),
        "relay-visible bytes contain application plaintext"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn relay_clients_complete_real_pairing_e2ee_rpc_and_reject_revoked_devices() {
    let _ = tracing_subscriber::fmt().with_test_writer().try_init();
    let (addr, relay_server) = start_relay().await;
    let relay_url = format!("ws://{addr}/ws");

    let database = Database::connect_in_memory().await.unwrap();
    let control_plane_db = database.clone();
    let repository = ConnectRepository::new(database);
    let pairing_engine = Arc::new(PairingEngine::new());
    let host_identity = IdentityKeypair::generate();
    let environment_id = "env-live-e2e".to_string();
    let parent_scopes = vec!["rpc:read".to_string(), "rpc:write".to_string()];

    let mut pairing_config = PairingSessionConfig::new(
        environment_id.clone(),
        host_identity.noise_fingerprint(true),
    )
    .with_environment_noise_public_key(host_identity.noise_public_key_b64());
    pairing_config.relay_url = Some(relay_url.clone());
    pairing_config.scopes = parent_scopes.clone();
    pairing_config.requires_approval = true;
    let offer = pairing_engine.create_session(pairing_config).unwrap();
    let scanned_offer = parse_pairing_qr_uri(&offer.qr_uri).unwrap();
    assert_eq!(
        scanned_offer.environment_noise_public_key.as_deref(),
        Some(host_identity.noise_public_key_b64().as_str())
    );

    let agent = control_plane_db
        .create_agent(opensui_protocol::CreateAgentRequest {
            name: "Live pairing test".into(),
            role_title: "Orchestrator".into(),
            execution_role: opensui_protocol::ExecutionRole::Orchestrator,
            workspace_path: "/tmp/live-pairing-test".into(),
            standing_instructions: String::new(),
            droplet_config: opensui_protocol::SuiDropletConfig::default(),
            primary_provider: "mock".into(),
            primary_provider_instance_id: None,
            primary_model: "mock-model".into(),
            reasoning_effort: "medium".into(),
            backup_models: vec![],
            delegation_policy: opensui_protocol::DelegationPolicy::default(),
            access_policy: opensui_protocol::AccessPolicy::AskFirst,
            busy_message_mode: opensui_protocol::BusyMessageMode::Queue,
            handoff_token_cap: 8_000,
            auto_compact_threshold_pct: 75,
        })
        .await
        .unwrap();
    let approval_item = control_plane_db
        .create_attention_item_with_context(
            &agent.id,
            None,
            None,
            opensui_protocol::AttentionKind::DevicePairing,
            "Approve remote device pairing",
            "summary",
            &["Approve pairing".into(), "Reject pairing".into()],
            Some(serde_json::json!({
                "type":"device_pairing",
                "pairing_session_id":offer.session_id,
                "device_id":"dev-live-companion",
                "device_label":"Field Test iPhone",
                "platform":"ios",
                "requested_scopes":["rpc:read"],
                "sas":"UNVERIFIED-PRE-HANDSHAKE"
            })),
        )
        .await
        .unwrap();

    let observed_host_sas = Arc::new(Mutex::new(None::<String>));
    let observed_device_ids = Arc::new(Mutex::new(Vec::<String>::new()));
    let approval_sas = Arc::clone(&observed_host_sas);
    let approval_db = control_plane_db.clone();
    let approval_attention_id = approval_item.id.clone();
    let pairing_approver: PairingApprovalHandler = Arc::new(move |request| {
        let approval_sas = Arc::clone(&approval_sas);
        let approval_db = approval_db.clone();
        let approval_attention_id = approval_attention_id.clone();
        Box::pin(async move {
            assert_eq!(request.requested_scopes, vec!["rpc:read".to_string()]);
            assert_eq!(request.sas.replace('-', "").len(), 8);
            *approval_sas.lock().unwrap() = Some(request.sas.clone());
            approval_db
                .resolve_device_pairing_attention_item(
                    &approval_attention_id,
                    serde_json::json!({"choice":"Approve pairing"}),
                )
                .await
                .unwrap();
            Ok(PairingApprovalDecision {
                approved: true,
                attempt_id: Some(approval_attention_id),
            })
        }) as BoxedConnectFuture<PairingApprovalDecision>
    });
    let rpc_devices = Arc::clone(&observed_device_ids);
    let rpc_handler: RelayRpcHandler = Arc::new(move |device_id, plaintext| {
        let rpc_devices = Arc::clone(&rpc_devices);
        Box::pin(async move {
            rpc_devices.lock().unwrap().push(device_id);
            let mut response = b"host-secret-response:".to_vec();
            response.extend_from_slice(&plaintext);
            Ok(response)
        }) as BoxedConnectFuture<Vec<u8>>
    });

    let host_client = RelayClient::new(RelayClientConfig {
        relay_url: relay_url.clone(),
        environment_id: environment_id.clone(),
        environment_label: "Live Test Host".to_string(),
        identity: host_identity.clone(),
        pairing_engine: Arc::clone(&pairing_engine),
        pairing_actors: None,
        repository: repository.clone(),
        parent_scopes: parent_scopes.clone(),
        rpc_handler,
        pairing_approver,
        pairing_enrollment_outcome: None,
        initial_reconnect_delay: Duration::from_millis(10),
        max_reconnect_delay: Duration::from_millis(50),
        max_reconnect_attempts: Some(3),
        max_streams: 8,
    })
    .unwrap();
    let host_connection = host_client.connect().await.unwrap();
    let host_task = tokio::spawn(host_connection.run());

    let companion_identity = IdentityKeypair::generate();
    let companion = RelayPeerClient::new(
        relay_url.clone(),
        "companion-live-e2e",
        companion_identity.clone(),
    )
    .unwrap();
    let pairing_exchange = tokio::time::timeout(
        Duration::from_secs(8),
        companion.pair_with_offer_observed(
            &scanned_offer,
            device_identity(&companion_identity, "dev-live-companion"),
            vec!["rpc:read".to_string()],
            vec!["push".to_string()],
        ),
    )
    .await
    .expect("pairing timed out")
    .unwrap();
    for frame_bytes in &pairing_exchange.outbound_handshake_relay_frame_bytes {
        assert_not_visible(frame_bytes, b"Field Test iPhone");
        assert_not_visible(frame_bytes, b"dev-live-companion");
        assert_not_visible(frame_bytes, b"rpc:read");
    }
    let mut paired_session = pairing_exchange.session;

    assert_eq!(paired_session.sas().replace('-', "").len(), 8);
    assert!(paired_session
        .sas()
        .replace('-', "")
        .chars()
        .all(|c| "0123456789ABCDEFGHJKMNPQRSTVWXYZ".contains(c)));
    let host_sas = observed_host_sas
        .lock()
        .unwrap()
        .clone()
        .expect("host approval observed transcript SAS");
    assert_eq!(
        paired_session.sas(),
        host_sas,
        "host and companion derive the same real Noise transcript SAS"
    );
    let grant = paired_session
        .host_hello()
        .device_grant
        .clone()
        .expect("initial pairing returns a signed device grant");
    assert_eq!(
        paired_session
            .ack_confirm()
            .as_ref()
            .map(|c| c.post_commit_stage.as_str()),
        Some("device_acknowledged")
    );
    let snap_after_ack = repository
        .pairing_outcome_snapshot(&offer.session_id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        snap_after_ack.post_commit_stage,
        Some(PairingPostCommitStage::DeviceAcknowledged)
    );
    assert_eq!(grant.device_id, "dev-live-companion");
    assert_eq!(grant.scopes, vec!["rpc:read".to_string()]);

    let request_plaintext = b"client-secret-rpc-payload-live".to_vec();
    let exchange = paired_session
        .rpc_observed(request_plaintext.clone())
        .await
        .unwrap();
    let expected_response = b"host-secret-response:client-secret-rpc-payload-live".to_vec();
    assert_eq!(exchange.response, expected_response);
    assert_not_visible(&exchange.request_ciphertext, &request_plaintext);
    assert_not_visible(&exchange.request_relay_frame_bytes, &request_plaintext);
    assert_not_visible(&exchange.response_ciphertext, &expected_response);
    assert_not_visible(&exchange.request_relay_frame_bytes, b"rpc:read");
    paired_session.close().await.unwrap();

    // The signed grant plus the device's real static Noise key can reconnect without
    // consuming another pairing offer. This proves enrollment persisted real key material.
    let companion_reconnect = RelayPeerClient::new(
        relay_url.clone(),
        "companion-live-reconnect",
        companion_identity.clone(),
    )
    .unwrap();
    let mut resumed = companion_reconnect
        .connect_paired_device(
            &environment_id,
            &host_identity.noise_public_key_b64(),
            &host_identity.noise_fingerprint(true),
            grant.clone(),
            vec!["push".to_string()],
        )
        .await
        .unwrap();
    let resumed_response = resumed.rpc(b"post-pairing-ping".to_vec()).await.unwrap();
    let snap_after_reconnect = repository
        .pairing_outcome_snapshot(&offer.session_id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        snap_after_reconnect.post_commit_stage,
        Some(PairingPostCommitStage::Ready)
    );
    assert_eq!(
        resumed_response,
        b"host-secret-response:post-pairing-ping".to_vec()
    );

    // Once the host signs and persists revocation, the already-open Noise session must
    // not remain an application-authority bypass: its next RPC is rejected and closed.
    let revocation = RevocationRecord::issue(
        &host_identity,
        environment_id.clone(),
        Some(grant.device_id.clone()),
        Some(grant.noise_key_fingerprint.clone()),
        "live test revocation",
    )
    .unwrap();
    repository.revoke_device(&revocation).await.unwrap();
    let active_after_revocation = resumed.rpc(b"must-not-reach-host".to_vec()).await;
    match active_after_revocation {
        Err(ConnectError::RemoteDeviceRejected) => {}
        Err(err) => panic!("active revoked session failed with wrong error: {err:?}"),
        Ok(_) => panic!("active revoked session unexpectedly completed an RPC"),
    }
    drop(resumed);

    let rejected = companion_reconnect
        .connect_paired_device(
            &environment_id,
            &host_identity.noise_public_key_b64(),
            &host_identity.noise_fingerprint(true),
            grant,
            vec!["push".to_string()],
        )
        .await;
    match rejected {
        Err(ConnectError::RemoteDeviceRejected) => {}
        Err(err) => panic!("revoked device reconnect failed with wrong error: {err:?}"),
        Ok(_) => panic!("revoked device reconnect unexpectedly succeeded"),
    }

    let device_ids = observed_device_ids.lock().unwrap().clone();
    assert_eq!(
        device_ids,
        vec![
            "dev-live-companion".to_string(),
            "dev-live-companion".to_string()
        ],
        "only pre-revocation encrypted RPCs reached the application handler"
    );

    host_task.abort();
    relay_server.abort();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn relay_disconnect_before_ack_preserves_enrollment_committed_floor_until_reconnect_ready() {
    let _ = tracing_subscriber::fmt().with_test_writer().try_init();
    let (addr, relay_server) = start_relay().await;
    let relay_url = format!("ws://{addr}/ws");

    let database = Database::connect_in_memory().await.unwrap();
    let repository = ConnectRepository::new(database);
    let pairing_engine = Arc::new(PairingEngine::new());
    let host_identity = IdentityKeypair::generate();
    let environment_id = "env-floor-e2e".to_string();
    let parent_scopes = vec!["rpc:read".to_string()];

    let mut pairing_config = PairingSessionConfig::new(
        environment_id.clone(),
        host_identity.noise_fingerprint(true),
    )
    .with_environment_noise_public_key(host_identity.noise_public_key_b64());
    pairing_config.relay_url = Some(relay_url.clone());
    pairing_config.scopes = parent_scopes.clone();
    pairing_config.requires_approval = true;
    let offer = pairing_engine.create_session(pairing_config).unwrap();
    let scanned_offer = parse_pairing_qr_uri(&offer.qr_uri).unwrap();

    let host_client = RelayClient::new(RelayClientConfig {
        relay_url: relay_url.clone(),
        environment_id: environment_id.clone(),
        environment_label: "Floor Host".to_string(),
        identity: host_identity.clone(),
        pairing_engine: Arc::clone(&pairing_engine),
        pairing_actors: None,
        repository: repository.clone(),
        parent_scopes: parent_scopes.clone(),
        rpc_handler: Arc::new(|_, _| Box::pin(async { Ok(b"pong".to_vec()) })),
        pairing_approver: Arc::new(|_| {
            Box::pin(async {
                Ok(PairingApprovalDecision {
                    approved: true,
                    attempt_id: None,
                })
            })
        }),
        pairing_enrollment_outcome: None,
        initial_reconnect_delay: Duration::from_millis(10),
        max_reconnect_delay: Duration::from_millis(50),
        max_reconnect_attempts: Some(3),
        max_streams: 8,
    })
    .unwrap();
    let host_connection = host_client.connect().await.unwrap();
    let host_task = tokio::spawn(host_connection.run());

    let companion_identity = IdentityKeypair::generate();
    let companion = RelayPeerClient::new(
        relay_url.clone(),
        "companion-floor",
        companion_identity.clone(),
    )
    .unwrap();

    // Companion disconnects cleanly right after receiving SecureHostHelloV1 without sending ack.
    let exchange = tokio::time::timeout(
        Duration::from_secs(8),
        companion.pair_with_offer_without_ack(
            &scanned_offer,
            device_identity(&companion_identity, "dev-floor-companion"),
            vec!["rpc:read".to_string()],
            vec![],
        ),
    )
    .await
    .unwrap()
    .unwrap();
    assert!(exchange.session.ack_confirm().is_none());
    let grant = exchange
        .session
        .host_hello()
        .device_grant
        .clone()
        .expect("host hello returned device grant");
    exchange.session.close().await.unwrap();
    tokio::time::sleep(Duration::from_millis(50)).await;

    // SQLite preserves `enrollment_committed` as the durable recovery floor across disconnect.
    let floor_snap = repository
        .pairing_outcome_snapshot(&offer.session_id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        floor_snap.post_commit_stage,
        Some(PairingPostCommitStage::EnrollmentCommitted)
    );
    assert!(!floor_snap.device_acknowledged);
    assert!(!floor_snap.ready);

    // First authenticated reconnect promotes `enrollment_committed` directly -> `ready`.
    let companion_reconnect =
        RelayPeerClient::new(relay_url, "companion-floor-reconnect", companion_identity).unwrap();
    let mut resumed = companion_reconnect
        .connect_paired_device(
            &environment_id,
            &host_identity.noise_public_key_b64(),
            &host_identity.noise_fingerprint(true),
            grant,
            vec![],
        )
        .await
        .unwrap();
    assert_eq!(resumed.rpc(b"ping".to_vec()).await.unwrap(), b"pong");

    let ready_snap = repository
        .pairing_outcome_snapshot(&offer.session_id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        ready_snap.post_commit_stage,
        Some(PairingPostCommitStage::Ready)
    );
    assert!(ready_snap.ready);

    host_task.abort();
    relay_server.abort();
}
