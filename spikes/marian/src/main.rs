//! Research-only local Marian greedy decode. No network clients or user input.
use ort::{
    session::{builder::GraphOptimizationLevel, Session},
    value::Tensor,
};
use sentencepiece_rs::SentencePieceProcessor;
use std::collections::BTreeMap;
use std::{
    error::Error,
    path::{Path, PathBuf},
    time::Instant,
};

type AnyResult<T> = Result<T, Box<dyn Error + Send + Sync>>;
const EOS: i64 = 0;
const PAD: i64 = 65000;
const VOCAB: usize = 65001;
const MAX_TOKENS: usize = 48;

struct Marian {
    source: SentencePieceProcessor,
    target: SentencePieceProcessor,
    vocab: BTreeMap<String, u32>,
    pieces: Vec<String>,
    encoder: Option<Session>,
    decoder: Option<Session>,
    dir: PathBuf,
    profile: String,
    traditional_prefix: Option<u32>,
}

impl Marian {
    fn load(dir: &Path, traditional: bool, profile: &str) -> AnyResult<Self> {
        let source = SentencePieceProcessor::open(dir.join("source.spm"))?;
        let target = SentencePieceProcessor::open(dir.join("target.spm"))?;
        let vocab: BTreeMap<String, u32> =
            serde_json::from_reader(std::fs::File::open(dir.join("vocab.json"))?)?;
        if vocab.len() != VOCAB
            || vocab.get("</s>") != Some(&(EOS as u32))
            || vocab.get("<pad>") != Some(&(PAD as u32))
            || vocab.get("<unk>") != Some(&1)
        {
            return Err("incompatible tokenizer special IDs".into());
        }
        let mut pieces = vec![String::new(); VOCAB];
        for (piece, &id) in &vocab {
            let slot = pieces.get_mut(id as usize).ok_or("invalid vocabulary ID")?;
            if piece.is_empty() || !slot.is_empty() {
                return Err("duplicate or empty vocabulary piece".into());
            }
            *slot = piece.clone();
        }
        let traditional_prefix = if traditional {
            let id = *vocab
                .get(">>cmn_Hant<<")
                .ok_or("no traditional Chinese language token")?;
            if id == 1 || id >= VOCAB as u32 {
                return Err("invalid traditional Chinese language token".into());
            }
            Some(id)
        } else {
            None
        };
        let (encoder, decoder) = if profile == "phased" {
            (None, None)
        } else {
            (
                Some(Self::open(dir, "encoder.onnx", profile)?),
                Some(Self::open(dir, "decoder.onnx", profile)?),
            )
        };
        Ok(Self {
            source,
            target,
            vocab,
            pieces,
            encoder,
            decoder,
            dir: dir.to_owned(),
            profile: profile.to_owned(),
            traditional_prefix,
        })
    }

    fn open(dir: &Path, file: &str, profile: &str) -> AnyResult<Session> {
        let builder = Session::builder()?.with_intra_threads(2)?;
        let builder = if matches!(profile, "lean" | "unoptimized" | "phased") {
            builder
                .with_prepacking(false)?
                .with_memory_pattern(false)?
                .with_config_entry("session.enable_cpu_mem_arena", "0")?
                .with_intra_op_spinning(false)?
        } else {
            builder
        };
        let builder = if matches!(profile, "unoptimized" | "phased") {
            builder.with_optimization_level(GraphOptimizationLevel::Disable)?
        } else {
            builder
        };
        Ok(builder.commit_from_file(dir.join(file))?)
    }

    fn translate(&mut self, text: &str) -> AnyResult<String> {
        let encoding = self.source.encode(text)?;
        let mut input: Vec<i64> = encoding
            .iter()
            .map(|piece| i64::from(*self.vocab.get(piece).unwrap_or(&1)))
            .collect();
        if let Some(prefix) = self.traditional_prefix {
            input.insert(0, i64::from(prefix));
        }
        if input.last() != Some(&EOS) {
            input.push(EOS);
        }
        if input.is_empty()
            || input.len() > MAX_TOKENS
            || input.iter().any(|&id| id < 0 || id >= VOCAB as i64)
        {
            return Err("invalid or oversized input tokens".into());
        }
        let n = input.len();
        let mask = vec![1i64; n];
        let hidden = {
            let mut temporary;
            let encoder = match self.encoder.as_mut() {
                Some(s) => s,
                None => {
                    temporary = Self::open(&self.dir, "encoder.onnx", &self.profile)?;
                    &mut temporary
                }
            };
            let out = encoder.run(ort::inputs![
                "input_ids" => Tensor::from_array(([1usize, n], input))?,
                "attention_mask" => Tensor::from_array(([1usize, n], mask.clone()))?
            ])?;
            let (shape, values) = out["last_hidden_state"].try_extract_tensor::<f32>()?;
            if &shape[..] != &[1, n as i64, 512] || values.len() != n * 512 {
                return Err("unexpected encoder shape".into());
            }
            values.to_vec()
        };
        // In phased mode the encoder has been dropped before creating the decoder.
        let mut temporary;
        let decoder = match self.decoder.as_mut() {
            Some(s) => s,
            None => {
                temporary = Self::open(&self.dir, "decoder.onnx", &self.profile)?;
                &mut temporary
            }
        };
        let mut tokens = vec![PAD];
        for _ in 0..MAX_TOKENS {
            let out = decoder.run(ort::inputs![
                "input_ids" => Tensor::from_array(([1usize, tokens.len()], tokens.clone()))?,
                "encoder_attention_mask" => Tensor::from_array(([1usize, n], mask.clone()))?,
                "encoder_hidden_states" => Tensor::from_array(([1usize, n, 512], hidden.clone()))?
            ])?;
            let (shape, logits) = out["logits"].try_extract_tensor::<f32>()?;
            if &shape[..] != &[1, tokens.len() as i64, VOCAB as i64]
                || logits.len() != tokens.len() * VOCAB
            {
                return Err("unexpected decoder shape".into());
            }
            let last = &logits[logits.len() - VOCAB..];
            let (next, _) = last
                .iter()
                .enumerate()
                .filter(|(id, score)| *id != PAD as usize && score.is_finite())
                .max_by(|a, b| a.1.total_cmp(b.1))
                .ok_or("no finite token score")?;
            if next as i64 == EOS {
                let pieces: Vec<&str> = tokens[1..]
                    .iter()
                    .map(|&id| self.pieces[id as usize].as_str())
                    .collect();
                let result = self.target.decode_pieces(&pieces)?;
                if result.trim().is_empty() {
                    return Err("empty translation".into());
                }
                return Ok(result);
            }
            tokens.push(next as i64);
        }
        Err("decoder did not reach EOS within bound".into())
    }
}

