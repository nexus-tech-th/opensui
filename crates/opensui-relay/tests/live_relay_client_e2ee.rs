use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use opensui_connect::identity::{
    DeviceIdentityV1, DevicePlatform, IdentityKeypair, RevocationRecord,
};
use opensui_connect::noise::PairingPsk;
use opensui_connect::pairing::{
    parse_pairing_qr_uri, PairingEngine, PairingPostCommitStage, PairingSessionConfig,
    PairingSessionStatus, ScannedPairingOffer,
};
use opensui_connect::pairing_actor::PairingActorRegistry;
use opensui_connect::relay_client::{
    BoxedConnectFuture, PairingApprovalDecision, PairingApprovalHandler, RelayClient,
    RelayClientConfig, RelayPeerClient, RelayRpcHandler,
};
use opensui_connect::relay_frames::{
    RelayCloseReason, RelayFrame, DEFAULT_MAX_CHUNK_BYTES, RELAY_FRAME_VERSION,
};
use opensui_connect::repo::{ConnectRepository, NewPairingSessionMetadata};
use opensui_connect::ConnectError;
use opensui_db::Database;
use opensui_relay::control::{derive_mailbox_id, RelayControlMessage, RELAY_CONTROL_VERSION};
use opensui_relay::{build_app, RelayState};
use tokio::net::TcpListener;
use tokio_tungstenite::connect_async;
use tokio_tungstenite::tungstenite::Message;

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
    repository
        .insert_pairing_session_metadata_with_id(
            &offer.session_id,
            NewPairingSessionMetadata {
                environment_id: environment_id.clone(),
                code_hash: None,
                lookup_key_hash: Some(offer.lookup_key_hash.clone()),
                psk_secret_ref: format!("vault://test/{}", offer.session_id),
                routes: serde_json::json!([]),
                scopes: parent_scopes.clone(),
                requires_approval: offer.requires_approval,
                expires_at: offer.expires_at,
            },
            offer.session_generation,
        )
        .await
        .unwrap();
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
            target_environment_id: None,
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
    repository
        .insert_pairing_session_metadata_with_id(
            &offer.session_id,
            NewPairingSessionMetadata {
                environment_id: environment_id.clone(),
                code_hash: None,
                lookup_key_hash: Some(offer.lookup_key_hash.clone()),
                psk_secret_ref: format!("vault://test/{}", offer.session_id),
                routes: serde_json::json!([]),
                scopes: parent_scopes.clone(),
                requires_approval: offer.requires_approval,
                expires_at: offer.expires_at,
            },
            offer.session_generation,
        )
        .await
        .unwrap();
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

type TestWs =
    tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;

async fn raw_connect_client(url: &str, client_instance_id: &str) -> TestWs {
    let (mut ws, _) = connect_async(url).await.unwrap();
    let hello = loop {
        match ws.next().await.expect("relay hello").unwrap() {
            Message::Text(text) => {
                break serde_json::from_str::<RelayControlMessage>(&text).unwrap()
            }
            Message::Ping(_) | Message::Pong(_) => continue,
            other => panic!("unexpected ws message before server hello: {other:?}"),
        }
    };
    assert!(matches!(hello, RelayControlMessage::ServerHello { .. }));
    let register = RelayControlMessage::RegisterClient {
        v: RELAY_CONTROL_VERSION,
        client_instance_id: client_instance_id.to_string(),
    };
    ws.send(Message::Text(
        serde_json::to_string(&register).unwrap().into(),
    ))
    .await
    .unwrap();
    let ack = loop {
        match ws.next().await.expect("relay register ack").unwrap() {
            Message::Text(text) => {
                break serde_json::from_str::<RelayControlMessage>(&text).unwrap()
            }
            Message::Ping(_) | Message::Pong(_) => continue,
            other => panic!("unexpected ws message waiting for register ack: {other:?}"),
        }
    };
    assert!(matches!(
        ack,
        RelayControlMessage::RegisterClientAck { accepted: true, .. }
    ));
    ws
}

