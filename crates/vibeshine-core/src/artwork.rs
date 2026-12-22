//! Resolve covers only through persisted library records and host-owned keys.
use serde_json::Value;
use vibeshine_sdk::state::StateError;

pub(crate) const MAX_COVER_BYTES: usize = 2 * 1024 * 1024;
pub(crate) const MAX_COVER_INPUT_BYTES: usize = 16 * 1024 * 1024;

pub(crate) struct Cover {
    pub mime: &'static str,
    pub bytes: Vec<u8>,
}

#[derive(Clone, Debug)]
pub(crate) enum CoverReference {
    None,
    Invalid,
    Stored(String),
    Steam(String),
}

pub(crate) enum CoverLookup {
    Unknown,
    Known(Option<Cover>),
}

impl CoverReference {
    pub(crate) fn from_record(app: &Value) -> Self {
        let key = app["image-path"].as_str().unwrap_or_default();
        if key.is_empty() {
            return Self::None;
        }
        if let Some(id) = key.strip_prefix("steam:") {
            if app["steam-id"].as_str() == Some(id)
                && id
                    .parse::<u32>()
                    .is_ok_and(|n| n > 0 && n.to_string() == id)
            {
                return Self::Steam(id.to_owned());
            }
            return Self::Invalid;
        }
        if key
            .strip_prefix("library/covers/")
            .is_some_and(|k| k.len() == 64 && k.bytes().all(|b| b.is_ascii_hexdigit()))
        {
            return Self::Stored(key.to_owned());
        }
        Self::Invalid
    }
}

pub(crate) fn for_uuid(pairing: &crate::Pairing, uuid: &str) -> Result<CoverLookup, StateError> {
    if pairing.protocol.buttons.reserved_uuid(uuid) {
        return Ok(CoverLookup::Unknown);
    }
    let Some(app) =
        crate::catalog_store::CatalogStore::new(pairing.host.database.clone()).find_uuid(uuid)?
    else {
        return Ok(CoverLookup::Unknown);
    };
    let reference = CoverReference::from_record(&app);
    #[cfg(any(target_os = "linux", all(windows, target_arch = "x86_64")))]
    if app["remote-monitor-profile"] == true
        && crate::catalog_store::valid_monitor_uuid(uuid, &pairing.protocol.buttons)
        && (matches!(reference, CoverReference::None)
            || pairing
                .protocol
                .buttons
                .button(vibeshine_sdk::client::SessionAction::Monitor)
                .and_then(|b| b.cover_reference.as_ref())
                .is_some_and(|cover| app["image-path"] == *cover))
    {
        return Ok(CoverLookup::Known(crate::moonlight::monitor_cover(pairing)));
    }
    Ok(CoverLookup::Known(resolve(pairing, &reference)?))
}

pub(crate) fn resolve(
    pairing: &crate::Pairing,
    reference: &CoverReference,
) -> Result<Option<Cover>, StateError> {
    let logger = vibeshine_module_state::diagnostic_logger("library-artwork");
    let warn = |cause| {
        let _ = logger.log_warning(
            "Library artwork is unavailable",
            cause,
            "The application is shown without this cover",
        );
    };
    match reference {
        CoverReference::None => Ok(None),
        CoverReference::Invalid => {
            warn("The stored artwork reference is invalid or does not match its provider identity");
            Ok(None)
        }
        CoverReference::Stored(key) => {
            let bytes = pairing.host.records.get(key)?;
            let cover = bytes.and_then(normalize);
            if cover.is_none() {
                warn("The stored cover is missing, invalid, or exceeds the supported limits");
            }
            Ok(cover)
        }
        CoverReference::Steam(id) => {
            let local_art =
                crate::library_provider::artwork(pairing.library_source.as_ref(), id, &logger)
                    .ok()
                    .flatten();
            let had_local = local_art.is_some();
            let is_user_override = local_art.as_ref().is_some_and(|art| {
                art.provenance == vibeshine_sdk::library::ArtworkProvenance::UserOverride
            });
            let local = local_art.and_then(|art| normalize(art.artwork.bytes));
            if had_local && local.is_none() {
                let _ = logger.log_warning(
                    "Steam artwork could not be decoded",
                    "The local cover is invalid or exceeds supported limits",
                    "The host tries an available remote cover",
                );
            }
            let low_resolution = local.as_ref().is_none_or(|cover| {
                image::ImageReader::new(std::io::Cursor::new(&cover.bytes))
                    .with_guessed_format()
                    .ok()
                    .and_then(|r| r.into_dimensions().ok())
                    .is_none_or(|(width, height)| width < 600 || height < 900)
            });
            let remote_art = if low_resolution && (!is_user_override || local.is_none()) {
                pairing
                    .steam_artwork_broker
                    .as_ref()
                    .and_then(|broker| broker.fetch(id.parse().ok()?))
            } else {
                None
            };
            let had_remote = remote_art.is_some();
            let remote = remote_art.and_then(|art| normalize(art.bytes));
            if had_remote && remote.is_none() {
                let _ = logger.log_warning(
                    "Steam artwork could not be decoded",
                    "The remote cover is invalid or exceeds supported limits",
                    "The host uses the local cover if available",
                );
            }
            let cover = remote.or(local);
            if cover.is_none() {
                warn("No supported, decodable Steam cover was available within the host's limits");
            }
            Ok(cover)
        }
    }
}