fn main() -> AnyResult<()> {
    let mut args = std::env::args_os().skip(1);
    let dll = PathBuf::from(args.next().ok_or("runtime DLL required")?).canonicalize()?;
    let model = PathBuf::from(args.next().ok_or("model directory required")?).canonicalize()?;
    let direction = args.next().ok_or("direction required")?;
    let profile = args.next().ok_or("profile required")?;
    if !matches!(
        profile.to_str(),
        Some("baseline" | "lean" | "unoptimized" | "phased")
    ) {
        return Err("unknown profile".into());
    }
    let profile = profile.to_str().ok_or("invalid profile")?;
    let traditional = direction == "en-zh";
    if !traditional && direction != "zh-en" {
        return Err("invalid direction".into());
    }
    // Research comparison mode. Keep the historical no-corpus fixture unchanged.
    if let Some(corpus) = args.next() {
        if args.next().is_some() {
            return Err("unexpected arguments".into());
        }
        let content = std::fs::read_to_string(corpus)?;
        let mut inputs = Vec::new();
        for line in content.lines() {
            let (zh, en) = line.split_once('\t').ok_or("invalid corpus row")?;
            if zh.is_empty() || en.is_empty() || en.contains('\t') {
                return Err("invalid corpus row".into());
            }
            inputs.push(if traditional { en } else { zh });
        }
        if inputs.len() != 20 {
            return Err("expected 20 comparison pairs".into());
        }
        let start = Instant::now();
        ort::init_from(dll.to_str().ok_or("non-Unicode DLL path")?)
            .with_telemetry(false)
            .commit()?;
        let mut translator = Marian::load(&model, traditional, profile)?;
        println!("SETUP_US {}", start.elapsed().as_micros());
        let mut times = Vec::new();
        let mut failures = 0;
        for repeat in 0..6 {
            for (i, sentence) in inputs.iter().enumerate() {
                let start = Instant::now();
                let output = translator.translate(sentence);
                let elapsed = start.elapsed().as_micros();
                match output {
                    Ok(text) if !text.contains(['\r', '\n', '\t']) => {
                        if repeat == 0 {
                            println!("OUTPUT\t{i}\t{elapsed}\t{text}");
                        } else {
                            times.push(elapsed);
                        }
                    }
                    _ => {
                        failures += 1;
                        println!("FAILED_OUTPUT\t{repeat}\t{i}\t{elapsed}");
                    }
                }
            }
        }
        if failures != 0 || times.len() != 100 {
            return Err(format!("comparison incomplete: {failures} failures").into());
        }
        times.sort_unstable();
        println!(
            "WARM_COUNT {} P50_US {} P95_US {} P99_US {}",
            times.len(),
            times[49],
            times[94],
            times[98]
        );
        return Ok(());
    }
    let examples = if traditional {
        [
            "Hello.",
            "This is a test.",
            "The road is wet.",
            "Thank you for your help.",
            "Please close the window.",
        ]
    } else {
        [
            "你好。",
            "這是一個測試。",
            "天雨路滑。",
            "謝謝你的幫忙。",
            "請關閉視窗。",
        ]
    };
    let start = Instant::now();
    ort::init_from(dll.to_str().ok_or("non-Unicode DLL path")?)
        .with_telemetry(false)
        .commit()?;
    let mut translator = Marian::load(&model, traditional, profile)?;
    println!(
        "profile={profile:?} setup_ms={}",
        start.elapsed().as_millis()
    );
    let mut times = Vec::new();
    for iteration in 0..3 {
        for sentence in examples {
            let start = Instant::now();
            let output = translator.translate(sentence)?;
            let elapsed = start.elapsed().as_micros();
            let script_ok = if traditional {
                output
                    .chars()
                    .any(|c| ('\u{4e00}'..='\u{9fff}').contains(&c))
            } else {
                output.chars().any(|c| c.is_ascii_alphabetic())
            };
            if !script_ok {
                return Err("target script smoke failed".into());
            }
            if iteration == 0 {
                println!("fixture {sentence:?} => {output:?}; elapsed_us={elapsed}");
            } else {
                times.push(elapsed);
            }
        }
    }
    times.sort_unstable();
    println!(
        "15/15 generated nonempty bounded target-script outputs; warm_p50_us={} warm_p95_us={}",
        times[4], times[9]
    );
    Ok(())
}