async fn raw_read_frame(ws: &mut TestWs) -> Option<RelayFrame> {
    loop {
        match ws.next().await? {
            Ok(Message::Binary(bytes)) => return Some(RelayFrame::decode(&bytes).unwrap()),
            Ok(Message::Ping(_)) | Ok(Message::Pong(_)) => continue,
            Ok(Message::Close(_)) => return None,
            Ok(other) => panic!("unexpected relay frame ws message: {other:?}"),
            Err(_) => return None,
        }
    }
}

async fn insert_test_pairing_metadata(
    repository: &ConnectRepository,
    offer: &opensui_connect::PairingOffer,
    environment_id: &str,
    scopes: &[String],
) {
    repository
        .insert_pairing_session_metadata_with_id(
            &offer.session_id,
            NewPairingSessionMetadata {
                environment_id: environment_id.to_string(),
                code_hash: None,
                lookup_key_hash: Some(offer.lookup_key_hash.clone()),
                psk_secret_ref: format!("vault://test/{}", offer.session_id),
                routes: serde_json::json!([]),
                scopes: scopes.to_vec(),
                requires_approval: offer.requires_approval,
                expires_at: offer.expires_at,
            },
            offer.session_generation,
        )
        .await
        .unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn live_relay_pre_auth_disconnect_and_wrong_psk_stay_bounded_until_attempt_cap() {
    let _ = tracing_subscriber::fmt().with_test_writer().try_init();
    let (addr, relay_server) = start_relay().await;
    let relay_url = format!("ws://{addr}/ws");

    let database = Database::connect_in_memory().await.unwrap();
    let repository = ConnectRepository::new(database);
    let pairing_engine = Arc::new(PairingEngine::new());
    let pairing_actors = Arc::new(PairingActorRegistry::new(
        Arc::clone(&pairing_engine),
        repository.clone(),
    ));
    let host_identity = IdentityKeypair::generate();
    let environment_id = "env-adversarial-p1-1".to_string();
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
    insert_test_pairing_metadata(&repository, &offer, &environment_id, &parent_scopes).await;
    let scanned_offer = parse_pairing_qr_uri(&offer.qr_uri).unwrap();

    let host_client = RelayClient::new(RelayClientConfig {
        relay_url: relay_url.clone(),
        environment_id: environment_id.clone(),
        environment_label: "Adversarial P1-1 Host".to_string(),
        identity: host_identity.clone(),
        pairing_engine: Arc::clone(&pairing_engine),
        pairing_actors: Some(Arc::clone(&pairing_actors)),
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

    let mailbox_id = derive_mailbox_id(
        &host_identity.noise_public_key_b64(),
        "epoch-live-client-e2e",
    )
    .unwrap();

    // 1. Unauthenticated peer/relay opens streams targeting valid `pairing_session_id`
    // and immediately closes before Noise/PSK (2 attempts). Must NOT burn or disconnect session.
    let mut attacker_ws = raw_connect_client(&relay_url, "adversarial-relay-peer").await;
    for stream_id in 1..=2u64 {
        let open = RelayFrame::Open {
            v: RELAY_FRAME_VERSION,
            mailbox_id: mailbox_id.clone(),
            stream_id,
            client_instance_id: "adversarial-relay-peer".to_string(),
            pairing_session_id: Some(offer.session_id.clone()),
            max_chunk_bytes: DEFAULT_MAX_CHUNK_BYTES,
        };
        attacker_ws
            .send(Message::Binary(open.encode().unwrap().into()))
            .await
            .unwrap();
        let ack = raw_read_frame(&mut attacker_ws).await.unwrap();
        assert!(matches!(
            ack,
            RelayFrame::OpenAck {
                stream_id: ack_id,
                accepted: true,
                error: None
            } if ack_id == stream_id
        ));
        let close = RelayFrame::Close {
            stream_id,
            reason: RelayCloseReason::Normal,
        };
        attacker_ws
            .send(Message::Binary(close.encode().unwrap().into()))
            .await
            .unwrap();
    }
    tokio::time::sleep(Duration::from_millis(50)).await;

    // 2. Wrong-PSK Noise client makes 2 failed attempts (total 4 < 5 cap).
    let wrong_psk_identity = IdentityKeypair::generate();
    let wrong_psk_peer = RelayPeerClient::new(
        relay_url.clone(),
        "wrong-psk-peer",
        wrong_psk_identity.clone(),
    )
    .unwrap();
    let mut bad_offer: ScannedPairingOffer = scanned_offer.clone();
    bad_offer.psk = PairingPsk::from_bytes([0x5au8; 32]);
    for idx in 0..2 {
        let err = tokio::time::timeout(
            Duration::from_secs(5),
            wrong_psk_peer.pair_with_offer(
                &bad_offer,
                device_identity(&wrong_psk_identity, &format!("wrong-psk-dev-{idx}")),
                vec!["rpc:read".to_string()],
                vec![],
            ),
        )
        .await
        .expect("wrong psk attempt timed out")
        .err()
        .expect("wrong psk attempt unexpectedly succeeded");
        assert!(
            matches!(
                err,
                ConnectError::RemoteStreamClosed
                    | ConnectError::RemoteDeviceRejected
                    | ConnectError::Noise(_)
                    | ConnectError::RelayProtocol(_)
            ),
            "unexpected error on wrong psk attempt: {err:?}"
        );
    }
    tokio::time::sleep(Duration::from_millis(50)).await;

    // Session MUST still be Pending, NEVER terminated with `"disconnected"`.
    assert_eq!(
        pairing_engine.status(&offer.session_id).unwrap(),
        PairingSessionStatus::Pending
    );
    assert!(repository
        .pairing_outcome_snapshot(&offer.session_id)
        .await
        .unwrap()
        .is_none());

    // 3. Legitimate companion with the real PSK (5th attempt) still pairs cleanly!
    let companion_identity = IdentityKeypair::generate();
    let companion = RelayPeerClient::new(
        relay_url.clone(),
        "legitimate-companion",
        companion_identity.clone(),
    )
    .unwrap();
    let exchange = tokio::time::timeout(
        Duration::from_secs(8),
        companion.pair_with_offer_observed(
            &scanned_offer,
            device_identity(&companion_identity, "dev-legit-after-preauth-noise"),
            vec!["rpc:read".to_string()],
            vec![],
        ),
    )
    .await
    .expect("legitimate pairing timed out")
    .unwrap();
    let mut session = exchange.session;
    assert_eq!(session.rpc(b"ping".to_vec()).await.unwrap(), b"pong");

    let _ = attacker_ws.close(None).await;
    host_task.abort();
    relay_server.abort();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn live_relay_pre_auth_disconnects_respect_bounded_five_attempt_cap() {
    let _ = tracing_subscriber::fmt().with_test_writer().try_init();
    let (addr, relay_server) = start_relay().await;
    let relay_url = format!("ws://{addr}/ws");

    let database = Database::connect_in_memory().await.unwrap();
    let repository = ConnectRepository::new(database);
    let pairing_engine = Arc::new(PairingEngine::new());
    let pairing_actors = Arc::new(PairingActorRegistry::new(
        Arc::clone(&pairing_engine),
        repository.clone(),
    ));
    let host_identity = IdentityKeypair::generate();
    let environment_id = "env-adversarial-cap".to_string();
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
    insert_test_pairing_metadata(&repository, &offer, &environment_id, &parent_scopes).await;
    let scanned_offer = parse_pairing_qr_uri(&offer.qr_uri).unwrap();

    let host_client = RelayClient::new(RelayClientConfig {
        relay_url: relay_url.clone(),
        environment_id: environment_id.clone(),
        environment_label: "Cap Host".to_string(),
        identity: host_identity.clone(),
        pairing_engine: Arc::clone(&pairing_engine),
        pairing_actors: Some(Arc::clone(&pairing_actors)),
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

    let mailbox_id = derive_mailbox_id(
        &host_identity.noise_public_key_b64(),
        "epoch-live-client-e2e",
    )
    .unwrap();
    let mut attacker_ws = raw_connect_client(&relay_url, "cap-attacker").await;
    for stream_id in 1..=5u64 {
        let open = RelayFrame::Open {
            v: RELAY_FRAME_VERSION,
            mailbox_id: mailbox_id.clone(),
            stream_id,
            client_instance_id: "cap-attacker".to_string(),
            pairing_session_id: Some(offer.session_id.clone()),
            max_chunk_bytes: DEFAULT_MAX_CHUNK_BYTES,
        };
        attacker_ws
            .send(Message::Binary(open.encode().unwrap().into()))
            .await
            .unwrap();
        let ack = raw_read_frame(&mut attacker_ws).await.unwrap();
        assert!(matches!(ack, RelayFrame::OpenAck { accepted: true, .. }));
        let close = RelayFrame::Close {
            stream_id,
            reason: RelayCloseReason::Normal,
        };
        attacker_ws
            .send(Message::Binary(close.encode().unwrap().into()))
            .await
            .unwrap();
    }

    // Wait for the 5th failed pre-auth attempt to exhaust the session via the actor.
    let exhausted = tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            if let Ok(Some(snap)) = repository.pairing_outcome_snapshot(&offer.session_id).await {
                if snap.status == "failed" {
                    return snap;
                }
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("session did not transition to failed after 5 pre-auth attempts");
    assert_eq!(exhausted.status, "failed");
    assert_ne!(exhausted.cause.as_deref(), Some("disconnected"));

    // 6th legitimate attempt must fail closed.
    let companion_identity = IdentityKeypair::generate();
    let companion = RelayPeerClient::new(
        relay_url.clone(),
        "late-companion",
        companion_identity.clone(),
    )
    .unwrap();
    let err = tokio::time::timeout(
        Duration::from_secs(5),
        companion.pair_with_offer(
            &scanned_offer,
            device_identity(&companion_identity, "dev-after-cap-exhausted"),
            vec!["rpc:read".to_string()],
            vec![],
        ),
    )
    .await
    .expect("post-cap attempt timed out")
    .err()
    .expect("post-cap attempt unexpectedly succeeded");
    assert!(
        matches!(
            err,
            ConnectError::RemoteStreamClosed
                | ConnectError::RemoteDeviceRejected
                | ConnectError::RelayProtocol(_)
                | ConnectError::Noise(_)
        ),
        "unexpected error after cap exhausted: {err:?}"
    );

    let _ = attacker_ws.close(None).await;
    host_task.abort();
    relay_server.abort();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn live_relay_unknown_pairing_session_spawns_zero_actors_and_zero_orphan_rows() {
    let _ = tracing_subscriber::fmt().with_test_writer().try_init();
    let (addr, relay_server) = start_relay().await;
    let relay_url = format!("ws://{addr}/ws");

    let database = Database::connect_in_memory().await.unwrap();
    let repository = ConnectRepository::new(database);
    let pairing_engine = Arc::new(PairingEngine::new());
    let pairing_actors = Arc::new(PairingActorRegistry::new(
        Arc::clone(&pairing_engine),
        repository.clone(),
    ));
    let host_identity = IdentityKeypair::generate();
    let environment_id = "env-unknown-session-e2e".to_string();

    let host_client = RelayClient::new(RelayClientConfig {
        relay_url: relay_url.clone(),
        environment_id,
        environment_label: "Unknown Session Host".to_string(),
        identity: host_identity.clone(),
        pairing_engine: Arc::clone(&pairing_engine),
        pairing_actors: Some(Arc::clone(&pairing_actors)),
        repository: repository.clone(),
        parent_scopes: vec!["rpc:read".to_string()],
        rpc_handler: Arc::new(|_, _| Box::pin(async { Ok(b"pong".to_vec()) })),
        pairing_approver: Arc::new(|_| {
            Box::pin(async {
                Ok(PairingApprovalDecision {
                    approved: false,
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

    let mailbox_id = derive_mailbox_id(
        &host_identity.noise_public_key_b64(),
        "epoch-live-client-e2e",
    )
    .unwrap();
    let mut attacker_ws = raw_connect_client(&relay_url, "unknown-session-attacker").await;
    for idx in 1..=4u64 {
        let bogus_session_id = format!("pair_nonexistent_relay_{idx}");
        let open = RelayFrame::Open {
            v: RELAY_FRAME_VERSION,
            mailbox_id: mailbox_id.clone(),
            stream_id: idx,
            client_instance_id: "unknown-session-attacker".to_string(),
            pairing_session_id: Some(bogus_session_id),
            max_chunk_bytes: DEFAULT_MAX_CHUNK_BYTES,
        };
        attacker_ws
            .send(Message::Binary(open.encode().unwrap().into()))
            .await
            .unwrap();
        let ack = raw_read_frame(&mut attacker_ws).await.unwrap();
        assert!(matches!(
            ack,
            RelayFrame::OpenAck {
                stream_id,
                accepted: true,
                error: None
            } if stream_id == idx
        ));
        let close = raw_read_frame(&mut attacker_ws).await.unwrap();
        assert!(matches!(
            close,
            RelayFrame::Close {
                stream_id,
                reason: RelayCloseReason::ProtocolError
            } if stream_id == idx
        ));
    }

    tokio::time::sleep(Duration::from_millis(50)).await;
    assert_eq!(pairing_actors.active_actor_count(), 0);
    assert_eq!(pairing_actors.live_task_count(), 0);
    for idx in 1..=4u64 {
        let bogus_session_id = format!("pair_nonexistent_relay_{idx}");
        assert!(!repository
            .pairing_session_exists(&bogus_session_id)
            .await
            .unwrap());
        assert!(repository
            .pairing_outcome_snapshot(&bogus_session_id)
            .await
            .unwrap()
            .is_none());
    }

    let _ = attacker_ws.close(None).await;
    host_task.abort();
    relay_server.abort();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn live_relay_host_websocket_drop_mid_pre_auth_enforces_five_attempt_cap() {
    let _ = tracing_subscriber::fmt().with_test_writer().try_init();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let relay_url = format!("ws://{addr}/ws");

    let database = Database::connect_in_memory().await.unwrap();
    let repository = ConnectRepository::new(database);
    let pairing_engine = Arc::new(PairingEngine::new());
    let pairing_actors = Arc::new(PairingActorRegistry::new(
        Arc::clone(&pairing_engine),
        repository.clone(),
    ));
    let host_identity = IdentityKeypair::generate();
    let environment_id = "env-ws-drop-cap-e2e".to_string();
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
    insert_test_pairing_metadata(&repository, &offer, &environment_id, &parent_scopes).await;

    let session_id = offer.session_id.clone();
    let env_for_relay = environment_id.clone();
    let psk_bytes = *offer.psk.as_bytes();
    let malicious_relay = tokio::spawn(async move {
        async fn read_server_frame(
            ws: &mut tokio_tungstenite::WebSocketStream<tokio::net::TcpStream>,
        ) -> Option<RelayFrame> {
            while let Some(msg) = ws.next().await {
                match msg.ok()? {
                    Message::Binary(bin) => {
                        let frame = RelayFrame::decode(&bin).unwrap();
                        if matches!(frame, RelayFrame::Credit { .. }) {
                            continue;
                        }
                        return Some(frame);
                    }
                    Message::Ping(_) | Message::Pong(_) => continue,
                    Message::Close(_) => return None,
                    other => panic!("unexpected ws message: {other:?}"),
                }
            }
            None
        }

        let mut sixth_rejected = false;
        for attempt in 1..=6u64 {
            let (tcp, _) = listener.accept().await.unwrap();
            let mut ws = tokio_tungstenite::accept_async(tcp).await.unwrap();

            // Complete host registration control handshake.
            let hello = RelayControlMessage::server_hello(
                format!("nonce-malicious-{attempt}"),
                "epoch-malicious-relay",
            );
            ws.send(Message::Text(hello.to_json_text().unwrap().into()))
                .await
                .unwrap();

            let reg_msg = ws.next().await.unwrap().unwrap();
            let reg_text = match reg_msg {
                Message::Text(text) => text,
                other => panic!("expected RegisterHost text frame, got {other:?}"),
            };
            let reg = RelayControlMessage::from_json_text(&reg_text).unwrap();
            let mailbox_id = match reg {
                RelayControlMessage::RegisterHost { mailbox_id, .. } => mailbox_id,
                other => panic!("expected RegisterHost, got {other:?}"),
            };
            let ack = RelayControlMessage::RegisterHostAck {
                accepted: true,
                error: None,
            };
            ws.send(Message::Text(ack.to_json_text().unwrap().into()))
                .await
                .unwrap();

            // Inject an unauthenticated pairing stream Open directly from the malicious relay.
            let open = RelayFrame::Open {
                v: RELAY_FRAME_VERSION,
                mailbox_id,
                stream_id: attempt,
                client_instance_id: format!("malicious-relay-{attempt}"),
                pairing_session_id: Some(session_id.clone()),
                max_chunk_bytes: DEFAULT_MAX_CHUNK_BYTES,
            };
            ws.send(Message::Binary(open.encode().unwrap().into()))
                .await
                .unwrap();

            let open_ack = read_server_frame(&mut ws).await.unwrap();
            assert!(matches!(
                open_ack,
                RelayFrame::OpenAck {
                    stream_id,
                    accepted: true,
                    error: None
                } if stream_id == attempt
            ));

            if attempt <= 5 {
                // Send Noise m1 and wait for host Noise m2 so the host stream task is actively
                // mid-handshake holding an armed PreAuthAttemptGuard, then abruptly drop the host
                // websocket WITHOUT sending m3 or a per-stream Close frame.
                let client_id = IdentityKeypair::generate();
                let prologue = opensui_connect::noise::connect_prologue(
                    &env_for_relay,
                    opensui_connect::relay_client::PAIRING_NOISE_PURPOSE,
                );
                let mut initiator = opensui_connect::noise::NoiseHandshake::new_initiator(
                    &client_id, &psk_bytes, &prologue,
                )
                .unwrap();
                let m1 = initiator.write_message(&[]).unwrap();
                let data = RelayFrame::Data {
                    stream_id: attempt,
                    payload: m1.into(),
                };
                ws.send(Message::Binary(data.encode().unwrap().into()))
                    .await
                    .unwrap();

                let m2_frame = read_server_frame(&mut ws).await.unwrap();
                assert!(
                    matches!(m2_frame, RelayFrame::Data { stream_id, .. } if stream_id == attempt),
                    "expected host Noise m2 on attempt {attempt}, got {m2_frame:?}"
                );

                // Abruptly terminate the host websocket mid-handshake.
                let _ = ws.close(None).await;
                drop(ws);
            } else {
                // 6th attempt after 5 mid-handshake host websocket drops must be rejected.
                let close = read_server_frame(&mut ws).await.unwrap();
                assert!(
                    matches!(
                        close,
                        RelayFrame::Close {
                            stream_id: 6,
                            reason: RelayCloseReason::ProtocolError
                        }
                    ),
                    "expected 6th attempt to fail closed, got {close:?}"
                );
                sixth_rejected = true;
                let _ = ws.close(None).await;
            }
        }
        sixth_rejected
    });

    let host_client = RelayClient::new(RelayClientConfig {
        relay_url: relay_url.clone(),
        environment_id,
        environment_label: "WS Drop Cap Host".to_string(),
        identity: host_identity,
        pairing_engine: Arc::clone(&pairing_engine),
        pairing_actors: Some(Arc::clone(&pairing_actors)),
        repository: repository.clone(),
        parent_scopes,
        rpc_handler: Arc::new(|_, _| Box::pin(async { Ok(b"pong".to_vec()) })),
        pairing_approver: Arc::new(|_| {
            Box::pin(async {
                Ok(PairingApprovalDecision {
                    approved: false,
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

    // Reconnect 6 times against the malicious relay that drops the host websocket mid-handshake.
    for _ in 1..=6 {
        let host_conn = host_client.connect().await.unwrap();
        let _ = tokio::time::timeout(Duration::from_secs(5), host_conn.run())
            .await
            .expect("host connection should exit promptly when relay drops websocket");
    }

    let sixth_rejected = tokio::time::timeout(Duration::from_secs(5), malicious_relay)
        .await
        .expect("malicious relay task timed out")
        .unwrap();
    assert!(
        sixth_rejected,
        "6th attempt after 5 WS drops must be rejected"
    );

    let exhausted = tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            if let Ok(Some(snap)) = repository.pairing_outcome_snapshot(&offer.session_id).await {
                if snap.status == "failed" {
                    return snap;
                }
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("session did not transition to durable failed after 5 mid-handshake WS drops");
    assert_eq!(exhausted.status, "failed");
    assert_ne!(exhausted.cause.as_deref(), Some("disconnected"));
    assert_eq!(
        repository
            .pairing_session_attempt_count(&offer.session_id)
            .await
            .unwrap(),
        Some(5)
    );
    assert!(matches!(
        pairing_engine.begin_pre_auth_attempt(&offer.session_id, "corr-after-ws-drops"),
        Err(ConnectError::PairingAttemptLimitExceeded)
    ));
}
