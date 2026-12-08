use super::ktx2::{Reader, padding, take};
use super::{AlphaHint, Error, MAX_METADATA_BYTES, Metadata, Result, TextureShape};

pub(super) fn read(bytes: &[u8], shape: TextureShape) -> Result<Metadata<'_>> {
    let mut metadata = Metadata::default();
    let mut reader = Reader::new(bytes, "key/value data");
    let mut last_key = "";
    while !reader.bytes.is_empty() {
        let len = reader.u32()? as usize;
        let entry = take(&mut reader.bytes, len, "key/value entry")?;
        padding(take(
            &mut reader.bytes,
            len.next_multiple_of(4) - len,
            "key/value padding",
        )?)?;
        let mut fields = entry.splitn(2, |&byte| byte == 0);
        let (Some(key), Some(value)) = (fields.next(), fields.next()) else {
            return Err(Error::Container("metadata key is missing its NUL terminator"));
        };
        let key = std::str::from_utf8(key).map_err(|_| Error::Container("metadata key is not UTF-8"))?;
        if key <= last_key || key.starts_with('\u{feff}') {
            return Err(Error::Container(
                "metadata keys are empty, unsorted, or duplicated",
            ));
        }
        last_key = key;
        let error = || Error::Metadata(key.to_owned());
        let text = || {
            let value = value.strip_suffix(&[0]).unwrap_or(value);
            let text = std::str::from_utf8(value).map_err(|_| error())?;
            if text.contains('\0') {
                return Err(error());
            }
            Ok(text)
        };
        match key {
            "cs.alpha" => {
                metadata.alpha = Some(match text()? {
                    "opaque" => AlphaHint::Opaque,
                    "mask" => AlphaHint::Mask,
                    "blend" => AlphaHint::Blend,
                    _ => return Err(error()),
                })
            }
            "cs.lowq_skip" => {
                let value = text()?;
                if value.is_empty() || !value.bytes().all(|b| b.is_ascii_digit()) {
                    return Err(error());
                }
                metadata.lowq_skip = Some(value.parse().map_err(|_| error())?);
            }
            "cs.source" => metadata.source = Some(text()?),
            "cs.average_rgba" => metadata.average_rgba = Some(value.try_into().map_err(|_| error())?),
            "KTXorientation" => metadata.orientation = Some(text()?),
            "KTXswizzle" => metadata.swizzle = Some(text()?),
            "KTXanimData" => {
                return Err(Error::Container(
                    "KTX animation data is unsupported; use a texture sequence",
                ));
            }
            _ => {}
        }
    }
    validate(metadata, shape)?;
    Ok(metadata)
}

fn validate(metadata: Metadata<'_>, shape: TextureShape) -> Result<()> {
    if let Some(orientation) = metadata.orientation
        && (!matches!(orientation, "rd" | "ru" | "ld" | "lu")
            || (shape == TextureShape::Cube && orientation != "rd"))
    {
        return Err(Error::Metadata("KTXorientation".into()));
    }
    if let Some(swizzle) = metadata.swizzle
        && (swizzle.len() != 4
            || !swizzle
                .bytes()
                .all(|b| matches!(b, b'r' | b'g' | b'b' | b'a' | b'0' | b'1')))
    {
        return Err(Error::Metadata("KTXswizzle".into()));
    }
    if metadata.source.is_some_and(|s| s.contains('\0')) {
        return Err(Error::Metadata("cs.source".into()));
    }
    Ok(())
}

pub(super) fn write(metadata: Metadata<'_>, shape: TextureShape) -> Result<Vec<u8>> {
    validate(metadata, shape)?;
    let mut bytes = Vec::new();
    let mut entry = |key: &str, value: &[u8], text: bool| -> Result<()> {
        let overhead = key.len() + 1 + usize::from(text);
        if value.len() > MAX_METADATA_BYTES - overhead {
            return Err(Error::Limit("metadata bytes"));
        }
        let size = value.len() + overhead;
        let end = bytes.len() + 4 + size.next_multiple_of(4);
        if end > MAX_METADATA_BYTES {
            return Err(Error::Limit("metadata bytes"));
        }
        bytes.extend_from_slice(&(size as u32).to_le_bytes());
        bytes.extend_from_slice(key.as_bytes());
        bytes.push(0);
        bytes.extend_from_slice(value);
        bytes.resize(end, 0);
        Ok(())
    };
    // KTX requires keys to be sorted by Unicode code point.
    if let Some(orientation) = metadata.orientation {
        entry("KTXorientation", orientation.as_bytes(), true)?;
    }
    if let Some(swizzle) = metadata.swizzle {
        entry("KTXswizzle", swizzle.as_bytes(), true)?;
    }
    if let Some(alpha) = metadata.alpha {
        let alpha = match alpha {
            AlphaHint::Opaque => "opaque",
            AlphaHint::Mask => "mask",
            AlphaHint::Blend => "blend",
        };
        entry("cs.alpha", alpha.as_bytes(), true)?;
    }
    if let Some(average) = metadata.average_rgba {
        entry("cs.average_rgba", &average, false)?;
    }
    if let Some(skip) = metadata.lowq_skip {
        entry("cs.lowq_skip", skip.to_string().as_bytes(), true)?;
    }
    if let Some(source) = metadata.source {
        entry("cs.source", source.as_bytes(), true)?;
    }
    Ok(bytes)
}