pub(crate) fn valid_uploaded_png(bytes: &[u8]) -> bool {
    bytes.len() <= vibeshine_sdk::state::MAX_VALUE_BYTES
        && bytes.starts_with(b"\x89PNG\r\n\x1a\n")
        && normalize(bytes).is_some()
}

// Bound decoder allocations and concurrent work, including for user-uploaded covers.
fn normalize(bytes: impl AsRef<[u8]>) -> Option<Cover> {
    use std::io::Cursor;
    use std::sync::{Condvar, Mutex, OnceLock};
    static GATE: OnceLock<(Mutex<usize>, Condvar)> = OnceLock::new();
    type CoverCache = std::collections::VecDeque<(Vec<u8>, Vec<u8>)>;
    static CACHE: OnceLock<Mutex<CoverCache>> = OnceLock::new();
    let bytes = bytes.as_ref();
    if bytes.is_empty() || bytes.len() > MAX_COVER_INPUT_BYTES {
        return None;
    }
    let digest = aws_lc_rs::digest::digest(&aws_lc_rs::digest::SHA256, bytes)
        .as_ref()
        .to_vec();
    let cache = CACHE.get_or_init(|| Mutex::new(std::collections::VecDeque::new()));
    if let Some((_, png)) = cache
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .iter()
        .find(|(key, _)| *key == digest)
    {
        return Some(Cover {
            mime: "image/png",
            bytes: png.clone(),
        });
    }
    let gate = GATE.get_or_init(|| (Mutex::new(0), Condvar::new()));
    let mut active = gate.0.lock().unwrap_or_else(|e| e.into_inner());
    while *active >= 4 {
        active = gate.1.wait(active).unwrap_or_else(|e| e.into_inner());
    }
    *active += 1;
    drop(active);
    struct Permit(&'static (Mutex<usize>, Condvar));
    impl Drop for Permit {
        fn drop(&mut self) {
            let mut active = self.0.0.lock().unwrap_or_else(|e| e.into_inner());
            *active -= 1;
            self.0.1.notify_one();
        }
    }
    let _permit = Permit(gate);
    let reader = image::ImageReader::new(Cursor::new(bytes))
        .with_guessed_format()
        .ok()?;
    if !matches!(
        reader.format()?,
        image::ImageFormat::Png | image::ImageFormat::Jpeg | image::ImageFormat::WebP
    ) {
        return None;
    }
    let (width, height) = image::ImageReader::new(Cursor::new(bytes))
        .with_guessed_format()
        .ok()?
        .into_dimensions()
        .ok()?;
    if width == 0
        || height == 0
        || width > 4096
        || height > 4096
        || u64::from(width) * u64::from(height) > 4_194_304
    {
        return None;
    }
    let mut reader = reader;
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(4096);
    limits.max_image_height = Some(4096);
    limits.max_alloc = Some(32 * 1024 * 1024);
    reader.limits(limits);
    let mut image = reader.decode().ok()?;
    let mut output = Cursor::new(Vec::new());
    image.write_to(&mut output, image::ImageFormat::Png).ok()?;
    let mut bytes = output.into_inner();
    if bytes.len() > MAX_COVER_BYTES {
        image = image.thumbnail(600, 900);
        let mut output = Cursor::new(Vec::new());
        image.write_to(&mut output, image::ImageFormat::Png).ok()?;
        bytes = output.into_inner();
    }
    if bytes.len() > MAX_COVER_BYTES {
        return None;
    }
    let mut cache = cache.lock().unwrap_or_else(|e| e.into_inner());
    if cache.len() >= 8 {
        cache.pop_front();
    }
    cache.push_back((digest, bytes.clone()));
    Some(Cover {
        mime: "image/png",
        bytes,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    #[test]
    fn references_are_bound_to_their_persisted_provider_identity() {
        use serde_json::json;
        assert!(
            matches!(CoverReference::from_record(&json!({"image-path":"steam:42", "steam-id":"42"})), CoverReference::Steam(id) if id == "42")
        );
        for record in [
            json!({"image-path":"steam:42", "steam-id":"43"}),
            json!({"image-path":"steam:042", "steam-id":"042"}),
            json!({"image-path":"../../secret"}),
        ] {
            assert!(matches!(
                CoverReference::from_record(&record),
                CoverReference::Invalid
            ));
        }
        assert!(matches!(
            CoverReference::from_record(&json!({})),
            CoverReference::None
        ));
    }

    #[test]
    fn normalizes_jpeg_and_rejects_invalid_or_oversized_images() {
        let image = image::DynamicImage::new_rgb8(4, 6);
        let mut jpeg = Cursor::new(Vec::new());
        image.write_to(&mut jpeg, image::ImageFormat::Jpeg).unwrap();
        let result = normalize(jpeg.into_inner()).unwrap();
        assert_eq!(result.mime, "image/png");
        assert_eq!(image::load_from_memory(&result.bytes).unwrap().width(), 4);
        assert!(normalize(b"\x89PNG\r\n\x1a\ninvalid").is_none());
        assert!(normalize(vec![0; MAX_COVER_INPUT_BYTES + 1]).is_none());
        let mut huge = Cursor::new(Vec::new());
        image::DynamicImage::new_rgb8(4097, 1)
            .write_to(&mut huge, image::ImageFormat::Png)
            .unwrap();
        assert!(normalize(huge.into_inner()).is_none());
    }
}
