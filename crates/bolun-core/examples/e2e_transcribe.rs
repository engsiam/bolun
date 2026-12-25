//! E2E gate: WAV -> mixdown -> prepare_audio -> whisper(bn) -> clean.
//! cargo run -p bolun-core --features whisper --example e2e_transcribe -- <model.bin> <file.wav>
use bolun_core::{clean_transcript, mixdown_mono, prepare_audio, whisper_transcribe};
fn main() {
    let args: Vec<String> = std::env::args().collect();
    let (model, wav) = (&args[1], &args[2]);
    let data = std::fs::read(wav).unwrap();
    let (mut rate, mut ch, mut pcm): (u32, usize, &[u8]) = (16000, 1, &[]);
    let mut i = 12;
    while i + 8 <= data.len() {
        let id = &data[i..i + 4];
        let len = u32::from_le_bytes(data[i + 4..i + 8].try_into().unwrap()) as usize;
        if id == b"fmt " {
            ch = u16::from_le_bytes(data[i + 10..i + 12].try_into().unwrap()) as usize;
            rate = u32::from_le_bytes(data[i + 12..i + 16].try_into().unwrap());
        }
        if id == b"data" {
            pcm = &data[i + 8..(i + 8 + len).min(data.len())];
        }
        i += 8 + len + (len % 2);
    }
    let raw: Vec<f32> = pcm
        .chunks_exact(2)
        .map(|b| i16::from_le_bytes([b[0], b[1]]) as f32 / 32768.0)
        .collect();
    let mono = mixdown_mono(&raw, ch);
    let prepared = prepare_audio(&mono, rate);
    println!(
        "rate={rate} ch={ch} raw={} mono={} prepared={} peak={:.3}",
        raw.len(),
        mono.len(),
        prepared.len(),
        prepared.iter().fold(0f32, |m, s| m.max(s.abs()))
    );
    assert!(
        prepared.len() > 4000,
        "prepared audio too short - pipeline broken"
    );
    let text = whisper_transcribe(
        std::path::Path::new(model),
        &prepared,
        args.get(3).map(|s| s.as_str()).unwrap_or("bn"),
    )
    .unwrap();
    let clean = clean_transcript(&text);
    println!("TRANSCRIPT: {clean}");
    assert!(!clean.is_empty(), "empty transcript");
    let words = clean.split_whitespace().count();
    assert!(
        words >= 3 && clean.chars().filter(|c| c.is_alphabetic()).count() >= 12,
        "transcript not recognizable speech-to-text: {clean}"
    );
    let bangla_script = clean
        .chars()
        .any(|c| ('\u{0980}'..='\u{09FF}').contains(&c));
    println!("bangla_script={bangla_script} words={words}");
    println!("E2E PASS");
}
