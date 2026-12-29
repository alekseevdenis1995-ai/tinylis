//! Перевод моделями Mozilla из Firefox: формат Marian (веса int8), словарь SentencePiece, жадный выбор слов.

use std::collections::HashMap;
use std::ops::Range;

const END: usize = 0;
const UNKNOWN: usize = 1;

pub struct Model {
    data: Vec<u8>,
    from: Vocab,
    to: Vocab,
    /// Вложения слов на входе и на выходе.
    source: Dense,
    target: Dense,
    encoder: Vec<Layer>,
    decoder: Vec<Layer>,
    heads: usize,
}

/// Матрица из `data` построчно, по строке на каждый выход, делитель и сдвиг.
struct Dense {
    at: Range<usize>,
    width: usize,
    unit: f32,
    bias: Vec<f32>,
}

struct Norm {
    scale: Vec<f32>,
    bias: Vec<f32>,
}

struct Attention {
    q: Dense,
    k: Dense,
    v: Dense,
    o: Dense,
    norm: Norm,
}

struct Layer {
    attention: Attention,
    /// Память о сказанном есть только у декодера.
    memory: Option<(Dense, Dense, Norm)>,
    wide: Dense,
    narrow: Dense,
    norm: Norm,
}

/// Читает числа и поля подряд; None, если файл кончился раньше.
struct Reader<'a>(&'a [u8]);

impl<'a> Reader<'a> {
    fn take(&mut self, n: usize) -> Option<&'a [u8]> {
        let (head, rest) = self.0.split_at_checked(n)?;
        self.0 = rest;
        Some(head)
    }

    fn long(&mut self) -> Option<usize> {
        Some(u64::from_le_bytes(self.take(8)?.try_into().ok()?) as usize)
    }

    fn varint(&mut self) -> Option<usize> {
        let mut value = 0;
        for shift in (0..63).step_by(7) {
            let b = self.take(1)?[0];
            value |= ((b & 127) as usize) << shift;
            if b < 128 {
                return Some(value);
            }
        }
        None
    }
}

fn floats(bytes: &[u8]) -> Vec<f32> {
    bytes.chunks_exact(4).map(|b| f32::from_le_bytes([b[0], b[1], b[2], b[3]])).collect()
}

struct Tensors<'a> {
    data: &'a [u8],
    /// Где лежит, тип и размеры.
    all: HashMap<String, (Range<usize>, usize, Vec<usize>)>,
}

