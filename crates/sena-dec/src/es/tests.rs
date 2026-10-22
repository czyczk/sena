use super::*;
use crate::demux::{self, Demuxed};

fn asset_bytes(name: &str) -> Vec<u8> {
    std::fs::read(format!(
        "{}/../../assets/e2e/{name}.sena",
        env!("CARGO_MANIFEST_DIR")
    ))
    .unwrap()
}

fn store_params(bytes: &[u8]) -> (EsParams, Vec<BlockRef>) {
    let indexed = demux::index_container(
        &mut |pos, len| demux::mem_read_at(bytes, pos, len),
        true,
    )
    .unwrap();
    let mut params = parse_params(indexed.init).unwrap();
    params.info.audio_span_bytes = indexed.audio_span_bytes;
    (params, indexed.blocks)
}

fn decode_all(dec: &mut EsDecoder) -> Vec<f32> {
    let mut pcm = Vec::new();
    let mut buf = vec![0.0f32; 4096 * 2];
    loop {
        let n = dec.pull(&mut buf, 4096).unwrap();
        if n == 0 {
            if dec.at_eof() {
                break;
            }
            // push-mode starvation is not expected in these tests
            panic!("starved with {} queued", dec.queued());
        }
        pcm.extend_from_slice(&buf[..n as usize * 2]);
    }
    pcm
}

fn store_decoder(bytes: &[u8]) -> EsDecoder {
    let (params, blocks) = store_params(bytes);
    EsDecoder::open_store(
        params,
        BlockStore::Memory {
            bytes: bytes.to_vec(),
            blocks,
        },
    )
    .unwrap()
}

fn push_decoder(bytes: &[u8]) -> EsDecoder {
    let (params, blocks) = store_params(bytes);
    let mut dec = EsDecoder::open_push(params).unwrap();
    for b in &blocks {
        let data = &bytes[b.offset as usize..b.offset as usize + b.len as usize];
        dec.push(b.t_ns, data).unwrap();
    }
    dec.finish();
    dec
}

/// Push mode (host demuxes, feeds blocks) must equal container mode
/// bit-for-bit.
#[test]
fn push_matches_container_decode() {
    for asset in [
        "01__p300__lfa__hf144",
        "01__p600__3t__hf160+96",
        "01__p600xfi__hf96",
    ] {
        let bytes = asset_bytes(asset);
        let reference = decode_all(&mut store_decoder(&bytes));
        let pushed = decode_all(&mut push_decoder(&bytes));
        assert_eq!(pushed.len(), reference.len(), "{asset}: length");
        assert_eq!(pushed, reference, "{asset}: push != container");
    }
}

/// Warmup over a shadow block source must equal a container seek
/// bit-for-bit (it *is* the same decode, just fed differently).
#[test]
fn warmup_seek_matches_container_seek() {
    let bytes = asset_bytes("01__p600__3t__hf160+96");
    for target in [123_456u64, 640_000, 959_900] {
        let reference = {
            let mut d = store_decoder(&bytes);
            d.seek(target).unwrap();
            decode_all(&mut d)
        };
        let warmed = {
            let (params, blocks) = store_params(&bytes);
            let mut d = EsDecoder::open_push(params).unwrap();
            let shadow = BlockStore::Memory {
                bytes: bytes.clone(),
                blocks: blocks.clone(),
            };
            d.warmup_seek(shadow, target).unwrap();
            // Simulate a demuxer delivering from the 1 s cue at/below
            // the target: push every block from the cue on; the warmup
            // overlap is deduped by timestamp.
            let cue_block = (target * 1_000_000_000 / SAMPLE_RATE as u64) / 1_000_000_000 * 50;
            for b in &blocks[cue_block as usize..] {
                let data = &bytes[b.offset as usize..b.offset as usize + b.len as usize];
                d.push(b.t_ns, data).unwrap();
            }
            d.finish();
            decode_all(&mut d)
        };
        assert_eq!(warmed.len(), reference.len(), "target {target}: length");
        assert_eq!(warmed, reference, "target {target}: warmup != seek");
    }
}

