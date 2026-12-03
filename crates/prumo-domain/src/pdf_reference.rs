//! PRU-017: leitura de referências PDF (uma página escolhida).
//!
//! O leitor extrai segmentos de caminhos traçados no espaço do usuário da
//! página, em pontos tipográficos multiplicados por /UserUnit. Uma página PDF
//! não declara escala de desenho: a escala vem apenas da calibração por duas
//! cotas. Curvas, preenchimentos sem traço, texto e imagens não viram traços;
//! a contagem de omissões acompanha a leitura. Uma página feita só de imagens é
//! classificada como raster e pode ter a imagem extraída para calibração.
//! Imagens sem compressão, Flate ou JPEG (DCTDecode) em cinza ou RGB são
//! decodificadas. Uma página com /Rotate é lida na orientação de exibição:
//! as coordenadas giram com a página, sem alterar a escala. PDFs
//! criptografados continuam recusados; o leitor não guarda nem pede senhas.
use flate2::read::ZlibDecoder;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::io::Read;

pub const MAX_PDF_BYTES: usize = 16 * 1024 * 1024;
const MAX_DECODED_BYTES: u64 = 64 * 1024 * 1024;
const MAX_OPERATIONS: usize = 2_000_000;
const MAX_SEGMENTS: usize = 20_000;
const MAX_STATE_DEPTH: usize = 64;
const MAX_OBJECT_DEPTH: usize = 32;
const MAX_PAGE_TREE_DEPTH: usize = 32;
const MAX_PAGE_NODES: usize = 100_000;
/// Maior número de página aceito na escolha.
pub const MAX_PDF_PAGE: u32 = 10_000;

#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum PdfError {
    #[error("O PDF excede o limite de {0}.")]
    ResourceLimit(&'static str),
    #[error("PDF inválido: {0}.")]
    Invalid(String),
    #[error("Recurso de PDF fora do perfil: {0}.")]
    Unsupported(String),
}

fn invalid(message: impl Into<String>) -> PdfError {
    PdfError::Invalid(message.into())
}

#[derive(Clone, Debug, PartialEq)]
pub enum Obj {
    Null,
    Bool(bool),
    Number(f64),
    Name(String),
    Str(Vec<u8>),
    Array(Vec<Obj>),
    Dict(BTreeMap<String, Obj>),
    Ref(u32, u16),
    Stream(BTreeMap<String, Obj>, Vec<u8>),
}

impl Obj {
    fn dict(&self) -> Option<&BTreeMap<String, Obj>> {
        match self {
            Obj::Dict(d) | Obj::Stream(d, _) => Some(d),
            _ => None,
        }
    }
    fn number(&self) -> Option<f64> {
        match self {
            Obj::Number(n) => Some(*n),
            _ => None,
        }
    }
    fn name(&self) -> Option<&str> {
        match self {
            Obj::Name(n) => Some(n),
            _ => None,
        }
    }
}

struct Lexer<'a> {
    b: &'a [u8],
    at: usize,
}

fn delimiter(c: u8) -> bool {
    matches!(
        c,
        b'(' | b')' | b'<' | b'>' | b'[' | b']' | b'{' | b'}' | b'/' | b'%'
    )
}

impl<'a> Lexer<'a> {
    fn skip(&mut self) {
        while self.at < self.b.len() {
            match self.b[self.at] {
                b' ' | b'\t' | b'\r' | b'\n' | b'\x0c' | 0 => self.at += 1,
                b'%' => {
                    while self.at < self.b.len() && !matches!(self.b[self.at], b'\r' | b'\n') {
                        self.at += 1;
                    }
                }
                _ => break,
            }
        }
    }

