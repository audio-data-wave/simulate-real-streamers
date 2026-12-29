use std::io::Cursor;

/// Checks that the streamer can play a WAV file, by decoding all of it with the same crate.
///
/// The streamer panics on every file rejected here, and is then restarted in a loop. This is CPU
/// bound, so call it from a blocking thread. The error is meant for the uploader.
pub fn validate_streamable_wav(data: &[u8]) -> Result<(), String> {
    let mut reader = hound::WavReader::new(Cursor::new(data))
        .map_err(|err| format!("Provided file is not a supported WAV file: {err}"))?;
    let spec = reader.spec();

    if !matches!(spec.channels, 1 | 2) {
        return Err(format!(
            "Unsupported number of channels: {}. Only mono (1) and stereo (2) WAV files are supported",
            spec.channels
        ));
    }
    if spec.sample_rate == 0 {
        return Err("WAV file has a sample rate of 0 Hz".to_string());
    }
    if reader.len() == 0 {
        return Err("WAV file contains no audio samples".to_string());
    }

    match spec.sample_format {
        hound::SampleFormat::Float => reader.samples::<f32>().try_for_each(|s| s.map(drop)),
        hound::SampleFormat::Int => reader.samples::<i32>().try_for_each(|s| s.map(drop)),
    }
    .map_err(|err| format!("WAV file has truncated or unsupported audio data: {err}"))
}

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

    /// 16-bit PCM file with a consistent header
    fn pcm16(channels: u16, sample_rate: u32, data_size: u32, samples: &[u8]) -> Vec<u8> {
        let block_align = channels * 2;
        let body = [
            1u16.to_le_bytes().as_slice(),
            &channels.to_le_bytes(),
            &sample_rate.to_le_bytes(),
            &(sample_rate * u32::from(block_align)).to_le_bytes(),
            &block_align.to_le_bytes(),
            &16u16.to_le_bytes(),
        ]
        .concat();
        wav(&[chunk(b"fmt ", 16, &body), chunk(b"data", data_size, samples)])
    }

    #[test]
    fn accepts_streamable_files() {
        for channels in [1, 2] {
            assert_eq!(validate_streamable_wav(&pcm16(channels, 8_000, 8, &[0; 8])), Ok(()));
        }
    }

    #[test]
    fn rejects_unstreamable_files() {
        let mut adpcm = pcm16(1, 8_000, 8, &[0; 8]);
        adpcm[20] = 2; // format tag

        for (file, expected) in [
            (pcm16(3, 8_000, 12, &[0; 12]), "number of channels: 3"),
            (pcm16(1, 0, 8, &[0; 8]), "0 Hz"),
            (pcm16(1, 8_000, 0, &[]), "no audio samples"),
            (pcm16(1, 8_000, 8, &[0; 4]), "truncated"),
            (adpcm, "not a supported WAV"),
            (wav(&[]), "not a supported WAV"),
            (wav(&[fmt(BYTE_RATE)]), "not a supported WAV"),
        ] {
            let err = validate_streamable_wav(&file).unwrap_err();
            assert!(err.contains(expected), "{err:?} should contain {expected:?}");
        }
    }
}
