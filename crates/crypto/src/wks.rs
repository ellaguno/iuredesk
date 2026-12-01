//! F5.4: publicar la clave propia en el directorio del dominio (Web Key Service,
//! draft-koch-openpgp-webkey-service §4): el dominio dice a qué dirección mandar la clave
//! (`submission-address`); se le manda cifrada a la clave de ese servicio (`application/pgp-keys`);
//! el servicio contesta con una solicitud de confirmación cifrada a nuestra clave
//! (`application/vnd.gnupg.wks`, `type: confirmation-request` con un `nonce`), y se responde con
//! `type: confirmation-response` y el mismo `nonce`. Desde ahí la clave queda en WKD.

use serde::{Deserialize, Serialize};

use crate::error::{CryptoError, Result};
use crate::mime;
use crate::wkd::WkdClient;

/// Tipo MIME de los mensajes del servicio.
pub const WKS_MIME: &str = "application/vnd.gnupg.wks";
/// Tipo MIME de la clave que se manda.
pub const KEYS_MIME: &str = "application/pgp-keys";
/// Asunto del envío (el que usa GnuPG).
pub const SUBMISSION_SUBJECT: &str = "Key publishing request";
/// Asunto de la confirmación.
pub const CONFIRMATION_SUBJECT: &str = "Key publication confirmation";

/// Solicitud de confirmación del servicio.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WksRequest {
    /// Dirección del servicio (a la que se contesta).
    pub sender: String,
    /// La dirección cuya clave se publica.
    pub address: String,
    pub fingerprint: String,
    pub nonce: String,
}

/// Lee una solicitud de confirmación (`campo: valor` por línea). `None` si no lo es.
pub fn parse_request(text: &str) -> Option<WksRequest> {
    let mut kind = None;
    let (mut sender, mut address, mut fpr, mut nonce) = (None, None, None, None);
    for line in text.lines().take(200) {
        let Some((k, v)) = line.split_once(':') else { continue };
        let v = v.trim().chars().filter(|c| !c.is_control()).take(500).collect::<String>();
        match k.trim().to_ascii_lowercase().as_str() {
            "type" => kind = Some(v.to_ascii_lowercase()),
            "sender" => sender = Some(v),
            "address" => address = Some(v),
            "fingerprint" => fpr = Some(v),
            "nonce" => nonce = Some(v),
            _ => {}
        }
    }
    if kind.as_deref() != Some("confirmation-request") {
        return None;
    }
    let (sender, address, fingerprint, nonce) = (sender?, address?, fpr?, nonce?);
    let ok = |s: &str| !s.is_empty() && !s.contains(char::is_whitespace);
    (ok(&sender) && sender.contains('@') && ok(&address) && address.contains('@') && ok(&fingerprint) && ok(&nonce))
        .then_some(WksRequest { sender, address, fingerprint, nonce })
}

/// Texto de la respuesta de confirmación.
pub fn response_text(req: &WksRequest) -> String {
    format!("type: confirmation-response\nsender: {}\naddress: {}\nnonce: {}\n", req.sender, req.address, req.nonce)
}

/// La parte `application/vnd.gnupg.wks` de una entidad MIME descifrada (ella misma o una de sus
/// partes, hasta dos niveles).
pub fn find_wks_text(entity: &[u8]) -> Option<String> {
    fn walk(entity: &[u8], depth: u8) -> Option<String> {
        let (head, body) = mime::split_head_body(entity);
        let fields = mime::parse_fields(head);
        let ct = mime::ContentType::of(&fields);
        if ct.mime.eq_ignore_ascii_case(WKS_MIME) {
            return Some(String::from_utf8_lossy(body).chars().take(8_000).collect());
        }
        if depth < 2 && ct.mime.starts_with("multipart/") {
            for p in mime::split_multipart(body, ct.param("boundary")?)?.into_iter().take(20) {
                if let Some(t) = walk(p, depth + 1) {
                    return Some(t);
                }
            }
        }
        None
    }
    walk(entity, 0)
}

impl WkdClient {
    /// La dirección a la que el dominio de `email` recibe claves para publicar (método avanzado y,
    /// si no, directo). `Ok(None)` si el dominio no ofrece el servicio.
    pub async fn submission_address(&self, email: &str) -> Result<Option<String>> {
        let domain = email
            .trim()
            .rsplit_once('@')
            .map(|(_, d)| d.to_ascii_lowercase())
            .filter(|d| !d.is_empty() && d.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '.'))
            .ok_or_else(|| CryptoError::Malformed(format!("dirección no válida: {email}")))?;
        let candidates = match self.base() {
            Some(base) => vec![format!("{base}/.well-known/openpgpkey/submission-address")],
            None => vec![
                format!("https://openpgpkey.{domain}/.well-known/openpgpkey/{domain}/submission-address"),
                format!("https://{domain}/.well-known/openpgpkey/submission-address"),
            ],
        };
        for url in candidates {
            let Some(body) = self.fetch(&url).await? else { continue };
            let addr: String = String::from_utf8_lossy(&body).lines().next().unwrap_or("").trim().to_string();
            if addr.contains('@') && addr.len() <= 254 && !addr.contains(char::is_whitespace) {
                return Ok(Some(addr));
            }
        }
        Ok(None)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const REQ: &str = "type: confirmation-request\nsender: key-submission@despacho.mx\naddress: ana@despacho.mx\nfingerprint: 8C9E3AE6\nnonce: k4kb6fgz7mzd7kbiu6y8hw1fyaxprnwk\n";

    #[test]
    fn request_and_response() {
        let r = parse_request(REQ).unwrap();
        assert_eq!((r.sender.as_str(), r.address.as_str()), ("key-submission@despacho.mx", "ana@despacho.mx"));
        let resp = response_text(&r);
        assert!(
            resp.starts_with("type: confirmation-response\n")
                && resp.contains("nonce: k4kb6fgz7mzd7kbiu6y8hw1fyaxprnwk")
        );
        assert!(parse_request(&REQ.replace("confirmation-request", "confirmation-response")).is_none());
        assert!(parse_request(&REQ.replace("nonce: k4kb", "nonce: k4 kb")).is_none(), "nonce con espacios");
        assert!(parse_request("").is_none());
        // Dentro de un multipart (como lo manda gpg-wks-server: explicación + la parte WKS).
        let entity = format!(
            "Content-Type: multipart/mixed; boundary=\"b\"\r\n\r\n--b\r\nContent-Type: text/plain\r\n\r\nConfirma tu clave.\r\n--b\r\nContent-Type: {WKS_MIME}\r\n\r\n{}\r\n--b--\r\n",
            REQ.replace('\n', "\r\n")
        );
        assert_eq!(parse_request(&find_wks_text(entity.as_bytes()).unwrap()), Some(r));
        assert!(find_wks_text(b"Content-Type: text/plain\r\n\r\nhola").is_none());
    }
}
