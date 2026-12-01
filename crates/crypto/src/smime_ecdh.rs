//! F5.4: S/MIME con certificados de curva elíptica (RFC 5753, el perfil de RFC 5008 que usan
//! Outlook y Thunderbird): ECDH efímero-estático en P-256 o P-384, KDF ANSI X9.63 con SHA-256 o
//! SHA-384 y la clave de contenido envuelta con AES-256 Key Wrap (RFC 3394), como
//! `KeyAgreeRecipientInfo`. El crate `cms` declara ese constructor pero no lo implementa: aquí va
//! el nuestro (cifrar) y el descifrado con una clave EC propia.

use cms::builder::{RecipientInfoBuilder, RecipientInfoType};
use cms::cert::IssuerAndSerialNumber;
use cms::content_info::CmsVersion;
use cms::enveloped_data::{
    KeyAgreeRecipientIdentifier, KeyAgreeRecipientInfo, OriginatorIdentifierOrKey, OriginatorPublicKey,
    RecipientEncryptedKey, RecipientInfo,
};
use const_oid::ObjectIdentifier;
use der::asn1::{BitString, OctetString};
use der::{Any, Decode};
use sha2::Digest;
use spki::{AlgorithmIdentifierOwned, SubjectPublicKeyInfoRef};

use crate::error::{CryptoError, Result};

/// `dhSinglePass-stdDH-sha256kdf-scheme`.
pub(crate) const OID_DH_SHA256: ObjectIdentifier = ObjectIdentifier::new_unwrap("1.3.132.1.11.1");
/// `dhSinglePass-stdDH-sha384kdf-scheme`.
pub(crate) const OID_DH_SHA384: ObjectIdentifier = ObjectIdentifier::new_unwrap("1.3.132.1.11.2");
/// Esquemas que solo se leen (OpenSSL usa SHA-1 por omisión).
const OID_DH_SHA1: ObjectIdentifier = ObjectIdentifier::new_unwrap("1.3.133.16.840.63.0.2");
const OID_DH_SHA224: ObjectIdentifier = ObjectIdentifier::new_unwrap("1.3.132.1.11.0");
const OID_DH_SHA512: ObjectIdentifier = ObjectIdentifier::new_unwrap("1.3.132.1.11.3");
/// `id-aes256-wrap` (y los de 128 y 192, que solo se leen).
const OID_AES256_WRAP: ObjectIdentifier = ObjectIdentifier::new_unwrap("2.16.840.1.101.3.4.1.45");
const OID_AES128_WRAP: ObjectIdentifier = ObjectIdentifier::new_unwrap("2.16.840.1.101.3.4.1.5");
const OID_AES192_WRAP: ObjectIdentifier = ObjectIdentifier::new_unwrap("2.16.840.1.101.3.4.1.25");
const OID_EC_PUBLIC_KEY: ObjectIdentifier = ObjectIdentifier::new_unwrap("1.2.840.10045.2.1");
const OID_P256: ObjectIdentifier = ObjectIdentifier::new_unwrap("1.2.840.10045.3.1.7");
const OID_P384: ObjectIdentifier = ObjectIdentifier::new_unwrap("1.3.132.0.34");

/// Clave pública EC de un destinatario.
#[derive(Clone, Debug)]
pub(crate) enum EcPublic {
    P256(p256::PublicKey),
    P384(p384::PublicKey),
}

impl EcPublic {
    /// La clave del certificado, si es EC en P-256 o P-384.
    pub(crate) fn from_spki_der(spki_der: &[u8]) -> Option<EcPublic> {
        let spki = SubjectPublicKeyInfoRef::from_der(spki_der).ok()?;
        if spki.algorithm.oid != OID_EC_PUBLIC_KEY {
            return None;
        }
        let curve: ObjectIdentifier = spki.algorithm.parameters?.decode_as().ok()?;
        let point = spki.subject_public_key.as_bytes()?;
        if curve == OID_P256 {
            p256::PublicKey::from_sec1_bytes(point).ok().map(EcPublic::P256)
        } else if curve == OID_P384 {
            p384::PublicKey::from_sec1_bytes(point).ok().map(EcPublic::P384)
        } else {
            None
        }
    }
}

/// `ECC-CMS-SharedInfo` (RFC 5753 §7.2): el algoritmo de envoltura (sin parámetros) y el largo
/// de la clave en bits (`[2] EXPLICIT OCTET STRING`).
fn shared_info(wrap_oid: &ObjectIdentifier, key_bytes: usize) -> Vec<u8> {
    let oid = wrap_oid.as_bytes();
    let bits = u32::try_from(key_bytes.saturating_mul(8)).unwrap_or(256).to_be_bytes();
    let mut key_info = vec![0x06, oid.len() as u8];
    key_info.extend_from_slice(oid);
    let mut inner = vec![0x30, key_info.len() as u8];
    inner.extend_from_slice(&key_info);
    inner.extend_from_slice(&[0xA2, 0x06, 0x04, 0x04]);
    inner.extend_from_slice(&bits);
    let mut v = vec![0x30, inner.len() as u8];
    v.extend_from_slice(&inner);
    v
}

