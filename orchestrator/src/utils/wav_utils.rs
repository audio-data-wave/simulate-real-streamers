/// Computes the duration in seconds of a WAV file from its header.
///
/// Returns `None` when the bytes are not a RIFF/WAVE file or the header is malformed.
pub fn wav_duration_seconds(data: &[u8]) -> Option<f64> {
    if data.get(0..4)? != b"RIFF" || data.get(8..12)? != b"WAVE" {
        return None;
    }

    let mut byte_rate: Option<u32> = None;
    let mut offset: usize = 12;

    loop {
        let id = data.get(offset..offset.checked_add(4)?)?;
        let size = read_u32_le(data, offset + 4)? as usize;
        let body = offset + 8;

        if id == b"fmt " {
            byte_rate = read_u32_le(data, body + 8);
        } else if id == b"data" {
            let byte_rate = byte_rate.filter(|rate| *rate > 0)?;
            // Streamed WAVs may leave the size as 0 or 0xFFFFFFFF; use the remaining bytes instead
            let available = data.len() - body;
            let data_size = if size == 0 { available } else { size.min(available) };
            return Some(data_size as f64 / f64::from(byte_rate));
        }

        // Chunks are word-aligned
        offset = body.checked_add(size)?.checked_add(size % 2)?;
    }
}

fn read_u32_le(data: &[u8], offset: usize) -> Option<u32> {
    let bytes = data.get(offset..offset.checked_add(4)?)?;
    Some(u32::from_le_bytes(bytes.try_into().ok()?))
}

#[cfg(test)]
mod tests {
    use super::*;

    const BYTE_RATE: u32 = 16_000;

    fn chunk(id: &[u8; 4], size: u32, body: &[u8]) -> Vec<u8> {
        [id.as_slice(), &size.to_le_bytes(), body].concat()
    }

    fn wav(chunks: &[Vec<u8>]) -> Vec<u8> {
        [b"RIFF\0\0\0\0WAVE".to_vec(), chunks.concat()].concat()
    }

    fn fmt(byte_rate: u32) -> Vec<u8> {
        let mut body = [0u8; 16];
        body[8..12].copy_from_slice(&byte_rate.to_le_bytes());
        chunk(b"fmt ", 16, &body)
    }

    #[test]
    fn computes_duration() {
        let file = wav(&[fmt(BYTE_RATE), chunk(b"data", 24_000, &[0; 24_000])]);
        assert_eq!(wav_duration_seconds(&file), Some(1.5));
    }

    #[test]
    fn skips_odd_sized_chunks_and_ignores_trailing_ones() {
        let file = wav(&[
            chunk(b"LIST", 3, &[0; 4]),
            fmt(BYTE_RATE),
            chunk(b"data", 16_000, &[0; 16_000]),
            chunk(b"LIST", 4, &[0; 4]),
        ]);
        assert_eq!(wav_duration_seconds(&file), Some(1.0));
    }

    #[test]
    fn uses_remaining_bytes_when_data_size_is_a_placeholder() {
        for size in [0, u32::MAX] {
            let file = wav(&[fmt(BYTE_RATE), chunk(b"data", size, &[0; 8_000])]);
            assert_eq!(wav_duration_seconds(&file), Some(0.5));
        }
    }

    #[test]
    fn rejects_malformed_files() {
        assert_eq!(wav_duration_seconds(b""), None);
        assert_eq!(wav_duration_seconds(b"ID3 not a wav file"), None);
        assert_eq!(wav_duration_seconds(&wav(&[])), None);
        assert_eq!(wav_duration_seconds(&wav(&[fmt(BYTE_RATE)])), None);
        assert_eq!(wav_duration_seconds(&wav(&[chunk(b"data", 4, &[0; 4])])), None);
        assert_eq!(wav_duration_seconds(&wav(&[fmt(0), chunk(b"data", 4, &[0; 4])])), None);
    }
}
