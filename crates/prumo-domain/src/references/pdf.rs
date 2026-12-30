//! Bounded reader for one page of a PDF used as a drawing reference.
//!
//! Vector paths (m, l, c, v, y, re, h and painting operators) are read from the
//! page content streams, through the current transformation matrix, nested form
//! XObjects and optional content groups (PDF layers). Embedded images become
//! raster references; Flate-compressed and uncompressed 8-bit or 1-bit gray/RGB
//! samples are decoded for assisted vectorisation. Encrypted files, unknown
//! stream filters in content and excessive sizes are refused with a message.
use super::{
    Affine, Limits, NativeUnits, P2, Parsed, ParsedEntity, Primitive, Raster, SourceLayer,
};
use std::collections::{BTreeMap, BTreeSet};
use std::io::Read;

type Dict = BTreeMap<String, Obj>;

#[derive(Clone, Debug, PartialEq)]
enum Obj {
    Null,
    Bool(bool),
    Int(i64),
    Real(f64),
    Str(Vec<u8>),
    Name(String),
    Array(Vec<Obj>),
    Dict(Dict),
    Ref(u32, u16),
    Keyword(String),
}

impl Obj {
    fn number(&self) -> Option<f64> {
        match self {
            Obj::Int(v) => Some(*v as f64),
            Obj::Real(v) => Some(*v),
            _ => None,
        }
    }
    fn name(&self) -> Option<&str> {
        match self {
            Obj::Name(v) => Some(v),
            _ => None,
        }
    }
}

#[derive(Clone, Debug)]
struct Stream {
    dict: Dict,
    data: Vec<u8>,
}

#[derive(Clone, Debug)]
enum Stored {
    Value(Obj),
    Stream(Stream),
}

const MAX_NESTING: usize = 64;

struct Lexer<'a> {
    data: &'a [u8],
    pos: usize,
}

fn is_white(b: u8) -> bool {
    matches!(b, 0 | 9 | 10 | 12 | 13 | 32)
}
fn is_delimiter(b: u8) -> bool {
    matches!(
        b,
        b'(' | b')' | b'<' | b'>' | b'[' | b']' | b'{' | b'}' | b'/' | b'%'
    )
}