/// KDF de ANSI X9.63: `Hash(Z ‖ contador ‖ SharedInfo)` hasta `len` bytes.
fn x963<H: Digest>(z: &[u8], info: &[u8], len: usize) -> Vec<u8> {
    let mut out = Vec::with_capacity(len + 64);
    let mut counter: u32 = 1;
    while out.len() < len && counter < 16 {
        let mut h = H::new();
        h.update(z);
        h.update(counter.to_be_bytes());
        h.update(info);
        out.extend_from_slice(&h.finalize());
        counter += 1;
    }
    out.truncate(len);
    out
}

/// KDF según el esquema de acuerdo de claves.
fn kdf(scheme: &ObjectIdentifier, z: &[u8], info: &[u8], len: usize) -> Result<Vec<u8>> {
    Ok(match *scheme {
        s if s == OID_DH_SHA1 => x963::<sha1::Sha1>(z, info, len),
        s if s == OID_DH_SHA224 => x963::<sha2::Sha224>(z, info, len),
        s if s == OID_DH_SHA256 => x963::<sha2::Sha256>(z, info, len),
        s if s == OID_DH_SHA384 => x963::<sha2::Sha384>(z, info, len),
        s if s == OID_DH_SHA512 => x963::<sha2::Sha512>(z, info, len),
        other => return Err(CryptoError::Unsupported(format!("acuerdo de claves {other}"))),
    })
}

/// Largo de la clave de envoltura AES según su OID.
fn wrap_len(oid: &ObjectIdentifier) -> Result<usize> {
    match *oid {
        o if o == OID_AES128_WRAP => Ok(16),
        o if o == OID_AES192_WRAP => Ok(24),
        o if o == OID_AES256_WRAP => Ok(32),
        other => Err(CryptoError::Unsupported(format!("envoltura de clave {other}"))),
    }
}

fn wrap(kek: &[u8], cek: &[u8]) -> Result<Vec<u8>> {
    let kek: [u8; 32] = kek.try_into().map_err(|_| CryptoError::Internal("KEK de largo inesperado".into()))?;
    aes_kw::KekAes256::from(kek).wrap_vec(cek).map_err(|e| CryptoError::Internal(e.to_string()))
}

fn unwrap(kek: &[u8], wrapped: &[u8]) -> Result<Vec<u8>> {
    let bad = |_| CryptoError::Malformed("la clave envuelta no se pudo abrir".into());
    let len = |_| CryptoError::Internal("KEK de largo inesperado".into());
    match kek.len() {
        16 => aes_kw::KekAes128::from(<[u8; 16]>::try_from(kek).map_err(len)?).unwrap_vec(wrapped).map_err(bad),
        24 => aes_kw::KekAes192::from(<[u8; 24]>::try_from(kek).map_err(len)?).unwrap_vec(wrapped).map_err(bad),
        _ => aes_kw::KekAes256::from(<[u8; 32]>::try_from(kek).map_err(len)?).unwrap_vec(wrapped).map_err(bad),
    }
}

/// Constructor de un `KeyAgreeRecipientInfo` (ECDH) para un destinatario.
pub(crate) struct EcdhRecipient {
    pub rid: IssuerAndSerialNumber,
    pub key: EcPublic,
}

impl RecipientInfoBuilder for EcdhRecipient {
    fn recipient_info_type(&self) -> RecipientInfoType {
        RecipientInfoType::Kari
    }

    fn recipient_info_version(&self) -> CmsVersion {
        CmsVersion::V3
    }