/// Cold mid-stream start (no warmup): exact length from the emit point,
/// mid layer decodes immediately, and the LF layer joins at the first
/// independency AU (ramp).
#[test]
fn cold_start_ramp() {
    let bytes = asset_bytes("01__p300__lfa__hf144");
    let (params, blocks) = store_params(&bytes);
    let playable = params.info.playable_frames;
    let ps = params.mid_head.unwrap().pre_skip as u64;
    let ps_tf = params.tf_head.as_ref().map_or(0, |h| h.pre_skip as u64);
    let three = params.tf_head.is_some();
    let mut d = EsDecoder::open_push(params).unwrap();
    let b0 = 500u64; // 10 s in
    for b in &blocks[b0 as usize..] {
        let data = &bytes[b.offset as usize..b.offset as usize + b.len as usize];
        d.push(b.t_ns, data).unwrap();
    }
    d.finish();
    let emit_start = b0 * es::BLOCK_FRAMES - if three { ps.min(ps_tf) } else { 0 };
    let out = decode_all(&mut d);
    assert_eq!(out.len() as u64, (playable - emit_start) * 2);
    // Mid layer decoded from the start...
    let early_peak = out[..48000 * 2].iter().fold(0.0f32, |a, &v| a.max(v.abs()));
    assert!(early_peak > 1e-3, "mid layer silent at ramp start");
    // ...and the LF layer joins (indep spacing is ~0.5 s in this asset):
    // full-band content must appear within the first second.
    let later: Vec<f32> = out[48000 * 2..96000 * 2].to_vec();
    let later_peak = later.iter().fold(0.0f32, |a, &v| a.max(v.abs()));
    assert!(later_peak > 1e-2, "no audio after ramp join");
}

/// The streaming/container decoder must equal the whole-file pipeline:
/// with the zero-phase resampler guard context retained across chunks
/// there are no chunk-boundary seams.
#[test]
fn streaming_matches_whole_file_pipeline() {
    for asset in [
        "01__p300__lfa__hf144",
        "01__p600__lfd__hf136",
        "01__p600__3t__hf160+96",
        "05__p300__lfa__hf144",
        "09__p600__lfd__hf136",
        "01__p600xfi__hf96",
    ] {
        let bytes = asset_bytes(asset);
        let whole = crate::pipeline::decode(&Demuxed::parse(bytes.clone()).unwrap()).unwrap();
        let whole_pcm = whole.pcm_f64();
        let streamed = decode_all(&mut store_decoder(&bytes));
        assert_eq!(streamed.len(), whole_pcm.len(), "{asset}: length");
        let max = streamed
            .iter()
            .zip(whole_pcm.iter())
            .map(|(s, w)| (*s as f64 - *w as f32 as f64).abs())
            .fold(0.0f64, f64::max);
        assert!(
            max <= 1e-6,
            "{asset}: max streaming-vs-whole-file diff {max}"
        );
    }
}

/// Three-track seek: bit accounting stays bounded and mid-file seeks
/// keep exact length within the documented LF inexactness class.
#[test]
fn three_track_seek() {
    let bytes = asset_bytes("01__p600__3t__hf160+96");
    let whole = crate::pipeline::decode(&Demuxed::parse(bytes.clone()).unwrap()).unwrap();
    let whole_pcm: Vec<f32> = whole.pcm_f64().iter().map(|&v| v as f32).collect();
    let playable = whole.info().playable_frames as usize;

    // seek(0): bit-close to the continuous decode.
    let mut d = store_decoder(&bytes);
    d.seek(0).unwrap();
    let got = decode_all(&mut d);
    assert_eq!(got.len(), playable * 2);
    let max = got
        .iter()
        .zip(whole_pcm.iter())
        .map(|(a, b)| (a - b).abs())
        .fold(0.0f32, f32::max);
    assert!(max < 1e-4, "seek(0) vs continuous: {max}");

    // Mid-file seek: exact length; the diff stays within the LF seek
    // inexactness class.
    let target = (playable / 3) as u64;
    let mut d = store_decoder(&bytes);
    d.seek(target).unwrap();
    let got = decode_all(&mut d);
    assert_eq!(got.len(), (playable - target as usize) * 2);
    let settle = 24000; // 0.5 s
    let mut max = 0.0f32;
    for i in settle..playable - target as usize {
        for c in 0..2 {
            let diff = (got[i * 2 + c] - whole_pcm[target as usize * 2 + i * 2 + c]).abs();
            max = max.max(diff);
        }
    }
    assert!(max < 1.1, "mid-file seek diff {max}");
}