impl<'a> Lexer<'a> {
    fn new(data: &'a [u8]) -> Self {
        Self { data, pos: 0 }
    }
    fn skip(&mut self) {
        while self.pos < self.data.len() {
            let b = self.data[self.pos];
            if is_white(b) {
                self.pos += 1;
            } else if b == b'%' {
                while self.pos < self.data.len() && !matches!(self.data[self.pos], 10 | 13) {
                    self.pos += 1;
                }
            } else {
                break;
            }
        }
    }
    fn eof(&mut self) -> bool {
        self.skip();
        self.pos >= self.data.len()
    }
    fn error(&self, message: &str) -> String {
        format!("PDF malformado: {message} (byte {}).", self.pos)
    }
    fn regular(&mut self) -> &'a [u8] {
        let start = self.pos;
        while self.pos < self.data.len()
            && !is_white(self.data[self.pos])
            && !is_delimiter(self.data[self.pos])
        {
            self.pos += 1;
        }
        &self.data[start..self.pos]
    }
    /// Reads one object. Bare keywords (operators, `obj`, `R`) are returned as
    /// `Keyword` so that callers decide their meaning.
    fn object(&mut self, depth: usize) -> Result<Obj, String> {
        if depth > MAX_NESTING {
            return Err(self.error("aninhamento excessivo"));
        }
        self.skip();
        let Some(&b) = self.data.get(self.pos) else {
            return Err(self.error("fim inesperado"));
        };
        match b {
            b'/' => {
                self.pos += 1;
                let raw = self.regular();
                let mut name = Vec::with_capacity(raw.len());
                let mut i = 0;
                while i < raw.len() {
                    if raw[i] == b'#' && i + 2 < raw.len() {
                        let hex = std::str::from_utf8(&raw[i + 1..i + 3]).unwrap_or("");
                        if let Ok(v) = u8::from_str_radix(hex, 16) {
                            name.push(v);
                            i += 3;
                            continue;
                        }
                    }
                    name.push(raw[i]);
                    i += 1;
                }
                Ok(Obj::Name(String::from_utf8_lossy(&name).into_owned()))
            }
            b'(' => self.literal_string().map(Obj::Str),
            b'<' if self.data.get(self.pos + 1) == Some(&b'<') => {
                self.pos += 2;
                let mut dict = Dict::new();
                loop {
                    self.skip();
                    if self.data.get(self.pos..self.pos + 2) == Some(b">>") {
                        self.pos += 2;
                        return Ok(Obj::Dict(dict));
                    }
                    let key = self.object(depth + 1)?;
                    let Obj::Name(key) = key else {
                        return Err(self.error("chave de dicionário não é nome"));
                    };
                    let value = self.value(depth + 1)?;
                    dict.insert(key, value);
                }
            }
            b'<' => {
                self.pos += 1;
                let mut digits = Vec::new();
                while let Some(&c) = self.data.get(self.pos) {
                    self.pos += 1;
                    if c == b'>' {
                        if digits.len() % 2 == 1 {
                            digits.push(b'0');
                        }
                        let bytes = digits
                            .chunks(2)
                            .map(|p| {
                                u8::from_str_radix(std::str::from_utf8(p).unwrap_or("zz"), 16)
                                    .map_err(|_| self.error("cadeia hexadecimal inválida"))
                            })
                            .collect::<Result<Vec<_>, _>>()?;
                        return Ok(Obj::Str(bytes));
                    }
                    if !is_white(c) {
                        digits.push(c);
                    }
                }
                Err(self.error("cadeia hexadecimal sem fim"))
            }
            b'[' => {
                self.pos += 1;
                let mut items = Vec::new();
                loop {
                    self.skip();
                    if self.data.get(self.pos) == Some(&b']') {
                        self.pos += 1;
                        return Ok(Obj::Array(items));
                    }
                    if self.pos >= self.data.len() {
                        return Err(self.error("matriz sem fim"));
                    }
                    items.push(self.value(depth + 1)?);
                    if items.len() > 1_000_000 {
                        return Err(self.error("matriz excessiva"));
                    }
                }
            }
            b']' | b'>' | b')' | b'{' | b'}' => Err(self.error("delimitador inesperado")),
            _ => {
                let raw = self.regular();
                if raw.is_empty() {
                    self.pos += 1;
                    return Err(self.error("caractere inesperado"));
                }
                let text = std::str::from_utf8(raw).map_err(|_| self.error("palavra inválida"))?;
                if let Ok(v) = text.parse::<i64>() {
                    return Ok(Obj::Int(v));
                }
                if text
                    .bytes()
                    .all(|c| c.is_ascii_digit() || matches!(c, b'.' | b'-' | b'+'))
                    && let Ok(v) = text.parse::<f64>()
                    && v.is_finite()
                {
                    return Ok(Obj::Real(v));
                }
                Ok(match text {
                    "true" => Obj::Bool(true),
                    "false" => Obj::Bool(false),
                    "null" => Obj::Null,
                    _ => Obj::Keyword(text.to_owned()),
                })
            }
        }
    }
    /// An object value inside a dictionary or array: `N G R` becomes a reference.
    fn value(&mut self, depth: usize) -> Result<Obj, String> {
        let first = self.object(depth)?;
        if let Obj::Int(number) = first {
            // Lexical lookahead only: two bare tokens, never a nested object,
            // so `[0 [0 [0 …]]]` stays linear instead of re-parsing each level.
            let saved = self.pos;
            let token = |parser: &mut Self| {
                parser.skip();
                std::str::from_utf8(parser.regular())
                    .ok()
                    .map(str::to_owned)
            };
            if let Some(generation) = token(self).and_then(|t| t.parse::<i64>().ok())
                && token(self).as_deref() == Some("R")
                && let (Ok(n), Ok(g)) = (u32::try_from(number), u16::try_from(generation))
            {
                return Ok(Obj::Ref(n, g));
            }
            self.pos = saved;
            return Ok(Obj::Int(number));
        }
        if let Obj::Keyword(k) = &first {
            return Err(self.error(&format!("palavra-chave inesperada {k}")));
        }
        Ok(first)
    }
    fn literal_string(&mut self) -> Result<Vec<u8>, String> {
        self.pos += 1;
        let mut depth = 1;
        let mut out = Vec::new();
        while let Some(&c) = self.data.get(self.pos) {
            self.pos += 1;
            match c {
                b'\\' => {
                    let Some(&e) = self.data.get(self.pos) else {
                        break;
                    };
                    self.pos += 1;
                    match e {
                        b'n' => out.push(b'\n'),
                        b'r' => out.push(b'\r'),
                        b't' => out.push(b'\t'),
                        b'b' => out.push(8),
                        b'f' => out.push(12),
                        b'0'..=b'7' => {
                            let mut v = u32::from(e - b'0');
                            for _ in 0..2 {
                                match self.data.get(self.pos) {
                                    Some(&d @ b'0'..=b'7') => {
                                        v = v * 8 + u32::from(d - b'0');
                                        self.pos += 1;
                                    }
                                    _ => break,
                                }
                            }
                            out.push((v & 255) as u8);
                        }
                        b'\r' => {
                            if self.data.get(self.pos) == Some(&b'\n') {
                                self.pos += 1;
                            }
                        }
                        b'\n' => {}
                        other => out.push(other),
                    }
                }
                b'(' => {
                    depth += 1;
                    out.push(c);
                }
                b')' => {
                    depth -= 1;
                    if depth == 0 {
                        return Ok(out);
                    }
                    out.push(c);
                }
                _ => out.push(c),
            }
        }
        Err(self.error("cadeia literal sem fim"))
    }
}

fn find(data: &[u8], needle: &[u8], from: usize) -> Option<usize> {
    if from >= data.len() {
        return None;
    }
    data[from..]
        .windows(needle.len())
        .position(|w| w == needle)
        .map(|p| p + from)
}

struct Document {
    objects: BTreeMap<u32, Stored>,
    trailers: Vec<Dict>,
    /// Decompression budget left after object streams; the page content and
    /// images share it, so the whole file stays within one documented limit.
    budget_left: usize,
}

