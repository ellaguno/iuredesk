//! F8.2: avisos en vivo de la bandeja de entrada (Exchange 2010 SP1 y posteriores):
//! `Subscribe` con `StreamingSubscriptionRequest` y `GetStreamingEvents`, cuya respuesta queda
//! abierta y trae un sobre SOAP por cada lote de avisos. Se lee por trozos: en cuanto llega un
//! aviso, [`EwsClient::wait_streaming`] vuelve y quien llama sincroniza la bandeja.

use std::time::Duration;

use iuredesk_dav::dav::xml::Element;

use crate::soap::{self, M};
use crate::{EwsClient, EwsError, Result};

/// Minutos que el servidor mantiene abierta la escucha (EWS acepta de 1 a 30).
pub const STREAM_MINUTES: u32 = 29;
/// Tamaño máximo de lo leído en una escucha (los avisos son pequeños).
const MAX_STREAM: usize = 4 * 1024 * 1024;

/// En qué terminó una escucha.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StreamWake {
    /// Llegó al menos un aviso: sincronizar.
    Changed,
    /// El servidor cerró la escucha sin avisos: volver a escuchar.
    Closed,
}

/// Cuerpo de `Subscribe` para la bandeja de entrada.
fn subscribe_body() -> String {
    let events = ["NewMailEvent", "CreatedEvent", "DeletedEvent", "ModifiedEvent", "MovedEvent", "CopiedEvent"]
        .iter()
        .map(|e| format!("<t:EventType>{e}</t:EventType>"))
        .collect::<String>();
    format!(
        r#"<m:Subscribe><m:StreamingSubscriptionRequest><t:FolderIds><t:DistinguishedFolderId Id="inbox"/></t:FolderIds><t:EventTypes>{events}</t:EventTypes></m:StreamingSubscriptionRequest></m:Subscribe>"#
    )
}

/// Cuerpo de `GetStreamingEvents`.
fn events_body(subscription: &str, minutes: u32) -> String {
    format!(
        "<m:GetStreamingEvents><m:SubscriptionIds><t:SubscriptionId>{}</t:SubscriptionId></m:SubscriptionIds><m:ConnectionTimeout>{}</m:ConnectionTimeout></m:GetStreamingEvents>",
        soap::esc(subscription),
        minutes.clamp(1, 30)
    )
}

/// Corta de `buf` el primer sobre SOAP completo, si ya llegó entero.
pub(crate) fn take_envelope(buf: &mut Vec<u8>) -> Option<Vec<u8>> {
    let text = String::from_utf8_lossy(buf);
    let lower = text.to_ascii_lowercase();
    // `</soap:Envelope>`, `</s:Envelope>`… (cualquier prefijo).
    let mut from = 0;
    while let Some(i) = lower.get(from..).and_then(|r| r.find(":envelope>")) {
        let at = from + i;
        let start = lower.get(..at).and_then(|h| h.rfind("</"))?;
        if lower.get(start + 2..at).is_some_and(|p| p.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')) {
            let end = at + ":envelope>".len();
            let out: Vec<u8> = buf.drain(..end.min(buf.len())).collect();
            return Some(out);
        }
        from = at + 1;
    }
    None
}

/// Lo que dice un sobre de `GetStreamingEvents`: `Some(Changed)` si trae avisos,
/// `Some(Closed)` si el servidor cerró, `None` si es solo un «sigo aquí»; error si la
/// suscripción ya no vale (u otro error del servidor).
pub(crate) fn read_envelope(bytes: &[u8]) -> Result<Option<StreamWake>> {
    let root = iuredesk_dav::dav::xml::parse(bytes).map_err(|e| EwsError::Invalid(e.to_string()))?;
    if let Some((code, message)) = soap::fault(&root) {
        return Err(EwsError::Soap { code, message });
    }
    let resp = soap::body_response(root)?;
    let mut wake = None;
    for m in soap::messages(&resp) {
        let m = m?;
        let has_events = m
            .child(M, "Notifications")
            .is_some_and(|n| n.children.iter().any(|x| x.is(M, "Notification") && x.children.len() > 1));
        if has_events {
            wake = Some(StreamWake::Changed);
        } else if wake.is_none()
            && m.child(M, "ConnectionStatus").is_some_and(|s| s.text_trim().eq_ignore_ascii_case("Closed"))
        {
            wake = Some(StreamWake::Closed);
        }
    }
    Ok(wake)
}

fn subscription_id(resp: &Element) -> Result<String> {
    for m in soap::messages(resp) {
        let m = m?;
        if let Some(id) = m.child(M, "SubscriptionId").map(|s| s.text_trim().to_string()).filter(|s| !s.is_empty()) {
            return Ok(soap::clip(&id, 2_000));
        }
    }
    Err(EwsError::Invalid("Subscribe sin SubscriptionId".into()))
}

