use std::io::{self, Read};
use std::ops::Range;

use super::AudioError;

#[derive(Default)]
pub(super) struct Comments {
    start: Option<u64>,
    end: Option<u64>,
    gain: Option<f32>,
}

impl Comments {
    pub fn read(mut input: impl Read) -> Result<Self, AudioError> {
        let vendor_len = read_u32(&mut input)?;
        skip(&mut input, u64::from(vendor_len))?;
        let count = read_u32(&mut input)?;

        let mut comments = Self::default();
        let mut prefix = [0; 128];
        for _ in 0..count {
            let len = read_u32(&mut input)? as usize;
            let prefix_len = len.min(prefix.len());
            let text = prefix
                .get_mut(..prefix_len)
                .ok_or(AudioError::Invalid("comment length"))?;
            input
                .read_exact(text)
                .map_err(|_| AudioError::Truncated("comment"))?;
            comments.read_field(text, len == prefix_len)?;
            skip(&mut input, (len - prefix_len) as u64)?;
        }
        Ok(comments)
    }

    fn read_field(&mut self, text: &[u8], complete: bool) -> Result<(), AudioError> {
        let mut parts = text.splitn(2, |&byte| byte == b'=');
        let name = parts.next().unwrap_or_default();
        let value = parts.next().unwrap_or_default();
        let field = ["CS_LOOP_START", "CS_LOOP_END", "CS_GAIN"]
            .into_iter()
            .find(|field| name.eq_ignore_ascii_case(field.as_bytes()));
        let Some(field) = field else { return Ok(()) };
        if !complete {
            return Err(AudioError::Invalid(field));
        }
        let value = std::str::from_utf8(value).map_err(|_| AudioError::Invalid(field))?;
        match field {
            "CS_LOOP_START" => set_frame(&mut self.start, value, field)?,
            "CS_LOOP_END" => set_frame(&mut self.end, value, field)?,
            _ => {
                let gain = value
                    .parse::<f32>()
                    .ok()
                    .filter(|db| db.is_finite() && 10_f32.powf(*db / 20.0).is_finite())
                    .ok_or(AudioError::Invalid(field))?;
                if self.gain.replace(gain).is_some() {
                    return Err(AudioError::Invalid("duplicate CS_GAIN"));
                }
            }
        }
        Ok(())
    }

    pub fn finish(self, max_frame: u64) -> Result<(Option<Range<u64>>, f32), AudioError> {
        let points = match (self.start, self.end) {
            (None, None) => None,
            (Some(start), Some(end)) if start < end && end <= max_frame => Some(start..end),
            _ => return Err(AudioError::Invalid("CS_LOOP_START/CS_LOOP_END range")),
        };
        Ok((points, self.gain.unwrap_or(0.0)))
    }
}

fn set_frame(slot: &mut Option<u64>, value: &str, field: &'static str) -> Result<(), AudioError> {
    if !value.bytes().all(|byte| byte.is_ascii_digit()) {
        return Err(AudioError::Invalid(field));
    }
    let frame = value.parse().ok().ok_or(AudioError::Invalid(field))?;
    if slot.replace(frame).is_some() {
        return Err(AudioError::Invalid(field));
    }
    Ok(())
}

fn read_u32(input: &mut impl Read) -> Result<u32, AudioError> {
    let mut bytes = [0; 4];
    input
        .read_exact(&mut bytes)
        .map_err(|_| AudioError::Truncated("comment length"))?;
    Ok(u32::from_le_bytes(bytes))
}

fn skip(input: &mut impl Read, len: u64) -> Result<(), AudioError> {
    if len != 0 && io::copy(&mut input.take(len), &mut io::sink()).ok() != Some(len) {
        return Err(AudioError::Truncated("comment data"));
    }
    Ok(())
}
