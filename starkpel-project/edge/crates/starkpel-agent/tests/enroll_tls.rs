//! Enrollment against a local HTTP test server that acts as the control plane (a test CA signs
//! the CSR), then a real mutual-TLS MQTT connection with the issued identity: the agent talks
//! to a TLS terminator (tokio-rustls) that **requires** a client certificate chained to the
//! test CA and forwards to the embedded rumqttd. Keys and certificates are generated when the
//! test runs and live only in temporary directories.
//!
//! Why a terminator and not rumqttd's own TLS listener: with client-certificate verification
//! enabled, rumqttd 0.19 rewrites every topic under `/tenants/{O}/`, which is not the topic
//! tree of the contract.

mod common;

use std::net::SocketAddr;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use common::*;
use rcgen::{
    BasicConstraints, CertificateParams, CertificateSigningRequestParams, DnType, IsCa, KeyPair,
    SanType,
};
use serde_json::{json, Value};
use starkpel_agent::config::{build_http_client, HttpConfig, TlsFiles};
use starkpel_agent::enroll::{enroll, EnrollError};
use starkpel_core::ids::{DeviceId, TenantId};
use starkpel_scene::test_support::TestSigner;
use tokio::net::{TcpListener, TcpStream};
use tokio_rustls::rustls;
use tokio_rustls::rustls::pki_types::pem::PemObject;
use tokio_rustls::rustls::pki_types::{CertificateDer, PrivateKeyDer};

const TOKEN: &str = "one-time-enrollment-token-for-tests";

/// Test certificate authority (ECDSA P-256), standing in for the tenant device CA and the
/// platform server CA at once.
struct TestCa {
    cert: rcgen::Certificate,
    key: KeyPair,
}

impl TestCa {
    fn new() -> TestCa {
        let key = KeyPair::generate().unwrap();
        let mut params = CertificateParams::new(Vec::<String>::new()).unwrap();
        params
            .distinguished_name
            .push(DnType::CommonName, "starkpel test CA");
        params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
        let cert = params.self_signed(&key).unwrap();
        TestCa { cert, key }
    }

    fn pem(&self) -> String {
        self.cert.pem()
    }

    /// Server certificate for 127.0.0.1.
    fn server(&self) -> (String, String) {
        let key = KeyPair::generate().unwrap();
        let mut params = CertificateParams::new(Vec::<String>::new()).unwrap();
        params.distinguished_name.push(DnType::CommonName, "broker");
        params.subject_alt_names = vec![SanType::IpAddress([127, 0, 0, 1].into())];
        let cert = params.signed_by(&key, &self.cert, &self.key).unwrap();
        (cert.pem(), key.serialize_pem())
    }
}

