//! F5.4: publicar la clave propia en el directorio de claves del dominio (WKD) por su servicio de
//! publicación (Web Key Service, draft-koch-openpgp-webkey-service).
//!
//! 1. [`Session::publish_key_wkd`] pregunta en segundo plano al dominio la dirección del servicio
//!    y aprende su clave (por WKD, como cualquier otra).
//! 2. Con eso, [`Session::on_wks_submit`] manda cifrado al servicio un correo con la clave pública
//!    (`application/pgp-keys`) y anota la publicación pendiente.
//! 3. El servicio contesta cifrado con una solicitud de confirmación; al abrirla, si coincide con
//!    una pendiente, [`Session::answer_wks`] responde con el mismo `nonce` y el servicio publica.
//!    Una solicitud que nadie pidió se ignora.

use iuredesk_compose::{Draft, RichBody};
use iuredesk_crypto::keystore::WksPending;
use iuredesk_crypto::wks::{self, WksRequest};
use iuredesk_model::account::Identity;
use iuredesk_model::{AccountId, Mailbox};

use super::{EngineJob, Notice, Session};
use crate::background::{JobId, JobOutput};
use crate::lang::Text;

/// Lo que averiguó el trabajo de fondo: la dirección del servicio, ya con su clave aprendida.
pub(crate) type WksFound = std::result::Result<String, Text>;

fn no_service(domain: &str) -> Text {
    Text::new(
        format!("{domain} doesn't offer key publishing (Web Key Service). Share your public key by exporting it."),
        format!("{domain} no ofrece publicar claves (Web Key Service). Comparte tu clave pública exportándola."),
    )
}

/// Borrador cifrado de un mensaje del protocolo: una sola entidad con su tipo.
fn protocol_draft(identity: Identity, to: &str, subject: &str, mime: &str, text: String) -> Draft {
    let mut d = Draft::new(identity);
    d.to = vec![Mailbox { name: None, addr: to.to_string() }];
    d.subject = subject.to_string();
    d.body = RichBody::from_plain("");
    d.sole_part = Some((mime.to_string(), text));
    d.security.encrypt = true;
    d
}

impl Session {
    /// «Publicar en WKD» de la clave OpenPGP de `identity` (enviada desde la cuenta `aid`).
    /// Responde con un aviso: enviado, o por qué no se puede.
    pub fn publish_key_wkd(&mut self, aid: AccountId, identity: Identity) -> std::result::Result<JobId, Text> {
        let Some(c) = crate::security::get() else {
            return Err(Text::new("Secure mail isn't available.", "El correo seguro no está disponible."));
        };
        let address = identity.email.trim().to_ascii_lowercase();
        if c.keys.export_pgp_public(&address).is_err() {
            return Err(Text::new(
                format!("You have no OpenPGP key for {address}. Create one first."),
                format!("No tienes clave OpenPGP para {address}. Crea una primero."),
            ));
        }
        if self.sender.is_none() {
            return Err(Text::new("Sending isn't available.", "El envío no está disponible."));
        }
        let addr = address.clone();
        let job = self.bg.spawn(async move {
            let domain = addr.rsplit_once('@').map(|(_, d)| d.to_string()).unwrap_or_default();
            let found: WksFound = async {
                let client = crate::security::wkd_client().map_err(|e| Text::new(e.message(false), e.message(true)))?;
                let sub = client
                    .submission_address(&addr)
                    .await
                    .map_err(|e| Text::new(e.message(false), e.message(true)))?
                    .ok_or_else(|| no_service(&domain))?;
                // La clave del servicio, para cifrarle (también por WKD).
                if !c.wkd_fetch(&client, &sub).await.unwrap_or(false) {
                    return Err(no_service(&domain));
                }
                Ok(sub)
            }
            .await;
            JobOutput::Engine(EngineJob::WksSubmit { account: aid, identity, found })
        });
        Ok(job)
    }

    /// Segundo paso: con la dirección del servicio, manda la clave y anota la publicación.
    pub(crate) fn on_wks_submit(&mut self, aid: AccountId, identity: Identity, found: WksFound) -> Option<Notice> {
        let sub = match found {
            Ok(s) => s,
            Err(t) => return Some(Notice::error(t)),
        };
        let c = crate::security::get()?;
        let address = identity.email.trim().to_ascii_lowercase();
        let fail = |e: iuredesk_crypto::CryptoError| Some(Notice::error(Text::new(e.message(false), e.message(true))));
        let armored = match c.keys.export_pgp_public(&address) {
            Ok(a) => a,
            Err(e) => return fail(e),
        };
        let fingerprint = c
            .keys
            .own_keys()
            .into_iter()
            .rev()
            .find(|k| k.technology == iuredesk_crypto::Technology::OpenPgp && k.addrs.contains(&address))
            .map(|k| k.fingerprint)
            .unwrap_or_default();
        let draft = protocol_draft(identity, &sub, wks::SUBMISSION_SUBJECT, wks::KEYS_MIME, armored);
        if let Err(e) = c.keys.add_wks_pending(WksPending {
            address: address.clone(),
            fingerprint,
            submission: sub,
            since: chrono::Utc::now(),
        }) {
            return fail(e);
        }
        let sender = self.sender.as_ref()?;
        match sender.outbox.queue(aid, &draft, &iuredesk_compose::FsResolver) {
            Ok(_) => Some(Notice::success(
                format!(
                    "Your key for {address} was sent for publishing. You'll get a confirmation message shortly; IureDesk answers it for you."
                ),
                format!(
                    "Tu clave de {address} se mandó a publicar. En un momento llega un mensaje de confirmación; IureDesk lo contesta por ti."
                ),
            )),
            Err(e) => Some(Notice::error(Text::new(
                format!("Couldn't send the key ({e})."),
                format!("No se pudo mandar la clave ({e})."),
            ))),
        }
    }

    /// Tercer paso: al abrir la solicitud de confirmación del servicio, responderla si es de
    /// una publicación pedida desde aquí (una sola vez).
    pub(crate) fn answer_wks(&mut self, req: &WksRequest) -> Option<Notice> {
        let c = crate::security::get()?;
        if !c.keys.take_wks_pending(req).unwrap_or(false) {
            return None;
        }
        let address = req.address.trim().to_ascii_lowercase();
        let (aid, identity) =
            self.identities().into_iter().find(|(_, i)| i.email.trim().eq_ignore_ascii_case(&address))?;
        let draft =
            protocol_draft(identity, &req.sender, wks::CONFIRMATION_SUBJECT, wks::WKS_MIME, wks::response_text(req));
        let sender = self.sender.as_ref()?;
        match sender.outbox.queue(aid, &draft, &iuredesk_compose::FsResolver) {
            Ok(_) => Some(Notice::success(
                format!("Publishing of your key for {address} confirmed. Others will find it automatically."),
                format!("Se confirmó la publicación de tu clave de {address}. Los demás la encontrarán solos."),
            )),
            Err(e) => Some(Notice::error(Text::new(
                format!("Couldn't confirm the key publication ({e})."),
                format!("No se pudo confirmar la publicación de la clave ({e})."),
            ))),
        }
    }
}