impl Document {
    fn parse(data: &[u8], limits: &Limits) -> Result<Self, String> {
        let header = find(&data[..data.len().min(1024)], b"%PDF-", 0)
            .ok_or("O arquivo não começa com o cabeçalho %PDF-.")?;
        let mut lexer = Lexer::new(data);
        lexer.pos = header;
        let mut objects = BTreeMap::new();
        let mut trailers = Vec::new();
        while !lexer.eof() {
            let start = lexer.pos;
            let token = lexer.object(0)?;
            match token {
                Obj::Int(number) => {
                    let generation = lexer.object(0)?;
                    let keyword = lexer.object(0)?;
                    if !matches!(generation, Obj::Int(_)) || keyword != Obj::Keyword("obj".into()) {
                        lexer.pos = start;
                        return Err(lexer.error("objeto indireto mal formado"));
                    }
                    let number = u32::try_from(number)
                        .map_err(|_| lexer.error("número de objeto inválido"))?;
                    let value = lexer.value(0)?;
                    lexer.skip();
                    let stored = if data[lexer.pos..].starts_with(b"stream") {
                        lexer.pos += 6;
                        if data[lexer.pos..].starts_with(b"\r\n") {
                            lexer.pos += 2;
                        } else if data[lexer.pos..].starts_with(b"\n")
                            || data[lexer.pos..].starts_with(b"\r")
                        {
                            lexer.pos += 1;
                        }
                        let Obj::Dict(dict) = value else {
                            return Err(lexer.error("stream sem dicionário"));
                        };
                        let begin = lexer.pos;
                        let declared = dict
                            .get("Length")
                            .and_then(Obj::number)
                            .and_then(|x| usize::try_from(x as i64).ok());
                        let end = declared
                            .filter(|n| {
                                let after = begin.saturating_add(*n);
                                after <= data.len() && {
                                    let mut k = after;
                                    while k < data.len() && is_white(data[k]) {
                                        k += 1;
                                    }
                                    data[k..].starts_with(b"endstream")
                                }
                            })
                            .map(|n| begin + n)
                            .or_else(|| {
                                find(data, b"endstream", begin).map(|mut e| {
                                    if e > begin && data[e - 1] == b'\n' {
                                        e -= 1;
                                    }
                                    if e > begin && data[e - 1] == b'\r' {
                                        e -= 1;
                                    }
                                    e
                                })
                            })
                            .ok_or_else(|| lexer.error("stream sem endstream"))?;
                        let content = data[begin..end].to_vec();
                        lexer.pos = find(data, b"endstream", end)
                            .ok_or_else(|| lexer.error("stream sem endstream"))?
                            + 9;
                        Stored::Stream(Stream {
                            dict,
                            data: content,
                        })
                    } else {
                        Stored::Value(value)
                    };
                    let end = lexer.object(0)?;
                    if end != Obj::Keyword("endobj".into()) {
                        return Err(lexer.error("objeto sem endobj"));
                    }
                    objects.insert(number, stored);
                    if objects.len() > limits.max_pdf_objects {
                        return Err(format!(
                            "PDF excede o limite de {} objetos.",
                            limits.max_pdf_objects
                        ));
                    }
                }
                Obj::Keyword(k) if k == "xref" => {
                    lexer.pos = find(data, b"trailer", lexer.pos)
                        .ok_or_else(|| lexer.error("tabela xref sem trailer"))?;
                }
                Obj::Keyword(k) if k == "trailer" => {
                    if let Obj::Dict(dict) = lexer.value(0)? {
                        trailers.push(dict);
                    } else {
                        return Err(lexer.error("trailer sem dicionário"));
                    }
                }
                Obj::Keyword(k) if k == "startxref" => {
                    lexer.object(0)?;
                }
                _ => {
                    lexer.pos = start;
                    return Err(lexer.error("conteúdo fora de objeto"));
                }
            }
        }
        let mut document = Self {
            objects,
            trailers,
            budget_left: limits.max_decompressed_bytes,
        };
        for stored in document.objects.values() {
            if let Stored::Stream(stream) = stored
                && stream.dict.get("Type").and_then(Obj::name) == Some("XRef")
            {
                document.trailers.push(stream.dict.clone());
            }
        }
        if document.trailers.iter().any(|t| t.contains_key("Encrypt")) {
            return Err("PDF criptografado não é aceito como referência; forneça uma cópia sem criptografia autorizada pelo autor.".into());
        }
        document.expand_object_streams(limits)?;
        Ok(document)
    }

    fn expand_object_streams(&mut self, limits: &Limits) -> Result<(), String> {
        let streams: Vec<Stream> = self
            .objects
            .values()
            .filter_map(|s| match s {
                Stored::Stream(stream)
                    if stream.dict.get("Type").and_then(Obj::name) == Some("ObjStm") =>
                {
                    Some(stream.clone())
                }
                _ => None,
            })
            .collect();
        let mut budget = self.budget_left.min(limits.max_decompressed_bytes);
        for stream in streams {
            let data = self.decode(&stream, &mut budget)?;
            let count = stream.dict.get("N").and_then(Obj::number).unwrap_or(0.0) as usize;
            let first = stream
                .dict
                .get("First")
                .and_then(Obj::number)
                .unwrap_or(0.0) as usize;
            if count > limits.max_pdf_objects || first > data.len() {
                return Err("Fluxo de objetos inválido.".into());
            }
            let mut lexer = Lexer::new(&data);
            let mut entries = Vec::with_capacity(count);
            for _ in 0..count {
                let (Obj::Int(n), Obj::Int(offset)) = (lexer.object(0)?, lexer.object(0)?) else {
                    return Err("Índice de fluxo de objetos inválido.".into());
                };
                entries.push((n, offset));
            }
            for (n, offset) in entries {
                let at = first.saturating_add(usize::try_from(offset).unwrap_or(usize::MAX));
                if at >= data.len() {
                    return Err("Deslocamento inválido em fluxo de objetos.".into());
                }
                let mut inner = Lexer::new(&data);
                inner.pos = at;
                let value = inner.value(0)?;
                let n = u32::try_from(n).map_err(|_| "Número de objeto inválido.".to_string())?;
                self.objects.entry(n).or_insert(Stored::Value(value));
                if self.objects.len() > limits.max_pdf_objects {
                    return Err(format!(
                        "PDF excede o limite de {} objetos.",
                        limits.max_pdf_objects
                    ));
                }
            }
        }
        self.budget_left = budget;
        Ok(())
    }

    fn resolve<'a>(&'a self, mut obj: &'a Obj) -> &'a Obj {
        for _ in 0..16 {
            match obj {
                Obj::Ref(n, _) => match self.objects.get(n) {
                    Some(Stored::Value(v)) => obj = v,
                    _ => return obj,
                },
                _ => return obj,
            }
        }
        &Obj::Null
    }
    fn dict<'a>(&'a self, obj: &'a Obj) -> Option<&'a Dict> {
        match self.resolve(obj) {
            Obj::Dict(d) => Some(d),
            Obj::Ref(n, _) => match self.objects.get(n) {
                Some(Stored::Stream(s)) => Some(&s.dict),
                _ => None,
            },
            _ => None,
        }
    }
    fn stream<'a>(&'a self, obj: &'a Obj) -> Option<&'a Stream> {
        let mut obj = obj;
        for _ in 0..16 {
            match obj {
                Obj::Ref(n, _) => match self.objects.get(n) {
                    Some(Stored::Stream(s)) => return Some(s),
                    Some(Stored::Value(v)) => obj = v,
                    None => return None,
                },
                _ => return None,
            }
        }
        None
    }