/// xHE mid (v3): the three-track layout with a 44.1 kHz USAC mid lane
/// decodes whole-file, and a mid-file seek keeps exact length and
/// converges to the continuous decode after the ramp.
#[test]
fn xhe_mid_seek() {
    let bytes = asset_bytes("01__p600xfi__hf96");
    let whole = crate::pipeline::decode(&Demuxed::parse(bytes.clone()).unwrap()).unwrap();
    let whole_pcm: Vec<f32> = whole.pcm_f64().iter().map(|&v| v as f32).collect();
    let playable = whole.info().playable_frames as usize;

    let mut d = store_decoder(&bytes);
    d.seek(0).unwrap();
    let got = decode_all(&mut d);
    assert_eq!(got.len(), playable * 2);
    let max = got
        .iter()
        .zip(whole_pcm.iter())
        .map(|(a, b)| (a - b).abs())
        .fold(0.0f32, f32::max);
    // The USAC lanes (LF + xHE mid) are not sample-exact across a
    // restart (decoder state re-converges); the Opus-mid class (~1e-4)
    // does not apply here.
    assert!(max < 5e-3, "seek(0) vs continuous: {max}");

    // The xHE mid trim-class fix made mid-file seeks content-exact
    // (before it, a content-only restart AU landed the mid one AU late:
    // diff ~0.7). Tight bound at half the track after a 1 s settle
    // (the restart state transient is a separate, gated matter).
    let target = (playable / 2) as u64;
    let mut d = store_decoder(&bytes);
    d.seek(target).unwrap();
    let got = decode_all(&mut d);
    assert_eq!(got.len(), (playable - target as usize) * 2);
    let mut max = 0.0f32;
    for i in 48000..playable - target as usize {
        for c in 0..2 {
            let diff = (got[i * 2 + c] - whole_pcm[target as usize * 2 + i * 2 + c]).abs();
            max = max.max(diff);
        }
    }
    assert!(max < 0.02, "mid-file seek diff {max}");
}

/// Regression pin for the mid-stream preroll defect: a diverged
/// post-restart xHE state can make a later independency AU emit
/// preroll+content (2048) instead of content-only (1024); if the
/// preroll enters the queue the whole mid lane shifts one AU off the
/// timeline forever (found as seeks diverging ~3.5 s in, card 80).
#[test]
fn xhe_mid_seek_residual_divergence() {
    let bytes = asset_bytes("01__p600xfi__hf96");
    let whole = crate::pipeline::decode(&Demuxed::parse(bytes.clone()).unwrap()).unwrap();
    let whole_pcm: Vec<f32> = whole.pcm_f64().iter().map(|&v| v as f32).collect();
    let playable = whole.info().playable_frames as usize;
    for frac in [4usize, 3] {
        let target = (playable / frac) as u64;
        let mut d = store_decoder(&bytes);
        d.seek(target).unwrap();
        let got = decode_all(&mut d);
        let mut max = 0.0f32;
        for i in 48000..got.len() / 2 {
            for c in 0..2 {
                let diff =
                    (got[i * 2 + c] - whole_pcm[target as usize * 2 + i * 2 + c]).abs();
                max = max.max(diff);
            }
        }
        assert!(max < 0.02, "seek to 1/{frac} residual diff {max}");
        // The settle windows must place the restart transient before
        // the target: the first 100 ms are then near-clean even at bad
        // anchors (pre-settle values here reached 0.17-1.6).
        let mut early = 0.0f32;
        for i in 0..4800.min(got.len() / 2) {
            for c in 0..2 {
                let diff =
                    (got[i * 2 + c] - whole_pcm[target as usize * 2 + i * 2 + c]).abs();
                early = early.max(diff);
            }
        }
        assert!(early < 0.05, "seek to 1/{frac} first-100ms diff {early}");
    }
}