impl<'a> Tensors<'a> {
    fn read(data: &'a [u8]) -> Option<Tensors<'a>> {
        let mut r = Reader(data);
        let (1, count) = (r.long()?, r.long()?) else { return None };
        let heads = (0..count).map(|_| Some([r.long()?, r.long()?, r.long()?, r.long()?])).collect::<Option<Vec<_>>>()?;
        let names = heads.iter().map(|h| Some(String::from_utf8_lossy(r.take(h[0])?).trim_end_matches('\0').to_string())).collect::<Option<Vec<_>>>()?;
        let shapes = heads.iter().map(|h| Some(r.take(h[2].checked_mul(4)?)?.chunks_exact(4).map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]) as usize).collect())).collect::<Option<Vec<Vec<_>>>>()?;
        let pad = r.long()?;
        r.take(pad)?;
        let mut all = HashMap::new();
        for ((name, shape), h) in names.into_iter().zip(shapes).zip(heads) {
            let from = data.len() - r.0.len();
            r.take(h[3])?;
            all.insert(name, (from..from + h[3], h[1], shape));
        }
        Some(Tensors { data, all })
    }

    fn vector(&self, name: &str) -> Option<Vec<f32>> {
        let (at, kind, shape) = self.all.get(name)?;
        let len = shape.iter().product::<usize>();
        (*kind == 0x404).then(|| floats(&self.data[at.clone()]).into_iter().take(len).collect())
    }

    /// `rows` - по скольким выходам лежат строки.
    fn dense(&self, name: &str, bias: &str, embedding: bool) -> Option<Dense> {
        let (at, kind, shape) = self.all.get(name)?;
        let &[rows, columns] = shape.as_slice() else { return None };
        let size = rows.checked_mul(columns)?;
        if *kind != 0x4101 || at.len() < size + 4 {
            return None;
        }
        let unit = 1.0 / floats(&self.data[at.start + size..at.start + size + 4])[0];
        // матрицы слоёв записаны повёрнутыми, вложения - как есть
        let (width, outputs) = if embedding { (columns, rows) } else { (rows, columns) };
        let bias = if bias.is_empty() { vec![0.0; outputs] } else { self.vector(bias).filter(|b| b.len() == outputs)? };
        Some(Dense { at: at.start..at.start + size, width, unit, bias })
    }

    fn norm(&self, name: &str) -> Option<Norm> {
        Some(Norm { scale: self.vector(&format!("{name}_ln_scale"))?, bias: self.vector(&format!("{name}_ln_bias"))? })
    }

    fn layer(&self, name: &str, attention: &str) -> Option<Layer> {
        let part = |x: &str| self.dense(&format!("{name}_{attention}_W{x}"), &format!("{name}_{attention}_b{x}"), false);
        let memory = if attention == "context" {
            let (new, gate) = (format!("{name}_rnn_W"), format!("{name}_rnn_Wf"));
            Some((self.dense(&new, "", false)?, self.dense(&gate, &format!("{name}_rnn_bf"), false)?, self.norm(&format!("{name}_rnn_ffn"))?))
        } else {
            None
        };
        Some(Layer {
            attention: Attention { q: part("q")?, k: part("k")?, v: part("v")?, o: part("o")?, norm: self.norm(&format!("{name}_{attention}_Wo"))? },
            memory,
            wide: self.dense(&format!("{name}_ffn_W1"), &format!("{name}_ffn_b1"), false)?,
            narrow: self.dense(&format!("{name}_ffn_W2"), &format!("{name}_ffn_b2"), false)?,
            norm: self.norm(&format!("{name}_ffn_ffn"))?,
        })
    }
}