    fn filters(&self, dict: &Dict) -> Vec<(String, Option<Dict>)> {
        let names: Vec<String> = match dict.get("Filter").map(|f| self.resolve(f)) {
            Some(Obj::Name(n)) => vec![n.clone()],
            Some(Obj::Array(items)) => items
                .iter()
                .filter_map(|x| self.resolve(x).name().map(str::to_owned))
                .collect(),
            _ => vec![],
        };
        let parms: Vec<Option<Dict>> = match dict.get("DecodeParms").map(|f| self.resolve(f)) {
            Some(Obj::Dict(d)) => vec![Some(d.clone())],
            Some(Obj::Array(items)) => items.iter().map(|x| self.dict(x).cloned()).collect(),
            _ => vec![],
        };
        names
            .into_iter()
            .enumerate()
            .map(|(i, n)| (n, parms.get(i).cloned().flatten()))
            .collect()
    }

    fn decode(&self, stream: &Stream, budget: &mut usize) -> Result<Vec<u8>, String> {
        self.decode_filters(stream, &self.filters(&stream.dict), budget)
    }

    fn decode_filters(
        &self,
        stream: &Stream,
        filters: &[(String, Option<Dict>)],
        budget: &mut usize,
    ) -> Result<Vec<u8>, String> {
        let mut data = stream.data.clone();
        for (filter, parms) in filters {
            data = match filter.as_str() {
                "FlateDecode" | "Fl" => {
                    let inflated = inflate(&data, budget)?;
                    predictor(inflated, parms.as_ref(), self)?
                }
                other => {
                    return Err(format!(
                        "Filtro de compressão {other} não suportado nesta versão."
                    ));
                }
            };
        }
        Ok(data)
    }
}

fn is_flate((filter, _): &(String, Option<Dict>)) -> bool {
    matches!(filter.as_str(), "FlateDecode" | "Fl")
}

fn inflate(data: &[u8], budget: &mut usize) -> Result<Vec<u8>, String> {
    let mut out = Vec::new();
    let limit = (*budget as u64).saturating_add(1);
    flate2::read::ZlibDecoder::new(data)
        .take(limit)
        .read_to_end(&mut out)
        .map_err(|e| format!("Fluxo FlateDecode corrompido: {e}."))?;
    if out.len() > *budget {
        return Err(
            "A descompressão do PDF excede o limite fixado; o arquivo foi recusado.".into(),
        );
    }
    *budget -= out.len();
    Ok(out)
}

fn predictor(data: Vec<u8>, parms: Option<&Dict>, document: &Document) -> Result<Vec<u8>, String> {
    let get = |key: &str, default: f64| {
        parms
            .and_then(|p| p.get(key))
            .map(|x| document.resolve(x))
            .and_then(Obj::number)
            .unwrap_or(default)
    };
    let predictor = get("Predictor", 1.0) as i64;
    if predictor <= 1 {
        return Ok(data);
    }
    if predictor < 10 {
        return Err("Preditor TIFF em fluxo PDF não suportado nesta versão.".into());
    }
    let colors = get("Colors", 1.0).clamp(1.0, 4.0) as usize;
    let bits = get("BitsPerComponent", 8.0).clamp(1.0, 16.0) as usize;
    let columns = get("Columns", 1.0).clamp(1.0, 1.0e6) as usize;
    let bpp = (colors * bits).div_ceil(8).max(1);
    let row = (colors * bits * columns).div_ceil(8);
    let mut out = Vec::with_capacity(data.len());
    let mut previous = vec![0u8; row];
    for chunk in data.chunks(row + 1) {
        if chunk.len() < row + 1 {
            break;
        }
        let kind = chunk[0];
        let mut current = chunk[1..].to_vec();
        for i in 0..row {
            let left = if i >= bpp { current[i - bpp] } else { 0 };
            let up = previous[i];
            let upper_left = if i >= bpp { previous[i - bpp] } else { 0 };
            current[i] = match kind {
                0 => current[i],
                1 => current[i].wrapping_add(left),
                2 => current[i].wrapping_add(up),
                3 => current[i].wrapping_add(((u16::from(left) + u16::from(up)) / 2) as u8),
                4 => {
                    let p = i16::from(left) + i16::from(up) - i16::from(upper_left);
                    let (pa, pb, pc) = (
                        (p - i16::from(left)).abs(),
                        (p - i16::from(up)).abs(),
                        (p - i16::from(upper_left)).abs(),
                    );
                    let predicted = if pa <= pb && pa <= pc {
                        left
                    } else if pb <= pc {
                        up
                    } else {
                        upper_left
                    };
                    current[i].wrapping_add(predicted)
                }
                _ => return Err("Linha com preditor PNG inválido em fluxo PDF.".into()),
            };
        }
        out.extend_from_slice(&current);
        previous = current;
    }
    Ok(out)
}

struct Interpreter<'a> {
    document: &'a Document,
    limits: &'a Limits,
    out: Vec<ParsedEntity>,
    rasters: Vec<Raster>,
    /// Decoded image per stream (address in the immutable document): an image
    /// drawn many times is decoded and stored once.
    raster_cache: std::collections::BTreeMap<usize, usize>,
    /// Pixels decoded across all distinct images; bounded by `max_pixels`.
    decoded_pixels: usize,
    warnings: BTreeSet<String>,
    layers: BTreeSet<String>,
    operations: usize,
    points: usize,
    budget: usize,
    text_objects: usize,
    forms: Vec<u32>,
}

#[derive(Default)]
struct Path {
    subpaths: Vec<(Vec<P2>, bool)>,
}