/// xHE top band (v4, the xfi 288k nominal): the 44.1 kHz-output stream
/// must decode identically between the batch and streaming pipelines
/// (the golden gate), on both LF rates (the 441/160 and 441/320
/// resample grids).
#[test]
fn xfi288_stream_matches_batch() {
    for name in ["01__p600xfi__hf128x", "01__p300xfi__hf128x"] {
        let bytes = asset_bytes(name);
        let whole = crate::pipeline::decode(&Demuxed::parse(bytes.clone()).unwrap()).unwrap();
        assert_eq!(whole.info().sample_rate, 44100);
        let whole_pcm: Vec<f32> = whole.pcm_f64().iter().map(|&v| v as f32).collect();
        let playable = whole.info().playable_frames as usize;
        let got = {
            let mut d = store_decoder(&bytes);
            decode_all(&mut d)
        };
        assert_eq!(got.len(), playable * 2, "{name}: length");
        let max = got
            .iter()
            .zip(whole_pcm.iter())
            .map(|(a, b)| (a - b).abs())
            .fold(0.0f32, f32::max);
        assert!(max < 1e-5, "{name}: streaming vs batch max diff {max}");
    }
}

/// v4 seek acceptance: the settle windows place the restart transients
/// before the target; residual content-dependent transients are the
/// same class as the 48 kHz xfi paths (gated there).
#[test]
fn xfi288_seek() {
    let bytes = asset_bytes("01__p600xfi__hf128x");
    let whole = crate::pipeline::decode(&Demuxed::parse(bytes.clone()).unwrap()).unwrap();
    let whole_pcm: Vec<f32> = whole.pcm_f64().iter().map(|&v| v as f32).collect();
    let playable = whole.info().playable_frames as usize;

    let mut d = store_decoder(&bytes);
    d.seek(0).unwrap();
    let got = decode_all(&mut d);
    assert_eq!(got.len(), playable * 2);
    let max = got
        .iter()
        .zip(whole_pcm.iter())
        .map(|(a, b)| (a - b).abs())
        .fold(0.0f32, f32::max);
    assert!(max < 5e-3, "seek(0) vs continuous: {max}");

    for frac in [4usize, 2] {
        let target = (playable / frac) as u64;
        let mut d = store_decoder(&bytes);
        d.seek(target).unwrap();
        let got = decode_all(&mut d);
        assert_eq!(got.len(), (playable - target as usize) * 2);
        let mut max = 0.0f32;
        for i in 44100..got.len() / 2 {
            for c in 0..2 {
                let diff =
                    (got[i * 2 + c] - whole_pcm[target as usize * 2 + i * 2 + c]).abs();
                max = max.max(diff);
            }
        }
        assert!(max < 0.02, "seek to 1/{frac} residual diff {max}");
        let mut early = 0.0f32;
        for i in 0..4410.min(got.len() / 2) {
            for c in 0..2 {
                let diff =
                    (got[i * 2 + c] - whole_pcm[target as usize * 2 + i * 2 + c]).abs();
                early = early.max(diff);
            }
        }
        assert!(early < 0.05, "seek to 1/{frac} first-100ms diff {early}");
    }
}