#[inline(always)]
fn rows(weights: &[u8], x: &[f32], unit: f32, out: &mut [f32]) {
    const LANES: usize = 16;
    for (row, out) in weights.chunks_exact(x.len()).zip(out) {
        let mut sums = [0f32; LANES];
        for (w, x) in row.chunks_exact(LANES).zip(x.chunks_exact(LANES)) {
            for i in 0..LANES {
                sums[i] += w[i] as i8 as f32 * x[i];
            }
        }
        *out += sums.iter().sum::<f32>() * unit;
    }
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2,fma")]
fn rows_avx(weights: &[u8], x: &[f32], unit: f32, out: &mut [f32]) {
    rows(weights, x, unit, out);
}

impl Dense {
    /// Умножает каждую строку `x`.
    fn go(&self, data: &[u8], x: &[f32]) -> Vec<f32> {
        let weights = &data[self.at.clone()];
        let mut out = Vec::with_capacity(x.len() / self.width * self.bias.len());
        for x in x.chunks_exact(self.width) {
            let from = out.len();
            out.extend(&self.bias);
            #[cfg(target_arch = "x86_64")]
            if is_x86_feature_detected!("avx2") && is_x86_feature_detected!("fma") {
                unsafe { rows_avx(weights, x, self.unit, &mut out[from..]) };
                continue;
            }
            rows(weights, x, self.unit, &mut out[from..]);
        }
        out
    }

    /// Вложение слова с отметкой места в предложении. None - начало перевода.
    fn embed(&self, data: &[u8], id: Option<usize>, place: usize) -> Vec<f32> {
        let (d, scale) = (self.width, self.unit * (self.width as f32).sqrt());
        let mut x = match id {
            Some(id) => data[self.at.start + id * d..][..d].iter().map(|&w| w as i8 as f32 * scale).collect(),
            None => vec![0.0; d],
        };
        for i in 0..d / 2 {
            let angle = place as f32 / 10000f32.powf(2.0 * i as f32 / d as f32);
            x[i] += angle.sin();
            x[d / 2 + i] += angle.cos();
        }
        x
    }
}

impl Norm {
    /// Складывает с `was` и выравнивает.
    fn add(&self, was: &[f32], new: &[f32]) -> Vec<f32> {
        let mut all: Vec<f32> = was.iter().zip(new).map(|(a, b)| a + b).collect();
        for x in all.chunks_exact_mut(self.scale.len()) {
            let mean = x.iter().sum::<f32>() / x.len() as f32;
            let spread = (x.iter().map(|v| (v - mean).powi(2)).sum::<f32>() / x.len() as f32 + 1e-6).sqrt();
            for ((v, scale), bias) in x.iter_mut().zip(&self.scale).zip(&self.bias) {
                *v = (*v - mean) / spread * scale + bias;
            }
        }
        all
    }
}

fn softmax(x: &mut [f32]) {
    let top = x.iter().copied().fold(f32::MIN, f32::max);
    x.iter_mut().for_each(|v| *v = (*v - top).exp());
    let sum: f32 = x.iter().sum();
    x.iter_mut().for_each(|v| *v /= sum);
}

impl Attention {
    fn go(&self, data: &[u8], heads: usize, x: &[f32], keys: &[f32], values: &[f32]) -> Vec<f32> {
        let d = self.q.width;
        let part = d / heads;
        let asked = self.q.go(data, x);
        let mut mixed = vec![0.0; x.len()];
        for (q, out) in asked.chunks_exact(d).zip(mixed.chunks_exact_mut(d)) {
            for h in 0..heads {
                let at = h * part..(h + 1) * part;
                let q = &q[at.clone()];
                let mut weights: Vec<f32> = keys.chunks_exact(d).map(|k| k[at.clone()].iter().zip(q).map(|(a, b)| a * b).sum::<f32>() / (part as f32).sqrt()).collect();
                softmax(&mut weights);
                for (w, v) in weights.iter().zip(values.chunks_exact(d)) {
                    out[at.clone()].iter_mut().zip(&v[at.clone()]).for_each(|(o, v)| *o += w * v);
                }
            }
        }
        self.norm.add(x, &self.o.go(data, &mixed))
    }
}

impl Layer {
    fn think(&self, data: &[u8], x: &[f32]) -> Vec<f32> {
        let mut wide = self.wide.go(data, x);
        wide.iter_mut().for_each(|v| *v = v.max(0.0));
        self.norm.add(x, &self.narrow.go(data, &wide))
    }
}

impl Model {
    pub fn load(data: Vec<u8>, from: &[u8], to: &[u8]) -> Option<Model> {
        let t = Tensors::read(&data)?;
        let config = String::from_utf8_lossy(&data[t.all.get("special:model.yml")?.0.clone()]).into_owned();
        let number = |name: &str| config.lines().find_map(|l| l.strip_prefix(name)?.strip_prefix(": ")?.trim().parse::<usize>().ok());
        let embedding = |own: &str, bias: &str| t.dense("Wemb", bias, true).or_else(|| t.dense(own, bias, true));
        let (source, target) = (embedding("encoder_Wemb", "")?, embedding("decoder_Wemb", "decoder_ff_logit_out_b")?);
        let layers = |kind: &str, attention: &str| (1..=number(&format!("{}-depth", &kind[..3]))?).map(|i| t.layer(&format!("{kind}_l{i}"), attention)).collect::<Option<Vec<_>>>();
        let (encoder, decoder, heads) = (layers("encoder", "self")?, layers("decoder", "context")?, number("transformer-heads")?);
        let (from, to) = (Vocab::read(from)?, Vocab::read(to)?);
        if from.pieces.len() > source.bias.len() || to.pieces.len() < target.bias.len() || source.width % 16 != 0 || source.width % heads != 0 {
            return None;
        }
        Some(Model { source, target, encoder, decoder, heads, from, to, data })
    }

    /// Переводит построчно и по предложениям: модель училась на отдельных предложениях.
    pub fn translate(&self, text: &str) -> String {
        let line = |line: &str| {
            let mut all: Vec<String> = sentences(line).iter().map(|s| once(s, self.sentence(s))).collect();
            all.retain(|s| !s.is_empty());
            all.join(if self.to.spaced { " " } else { "" })
        };
        text.split('\n').map(line).collect::<Vec<_>>().join("\n")
    }

    fn sentence(&self, text: &str) -> String {
        let data = &self.data;
        let mut ids = self.from.encode(text);
        ids.push(END);
        let mut x: Vec<f32> = ids.iter().enumerate().flat_map(|(place, &id)| self.source.embed(data, Some(id), place)).collect();
        for layer in &self.encoder {
            let a = &layer.attention;
            x = layer.think(data, &a.go(data, self.heads, &x, &a.k.go(data, &x), &a.v.go(data, &x)));
        }
        let seen: Vec<_> = self.decoder.iter().map(|l| (l.attention.k.go(data, &x), l.attention.v.go(data, &x))).collect();
        let mut memories = vec![vec![0.0; self.target.width]; self.decoder.len()];
        let mut said = Vec::new();
        for place in 0..ids.len() * 3 + 5 {
            let mut y = self.target.embed(data, said.last().copied(), place);
            for ((layer, memory), (keys, values)) in self.decoder.iter().zip(&mut memories).zip(&seen) {
                if let Some((new, gate, norm)) = &layer.memory {
                    let (new, gate) = (new.go(data, &y), gate.go(data, &y));
                    for ((m, new), gate) in memory.iter_mut().zip(new).zip(gate) {
                        let keep = 1.0 / (1.0 + (-gate).exp());
                        *m = keep * *m + (1.0 - keep) * new;
                    }
                    y = norm.add(&y, &memory.iter().map(|m| m.max(0.0)).collect::<Vec<_>>());
                }
                y = layer.think(data, &layer.attention.go(data, self.heads, &y, keys, values));
            }
            let scores = self.target.go(data, &y);
            let best = (0..scores.len()).filter(|&i| i != UNKNOWN).max_by(|&a, &b| scores[a].total_cmp(&scores[b])).unwrap_or(END);
            if best == END {
                break;
            }
            said.push(best);
        }
        said.iter().map(|&id| self.to.pieces[id].0.as_str()).collect::<String>().replace('▁', " ").trim().into()
    }
}

/// Делит строку после точки, вопроса и восклицания, за которыми пробел.
fn sentences(line: &str) -> Vec<&str> {
    let ends = line.char_indices().filter(|&(i, c)| c == ' ' && line[..i].ends_with(['.', '!', '?', '…'])).map(|(i, _)| i);
    let cuts: Vec<usize> = [0].into_iter().chain(ends).chain([line.len()]).collect();
    cuts.windows(2).map(|w| line[w[0]..w[1]].trim()).filter(|s| !s.is_empty()).collect()
}

/// Короткие фразы модель иногда повторяет: «Привет!» - «Hallo! Hallo!».
fn once(source: &str, text: String) -> String {
    let doubled = |text: &str| {
        let words: Vec<String> = text.split_whitespace().map(|w| w.to_lowercase().chars().filter(|c| c.is_alphanumeric()).collect()).collect();
        let (a, b) = words.split_at(words.len() / 2);
        (!a.is_empty() && a == b).then_some(a.len())
    };
    match doubled(&text) {
        Some(half) if doubled(source).is_none() => {
            let bare = |text: &str| text.trim_end_matches(|c: char| !c.is_alphanumeric()).len();
            let first = text.split_whitespace().take(half).collect::<Vec<_>>().join(" ");
            first[..bare(&first)].to_string() + &text[bare(&text)..]
        }
        _ => text,
    }
}

/// Словарь: кусок слова, его вес и вид. Пробел записан как «▁».
struct Vocab {
    pieces: Vec<(String, f32, usize)>,
    ids: HashMap<String, usize>,
    longest: usize,
    /// В китайском слова пишутся без пробелов.
    spaced: bool,
}

impl Vocab {
    fn read(file: &[u8]) -> Option<Vocab> {
        let mut r = Reader(file);
        let mut pieces = Vec::new();
        while !r.0.is_empty() {
            match r.varint()? {
                0x0A => {
                    let len = r.varint()?;
                    let mut r = Reader(r.take(len)?);
                    let mut piece = (String::new(), 0.0, 1);
                    while !r.0.is_empty() {
                        match r.varint()? {
                            0x0A => {
                                let len = r.varint()?;
                                piece.0 = String::from_utf8(r.take(len)?.into()).ok()?;
                            }
                            0x15 => piece.1 = floats(r.take(4)?)[0],
                            0x18 => piece.2 = r.varint()?,
                            _ => return None,
                        }
                    }
                    pieces.push(piece);
                }
                tag if tag & 7 == 2 => {
                    let len = r.varint()?;
                    r.take(len)?;
                }
                _ => return None,
            }
        }
        let ids: HashMap<_, _> = pieces.iter().enumerate().filter(|(_, p)| p.2 == 1).map(|(i, p)| (p.0.clone(), i)).collect();
        let longest = ids.keys().map(|p| p.chars().count()).max()?;
        let spaced = ids.keys().filter(|p| p.starts_with('▁')).count() * 10 > ids.len();
        Some(Vocab { pieces, ids, longest, spaced })
    }

    /// Самое вероятное деление на куски.
    fn encode(&self, text: &str) -> Vec<usize> {
        let text: String = text.replace('…', "...").split_whitespace().map(|w| format!("▁{w}")).collect();
        let cuts: Vec<usize> = text.char_indices().map(|c| c.0).chain([text.len()]).collect();
        let mut best = vec![(f32::MIN, 0, UNKNOWN); cuts.len()];
        best[0].0 = 0.0;
        for to in 1..cuts.len() {
            for from in to.saturating_sub(self.longest)..to {
                let (id, weight) = match self.ids.get(&text[cuts[from]..cuts[to]]) {
                    Some(&id) => (id, self.pieces[id].1),
                    None if from + 1 == to => (UNKNOWN, -30.0),
                    None => continue,
                };
                if best[from].0 + weight > best[to].0 {
                    best[to] = (best[from].0 + weight, from, id);
                }
            }
        }
        let (mut ids, mut at) = (Vec::new(), cuts.len() - 1);
        while at > 0 {
            ids.push(best[at].2);
            at = best[at].1;
        }
        ids.reverse();
        ids
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splits_sentences() {
        assert_eq!(sentences("Привет! Встреча в 10.30, ок?  Да."), ["Привет!", "Встреча в 10.30, ок?", "Да."]);
        assert!(sentences(" ").is_empty());
    }

    #[test]
    fn short_phrases_are_not_repeated() {
        for (source, text, want) in [("Hello!", "Hallo! Hallo!", "Hallo!"), ("Хорошо.", "Ok, ok.", "Ok."), ("Да, да.", "Yes, yes.", "Yes, yes."), ("Да", "Yes", "Yes"), ("Добрый день", "Good day Good day", "Good day"), ("Да", "", "")] {
            assert_eq!(once(source, text.into()), want);
        }
    }

    #[test]
    fn broken_files_are_refused() {
        let huge = [1u64, u64::MAX].map(u64::to_le_bytes).concat();
        for file in [&b""[..], b"\x01", &[0xFF; 64], &huge] {
            assert!(Model::load(file.into(), file, file).is_none());
        }
    }
}