impl Interpreter<'_> {
    fn push(&mut self, layer: &str, primitive: Primitive) -> Result<(), String> {
        self.points += primitive.point_count();
        if self.out.len() >= self.limits.max_entities || self.points > self.limits.max_points {
            return Err(format!(
                "A página excede o limite de {} entidades ou {} pontos.",
                self.limits.max_entities, self.limits.max_points
            ));
        }
        self.layers.insert(layer.to_owned());
        self.out.push(ParsedEntity {
            index: 0,
            layer: layer.to_owned(),
            primitive,
        });
        Ok(())
    }

    fn paint(&mut self, path: &mut Path, close: bool, layer: &str) -> Result<(), String> {
        for (mut points, closed) in std::mem::take(&mut path.subpaths) {
            points.dedup();
            let closed = closed || close;
            if closed && points.len() > 2 && points.first() == points.last() {
                points.pop();
            }
            if points.len() < 2 {
                continue;
            }
            if points.len() == 2 && !closed {
                self.push(
                    layer,
                    Primitive::Line {
                        a: points[0],
                        b: points[1],
                    },
                )?;
            } else {
                self.push(layer, Primitive::Polyline { points, closed })?;
            }
        }
        Ok(())
    }

    fn numbers<const N: usize>(operands: &[Obj], op: &str) -> Result<[f64; N], String> {
        if operands.len() < N {
            return Err(format!(
                "PDF malformado: operador {op} com operandos insuficientes."
            ));
        }
        let mut out = [0.0; N];
        for (i, o) in operands[operands.len() - N..].iter().enumerate() {
            out[i] = o
                .number()
                .filter(|x| x.is_finite())
                .ok_or_else(|| format!("PDF malformado: operando não numérico em {op}."))?;
        }
        Ok(out)
    }

    fn run(
        &mut self,
        content: &[u8],
        resources: Option<&Dict>,
        ctm: Affine,
        depth: usize,
    ) -> Result<(), String> {
        let document = self.document;
        let mut lexer = Lexer::new(content);
        let mut operands: Vec<Obj> = Vec::new();
        let mut stack: Vec<Affine> = Vec::new();
        let mut ctm = ctm;
        let mut path = Path::default();
        let mut current: Option<P2> = None;
        let mut start: Option<P2> = None;
        let mut marked: Vec<Option<String>> = Vec::new();
        while !lexer.eof() {
            // Content streams have no indirect references: operators are
            // bare keywords and everything else is an operand.
            let token = lexer.object(0)?;
            let Obj::Keyword(op) = token else {
                operands.push(token);
                if operands.len() > 64 {
                    return Err("PDF malformado: excesso de operandos sem operador.".into());
                }
                continue;
            };
            self.operations += 1;
            if self.operations > self.limits.max_operations {
                return Err(format!(
                    "A página excede o limite de {} operações de desenho.",
                    self.limits.max_operations
                ));
            }
            let layer = marked
                .iter()
                .rev()
                .find_map(|x| x.clone())
                .unwrap_or_else(|| "PDF".to_owned());
            let p = move |x: f64, y: f64| ctm.apply([x, y]);
            match op.as_str() {
                "q" => {
                    stack.push(ctm);
                    if stack.len() > MAX_NESTING {
                        return Err("PDF malformado: pilha gráfica excessiva.".into());
                    }
                }
                "Q" => ctm = stack.pop().unwrap_or(ctm),
                "cm" => {
                    let [a, b, c, d, e, f] = Self::numbers::<6>(&operands, "cm")?;
                    ctm = Affine([a, b, c, d, e, f]).then(ctm);
                }
                "m" => {
                    let [x, y] = Self::numbers::<2>(&operands, "m")?;
                    let point = p(x, y);
                    path.subpaths.push((vec![point], false));
                    current = Some(point);
                    start = Some(point);
                }
                "l" => {
                    let [x, y] = Self::numbers::<2>(&operands, "l")?;
                    let point = p(x, y);
                    match path.subpaths.last_mut() {
                        Some((points, false)) => points.push(point),
                        _ => return Err("PDF malformado: linha sem ponto inicial.".into()),
                    }
                    current = Some(point);
                }
                "c" | "v" | "y" => {
                    let origin = current.ok_or("PDF malformado: curva sem ponto inicial.")?;
                    let (c1, c2, end) = match op.as_str() {
                        "c" => {
                            let [a, b, c, d, e, f] = Self::numbers::<6>(&operands, "c")?;
                            (p(a, b), p(c, d), p(e, f))
                        }
                        "v" => {
                            let [c, d, e, f] = Self::numbers::<4>(&operands, "v")?;
                            (origin, p(c, d), p(e, f))
                        }
                        _ => {
                            let [a, b, e, f] = Self::numbers::<4>(&operands, "y")?;
                            let end = p(e, f);
                            (p(a, b), end, end)
                        }
                    };
                    let Some((points, false)) = path.subpaths.last_mut() else {
                        return Err("PDF malformado: curva sem subcaminho.".into());
                    };
                    for i in 1..=8 {
                        let t = f64::from(i) / 8.0;
                        let u = 1.0 - t;
                        let w = [u * u * u, 3.0 * u * u * t, 3.0 * u * t * t, t * t * t];
                        points.push([
                            w[0] * origin[0] + w[1] * c1[0] + w[2] * c2[0] + w[3] * end[0],
                            w[0] * origin[1] + w[1] * c1[1] + w[2] * c2[1] + w[3] * end[1],
                        ]);
                    }
                    self.warnings.insert(
                        "Curvas Bézier do PDF foram discretizadas em 8 trechos cada.".into(),
                    );
                    current = Some(end);
                }
                "re" => {
                    let [x, y, w, h] = Self::numbers::<4>(&operands, "re")?;
                    path.subpaths.push((
                        vec![p(x, y), p(x + w, y), p(x + w, y + h), p(x, y + h)],
                        true,
                    ));
                    current = Some(p(x, y));
                    start = current;
                }
                "h" => {
                    if let Some((_, closed)) = path.subpaths.last_mut() {
                        *closed = true;
                    }
                    current = start;
                }
                "S" | "f" | "F" | "f*" | "B" | "B*" => self.paint(&mut path, false, &layer)?,
                "s" | "b" | "b*" => self.paint(&mut path, true, &layer)?,
                "n" => path.subpaths.clear(),
                "Tj" | "TJ" | "'" | "\"" => {
                    self.text_objects += 1;
                }
                "BMC" => marked.push(None),
                "BDC" => {
                    let mut name = None;
                    if operands.len() >= 2 && operands[operands.len() - 2].name() == Some("OC") {
                        let property = &operands[operands.len() - 1];
                        let group = match property {
                            Obj::Name(key) => resources
                                .and_then(|r| r.get("Properties"))
                                .and_then(|x| document.dict(x))
                                .and_then(|props| props.get(key))
                                .and_then(|x| document.dict(x)),
                            other => document.dict(other),
                        };
                        name = group
                            .and_then(|g| g.get("Name"))
                            .map(|x| document.resolve(x))
                            .and_then(|x| match x {
                                Obj::Str(s) => Some(text(s)),
                                _ => None,
                            });
                    }
                    marked.push(name);
                }
                "EMC" => {
                    marked.pop();
                }
                "BI" => {
                    let id = find(content, b"ID", lexer.pos).ok_or("Imagem embutida sem ID.")?;
                    let mut k = id + 2;
                    loop {
                        let e = find(content, b"EI", k).ok_or("Imagem embutida sem EI.")?;
                        let before = e > 0 && is_white(content[e - 1]);
                        let after = content.get(e + 2).is_none_or(|c| is_white(*c));
                        if before && after {
                            lexer.pos = e + 2;
                            break;
                        }
                        k = e + 2;
                    }
                    self.warnings.insert(
                        "Imagens embutidas no fluxo (BI/ID/EI) não foram importadas.".into(),
                    );
                }
                "Do" => {
                    let name = operands
                        .last()
                        .and_then(Obj::name)
                        .ok_or("PDF malformado: Do sem nome.")?
                        .to_owned();
                    let reference = resources
                        .and_then(|r| r.get("XObject"))
                        .and_then(|x| document.dict(x))
                        .and_then(|x| x.get(&name))
                        .cloned();
                    let Some(reference) = reference else {
                        self.warnings
                            .insert(format!("XObject {name} ausente dos recursos; ignorado."));
                        operands.clear();
                        continue;
                    };
                    let Some(stream) = document.stream(&reference) else {
                        return Err(format!("XObject {name} não é um fluxo."));
                    };
                    match stream.dict.get("Subtype").and_then(Obj::name) {
                        Some("Image") => self.image(stream, ctm, &layer)?,
                        Some("Form") => {
                            let Obj::Ref(number, _) = reference else {
                                return Err("Formulário XObject direto não suportado.".into());
                            };
                            if self.forms.contains(&number)
                                || depth + 1 > self.limits.max_block_depth
                            {
                                return Err(format!(
                                    "Formulários aninhados além de {} níveis ou recursivos.",
                                    self.limits.max_block_depth
                                ));
                            }
                            let matrix =
                                match stream.dict.get("Matrix").map(|m| document.resolve(m)) {
                                    Some(Obj::Array(items)) if items.len() == 6 => {
                                        let mut m = [0.0; 6];
                                        for (i, item) in items.iter().enumerate() {
                                            m[i] = document
                                                .resolve(item)
                                                .number()
                                                .ok_or("Matriz de formulário inválida.")?;
                                        }
                                        Affine(m)
                                    }
                                    _ => Affine::IDENTITY,
                                };
                            let mut budget = self.budget;
                            let content = document.decode(stream, &mut budget)?;
                            self.budget = budget;
                            let form_resources = stream
                                .dict
                                .get("Resources")
                                .and_then(|x| document.dict(x))
                                .or(resources)
                                .cloned();
                            self.forms.push(number);
                            self.run(
                                &content,
                                form_resources.as_ref(),
                                matrix.then(ctm),
                                depth + 1,
                            )?;
                            self.forms.pop();
                        }
                        _ => {
                            self.warnings
                                .insert(format!("XObject {name} de tipo não suportado; ignorado."));
                        }
                    }
                }
                _ => {}
            }
            operands.clear();
        }
        Ok(())
    }

    /// Keeps a decoded image once per stream and counts it in the pixel limit.
    fn keep(&mut self, key: usize, mut raster: Raster, inverted: bool) -> usize {
        if inverted {
            raster.gray.iter_mut().for_each(|g| *g = 255 - *g);
        }
        self.decoded_pixels += raster.gray.len();
        self.rasters.push(raster);
        let index = self.rasters.len() - 1;
        self.raster_cache.insert(key, index);
        index
    }

    fn image(&mut self, stream: &Stream, ctm: Affine, layer: &str) -> Result<(), String> {
        let document = self.document;
        let get = |key: &str| {
            stream
                .dict
                .get(key)
                .map(|x| document.resolve(x))
                .and_then(Obj::number)
        };
        let width = get("Width").unwrap_or(0.0);
        let height = get("Height").unwrap_or(0.0);
        if !(1.0..=f64::from(self.limits.max_raster_side)).contains(&width)
            || !(1.0..=f64::from(self.limits.max_raster_side)).contains(&height)
            || width * height > self.limits.max_pixels as f64
        {
            return Err(format!(
                "Imagem do PDF com dimensões {width}×{height} fora do limite ({} px por lado, {} px no total).",
                self.limits.max_raster_side, self.limits.max_pixels
            ));
        }
        let (width, height) = (width as u32, height as u32);
        let filters = document.filters(&stream.dict);
        let key = std::ptr::from_ref(stream) as usize;
        let pixels = (width as usize).saturating_mul(height as usize);
        let mut raster = self.raster_cache.get(&key).copied();
        // Decode [1 0]: the samples are stored inverted (usual in scans).
        let inverted = match stream.dict.get("Decode").map(|x| document.resolve(x)) {
            Some(Obj::Array(range)) => matches!(
                (range.first().and_then(Obj::number), range.get(1).and_then(Obj::number)),
                (Some(low), Some(high)) if low > high
            ),
            _ => false,
        };
        if raster.is_some() {
            // Already decoded: reuse it.
        } else if self.decoded_pixels.saturating_add(pixels) > self.limits.max_pixels {
            self.warnings.insert(format!(
                "Imagens do PDF excedem {} px decodificados no total; as excedentes foram registradas sem decodificação.",
                self.limits.max_pixels
            ));
        } else if let Some((_, before)) = filters.split_last().filter(|((last, _), before)| {
            matches!(last.as_str(), "DCTDecode" | "DCT") && before.iter().all(is_flate)
        }) {
            let mut budget = self.budget;
            let data = document.decode_filters(stream, before, &mut budget)?;
            self.budget = budget;
            // The page places the stored samples; EXIF orientation is not
            // part of the PDF image model.
            match super::raster::jpeg_gray(&data, self.limits) {
                Ok((decoded, _)) if (decoded.width, decoded.height) == (width, height) => {
                    raster = Some(self.keep(key, decoded, inverted));
                }
                Ok((decoded, _)) => {
                    self.warnings.insert(format!(
                        "Imagem JPEG do PDF com {}×{} px, diferente dos {width}×{height} px declarados, foi registrada sem decodificação.",
                        decoded.width, decoded.height
                    ));
                }
                Err(reason) => {
                    self.warnings.insert(format!(
                        "Imagem do PDF registrada sem decodificação; a vetorização assistida não está disponível para ela. {reason}"
                    ));
                }
            }
        } else if let Some((filter, _)) = filters.iter().find(|f| !is_flate(f)) {
            self.warnings.insert(format!(
                "Imagem do PDF compactada com {filter} foi registrada sem decodificação; a vetorização assistida não está disponível para ela."
            ));
        } else {
            let mut budget = self.budget;
            let data = document.decode(stream, &mut budget)?;
            self.budget = budget;
            let mask = matches!(
                stream.dict.get("ImageMask").map(|x| document.resolve(x)),
                Some(Obj::Bool(true))
            );
            let bits = if mask {
                1
            } else {
                get("BitsPerComponent").unwrap_or(8.0) as usize
            };
            let colors = if mask {
                1
            } else {
                match stream.dict.get("ColorSpace").map(|x| document.resolve(x)) {
                    Some(Obj::Name(n)) if n == "DeviceGray" || n == "G" => 1,
                    Some(Obj::Name(n)) if n == "DeviceRGB" || n == "RGB" => 3,
                    Some(Obj::Array(items))
                        if items.first().and_then(Obj::name) == Some("ICCBased") =>
                    {
                        items
                            .get(1)
                            .and_then(|x| document.dict(x))
                            .and_then(|d| d.get("N"))
                            .and_then(Obj::number)
                            .unwrap_or(0.0) as usize
                    }
                    _ => 0,
                }
            };
            if !matches!((bits, colors), (8, 1) | (8, 3) | (1, 1)) {
                self.warnings.insert("Imagem do PDF com espaço de cor ou profundidade não suportados foi registrada sem decodificação.".into());
            } else {
                let w = width as usize;
                let row = (w * colors * bits).div_ceil(8);
                if data.len() < row * height as usize {
                    return Err(
                        "Amostras da imagem do PDF menores que as dimensões declaradas.".into(),
                    );
                }
                let mut gray = Vec::with_capacity(w * height as usize);
                for y in 0..height as usize {
                    let line = &data[y * row..(y + 1) * row];
                    for x in 0..w {
                        gray.push(match (bits, colors) {
                            (8, 1) => line[x],
                            (8, _) => {
                                let p = &line[x * 3..x * 3 + 3];
                                ((u32::from(p[0]) * 299
                                    + u32::from(p[1]) * 587
                                    + u32::from(p[2]) * 114)
                                    / 1000) as u8
                            }
                            _ => {
                                let bit = (line[x / 8] >> (7 - x % 8)) & 1;
                                // Gray 0 is black; stencil masks paint where the sample is 0.
                                if bit == 0 { 0 } else { 255 }
                            }
                        });
                    }
                }
                let decoded = Raster {
                    width,
                    height,
                    gray,
                };
                raster = Some(self.keep(key, decoded, inverted));
            }
        }
        self.push(
            layer,
            Primitive::Image {
                origin: ctm.apply([0.0, 0.0]),
                u: ctm.linear([1.0, 0.0]),
                v: ctm.linear([0.0, 1.0]),
                width_px: width,
                height_px: height,
                raster,
            },
        )
    }
}