/// The control plane's enrollment endpoint: one valid token, used at most once.
fn install_enroll_handler(server: &HttpServer, ca: Arc<TestCa>, signer: &TestSigner) {
    let used = Arc::new(AtomicBool::new(false));
    let trust = json!({"keys": [{
        "key_id": signer.key_id().as_str(),
        "public_key_hex": hex::encode(signer.public_key()),
        "usages": ["ticket", "bundle", "ota"]
    }]});
    let handler = move |request: &Recorded| -> (u16, Vec<u8>) {
        let Ok(body) = serde_json::from_slice::<Value>(&request.body) else {
            return (400, b"{}".to_vec());
        };
        if body["enrollment_token"] != json!(TOKEN) || used.load(Ordering::SeqCst) {
            return (403, br#"{"error":"invalid_token"}"#.to_vec());
        }
        let Some(csr_pem) = body["csr_pem"].as_str() else {
            return (400, b"{}".to_vec());
        };
        let Ok(csr) = CertificateSigningRequestParams::from_pem(csr_pem) else {
            return (400, b"{}".to_vec());
        };
        // The control plane fixes the subject; here it checks the proposal matches the token's
        // device before signing.
        let cn = csr
            .params
            .distinguished_name
            .get(&DnType::CommonName)
            .cloned();
        if cn != Some(rcgen::DnValue::Utf8String(DEVICE.into())) {
            return (422, b"{}".to_vec());
        }
        let Ok(cert) = csr.signed_by(&ca.cert, &ca.key) else {
            return (500, b"{}".to_vec());
        };
        used.store(true, Ordering::SeqCst);
        let answer = json!({
            "certificate_pem": cert.pem(),
            "ca_pem": ca.pem(),
            "trust": trust,
        });
        (200, serde_json::to_vec(&answer).unwrap())
    };
    server
        .state
        .lock()
        .unwrap()
        .handlers
        .insert("POST /device/enroll".into(), Box::new(handler));
}

fn http(server: &HttpServer) -> (reqwest::Client, HttpConfig) {
    let mut config = HttpConfig::new(server.base.clone());
    config.allow_http = true;
    (build_http_client(&config).unwrap(), config)
}

#[tokio::test]
async fn enrollment_stores_a_signed_identity_and_the_token_works_once() {
    let server = HttpServer::start().await;
    let ca = Arc::new(TestCa::new());
    let signer = TestSigner::generate("test-key-1");
    install_enroll_handler(&server, Arc::clone(&ca), &signer);
    let (client, config) = http(&server);
    let tenant = TenantId::new(TENANT).unwrap();
    let device = DeviceId::new(DEVICE).unwrap();
    let dir = TempDir::new("enroll");
    let identity_dir = dir.path().join("identity");

    // A wrong token is refused and nothing is written.
    let refused = enroll(&client, &config, &tenant, &device, "wrong", &identity_dir).await;
    assert!(
        matches!(refused, Err(EnrollError::Refused { status: 403, .. })),
        "{refused:?}"
    );
    assert!(!identity_dir.exists());

    let identity = enroll(&client, &config, &tenant, &device, TOKEN, &identity_dir)
        .await
        .unwrap();
    // The request carried the token and a CSR, never a private key.
    let sent = server
        .requests()
        .into_iter()
        .rev()
        .find(|r| r.path == "/device/enroll")
        .unwrap();
    let body = String::from_utf8(sent.body).unwrap();
    assert!(body.contains("BEGIN CERTIFICATE REQUEST"));
    assert!(!body.contains("PRIVATE KEY"));

    // Key, certificate, server CA and trust store are on disk; the key is private.
    let key_pem = std::fs::read_to_string(&identity.key_pem).unwrap();
    let cert_pem = std::fs::read_to_string(&identity.cert_pem).unwrap();
    assert!(key_pem.contains("BEGIN PRIVATE KEY"));
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(&identity.key_pem)
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o600);
    }
    // The certificate holds the public key of the stored private key.
    let key = KeyPair::from_pem(&key_pem).unwrap();
    let cert_der = CertificateDer::from_pem_slice(cert_pem.as_bytes()).unwrap();
    let spki = key.public_key_der();
    assert!(
        cert_der.windows(spki.len()).any(|w| w == spki.as_slice()),
        "the issued certificate certifies the table's own key"
    );
    let trust = identity.load_trust().unwrap().unwrap();
    assert_eq!(trust, trust_for(&signer));

    // The token is single use; a refused second attempt leaves the identity untouched.
    let again = enroll(&client, &config, &tenant, &device, TOKEN, &identity_dir).await;
    assert!(matches!(
        again,
        Err(EnrollError::Refused { status: 403, .. })
    ));
    assert_eq!(std::fs::read_to_string(&identity.key_pem).unwrap(), key_pem);
}

/// TLS terminator that requires a client certificate chained to `ca_pem`, then forwards the
/// plaintext to `target`. Counts completed and failed handshakes.
struct MtlsProxy {
    port: u16,
    accepted: Arc<AtomicUsize>,
    refused: Arc<AtomicUsize>,
    peers: Arc<Mutex<Vec<Vec<u8>>>>,
    task: tokio::task::JoinHandle<()>,
}

