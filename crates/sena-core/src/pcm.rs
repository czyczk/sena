//! Minimal RIFF/WAVE header writing shared by the encoder's spool files and
//! the decoder's WAV output: one canonical 44-byte header (16-byte fmt
//! chunk, no extras) for PCM (16/24-bit) or IEEE float (32-bit).

/// Bytes in a canonical RIFF/WAVE header (fmt chunk of 16 bytes, no extras).
pub const WAV_HEADER_LEN: usize = 44;

/// Append a canonical RIFF/WAVE header. `data_len` is the payload byte
/// count; streaming writers pass a placeholder and patch the sizes later.
pub fn write_wav_header(
    out: &mut Vec<u8>,
    sample_rate: u32,
    channels: u16,
    bits: u16,
    data_len: u32,
) {
    let byte_rate = sample_rate * u32::from(channels) * u32::from(bits) / 8;
    let block_align = channels * bits / 8;
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&36u32.wrapping_add(data_len).to_le_bytes());
    out.extend_from_slice(b"WAVEfmt ");
    out.extend_from_slice(&16u32.to_le_bytes());
    // Format tag: IEEE float for 32-bit, PCM otherwise.
    out.extend_from_slice(&(if bits == 32 { 3u16 } else { 1u16 }).to_le_bytes());
    out.extend_from_slice(&channels.to_le_bytes());
    out.extend_from_slice(&sample_rate.to_le_bytes());
    out.extend_from_slice(&byte_rate.to_le_bytes());
    out.extend_from_slice(&block_align.to_le_bytes());
    out.extend_from_slice(&bits.to_le_bytes());
    out.extend_from_slice(b"data");
    out.extend_from_slice(&data_len.to_le_bytes());
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn header_layout_and_sizes() {
        let mut h = Vec::new();
        write_wav_header(&mut h, 48_000, 2, 16, 0x1234);
        assert_eq!(h.len(), WAV_HEADER_LEN);
        assert_eq!(&h[0..4], b"RIFF");
        assert_eq!(u32::from_le_bytes(h[4..8].try_into().unwrap()), 36 + 0x1234);
        assert_eq!(&h[8..16], b"WAVEfmt ");
        assert_eq!(u32::from_le_bytes(h[16..20].try_into().unwrap()), 16);
        assert_eq!(u16::from_le_bytes(h[20..22].try_into().unwrap()), 1);
        assert_eq!(u16::from_le_bytes(h[22..24].try_into().unwrap()), 2);
        assert_eq!(u32::from_le_bytes(h[24..28].try_into().unwrap()), 48_000);
        assert_eq!(u32::from_le_bytes(h[28..32].try_into().unwrap()), 192_000);
        assert_eq!(u16::from_le_bytes(h[32..34].try_into().unwrap()), 4);
        assert_eq!(u16::from_le_bytes(h[34..36].try_into().unwrap()), 16);
        assert_eq!(&h[36..40], b"data");
        assert_eq!(u32::from_le_bytes(h[40..44].try_into().unwrap()), 0x1234);
    }

    #[test]
    fn float_tag_and_byte_rate() {
        let mut h = Vec::new();
        write_wav_header(&mut h, 44_100, 2, 32, 8);
        assert_eq!(u16::from_le_bytes(h[20..22].try_into().unwrap()), 3);
        assert_eq!(u32::from_le_bytes(h[28..32].try_into().unwrap()), 352_800);
        assert_eq!(u16::from_le_bytes(h[32..34].try_into().unwrap()), 8);
    }
}