    fn word(&mut self) -> &'a [u8] {
        let start = self.at;
        while self.at < self.b.len()
            && !self.b[self.at].is_ascii_whitespace()
            && !delimiter(self.b[self.at])
        {
            self.at += 1;
        }
        &self.b[start..self.at]
    }

    fn literal_string(&mut self) -> Result<Vec<u8>, PdfError> {
        self.at += 1;
        let mut depth = 1;
        let mut out = Vec::new();
        while self.at < self.b.len() {
            let c = self.b[self.at];
            self.at += 1;
            match c {
                b'\\' => {
                    let Some(&n) = self.b.get(self.at) else { break };
                    self.at += 1;
                    match n {
                        b'n' => out.push(b'\n'),
                        b'r' => out.push(b'\r'),
                        b't' => out.push(b'\t'),
                        b'b' => out.push(8),
                        b'f' => out.push(12),
                        b'0'..=b'7' => {
                            let mut value = u32::from(n - b'0');
                            for _ in 0..2 {
                                match self.b.get(self.at) {
                                    Some(d @ b'0'..=b'7') => {
                                        value = value * 8 + u32::from(d - b'0');
                                        self.at += 1;
                                    }
                                    _ => break,
                                }
                            }
                            out.push(value as u8);
                        }
                        b'\r' | b'\n' => {}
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
        Err(invalid("texto sem fechamento"))
    }

    fn hex_string(&mut self) -> Result<Vec<u8>, PdfError> {
        self.at += 1;
        let mut digits = Vec::new();
        while self.at < self.b.len() && self.b[self.at] != b'>' {
            let c = self.b[self.at];
            if c.is_ascii_hexdigit() {
                digits.push(c);
            } else if !c.is_ascii_whitespace() {
                return Err(invalid("texto hexadecimal inválido"));
            }
            self.at += 1;
        }
        self.at += 1;
        if digits.len() % 2 == 1 {
            digits.push(b'0');
        }
        Ok(digits
            .chunks(2)
            .map(|p| u8::from_str_radix(std::str::from_utf8(p).expect("hex"), 16).expect("hex"))
            .collect())
    }

    fn name(&mut self) -> String {
        self.at += 1;
        let raw = self.word();
        let mut out = Vec::new();
        let mut i = 0;
        while i < raw.len() {
            if raw[i] == b'#'
                && let Some(Ok(v)) = raw
                    .get(i + 1..i + 3)
                    .map(|h| u8::from_str_radix(std::str::from_utf8(h).unwrap_or("zz"), 16))
            {
                out.push(v);
                i += 3;
                continue;
            }
            out.push(raw[i]);
            i += 1;
        }
        String::from_utf8_lossy(&out).into_owned()
    }

    /// Objeto genérico. `content` desativa referências indiretas (operandos de conteúdo).
    fn object(&mut self, depth: usize, content: bool) -> Result<Obj, PdfError> {
        if depth > MAX_OBJECT_DEPTH {
            return Err(PdfError::ResourceLimit("32 níveis de objeto"));
        }
        self.skip();
        let Some(&c) = self.b.get(self.at) else {
            return Err(invalid("objeto esperado"));
        };
        match c {
            b'/' => Ok(Obj::Name(self.name())),
            b'(' => self.literal_string().map(Obj::Str),
            b'<' if self.b.get(self.at + 1) == Some(&b'<') => {
                self.at += 2;
                let mut dict = BTreeMap::new();
                loop {
                    self.skip();
                    if self.b[self.at..].starts_with(b">>") {
                        self.at += 2;
                        break;
                    }
                    if self.b.get(self.at) != Some(&b'/') {
                        return Err(invalid("chave de dicionário esperada"));
                    }
                    let key = self.name();
                    let value = self.object(depth + 1, content)?;
                    dict.insert(key, value);
                }
                Ok(Obj::Dict(dict))
            }
            b'<' => self.hex_string().map(Obj::Str),
            b'[' => {
                self.at += 1;
                let mut items = Vec::new();
                loop {
                    self.skip();
                    if self.b.get(self.at) == Some(&b']') {
                        self.at += 1;
                        break;
                    }
                    if self.at >= self.b.len() {
                        return Err(invalid("vetor sem fechamento"));
                    }
                    items.push(self.object(depth + 1, content)?);
                }
                Ok(Obj::Array(items))
            }
            _ => {
                let word = self.word();
                if word.is_empty() {
                    self.at += 1;
                    return Err(invalid("símbolo inesperado"));
                }
                match word {
                    b"true" => return Ok(Obj::Bool(true)),
                    b"false" => return Ok(Obj::Bool(false)),
                    b"null" => return Ok(Obj::Null),
                    _ => {}
                }
                let text = std::str::from_utf8(word).map_err(|_| invalid("número inválido"))?;
                let number: f64 = text.parse().map_err(|_| {
                    invalid(format!(
                        "token inesperado {}",
                        text.chars().take(16).collect::<String>()
                    ))
                })?;
                if !content && !text.contains('.') {
                    // Possível referência "n g R".
                    let save = self.at;
                    self.skip();
                    let generation = self.word();
                    self.skip();
                    let marker = self.word();
                    if marker == b"R"
                        && let Ok(g) = std::str::from_utf8(generation).unwrap_or("x").parse()
                        && let Ok(n) = text.parse()
                    {
                        return Ok(Obj::Ref(n, g));
                    }
                    self.at = save;
                }
                Ok(Obj::Number(number))
            }
        }
    }
}

/// Dicionário da página e dos nós ancestrais, do topo para baixo.
type PageWithAncestors = (BTreeMap<String, Obj>, Vec<BTreeMap<String, Obj>>);
/// Nó da árvore de páginas ainda por visitar, com seus ancestrais.
type PendingPageNode<'a> = (&'a BTreeMap<String, Obj>, Vec<BTreeMap<String, Obj>>);

struct Document {
    objects: BTreeMap<u32, Obj>,
}

fn decode(dict: &BTreeMap<String, Obj>, data: &[u8]) -> Result<Vec<u8>, PdfError> {
    let filters: Vec<String> = match dict.get("Filter") {
        None => vec![],
        Some(Obj::Name(n)) => vec![n.clone()],
        Some(Obj::Array(items)) => items
            .iter()
            .filter_map(|i| i.name().map(str::to_owned))
            .collect(),
        Some(_) => return Err(invalid("filtro inválido")),
    };
    let mut bytes = data.to_vec();
    for filter in filters {
        match filter.as_str() {
            "FlateDecode" => {
                let mut out = Vec::new();
                ZlibDecoder::new(bytes.as_slice())
                    .take(MAX_DECODED_BYTES + 1)
                    .read_to_end(&mut out)
                    .map_err(|_| invalid("fluxo Flate corrompido"))?;
                if out.len() as u64 > MAX_DECODED_BYTES {
                    return Err(PdfError::ResourceLimit("64 MiB descomprimidos por fluxo"));
                }
                bytes = out;
            }
            other => return Err(PdfError::Unsupported(format!("filtro {other}"))),
        }
    }
    if let Some(parms) = dict.get("DecodeParms").and_then(Obj::dict)
        && parms.get("Predictor").and_then(Obj::number).unwrap_or(1.0) > 1.0
    {
        return Err(PdfError::Unsupported("preditor de fluxo".into()));
    }
    Ok(bytes)
}

impl Document {
    fn parse(bytes: &[u8]) -> Result<Self, PdfError> {
        if bytes.len() > MAX_PDF_BYTES {
            return Err(PdfError::ResourceLimit("16 MiB"));
        }
        if !bytes.starts_with(b"%PDF-") {
            return Err(invalid("cabeçalho %PDF- ausente"));
        }
        if !bytes[bytes.len().saturating_sub(1024)..]
            .windows(5)
            .any(|w| w == b"%%EOF")
        {
            return Err(invalid("marcador %%EOF ausente; arquivo truncado"));
        }
        let mut objects = BTreeMap::new();
        let mut i = 0;
        // Varredura de "n g obj": resiste a tabela xref desatualizada.
        while let Some(pos) = find(bytes, b" obj", i) {
            i = pos + 4;
            let Some(number) = object_header(bytes, pos) else {
                continue;
            };
            let mut lexer = Lexer {
                b: bytes,
                at: pos + 4,
            };
            let object = match lexer.object(0, false) {
                Ok(object) => object,
                Err(_) => continue,
            };
            lexer.skip();
            let object = if bytes[lexer.at..].starts_with(b"stream") {
                let mut data_start = lexer.at + 6;
                if bytes.get(data_start) == Some(&b'\r') {
                    data_start += 1;
                }
                if bytes.get(data_start) == Some(&b'\n') {
                    data_start += 1;
                }
                let dict = object
                    .dict()
                    .cloned()
                    .ok_or_else(|| invalid("fluxo sem dicionário"))?;
                let length = match dict.get("Length") {
                    Some(Obj::Number(n)) if *n >= 0.0 => Some(*n as usize),
                    _ => None,
                };
                let end = match length {
                    Some(n)
                        if bytes
                            .get(data_start + n..)
                            .is_some_and(|rest| starts_after_space(rest, b"endstream")) =>
                    {
                        data_start + n
                    }
                    _ => {
                        let e = find(bytes, b"endstream", data_start)
                            .ok_or_else(|| invalid("fluxo sem endstream"))?;
                        let mut e = e;
                        while e > data_start && matches!(bytes[e - 1], b'\r' | b'\n') {
                            e -= 1;
                        }
                        e
                    }
                };
                i = end;
                Obj::Stream(dict, bytes[data_start..end].to_vec())
            } else {
                i = lexer.at;
                object
            };
            objects.insert(number, object);
            if objects.len() > 500_000 {
                return Err(PdfError::ResourceLimit("500 000 objetos"));
            }
        }
        // Objetos comprimidos em fluxos /ObjStm (PDF 1.5).
        let streams: Vec<_> = objects
            .values()
            .filter_map(|o| match o {
                Obj::Stream(d, data) if d.get("Type").and_then(Obj::name) == Some("ObjStm") => {
                    Some((d.clone(), data.clone()))
                }
                _ => None,
            })
            .collect();
        for (dict, data) in streams {
            let decoded = decode(&dict, &data)?;
            let count = dict.get("N").and_then(Obj::number).unwrap_or(0.0) as usize;
            let first = dict.get("First").and_then(Obj::number).unwrap_or(0.0) as usize;
            if count > 100_000 || first > decoded.len() {
                return Err(invalid("fluxo de objetos inconsistente"));
            }
            let mut header = Lexer {
                b: &decoded[..first],
                at: 0,
            };
            let mut entries = Vec::new();
            for _ in 0..count {
                let n = header.object(0, true)?.number();
                let off = header.object(0, true)?.number();
                if let (Some(n), Some(off)) = (n, off) {
                    entries.push((n as u32, first + off as usize));
                }
            }
            for (n, offset) in entries {
                if offset >= decoded.len() {
                    return Err(invalid("deslocamento de objeto comprimido inválido"));
                }
                let mut lexer = Lexer {
                    b: &decoded,
                    at: offset,
                };
                let object = lexer.object(0, false)?;
                objects.entry(n).or_insert(object);
            }
        }
        let mut trailer_encrypted = false;
        let mut at = 0;
        while let Some(pos) = find(bytes, b"trailer", at) {
            at = pos + 7;
            let mut lexer = Lexer { b: bytes, at };
            if let Ok(Obj::Dict(d)) = lexer.object(0, false) {
                trailer_encrypted |= d.contains_key("Encrypt");
            }
        }
        if trailer_encrypted
            || objects
                .values()
                .any(|o| o.dict().is_some_and(|d| d.contains_key("Encrypt")))
        {
            return Err(PdfError::Unsupported("PDF criptografado".into()));
        }
        Ok(Self { objects })
    }

    fn resolve<'b>(&'b self, obj: &'b Obj) -> &'b Obj {
        let mut current = obj;
        for _ in 0..16 {
            match current {
                Obj::Ref(n, _) => match self.objects.get(n) {
                    Some(next) => current = next,
                    None => return &Obj::Null,
                },
                _ => return current,
            }
        }
        &Obj::Null
    }

    fn get<'b>(&'b self, dict: &'b BTreeMap<String, Obj>, key: &str) -> &'b Obj {
        dict.get(key).map_or(&Obj::Null, |o| self.resolve(o))
    }

    /// Página `number` (a partir de 1) em ordem de documento e o total de páginas.
    fn page(&self, number: u32) -> Result<(PageWithAncestors, u32), PdfError> {
        let catalog = self
            .objects
            .values()
            .find_map(|o| match o {
                Obj::Dict(d) if d.get("Type").and_then(Obj::name) == Some("Catalog") => Some(d),
                _ => None,
            })
            .ok_or_else(|| invalid("catálogo ausente"))?;
        let root = self
            .get(catalog, "Pages")
            .dict()
            .ok_or_else(|| invalid("árvore de páginas ausente"))?;
        let mut found = None;
        let mut count = 0u32;
        let mut visited = 0usize;
        // Pilha de (nó, ancestrais); filhos empilhados ao contrário preservam a ordem.
        let mut stack: Vec<PendingPageNode<'_>> = vec![(root, Vec::new())];
        while let Some((node, ancestors)) = stack.pop() {
            visited += 1;
            if visited > MAX_PAGE_NODES {
                return Err(PdfError::ResourceLimit("100 000 nós na árvore de páginas"));
            }
            if node.get("Type").and_then(Obj::name) == Some("Page") {
                count += 1;
                if count == number {
                    found = Some((node.clone(), ancestors));
                }
                continue;
            }
            if ancestors.len() >= MAX_PAGE_TREE_DEPTH {
                return Err(PdfError::ResourceLimit("32 níveis na árvore de páginas"));
            }
            let kids = match self.get(node, "Kids") {
                Obj::Array(kids) if !kids.is_empty() => kids,
                _ => return Err(invalid("nó de páginas sem filhos")),
            };
            let mut chain = ancestors.clone();
            chain.push(node.clone());
            for kid in kids.iter().rev() {
                let kid = self
                    .resolve(kid)
                    .dict()
                    .ok_or_else(|| invalid("página inválida"))?;
                stack.push((kid, chain.clone()));
            }
        }
        match found {
            Some(page) => Ok((page, count)),
            None => Err(invalid(format!(
                "a página {number} não existe; o documento tem {count}"
            ))),
        }
    }
}

fn find(haystack: &[u8], needle: &[u8], from: usize) -> Option<usize> {
    haystack
        .get(from..)?
        .windows(needle.len())
        .position(|w| w == needle)
        .map(|p| p + from)
}

fn starts_after_space(rest: &[u8], word: &[u8]) -> bool {
    let trimmed = rest
        .iter()
        .position(|c| !c.is_ascii_whitespace())
        .map_or(&[][..], |p| &rest[p..]);
    trimmed.starts_with(word)
}

/// Confere o padrão "n g obj" imediatamente antes da posição.
fn object_header(bytes: &[u8], pos: usize) -> Option<u32> {
    let mut j = pos;
    let digits = |j: &mut usize| {
        let end = *j;
        while *j > 0 && bytes[*j - 1].is_ascii_digit() {
            *j -= 1;
        }
        (*j < end).then_some((*j, end))
    };
    let (_, _) = digits(&mut j)?;
    if j == 0 || !bytes[j - 1].is_ascii_whitespace() {
        return None;
    }
    while j > 0 && bytes[j - 1].is_ascii_whitespace() {
        j -= 1;
    }
    let (s, e) = digits(&mut j)?;
    if j > 0 && !bytes[j - 1].is_ascii_whitespace() {
        return None;
    }
    std::str::from_utf8(&bytes[s..e]).ok()?.parse().ok()
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum PdfKind {
    Vector,
    Raster,
}

#[derive(Clone, Debug, PartialEq)]
pub struct PdfSegment {
    pub layer: String,
    pub a: [f64; 2],
    pub b: [f64; 2],
}

#[derive(Clone, Debug, PartialEq)]
pub struct PdfImage {
    pub width_px: u32,
    pub height_px: u32,
    /// Tons de cinza de 8 bits, linha a linha a partir do topo, se decodificável.
    pub luma: Option<Vec<u8>>,
    /// Transformação da imagem (quadrado unitário) para o espaço da página.
    pub matrix: [f64; 6],
    pub filter: String,
}

#[derive(Clone, Debug, PartialEq)]
pub struct PdfReading {
    pub kind: PdfKind,
    /// Página lida (a partir de 1) e total de páginas do documento.
    pub page: u32,
    pub page_count: u32,
    /// Giro de exibição aplicado às coordenadas (0, 90, 180 ou 270 graus).
    pub rotation_degrees: u16,
    pub page_width_pt: f64,
    pub page_height_pt: f64,
    pub user_unit: f64,
    pub segments: Vec<PdfSegment>,
    pub images: Vec<PdfImage>,
    pub layers: BTreeSet<String>,
    pub omissions: BTreeMap<String, usize>,
}

type Matrix = [f64; 6];
const IDENTITY: Matrix = [1., 0., 0., 1., 0., 0.];

fn concat(m: &Matrix, n: &Matrix) -> Matrix {
    // m aplicado primeiro, depois n (convenção PDF: [a b c d e f]).
    [
        m[0] * n[0] + m[1] * n[2],
        m[0] * n[1] + m[1] * n[3],
        m[2] * n[0] + m[3] * n[2],
        m[2] * n[1] + m[3] * n[3],
        m[4] * n[0] + m[5] * n[2] + n[4],
        m[4] * n[1] + m[5] * n[3] + n[5],
    ]
}

fn transform(m: &Matrix, p: [f64; 2]) -> [f64; 2] {
    [
        m[0] * p[0] + m[2] * p[1] + m[4],
        m[1] * p[0] + m[3] * p[1] + m[5],
    ]
}

fn omit(omissions: &mut BTreeMap<String, usize>, key: &str) {
    *omissions.entry(key.into()).or_default() += 1;
}

fn image_luma(dict: &BTreeMap<String, Obj>, data: &[u8], doc: &Document) -> Option<Vec<u8>> {
    let width = dict.get("Width")?.number()? as usize;
    let height = dict.get("Height")?.number()? as usize;
    if dict.get("BitsPerComponent").and_then(Obj::number) != Some(8.0) {
        return None;
    }
    let channels = match doc.resolve(dict.get("ColorSpace")?).name()? {
        "DeviceGray" => 1,
        "DeviceRGB" => 3,
        _ => return None,
    };
    let filters: Vec<&str> = match dict.get("Filter") {
        Some(Obj::Name(n)) => vec![n.as_str()],
        Some(Obj::Array(items)) => items.iter().filter_map(Obj::name).collect(),
        _ => vec![],
    };
    if filters.last() == Some(&"DCTDecode") {
        // Filtros anteriores ao JPEG (Flate) são aplicados antes da decodificação.
        let mut before = dict.clone();
        match &filters[..filters.len() - 1] {
            [] => {
                before.remove("Filter");
            }
            [single] => {
                before.insert("Filter".into(), Obj::Name((*single).to_owned()));
            }
            _ => return None,
        }
        before.remove("DecodeParms");
        let jpeg = decode(&before, data).ok()?;
        let raster = crate::raster_reference::decode_jpeg(&jpeg).ok()?;
        if raster.width as usize != width || raster.height as usize != height {
            return None;
        }
        return Some(raster.luma);
    }
    let raw = decode(dict, data).ok()?;
    if raw.len() != width.checked_mul(height)?.checked_mul(channels)? {
        return None;
    }
    Some(if channels == 1 {
        raw
    } else {
        raw.chunks(3)
            .map(|p| {
                ((u32::from(p[0]) * 299 + u32::from(p[1]) * 587 + u32::from(p[2]) * 114) / 1000)
                    as u8
            })
            .collect()
    })
}

/// Lê a primeira página: segmentos traçados (vetorial) ou imagens (raster).
pub fn read_pdf(bytes: &[u8]) -> Result<PdfReading, PdfError> {
    read_pdf_page(bytes, 1)
}

/// Lê a página indicada (a partir de 1), na orientação de exibição.
pub fn read_pdf_page(bytes: &[u8], number: u32) -> Result<PdfReading, PdfError> {
    if !(1..=MAX_PDF_PAGE).contains(&number) {
        return Err(invalid(format!(
            "página {number} fora do intervalo de 1 a {MAX_PDF_PAGE}"
        )));
    }
    let doc = Document::parse(bytes)?;
    let ((page, ancestors), page_count) = doc.page(number)?;
    let inherited = |key: &str| -> &Obj {
        if page.contains_key(key) {
            return doc.get(&page, key);
        }
        ancestors
            .iter()
            .rev()
            .find(|a| a.contains_key(key))
            .map_or(&Obj::Null, |a| doc.get(a, key))
    };
    let media: Vec<f64> = match inherited("MediaBox") {
        Obj::Array(items) => items
            .iter()
            .filter_map(|i| doc.resolve(i).number())
            .collect(),
        _ => vec![],
    };
    if media.len() != 4 {
        return Err(invalid("MediaBox ausente"));
    }
    let rotate = inherited("Rotate").number().unwrap_or(0.0);
    if !(rotate.is_finite() && rotate.fract() == 0.0 && rotate.rem_euclid(90.0) == 0.0) {
        return Err(invalid("/Rotate deve ser múltiplo de 90"));
    }
    let rotation_degrees = rotate.rem_euclid(360.0) as u16;
    let (x0, y0) = (media[0].min(media[2]), media[1].min(media[3]));
    let (box_w, box_h) = ((media[2] - media[0]).abs(), (media[3] - media[1]).abs());
    // Matriz da página para a exibição: gira no sentido horário e mantém a caixa no
    // primeiro quadrante. Sem giro, as coordenadas da página ficam inalteradas.
    let display: Matrix = match rotation_degrees {
        0 => IDENTITY,
        90 => [0., -1., 1., 0., -y0, box_w + x0],
        180 => [-1., 0., 0., -1., box_w + x0, box_h + y0],
        _ => [0., 1., -1., 0., box_h + y0, -x0],
    };
    let user_unit = page
        .get("UserUnit")
        .and_then(|u| doc.resolve(u).number())
        .unwrap_or(1.0);
    if !(user_unit.is_finite() && user_unit > 0.0) {
        return Err(invalid("UserUnit inválido"));
    }
    let resources = inherited("Resources").dict().cloned().unwrap_or_default();
    let xobjects = doc
        .get(&resources, "XObject")
        .dict()
        .cloned()
        .unwrap_or_default();
    let properties = doc
        .get(&resources, "Properties")
        .dict()
        .cloned()
        .unwrap_or_default();
    let mut content = Vec::new();
    let parts: Vec<&Obj> = match page.get("Contents").map(|c| doc.resolve(c)) {
        Some(Obj::Array(items)) => items.iter().map(|i| doc.resolve(i)).collect(),
        Some(other) => vec![other],
        None => vec![],
    };
    for part in parts {
        let Obj::Stream(dict, data) = part else {
            return Err(invalid("conteúdo da página não é fluxo"));
        };
        content.extend(decode(dict, data)?);
        content.push(b'\n');
        if content.len() as u64 > MAX_DECODED_BYTES {
            return Err(PdfError::ResourceLimit("64 MiB de conteúdo"));
        }
    }

    let mut omissions = BTreeMap::new();
    let mut segments = Vec::new();
    let mut images = Vec::new();
    let mut layers = BTreeSet::new();
    let mut ctm = display;
    let mut stack: Vec<Matrix> = Vec::new();
    let mut marked: Vec<Option<String>> = Vec::new();
    let mut path: Vec<([f64; 2], [f64; 2])> = Vec::new();
    let mut current: Option<[f64; 2]> = None;
    let mut subpath_start: Option<[f64; 2]> = None;
    let mut operands: Vec<Obj> = Vec::new();
    let mut lexer = Lexer { b: &content, at: 0 };
    let mut operations = 0usize;
    loop {
        lexer.skip();
        if lexer.at >= content.len() {
            break;
        }
        let c = content[lexer.at];
        let is_operator = c.is_ascii_alphabetic() || c == b'\'' || c == b'"' || c == b'*';
        if !is_operator {
            operands.push(lexer.object(0, true)?);
            if operands.len() > 64 {
                return Err(invalid("operandos demais antes de um operador"));
            }
            continue;
        }
        let op = String::from_utf8_lossy(lexer.word()).into_owned();
        let op = if op.is_empty() {
            lexer.at += 1;
            (c as char).to_string()
        } else {
            op
        };
        operations += 1;
        if operations > MAX_OPERATIONS {
            return Err(PdfError::ResourceLimit("2 000 000 operações de conteúdo"));
        }
        let nums: Vec<f64> = operands.iter().filter_map(Obj::number).collect();
        let layer = marked
            .iter()
            .rev()
            .find_map(|m| m.clone())
            .unwrap_or_else(|| "PDF".into());
        match op.as_str() {
            "q" => {
                stack.push(ctm);
                if stack.len() > MAX_STATE_DEPTH {
                    return Err(PdfError::ResourceLimit("64 estados gráficos aninhados"));
                }
            }
            "Q" => {
                ctm = stack
                    .pop()
                    .ok_or_else(|| invalid("Q sem q correspondente"))?
            }
            "cm" if nums.len() == 6 => {
                let m: Matrix = std::array::from_fn(|i| nums[i]);
                if m.iter().any(|x| !x.is_finite()) {
                    return Err(invalid("matriz não finita"));
                }
                ctm = concat(&m, &ctm);
            }
            "m" if nums.len() == 2 => {
                let p = transform(&ctm, [nums[0], nums[1]]);
                current = Some(p);
                subpath_start = Some(p);
            }
            "l" if nums.len() == 2 => {
                let p = transform(&ctm, [nums[0], nums[1]]);
                if let Some(a) = current {
                    path.push((a, p));
                }
                current = Some(p);
            }
            "c" | "v" | "y" => {
                omit(&mut omissions, "curva_bezier");
                if let Some(last) = nums.rchunks(2).next().filter(|x| x.len() == 2) {
                    current = Some(transform(&ctm, [last[0], last[1]]));
                }
            }
            "h" => {
                if let (Some(a), Some(b)) = (current, subpath_start)
                    && a != b
                {
                    path.push((a, b));
                }
                current = subpath_start;
            }
            "re" if nums.len() == 4 => {
                let (x, y, w, h) = (nums[0], nums[1], nums[2], nums[3]);
                let corners =
                    [[x, y], [x + w, y], [x + w, y + h], [x, y + h]].map(|p| transform(&ctm, p));
                for i in 0..4 {
                    path.push((corners[i], corners[(i + 1) % 4]));
                }
                current = Some(corners[0]);
                subpath_start = Some(corners[0]);
            }
            "S" | "s" | "B" | "B*" | "b" | "b*" => {
                if (op == "s" || op == "b" || op == "b*")
                    && let (Some(a), Some(b)) = (current, subpath_start)
                    && a != b
                {
                    path.push((a, b));
                }
                for (a, b) in path.drain(..) {
                    let length = (b[0] - a[0]).hypot(b[1] - a[1]);
                    if length <= 1e-9 {
                        omit(&mut omissions, "segmento_degenerado");
                        continue;
                    }
                    if segments.len() >= MAX_SEGMENTS {
                        return Err(PdfError::ResourceLimit("20 000 segmentos"));
                    }
                    layers.insert(layer.clone());
                    segments.push(PdfSegment {
                        layer: layer.clone(),
                        a: a.map(|v| v * user_unit),
                        b: b.map(|v| v * user_unit),
                    });
                }
                current = None;
            }
            "f" | "F" | "f*" => {
                if !path.is_empty() {
                    omit(&mut omissions, "preenchimento_sem_traco");
                }
                path.clear();
                current = None;
            }
            "n" => {
                path.clear();
                current = None;
            }
            "W" | "W*" => {}
            "Tj" | "TJ" | "'" | "\"" => omit(&mut omissions, "texto"),
            "sh" => omit(&mut omissions, "degrade"),
            "BI" => {
                omit(&mut omissions, "imagem_em_linha");
                let end = find(&content, b"EI", lexer.at)
                    .ok_or_else(|| invalid("imagem em linha sem EI"))?;
                lexer.at = end + 2;
            }
            "BDC" | "BMC" => {
                let mut name = None;
                if op == "BDC" && matches!(operands.first(), Some(Obj::Name(tag)) if tag == "OC") {
                    let group = match operands.get(1) {
                        Some(Obj::Name(key)) => properties.get(key).map(|o| doc.resolve(o)),
                        Some(dict @ Obj::Dict(_)) => Some(dict),
                        _ => None,
                    };
                    name = group
                        .and_then(Obj::dict)
                        .and_then(|d| match doc.get(d, "Name") {
                            Obj::Str(s) => Some(String::from_utf8_lossy(s).into_owned()),
                            _ => None,
                        });
                }
                marked.push(name);
                if marked.len() > MAX_STATE_DEPTH {
                    return Err(PdfError::ResourceLimit("64 conteúdos marcados aninhados"));
                }
            }
            "EMC" => {
                marked.pop();
            }
            "Do" => {
                let key = operands.first().and_then(Obj::name).unwrap_or_default();
                match xobjects.get(key).map(|o| doc.resolve(o)) {
                    Some(Obj::Stream(dict, data))
                        if dict.get("Subtype").and_then(Obj::name) == Some("Image") =>
                    {
                        let width = dict.get("Width").and_then(Obj::number).unwrap_or(0.0);
                        let height = dict.get("Height").and_then(Obj::number).unwrap_or(0.0);
                        if !(width >= 1.0 && height >= 1.0 && width * height <= 64e6) {
                            return Err(invalid("dimensões de imagem inválidas"));
                        }
                        let filter = match dict.get("Filter") {
                            Some(Obj::Name(n)) => n.clone(),
                            Some(Obj::Array(a)) => {
                                a.iter().filter_map(Obj::name).collect::<Vec<_>>().join("+")
                            }
                            _ => "nenhum".into(),
                        };
                        images.push(PdfImage {
                            width_px: width as u32,
                            height_px: height as u32,
                            luma: image_luma(dict, data, &doc),
                            matrix: ctm.map(|v| v * user_unit),
                            filter,
                        });
                    }
                    Some(Obj::Stream(dict, _))
                        if dict.get("Subtype").and_then(Obj::name) == Some("Form") =>
                    {
                        omit(&mut omissions, "formulario_xobject");
                    }
                    _ => omit(&mut omissions, "xobject_desconhecido"),
                }
            }
            _ => {}
        }
        operands.clear();
    }
    if !path.is_empty() {
        omit(&mut omissions, "caminho_sem_pintura");
    }
    let kind = if segments.is_empty() && !images.is_empty() {
        PdfKind::Raster
    } else if !segments.is_empty() {
        PdfKind::Vector
    } else {
        return Err(invalid(format!(
            "a página {number} não contém traços nem imagens interpretáveis"
        )));
    };
    let (shown_w, shown_h) = if rotation_degrees.is_multiple_of(180) {
        (box_w, box_h)
    } else {
        (box_h, box_w)
    };
    Ok(PdfReading {
        kind,
        page: number,
        page_count,
        rotation_degrees,
        page_width_pt: shown_w * user_unit,
        page_height_pt: shown_h * user_unit,
        user_unit,
        segments,
        images,
        layers,
        omissions,
    })
}