impl MtlsProxy {
    async fn start(ca_pem: &str, cert_pem: &str, key_pem: &str, target: u16) -> MtlsProxy {
        // rustls 0.23.48+ deprecates the ring provider for lacking post-quantum key exchange;
        // it is the provider already compiled into this workspace (rumqttc, reqwest), and this
        // is a loopback test terminator, not production code.
        #[allow(deprecated)]
        let provider = Arc::new(rustls::crypto::ring::default_provider());
        let mut roots = rustls::RootCertStore::empty();
        for cert in CertificateDer::pem_slice_iter(ca_pem.as_bytes()) {
            roots.add(cert.unwrap()).unwrap();
        }
        let verifier = rustls::server::WebPkiClientVerifier::builder_with_provider(
            Arc::new(roots),
            Arc::clone(&provider),
        )
        .build()
        .unwrap();
        let chain: Vec<CertificateDer<'static>> =
            CertificateDer::pem_slice_iter(cert_pem.as_bytes())
                .map(Result::unwrap)
                .collect();
        let key = PrivateKeyDer::from_pem_slice(key_pem.as_bytes()).unwrap();
        let config = rustls::ServerConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()
            .unwrap()
            .with_client_cert_verifier(verifier)
            .with_single_cert(chain, key)
            .unwrap();
        let acceptor = tokio_rustls::TlsAcceptor::from(Arc::new(config));
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let accepted = Arc::new(AtomicUsize::new(0));
        let refused = Arc::new(AtomicUsize::new(0));
        let peers: Arc<Mutex<Vec<Vec<u8>>>> = Arc::default();
        let (a, r, p) = (
            Arc::clone(&accepted),
            Arc::clone(&refused),
            Arc::clone(&peers),
        );
        let task = tokio::spawn(async move {
            loop {
                let Ok((inbound, _)) = listener.accept().await else {
                    return;
                };
                let acceptor = acceptor.clone();
                let (a, r, p) = (Arc::clone(&a), Arc::clone(&r), Arc::clone(&p));
                tokio::spawn(async move {
                    match acceptor.accept(inbound).await {
                        Ok(mut tls) => {
                            a.fetch_add(1, Ordering::SeqCst);
                            if let Some(chain) = tls.get_ref().1.peer_certificates() {
                                p.lock().unwrap().push(chain[0].to_vec());
                            }
                            if let Ok(mut outbound) =
                                TcpStream::connect(SocketAddr::from(([127, 0, 0, 1], target))).await
                            {
                                let _ =
                                    tokio::io::copy_bidirectional(&mut tls, &mut outbound).await;
                            }
                        }
                        Err(_) => {
                            r.fetch_add(1, Ordering::SeqCst);
                        }
                    }
                });
            }
        });
        MtlsProxy {
            port,
            accepted,
            refused,
            peers,
            task,
        }
    }
}

impl Drop for MtlsProxy {
    fn drop(&mut self) {
        self.task.abort();
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn enrolled_identity_connects_with_mutual_tls_and_no_certificate_is_refused() {
    let broker = start_broker().await;
    let server = HttpServer::start().await;
    let ca = Arc::new(TestCa::new());
    let signer = TestSigner::generate("test-key-1");
    install_enroll_handler(&server, Arc::clone(&ca), &signer);
    let (client, http_config) = http(&server);
    let dir = TempDir::new("mtls");
    let identity = enroll(
        &client,
        &http_config,
        &TenantId::new(TENANT).unwrap(),
        &DeviceId::new(DEVICE).unwrap(),
        TOKEN,
        &dir.path().join("identity"),
    )
    .await
    .unwrap();
    let (server_cert, server_key) = ca.server();
    let proxy = MtlsProxy::start(&ca.pem(), &server_cert, &server_key, broker).await;
    let cloud = Observer::connect(broker, "cloud-mtls").await;

    // Without a client certificate the TLS handshake is refused: never connected.
    let anonymous_dir = TempDir::new("mtls-anon");
    let anonymous_rig = rig(anonymous_dir.path());
    let mut anonymous = config(proxy.port, anonymous_dir.path(), trust_for(&signer));
    anonymous.mqtt.tls = Some(TlsFiles {
        ca_pem: identity.ca_pem.clone(),
        client_cert_pem: None,
        client_key_pem: None,
    });
    let agent = start_agent(anonymous, &anonymous_rig).await;
    wait_until(
        10,
        || proxy.refused.load(Ordering::SeqCst) >= 1,
        "refused handshake",
    )
    .await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(!agent.status().connected);
    assert_eq!(proxy.accepted.load(Ordering::SeqCst), 0);
    agent.abort().await;

    // With the enrolled identity: mutual TLS, then the normal connection sequence.
    let rig = rig(dir.path());
    let mut config = config(
        proxy.port,
        dir.path(),
        identity.load_trust().unwrap().unwrap(),
    );
    config.mqtt.tls = Some(TlsFiles {
        ca_pem: identity.ca_pem.clone(),
        client_cert_pem: Some(identity.cert_pem.clone()),
        client_key_pem: Some(identity.key_pem.clone()),
    });
    let agent = start_agent(config, &rig).await;
    wait_until(10, || agent.status().connected, "connected over mTLS").await;
    cloud
        .wait_for(10, |o| {
            o.on("presence")
                .into_iter()
                .find(|s| s.json()["data"]["status"] == json!("online"))
        })
        .await;
    // The certificate the terminator saw is the enrolled one.
    let enrolled = CertificateDer::from_pem_file(&identity.cert_pem).unwrap();
    assert!(proxy
        .peers
        .lock()
        .unwrap()
        .iter()
        .any(|der| der.as_slice() == enrolled.as_ref()));
    agent.shutdown().await.unwrap();
}