fn inherited<'a>(document: &'a Document, page: &'a Dict, key: &str) -> Option<&'a Obj> {
    let mut node = Some(page);
    for _ in 0..32 {
        let current = node?;
        if let Some(value) = current.get(key) {
            return Some(value);
        }
        node = current.get("Parent").and_then(|p| document.dict(p));
    }
    None
}

fn text(bytes: &[u8]) -> String {
    let value = if bytes.starts_with(&[0xfe, 0xff]) {
        let units: Vec<u16> = bytes[2..]
            .chunks(2)
            .filter(|c| c.len() == 2)
            .map(|c| u16::from_be_bytes([c[0], c[1]]))
            .collect();
        String::from_utf16_lossy(&units)
    } else {
        bytes.iter().map(|b| *b as char).collect()
    };
    let clean: String = value
        .chars()
        .filter(|c| !c.is_control())
        .take(120)
        .collect();
    if clean.trim().is_empty() {
        "Camada PDF".into()
    } else {
        clean
    }
}

/// Page user space → displayed page in points: `/Rotate` turns the sheet the
/// way every viewer shows it, `/UserUnit` corrects the size of large formats.
/// Without them, user space coordinates are kept unchanged.
fn page_transform(document: &Document, page: &Dict) -> Result<Affine, String> {
    let number = |key: &str| {
        inherited(document, page, key)
            .map(|x| document.resolve(x))
            .and_then(Obj::number)
    };
    let turns = number("Rotate").unwrap_or(0.0) / 90.0;
    if turns.fract() != 0.0 || turns.abs() > 1_000.0 {
        return Err("Giro de página /Rotate do PDF não é múltiplo de 90 graus.".into());
    }
    // UserUnit is a page attribute, never inherited.
    let unit = page
        .get("UserUnit")
        .map(|x| document.resolve(x))
        .and_then(Obj::number)
        .unwrap_or(1.0);
    if !(unit > 0.0 && unit <= 75_000.0) {
        return Err("Unidade de página /UserUnit do PDF fora do domínio.".into());
    }
    let turns = (turns as i64).rem_euclid(4);
    let turned = if turns == 0 {
        Affine::IDENTITY
    } else {
        let sheet: Vec<f64> =
            match inherited(document, page, "MediaBox").map(|x| document.resolve(x)) {
                Some(Obj::Array(items)) => items
                    .iter()
                    .filter_map(|x| document.resolve(x).number())
                    .collect(),
                _ => vec![],
            };
        let [a, b, c, d] = sheet.as_slice() else {
            return Err("Página girada do PDF sem /MediaBox válida.".into());
        };
        let (left, right) = (a.min(*c), a.max(*c));
        let (bottom, top) = (b.min(*d), b.max(*d));
        match turns {
            1 => Affine([0.0, -1.0, 1.0, 0.0, -bottom, right]),
            2 => Affine([-1.0, 0.0, 0.0, -1.0, right, top]),
            _ => Affine([0.0, 1.0, -1.0, 0.0, top, -left]),
        }
    };
    Ok(turned.then(Affine::scale(unit, unit)))
}