    fn build(&mut self, cek: &[u8]) -> core::result::Result<RecipientInfo, cms::builder::Error> {
        let err = |e: String| cms::builder::Error::Builder(e);
        let mut rng = rand::rngs::OsRng;
        // Clave efímera, secreto compartido (la coordenada x) y KDF según la curva.
        let (point, kek, scheme) = match &self.key {
            EcPublic::P256(pk) => {
                let eph = p256::ecdh::EphemeralSecret::random(&mut rng);
                let z = eph.diffie_hellman(pk);
                let point = p256::EncodedPoint::from(eph.public_key()).as_bytes().to_vec();
                (
                    point,
                    x963::<sha2::Sha256>(z.raw_secret_bytes(), &shared_info(&OID_AES256_WRAP, 32), 32),
                    OID_DH_SHA256,
                )
            }
            EcPublic::P384(pk) => {
                let eph = p384::ecdh::EphemeralSecret::random(&mut rng);
                let z = eph.diffie_hellman(pk);
                let point = p384::EncodedPoint::from(eph.public_key()).as_bytes().to_vec();
                (
                    point,
                    x963::<sha2::Sha384>(z.raw_secret_bytes(), &shared_info(&OID_AES256_WRAP, 32), 32),
                    OID_DH_SHA384,
                )
            }
        };
        let wrapped = wrap(&kek, cek).map_err(|e| err(e.to_string()))?;
        let wrap_alg = AlgorithmIdentifierOwned { oid: OID_AES256_WRAP, parameters: None };
        let key_enc_alg = AlgorithmIdentifierOwned {
            oid: scheme,
            parameters: Some(Any::encode_from(&wrap_alg).map_err(|e| err(e.to_string()))?),
        };
        Ok(RecipientInfo::Kari(KeyAgreeRecipientInfo {
            version: CmsVersion::V3,
            originator: OriginatorIdentifierOrKey::OriginatorKey(OriginatorPublicKey {
                algorithm: AlgorithmIdentifierOwned { oid: OID_EC_PUBLIC_KEY, parameters: None },
                public_key: BitString::from_bytes(&point).map_err(|e| err(e.to_string()))?,
            }),
            ukm: None,
            key_enc_alg,
            recipient_enc_keys: vec![RecipientEncryptedKey {
                rid: KeyAgreeRecipientIdentifier::IssuerAndSerialNumber(self.rid.clone()),
                enc_key: OctetString::new(wrapped).map_err(|e| err(e.to_string()))?,
            }],
        }))
    }
}

/// Abre la clave de contenido de un `KeyAgreeRecipientInfo` con la clave privada P-256 propia
/// (si la entrada es para `me`).
pub(crate) fn open_p256(
    kari: &KeyAgreeRecipientInfo,
    me: &IssuerAndSerialNumber,
    secret: &p256::SecretKey,
) -> Result<Option<Vec<u8>>> {
    // La envoltura va en los parámetros del esquema (RFC 5753 §7.1.4).
    let wrap_alg: AlgorithmIdentifierOwned = kari
        .key_enc_alg
        .parameters
        .as_ref()
        .and_then(|p| p.decode_as().ok())
        .ok_or_else(|| CryptoError::Malformed("falta el algoritmo de envoltura".into()))?;
    let klen = wrap_len(&wrap_alg.oid)?;
    let Some(enc) = kari.recipient_enc_keys.iter().find(|r| match &r.rid {
        KeyAgreeRecipientIdentifier::IssuerAndSerialNumber(i) => {
            i.issuer == me.issuer && i.serial_number == me.serial_number
        }
        KeyAgreeRecipientIdentifier::RKeyId(_) => true,
    }) else {
        return Ok(None);
    };
    let OriginatorIdentifierOrKey::OriginatorKey(orig) = &kari.originator else {
        return Err(CryptoError::Unsupported("remitente sin clave efímera".into()));
    };
    let point = orig.public_key.as_bytes().ok_or_else(|| CryptoError::Malformed("clave efímera".into()))?;
    let eph = p256::PublicKey::from_sec1_bytes(point).map_err(|_| CryptoError::Malformed("clave efímera".into()))?;
    let z = p256::ecdh::diffie_hellman(secret.to_nonzero_scalar(), eph.as_affine());
    let info = shared_info(&wrap_alg.oid, klen);
    let kek = kdf(&kari.key_enc_alg.oid, z.raw_secret_bytes(), &info, klen)?;
    unwrap(&kek, enc.enc_key.as_bytes()).map(Some)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Vector de RFC 3394 §4.6 (AES-256 Key Wrap de 256 bits) y el `SharedInfo` en DER.
    #[test]
    fn key_wrap_and_shared_info() {
        let hex = |s: &str| {
            (0..s.len()).step_by(2).map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap()).collect::<Vec<u8>>()
        };
        let kek = hex("000102030405060708090A0B0C0D0E0F101112131415161718191A1B1C1D1E1F");
        let key = hex("00112233445566778899AABBCCDDEEFF000102030405060708090A0B0C0D0E0F");
        let want = hex("28C9F404C4B810F4CBCCB35CFB87F8263F5786E2D80ED326CBC7F0E71A99F43BFB988B9B7A02DD21");
        assert_eq!(wrap(&kek, &key).unwrap(), want);
        assert_eq!(unwrap(&kek, &want).unwrap(), key);
        assert!(unwrap(&kek, &want[..39]).is_err());
        // El SharedInfo es DER válido: SEQUENCE con el OID y [2].
        let si = shared_info(&OID_AES256_WRAP, 32);
        assert_eq!(si.len(), 23);
        assert_eq!(si[1] as usize, si.len() - 2);
        assert_eq!(&si[2..15], &[0x30, 0x0B, 0x06, 0x09, 0x60, 0x86, 0x48, 0x01, 0x65, 0x03, 0x04, 0x01, 0x2D]);
        assert_eq!(&si[15..], &[0xA2, 0x06, 0x04, 0x04, 0x00, 0x00, 0x01, 0x00]);
        assert!(wrap_len(&OID_AES128_WRAP).unwrap() == 16 && wrap_len(&OID_DH_SHA1).is_err());
    }
}
