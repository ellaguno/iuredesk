//! F1.1: STARTTLS de extremo a extremo con un certificado de pruebas (CA generada al vuelo, ver
//! `tls_lab`): el servidor saluda en claro, acepta `STARTTLS` y sigue cifrado. Con la CA de
//! pruebas la conexión pasa a TLS y lo que sigue llega cifrado; sin ella, o con otro nombre de
//! servidor, se rechaza el certificado.

use std::sync::Arc;
use std::time::Duration;

use rustls::pki_types::CertificateDer;
use rustls::pki_types::pem::PemObject;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};

// El laboratorio lo comparten varias pruebas; esta no usa el proceso hijo.
#[allow(dead_code)]
mod tls_lab;

const T: Duration = Duration::from_secs(5);

/// Servidor estilo IMAP de un solo uso: saludo en claro, `STARTTLS`, y dentro del túnel «OK».
async fn server(dir: &std::path::Path) -> u16 {
    let acceptor = tokio_rustls::TlsAcceptor::from(tls_lab::server_config(dir));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move {
        while let Ok((mut tcp, _)) = listener.accept().await {
            let acceptor = acceptor.clone();
            tokio::spawn(async move {
                tcp.write_all(b"* OK [CAPABILITY IMAP4rev1 STARTTLS] listo\r\n").await.ok();
                let mut line = String::new();
                let mut r = BufReader::new(&mut tcp);
                r.read_line(&mut line).await.ok();
                if line.trim_end() != "a STARTTLS" {
                    return;
                }
                tcp.write_all(b"a OK empieza TLS\r\n").await.ok();
                if let Ok(mut s) = acceptor.accept(tcp).await {
                    let _ = s.write_all(b"* OK cifrado\r\n").await;
                    let _ = s.shutdown().await;
                }
            });
        }
    });
    port
}

/// Configuración del cliente que confía en la CA de pruebas.
fn lab_client(dir: &std::path::Path) -> Arc<rustls::ClientConfig> {
    let mut roots = rustls::RootCertStore::empty();
    for c in CertificateDer::pem_file_iter(dir.join("ca.pem")).unwrap() {
        roots.add(c.unwrap()).unwrap();
    }
    let cfg = rustls::ClientConfig::builder_with_provider(Arc::new(rustls::crypto::ring::default_provider()))
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_root_certificates(roots)
        .with_no_client_auth();
    Arc::new(cfg)
}

/// Saludo, `STARTTLS` y cifrar con `name` como nombre esperado del servidor.
async fn upgrade(
    port: u16,
    name: &str,
    cfg: Option<Arc<rustls::ClientConfig>>,
) -> Result<String, iuredesk_net::NetError> {
    let mut s = iuredesk_net::connect("127.0.0.1", port, false, T).await?;
    let mut buf = [0u8; 256];
    let n = s.read(&mut buf).await.unwrap();
    assert!(String::from_utf8_lossy(&buf[..n]).contains("STARTTLS"));
    s.write_all(b"a STARTTLS\r\n").await.unwrap();
    let n = s.read(&mut buf).await.unwrap();
    assert!(String::from_utf8_lossy(&buf[..n]).starts_with("a OK"));
    let mut s = iuredesk_net::starttls(s, 0, name, T, cfg).await?;
    assert!(s.is_tls());
    let mut out = Vec::new();
    let _ = s.read_to_end(&mut out).await;
    Ok(String::from_utf8_lossy(&out).into_owned())
}

#[tokio::test]
async fn starttls_with_a_test_certificate() {
    let dir = tls_lab::lab_dir();
    let port = server(&dir).await;
    // Con la CA de pruebas: lo que sigue llega por el túnel.
    assert_eq!(upgrade(port, "127.0.0.1", Some(lab_client(&dir))).await.unwrap(), "* OK cifrado\r\n");
    assert_eq!(upgrade(port, "ex1.iuredesk.test", Some(lab_client(&dir))).await.unwrap(), "* OK cifrado\r\n");
    // Sin ella (raíces de Mozilla y del equipo): certificado no válido.
    let e = upgrade(port, "127.0.0.1", None).await.unwrap_err();
    assert!(matches!(e, iuredesk_net::NetError::TlsCertificate(_)), "{e:?}");
    // El certificado no es para ese nombre.
    let e = upgrade(port, "otro.iuredesk.test", Some(lab_client(&dir))).await.unwrap_err();
    assert!(matches!(e, iuredesk_net::NetError::TlsCertificate(_)), "{e:?}");
    let _ = std::fs::remove_dir_all(&dir);
}