pub(super) fn parse(bytes: &[u8], page_index: usize, limits: &Limits) -> Result<Parsed, String> {
    let document = Document::parse(bytes, limits)?;
    let root = document
        .trailers
        .iter()
        .rev()
        .find_map(|t| t.get("Root"))
        .and_then(|r| document.dict(r))
        .ok_or("PDF sem catálogo /Root.")?;
    let mut pages: Vec<&Dict> = Vec::new();
    let mut visited = BTreeSet::new();
    let mut queue: Vec<(&Obj, usize)> = root.get("Pages").map(|p| vec![(p, 0)]).unwrap_or_default();
    // Depth-first in document order.
    while let Some((node, depth)) = queue.pop() {
        if depth > 32 || pages.len() > 10_000 {
            return Err("Árvore de páginas do PDF excessiva.".into());
        }
        if let Obj::Ref(n, _) = node
            && !visited.insert(*n)
        {
            return Err("Árvore de páginas do PDF com ciclo.".into());
        }
        let Some(dict) = document.dict(node) else {
            continue;
        };
        match dict.get("Type").and_then(Obj::name) {
            Some("Pages") => {
                if let Some(Obj::Array(kids)) = dict.get("Kids").map(|k| document.resolve(k)) {
                    for kid in kids.iter().rev() {
                        queue.push((kid, depth + 1));
                    }
                }
            }
            _ => pages.push(dict),
        }
    }
    let page_count = pages.len();
    let page = *pages.get(page_index).ok_or_else(|| {
        format!(
            "O PDF tem {page_count} página(s); a página {} não existe.",
            page_index + 1
        )
    })?;
    let resources = inherited(&document, page, "Resources")
        .and_then(|r| document.dict(r))
        .cloned();
    let mut budget = document.budget_left;
    let mut content = Vec::new();
    let contents: Vec<&Obj> = match page.get("Contents") {
        Some(Obj::Array(items)) => items.iter().collect(),
        Some(other) => match document.resolve(other) {
            Obj::Array(items) => items.iter().collect(),
            _ => vec![other],
        },
        None => vec![],
    };
    for item in contents {
        let stream = document
            .stream(item)
            .ok_or("Conteúdo de página não é um fluxo.")?;
        content.extend(document.decode(stream, &mut budget)?);
        content.push(b'\n');
    }
    let transform = page_transform(&document, page)?;
    let mut interpreter = Interpreter {
        document: &document,
        limits,
        out: Vec::new(),
        rasters: Vec::new(),
        raster_cache: std::collections::BTreeMap::new(),
        decoded_pixels: 0,
        warnings: BTreeSet::new(),
        layers: BTreeSet::new(),
        operations: 0,
        points: 0,
        budget,
        text_objects: 0,
        forms: Vec::new(),
    };
    interpreter.run(&content, resources.as_ref(), transform, 0)?;
    let mut warnings: Vec<String> = interpreter.warnings.into_iter().collect();
    if interpreter.text_objects > 0 {
        warnings.push(format!(
            "{} texto(s) do PDF não foram importados; cotas escritas exigem conferência manual.",
            interpreter.text_objects
        ));
    }
    if page_count > 1 {
        warnings.push(format!(
            "PDF com {page_count} páginas; somente a página {} foi importada.",
            page_index + 1
        ));
    }
    let off: BTreeSet<String> = root
        .get("OCProperties")
        .and_then(|x| document.dict(x))
        .and_then(|p| p.get("D"))
        .and_then(|x| document.dict(x))
        .and_then(|d| d.get("OFF"))
        .map(|x| document.resolve(x))
        .and_then(|x| match x {
            Obj::Array(items) => Some(
                items
                    .iter()
                    .filter_map(|g| document.dict(g))
                    .filter_map(|g| g.get("Name"))
                    .filter_map(|n| match document.resolve(n) {
                        Obj::Str(s) => Some(text(s)),
                        _ => None,
                    })
                    .collect(),
            ),
            _ => None,
        })
        .unwrap_or_default();
    let mut out = interpreter.out;
    for (index, entity) in out.iter_mut().enumerate() {
        entity.index = index;
    }
    let layers = interpreter
        .layers
        .into_iter()
        .map(|name| SourceLayer {
            off: off.contains(&name),
            frozen: false,
            declared: name != "PDF",
            name,
        })
        .collect();
    Ok(Parsed {
        entities: out,
        layers,
        native: NativeUnits::PdfPoint {
            page: page_index + 1,
            page_count,
        },
        rasters: interpreter.rasters,
        warnings,
    })
}