/// The push/pull bit-identity contract holds on 44.1 kHz-output
/// streams: warmup_seek rides the same seek() through the shadow store.
#[test]
fn xfi288_warmup_seek_matches_container_seek() {
    let bytes = asset_bytes("01__p600xfi__hf128x");
    let rate = 44100u64; // the v4 stream's output rate
    for target in [111_111u64, 600_000, 881_900] {
        let reference = {
            let mut d = store_decoder(&bytes);
            d.seek(target).unwrap();
            decode_all(&mut d)
        };
        let warmed = {
            let (params, blocks) = store_params(&bytes);
            let mut d = EsDecoder::open_push(params).unwrap();
            let shadow = BlockStore::Memory {
                bytes: bytes.clone(),
                blocks: blocks.clone(),
            };
            d.warmup_seek(shadow, target).unwrap();
            // Simulate a demuxer delivering from the 1 s cue at/below
            // the target: push every block from the cue on; the warmup
            // overlap is deduped by timestamp.
            let cue_block = (target * 1_000_000_000 / rate) / 1_000_000_000 * 50;
            for b in &blocks[cue_block as usize..] {
                let data = &bytes[b.offset as usize..b.offset as usize + b.len as usize];
                d.push(b.t_ns, data).unwrap();
            }
            d.finish();
            decode_all(&mut d)
        };
        assert_eq!(warmed.len(), reference.len(), "target {target}: length");
        assert_eq!(warmed, reference, "target {target}: warmup != seek");
    }
}

/// The bit-accounting prefix must stay bounded to produced-but-unread
/// frames over a full decode and across a seek.
#[test]
fn bits_prefix_stays_bounded() {
    let bytes = asset_bytes("01__p300__lfa__hf144");
    let mut dec = store_decoder(&bytes);
    let playable = dec.info().playable_frames;
    let mut buf = vec![0.0f32; 4096 * 2];
    let mut total = 0u64;
    let mut max_prefix = 0usize;
    loop {
        let n = dec.pull(&mut buf, 4096).unwrap();
        if n == 0 {
            break;
        }
        total += n;
        max_prefix = max_prefix.max(dec.bits_prefix.len());
    }
    assert_eq!(total, playable);
    assert!(max_prefix <= 100_000, "bits_prefix grew to {max_prefix}");

    dec.seek(playable / 2).unwrap();
    loop {
        let n = dec.pull(&mut buf, 4096).unwrap();
        if n == 0 {
            break;
        }
        max_prefix = max_prefix.max(dec.bits_prefix.len());
    }
    assert!(
        max_prefix <= 100_000,
        "bits_prefix grew to {max_prefix} after seek"
    );
}

/// Regression guard for the foobar2000 macOS stack overflow: the fb2k
/// playback decoding thread has a 544 KiB stack, and decoder init +
/// decode must fit comfortably inside it. Release builds pass at
/// 448 KiB; debug builds need more headroom for the same code.
#[test]
fn decode_fits_small_host_stack() {
    for asset in ["01__p300__lfa__hf144", "01__p600__3t__hf160+96", "01__p600xfi__hf128x"] {
        let bytes = asset_bytes(asset);
        let handle = std::thread::Builder::new()
            // 448 KiB mirrors the foobar2000 decode thread's 544 KiB
            // budget (release); debug builds need more headroom for the
            // same code (512 -> 640 for the v3 xHE-mid lane, -> 768 for
            // the v4 xHE top lane's extra match arms in produce_chunk).
            .stack_size(if cfg!(debug_assertions) { 768 * 1024 } else { 448 * 1024 })
            .spawn(move || {
                let mut d = store_decoder(&bytes);
                let playable = d.info().playable_frames;
                let mut buf = vec![0.0f32; 4096 * 2];
                let mut total = 0u64;
                loop {
                    let n = d.pull(&mut buf, 4096).unwrap();
                    if n == 0 {
                        break;
                    }
                    total += n;
                }
                assert_eq!(total, playable);
            })
            .unwrap();
        handle.join().unwrap();
    }
}