impl EwsClient {
    /// Se suscribe a los cambios de la bandeja de entrada (escucha en vivo). Un servidor sin
    /// escucha (Exchange 2007, 2010 sin SP1) responde con error.
    pub async fn subscribe_streaming(&self) -> Result<String> {
        let resp = self.call(&subscribe_body()).await?;
        subscription_id(&resp)
    }

    /// Escucha hasta que llegue un aviso ([`StreamWake::Changed`]) o el servidor cierre
    /// ([`StreamWake::Closed`]). Usa su propia conexión con un tiempo de `minutes` minutos (y un
    /// margen); un error de la suscripción (`ErrorSubscriptionNotFound`…) pide suscribirse de
    /// nuevo.
    pub async fn wait_streaming(&self, subscription: &str, minutes: u32) -> Result<StreamWake> {
        let minutes = minutes.clamp(1, 30);
        let long = self.with_timeout(Duration::from_secs(u64::from(minutes) * 60 + 60))?;
        let envelope = soap::envelope(&events_body(subscription, minutes));
        let mut resp = long.send_authed(&envelope).await?;
        let status = resp.status().as_u16();
        let mut buf: Vec<u8> = Vec::new();
        while let Some(chunk) = resp.chunk().await? {
            if buf.len().saturating_add(chunk.len()) > MAX_STREAM {
                return Err(EwsError::TooLarge);
            }
            buf.extend_from_slice(&chunk);
            while let Some(env) = take_envelope(&mut buf) {
                if let Some(w) = read_envelope(&env)? {
                    return Ok(w);
                }
            }
        }
        if !(200..300).contains(&status) {
            return Err(EwsError::Http { status });
        }
        Ok(StreamWake::Closed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::soap::T;

    fn env(inner: &str) -> String {
        format!(
            r#"<s:Envelope xmlns:s="http://schemas.xmlsoap.org/soap/envelope/"><s:Body><m:GetStreamingEventsResponse xmlns:m="{M}" xmlns:t="{T}"><m:ResponseMessages><m:GetStreamingEventsResponseMessage ResponseClass="Success"><m:ResponseCode>NoError</m:ResponseCode>{inner}</m:GetStreamingEventsResponseMessage></m:ResponseMessages></m:GetStreamingEventsResponse></s:Body></s:Envelope>"#
        )
    }

    #[test]
    fn splits_and_reads_envelopes() {
        let alive = env("<m:ConnectionStatus>OK</m:ConnectionStatus>");
        let news = env(
            "<m:Notifications><m:Notification><t:SubscriptionId>S1</t:SubscriptionId><t:NewMailEvent><t:Watermark>W</t:Watermark></t:NewMailEvent></m:Notification></m:Notifications>",
        );
        let closed = env("<m:ConnectionStatus>Closed</m:ConnectionStatus>");
        // Llegan juntos y partidos a la mitad.
        let all = format!("{alive}{news}{closed}");
        let (a, b) = all.split_at(all.len() / 2);
        let mut buf = a.as_bytes().to_vec();
        let mut got = Vec::new();
        while let Some(e) = take_envelope(&mut buf) {
            got.push(read_envelope(&e).unwrap());
        }
        buf.extend_from_slice(b.as_bytes());
        while let Some(e) = take_envelope(&mut buf) {
            got.push(read_envelope(&e).unwrap());
        }
        assert_eq!(got, vec![None, Some(StreamWake::Changed), Some(StreamWake::Closed)]);
        assert!(buf.is_empty());
        // Una notificación sin eventos (solo el id) no cuenta como cambio.
        let empty = env(
            "<m:Notifications><m:Notification><t:SubscriptionId>S1</t:SubscriptionId></m:Notification></m:Notifications>",
        );
        assert_eq!(read_envelope(empty.as_bytes()).unwrap(), None);
        // La suscripción venció: error (hay que suscribirse de nuevo).
        let gone = env("").replace(
            r#"ResponseClass="Success"><m:ResponseCode>NoError</m:ResponseCode>"#,
            r#"ResponseClass="Error"><m:ResponseCode>ErrorSubscriptionNotFound</m:ResponseCode>"#,
        );
        assert!(
            matches!(read_envelope(gone.as_bytes()), Err(EwsError::Soap { code, .. }) if code == "ErrorSubscriptionNotFound")
        );
        // Basura: ni sobre ni pánico.
        let mut junk = b"<a></x:Envelope".to_vec();
        assert!(take_envelope(&mut junk).is_none());
        assert!(subscribe_body().contains("StreamingSubscriptionRequest"));
        assert!(events_body("a<b", 99).contains("a&lt;b") && events_body("x", 99).contains(">30<"));
    }
}
