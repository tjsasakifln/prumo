//! PRU-018: leitura direta de arquivos IFC2x3, IFC4 e IFC4.3 (ISO 10303-21).
//!
//! O leitor extrai somente o que o arquivo declara: esquema, gerador, unidade
//! de comprimento, georreferência, pavimentos, materiais, propriedades e o eixo
//! de pilares, vigas e barras obtido do posicionamento e da representação.
//! Nada é promovido a modelo analítico. Elementos não interpretados permanecem
//! no inventário com GUID, tipo e motivo. A sintaxe STEP é validada por inteiro,
//! com limites de tamanho, profundidade e quantidade de entidades.
use crate::precalculation::{IfcCandidate, IfcSchema};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

pub const MAX_IFC_BYTES: usize = 8 * 1024 * 1024;
pub const MAX_IFC_ENTITIES: usize = 400_000;
const MAX_DEPTH: usize = 32;
const MAX_STRING_CHARS: usize = 32 * 1024;
const MAX_PLACEMENT_CHAIN: usize = 64;
const MAX_CANDIDATES: usize = 2_000;
const MAX_INVENTORY: usize = 16_000;
const MAX_PROPERTIES_PER_ELEMENT: usize = 32;

#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum IfcReadError {
    #[error("O arquivo IFC excede o limite de {0}.")]
    ResourceLimit(&'static str),
    #[error("Sintaxe STEP inválida na posição {offset}: {reason}.")]
    Syntax { offset: usize, reason: &'static str },
    #[error("Esquema IFC não suportado: {0}. Use IFC2X3, IFC4 ou IFC4X3.")]
    UnsupportedSchema(String),
    #[error("Entidade #{0} repetida.")]
    DuplicateEntity(u64),
    #[error("Referência #{reference} citada por #{owner} não existe.")]
    DanglingReference { owner: u64, reference: u64 },
    #[error("Entidade #{id} ({entity}) inválida: {reason}.")]
    InvalidEntity {
        id: u64,
        entity: String,
        reason: String,
    },
    #[error("Unidade de comprimento ausente ou não suportada: {0}.")]
    Unit(String),
}

fn syntax(offset: usize, reason: &'static str) -> IfcReadError {
    IfcReadError::Syntax { offset, reason }
}

// ---------------------------------------------------------------------------
// Sintaxe ISO 10303-21
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq)]
pub enum Value {
    Integer(i64),
    Real(f64),
    Text(String),
    Enumeration(String),
    Binary(String),
    Reference(u64),
    Omitted,
    Derived,
    List(Vec<Value>),
    Typed(String, Vec<Value>),
}

#[derive(Clone, Debug, PartialEq)]
pub struct Entity {
    /// Nome em maiúsculas. Instâncias complexas recebem os nomes unidos por "+".
    pub name: String,
    pub params: Vec<Value>,
    pub complex: bool,
}

pub struct StepFile {
    pub header: Vec<(String, Vec<Value>)>,
    pub entities: BTreeMap<u64, Entity>,
}

struct Parser<'a> {
    bytes: &'a [u8],
    at: usize,
}

impl<'a> Parser<'a> {
    fn skip(&mut self) -> Result<(), IfcReadError> {
        loop {
            while self.at < self.bytes.len() && self.bytes[self.at].is_ascii_whitespace() {
                self.at += 1;
            }
            if self.bytes[self.at..].starts_with(b"/*") {
                let start = self.at;
                let end = self.bytes[self.at + 2..]
                    .windows(2)
                    .position(|w| w == b"*/")
                    .ok_or_else(|| syntax(start, "comentário sem fim"))?;
                self.at += end + 4;
            } else {
                return Ok(());
            }
        }
    }

    fn peek(&mut self) -> Result<Option<u8>, IfcReadError> {
        self.skip()?;
        Ok(self.bytes.get(self.at).copied())
    }

    fn expect(&mut self, byte: u8, reason: &'static str) -> Result<(), IfcReadError> {
        if self.peek()? == Some(byte) {
            self.at += 1;
            Ok(())
        } else {
            Err(syntax(self.at, reason))
        }
    }

    fn keyword(&mut self) -> Result<String, IfcReadError> {
        self.skip()?;
        let start = self.at;
        while self.at < self.bytes.len()
            && (self.bytes[self.at].is_ascii_alphanumeric()
                || matches!(self.bytes[self.at], b'_' | b'-'))
        {
            self.at += 1;
        }
        if start == self.at || !self.bytes[start].is_ascii_alphabetic() {
            return Err(syntax(start, "palavra-chave esperada"));
        }
        if self.at - start > 128 {
            return Err(IfcReadError::ResourceLimit(
                "128 caracteres por palavra-chave",
            ));
        }
        Ok(String::from_utf8_lossy(&self.bytes[start..self.at]).to_ascii_uppercase())
    }

    fn literal(&mut self, text: &[u8]) -> Result<bool, IfcReadError> {
        self.skip()?;
        if self.bytes[self.at..].starts_with(text) {
            self.at += text.len();
            Ok(true)
        } else {
            Ok(false)
        }
    }

    fn number(&mut self) -> Result<Value, IfcReadError> {
        let start = self.at;
        if matches!(self.bytes.get(self.at), Some(b'+' | b'-')) {
            self.at += 1;
        }
        let digits = |p: &mut Self| {
            let s = p.at;
            while p.at < p.bytes.len() && p.bytes[p.at].is_ascii_digit() {
                p.at += 1;
            }
            p.at - s
        };
        if digits(self) == 0 {
            return Err(syntax(start, "número inválido"));
        }
        let mut real = false;
        if self.bytes.get(self.at) == Some(&b'.') {
            real = true;
            self.at += 1;
            digits(self);
        }
        if matches!(self.bytes.get(self.at), Some(b'E' | b'e')) {
            real = true;
            self.at += 1;
            if matches!(self.bytes.get(self.at), Some(b'+' | b'-')) {
                self.at += 1;
            }
            if digits(self) == 0 {
                return Err(syntax(start, "expoente inválido"));
            }
        }
        let text = std::str::from_utf8(&self.bytes[start..self.at])
            .map_err(|_| syntax(start, "número inválido"))?;
        if real {
            let value: f64 = text.parse().map_err(|_| syntax(start, "real inválido"))?;
            if !value.is_finite() {
                return Err(syntax(start, "real não finito"));
            }
            Ok(Value::Real(value))
        } else {
            text.parse()
                .map(Value::Integer)
                .map_err(|_| syntax(start, "inteiro fora do limite"))
        }
    }

    /// Texto STEP: apóstrofo duplicado e diretivas \S\, \X\, \X2\ e \X4\.
    fn text(&mut self) -> Result<String, IfcReadError> {
        let start = self.at;
        self.at += 1;
        let mut out = String::new();
        loop {
            let Some(&byte) = self.bytes.get(self.at) else {
                return Err(syntax(start, "texto sem fim"));
            };
            if out.chars().count() > MAX_STRING_CHARS {
                return Err(IfcReadError::ResourceLimit("32 768 caracteres por texto"));
            }
            match byte {
                b'\'' if self.bytes.get(self.at + 1) == Some(&b'\'') => {
                    out.push('\'');
                    self.at += 2;
                }
                b'\'' => {
                    self.at += 1;
                    return Ok(out);
                }
                b'\\' => self.escape(&mut out, start)?,
                b'\n' | b'\r' => self.at += 1,
                _ => {
                    // Aceita UTF-8 cru emitido por alguns geradores; o arquivo já é &str.
                    let rest = std::str::from_utf8(&self.bytes[self.at..])
                        .map_err(|_| syntax(self.at, "UTF-8 inválido"))?;
                    let ch = rest.chars().next().expect("byte presente");
                    out.push(ch);
                    self.at += ch.len_utf8();
                }
            }
        }
    }

    fn hex(&self, from: usize, len: usize) -> Result<u32, IfcReadError> {
        let slice = self
            .bytes
            .get(from..from + len)
            .ok_or_else(|| syntax(from, "escape hexadecimal truncado"))?;
        let text = std::str::from_utf8(slice).map_err(|_| syntax(from, "escape inválido"))?;
        u32::from_str_radix(text, 16).map_err(|_| syntax(from, "escape hexadecimal inválido"))
    }

    fn escape(&mut self, out: &mut String, start: usize) -> Result<(), IfcReadError> {
        let rest = &self.bytes[self.at..];
        if rest.starts_with(b"\\\\") {
            out.push('\\');
            self.at += 2;
        } else if rest.starts_with(b"\\S\\") {
            let byte = *self
                .bytes
                .get(self.at + 3)
                .ok_or_else(|| syntax(start, "escape \\S\\ truncado"))?;
            out.push(char::from(byte.wrapping_add(128)));
            self.at += 4;
        } else if rest.starts_with(b"\\P") && rest.get(3) == Some(&b'\\') {
            // Troca de página de código: o alfabeto padrão ISO 8859-1 é mantido.
            self.at += 4;
        } else if rest.starts_with(b"\\X2\\") || rest.starts_with(b"\\X4\\") {
            let width = if rest[2] == b'2' { 4 } else { 8 };
            self.at += 4;
            let mut units = Vec::new();
            while !self.bytes[self.at..].starts_with(b"\\X0\\") {
                let code = self.hex(self.at, width)?;
                self.at += width;
                if width == 8 {
                    out.push(
                        char::from_u32(code).ok_or_else(|| syntax(start, "caractere inválido"))?,
                    );
                } else {
                    units.push(code as u16);
                }
            }
            if width == 4 {
                out.push_str(
                    &String::from_utf16(&units).map_err(|_| syntax(start, "UTF-16 inválido"))?,
                );
            }
            self.at += 4;
        } else if rest.starts_with(b"\\X\\") {
            let code = self.hex(self.at + 3, 2)?;
            out.push(char::from_u32(code).expect("byte ISO 8859-1"));
            self.at += 5;
        } else {
            return Err(syntax(self.at, "diretiva de escape desconhecida"));
        }
        Ok(())
    }

    fn value(&mut self, depth: usize) -> Result<Value, IfcReadError> {
        if depth > MAX_DEPTH {
            return Err(IfcReadError::ResourceLimit("32 níveis de aninhamento"));
        }
        let Some(byte) = self.peek()? else {
            return Err(syntax(self.at, "valor esperado"));
        };
        match byte {
            b'$' => {
                self.at += 1;
                Ok(Value::Omitted)
            }
            b'*' => {
                self.at += 1;
                Ok(Value::Derived)
            }
            b'#' => {
                self.at += 1;
                let start = self.at;
                while self.at < self.bytes.len() && self.bytes[self.at].is_ascii_digit() {
                    self.at += 1;
                }
                std::str::from_utf8(&self.bytes[start..self.at])
                    .ok()
                    .and_then(|t| t.parse().ok())
                    .filter(|id| *id > 0)
                    .map(Value::Reference)
                    .ok_or_else(|| syntax(start, "referência inválida"))
            }
            b'\'' => self.text().map(Value::Text),
            b'"' => {
                let start = self.at;
                self.at += 1;
                let end = self.bytes[self.at..]
                    .iter()
                    .position(|b| *b == b'"')
                    .ok_or_else(|| syntax(start, "binário sem fim"))?;
                let text = String::from_utf8_lossy(&self.bytes[self.at..self.at + end]).into();
                self.at += end + 1;
                Ok(Value::Binary(text))
            }
            b'.' => {
                let start = self.at;
                self.at += 1;
                let end = self.bytes[self.at..]
                    .iter()
                    .position(|b| *b == b'.')
                    .ok_or_else(|| syntax(start, "enumeração sem fim"))?;
                let text = std::str::from_utf8(&self.bytes[self.at..self.at + end])
                    .map_err(|_| syntax(start, "enumeração inválida"))?;
                if text.is_empty() || !text.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
                {
                    return Err(syntax(start, "enumeração inválida"));
                }
                self.at += end + 1;
                Ok(Value::Enumeration(text.to_ascii_uppercase()))
            }
            b'(' => Ok(Value::List(self.list(depth + 1)?)),
            b'+' | b'-' | b'0'..=b'9' => self.number(),
            b'A'..=b'Z' | b'a'..=b'z' => {
                let name = self.keyword()?;
                Ok(Value::Typed(name, self.list(depth + 1)?))
            }
            _ => Err(syntax(self.at, "valor inesperado")),
        }
    }

    fn list(&mut self, depth: usize) -> Result<Vec<Value>, IfcReadError> {
        self.expect(b'(', "abre parênteses esperado")?;
        let mut items = Vec::new();
        if self.peek()? == Some(b')') {
            self.at += 1;
            return Ok(items);
        }
        loop {
            items.push(self.value(depth)?);
            match self.peek()? {
                Some(b',') => self.at += 1,
                Some(b')') => {
                    self.at += 1;
                    return Ok(items);
                }
                _ => return Err(syntax(self.at, "vírgula ou fecha parênteses esperado")),
            }
        }
    }
}

pub fn parse_step(source: &str) -> Result<StepFile, IfcReadError> {
    if source.len() > MAX_IFC_BYTES {
        return Err(IfcReadError::ResourceLimit("8 MiB"));
    }
    let mut p = Parser {
        bytes: source.as_bytes(),
        at: 0,
    };
    if !p.literal(b"ISO-10303-21;")? {
        return Err(syntax(p.at, "cabeçalho ISO-10303-21 ausente"));
    }
    if !p.literal(b"HEADER;")? {
        return Err(syntax(p.at, "seção HEADER ausente"));
    }
    let mut header = Vec::new();
    while !p.literal(b"ENDSEC;")? {
        let name = p.keyword()?;
        let params = p.list(1)?;
        p.expect(b';', "ponto e vírgula esperado no cabeçalho")?;
        header.push((name, params));
        if header.len() > 64 {
            return Err(IfcReadError::ResourceLimit("64 registros de cabeçalho"));
        }
    }
    let mut entities = BTreeMap::new();
    let mut sections = 0;
    while p.literal(b"DATA")? {
        sections += 1;
        if p.peek()? == Some(b'(') {
            p.list(1)?;
        }
        p.expect(b';', "ponto e vírgula após DATA")?;
        while !p.literal(b"ENDSEC;")? {
            p.expect(b'#', "instância #n esperada")?;
            let start = p.at;
            while p.at < p.bytes.len() && p.bytes[p.at].is_ascii_digit() {
                p.at += 1;
            }
            let id: u64 = std::str::from_utf8(&p.bytes[start..p.at])
                .ok()
                .and_then(|t| t.parse().ok())
                .filter(|id| *id > 0)
                .ok_or_else(|| syntax(start, "identificador de instância inválido"))?;
            p.expect(b'=', "sinal de igual esperado")?;
            let entity = if p.peek()? == Some(b'(') {
                p.at += 1;
                let mut names = Vec::new();
                let mut params = Vec::new();
                while p.peek()? != Some(b')') {
                    names.push(p.keyword()?);
                    params.extend(p.list(1)?);
                }
                p.at += 1;
                Entity {
                    name: names.join("+"),
                    params,
                    complex: true,
                }
            } else {
                let name = p.keyword()?;
                Entity {
                    name,
                    params: p.list(1)?,
                    complex: false,
                }
            };
            p.expect(b';', "ponto e vírgula após a instância")?;
            if entities.insert(id, entity).is_some() {
                return Err(IfcReadError::DuplicateEntity(id));
            }
            if entities.len() > MAX_IFC_ENTITIES {
                return Err(IfcReadError::ResourceLimit("400 000 entidades"));
            }
        }
    }
    if sections == 0 {
        return Err(syntax(p.at, "seção DATA ausente"));
    }
    if !p.literal(b"END-ISO-10303-21;")? {
        return Err(syntax(p.at, "encerramento END-ISO-10303-21 ausente"));
    }
    p.skip()?;
    if p.at != p.bytes.len() {
        return Err(syntax(p.at, "conteúdo após o encerramento"));
    }
    for (owner, entity) in &entities {
        let mut stack: Vec<&Value> = entity.params.iter().collect();
        while let Some(value) = stack.pop() {
            match value {
                Value::Reference(reference) if !entities.contains_key(reference) => {
                    return Err(IfcReadError::DanglingReference {
                        owner: *owner,
                        reference: *reference,
                    });
                }
                Value::List(items) | Value::Typed(_, items) => stack.extend(items),
                _ => {}
            }
        }
    }
    Ok(StepFile { header, entities })
}

// ---------------------------------------------------------------------------
// Semântica IFC
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct IfcGenerator {
    pub file_name: String,
    pub originating_system: String,
    pub preprocessor_version: String,
    pub authoring_tool_hint: String,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct IfcLengthUnit {
    pub declared: String,
    #[serde(deserialize_with = "crate::numeric::scalar")]
    pub metres_per_unit: f64,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum IfcGeoreference {
    /// IfcMapConversion (IFC4 e IFC4.3), com valores em metros.
    MapConversion {
        crs_name: String,
        #[serde(deserialize_with = "crate::numeric::scalar")]
        eastings_m: f64,
        #[serde(deserialize_with = "crate::numeric::scalar")]
        northings_m: f64,
        #[serde(deserialize_with = "crate::numeric::scalar")]
        orthogonal_height_m: f64,
        #[serde(deserialize_with = "crate::numeric::scalar")]
        rotation_radians: f64,
        #[serde(deserialize_with = "crate::numeric::scalar")]
        scale: f64,
    },
    /// Latitude e longitude do IfcSite (IFC2x3 e posteriores), em graus decimais.
    SiteLocation {
        #[serde(deserialize_with = "crate::numeric::scalar")]
        latitude_degrees: f64,
        #[serde(deserialize_with = "crate::numeric::scalar")]
        longitude_degrees: f64,
        #[serde(deserialize_with = "crate::numeric::scalar")]
        elevation_m: f64,
    },
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct IfcStorey {
    pub guid: String,
    pub name: String,
    #[serde(default, deserialize_with = "optional_scalar")]
    pub elevation_m: Option<f64>,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum AxisSource {
    AxisRepresentation,
    ExtrudedSolid,
    ExtrudedArbitraryProfile,
    ClippedExtrusion,
    MappedExtrusion,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct IfcCandidateDetail {
    pub guid: String,
    pub storey: Option<String>,
    pub materials: Vec<String>,
    pub properties: BTreeMap<String, String>,
    pub axis_source: AxisSource,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct IfcUninterpreted {
    pub guid: String,
    pub entity_type: String,
    pub name: String,
    pub storey: Option<String>,
    pub reason: String,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct IfcMissing {
    pub guid: String,
    pub field: String,
    pub message: String,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct IfcReading {
    pub schema: IfcSchema,
    pub schema_identifier: String,
    pub generator: IfcGenerator,
    pub length_unit: IfcLengthUnit,
    pub georeference: Option<IfcGeoreference>,
    pub storeys: Vec<IfcStorey>,
    pub candidates: Vec<IfcCandidate>,
    pub details: Vec<IfcCandidateDetail>,
    pub uninterpreted: Vec<IfcUninterpreted>,
    pub missing: Vec<IfcMissing>,
    /// Quantidade de instâncias por tipo de entidade, para conferência de perdas.
    pub inventory: BTreeMap<String, usize>,
    pub entity_count: usize,
    /// Coordenadas no sistema local do projeto IFC; a georreferência não é aplicada.
    pub coordinates: String,
}

fn optional_scalar<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<f64>, D::Error> {
    #[derive(Deserialize)]
    #[serde(transparent)]
    struct N(#[serde(deserialize_with = "crate::numeric::scalar")] f64);
    Ok(Option::<N>::deserialize(d)?.map(|n| n.0))
}

type Matrix = [[f64; 4]; 4];
/// Início, fim e procedência do eixo lido.
type Axis = ([f64; 3], [f64; 3], AxisSource);
const IDENTITY: Matrix = [
    [1., 0., 0., 0.],
    [0., 1., 0., 0.],
    [0., 0., 1., 0.],
    [0., 0., 0., 1.],
];

fn multiply(a: &Matrix, b: &Matrix) -> Matrix {
    std::array::from_fn(|i| std::array::from_fn(|j| (0..4).map(|k| a[i][k] * b[k][j]).sum()))
}

fn apply_point(m: &Matrix, p: [f64; 3]) -> [f64; 3] {
    std::array::from_fn(|i| m[i][0] * p[0] + m[i][1] * p[1] + m[i][2] * p[2] + m[i][3])
}

fn norm(v: [f64; 3]) -> f64 {
    (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt()
}

fn cross(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

fn dot(a: [f64; 3], b: [f64; 3]) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

fn scaled(v: [f64; 3], s: f64) -> [f64; 3] {
    v.map(|x| x * s)
}

struct Model<'a> {
    e: &'a BTreeMap<u64, Entity>,
    unit: f64,
}

impl<'a> Model<'a> {
    fn bad(&self, id: u64, reason: impl Into<String>) -> IfcReadError {
        IfcReadError::InvalidEntity {
            id,
            entity: self.e.get(&id).map_or_else(String::new, |x| x.name.clone()),
            reason: reason.into(),
        }
    }

    fn get(&self, id: u64) -> &'a Entity {
        &self.e[&id]
    }

    fn param(&self, id: u64, index: usize) -> &'a Value {
        self.e[&id].params.get(index).unwrap_or(&Value::Omitted)
    }

    fn reference(&self, id: u64, index: usize) -> Option<u64> {
        match self.param(id, index) {
            Value::Reference(r) => Some(*r),
            _ => None,
        }
    }

    fn references(&self, id: u64, index: usize) -> Vec<u64> {
        match self.param(id, index) {
            Value::List(items) => items
                .iter()
                .filter_map(|v| match v {
                    Value::Reference(r) => Some(*r),
                    _ => None,
                })
                .collect(),
            Value::Reference(r) => vec![*r],
            _ => vec![],
        }
    }

    fn text(&self, id: u64, index: usize) -> Option<String> {
        match self.param(id, index) {
            Value::Text(t) => Some(t.clone()),
            Value::Typed(_, inner) => match inner.first() {
                Some(Value::Text(t)) => Some(t.clone()),
                _ => None,
            },
            _ => None,
        }
    }

    fn real(value: &Value) -> Option<f64> {
        match value {
            Value::Real(x) => Some(*x),
            Value::Integer(x) => Some(*x as f64),
            Value::Typed(_, inner) if inner.len() == 1 => Self::real(&inner[0]),
            _ => None,
        }
    }

    fn number(&self, id: u64, index: usize) -> Option<f64> {
        Self::real(self.param(id, index))
    }

    fn is(&self, id: u64, name: &str) -> bool {
        self.e.get(&id).is_some_and(|x| x.name == name)
    }

    fn triple(&self, id: u64, scale: f64) -> Result<[f64; 3], IfcReadError> {
        let entity = self.get(id);
        if entity.name != "IFCCARTESIANPOINT" && entity.name != "IFCDIRECTION" {
            return Err(self.bad(id, "ponto ou direção esperado"));
        }
        let Value::List(items) = self.param(id, 0) else {
            return Err(self.bad(id, "coordenadas ausentes"));
        };
        if !(2..=3).contains(&items.len()) {
            return Err(self.bad(id, "esperadas duas ou três coordenadas"));
        }
        let mut out = [0.0; 3];
        for (slot, item) in out.iter_mut().zip(items) {
            let value =
                Self::real(item).ok_or_else(|| self.bad(id, "coordenada não numérica"))? * scale;
            if !value.is_finite() || value.abs() > crate::MAX_COORDINATE_M {
                return Err(self.bad(id, "coordenada fora do limite"));
            }
            *slot = value;
        }
        Ok(out)
    }

    fn point(&self, id: u64) -> Result<[f64; 3], IfcReadError> {
        self.triple(id, self.unit)
    }

    fn direction(&self, id: u64) -> Result<[f64; 3], IfcReadError> {
        let v = self.triple(id, 1.0)?;
        let n = norm(v);
        if n <= 1e-12 {
            return Err(self.bad(id, "direção nula"));
        }
        Ok(scaled(v, 1.0 / n))
    }

    /// IfcAxis2Placement3D/2D com ortonormalização conforme a especificação IFC.
    fn axis_placement(&self, id: u64) -> Result<Matrix, IfcReadError> {
        let entity = self.get(id);
        let three = match entity.name.as_str() {
            "IFCAXIS2PLACEMENT3D" => true,
            "IFCAXIS2PLACEMENT2D" => false,
            _ => return Err(self.bad(id, "posicionamento não suportado")),
        };
        let origin = match self.reference(id, 0) {
            Some(p) => self.point(p)?,
            None => [0.0; 3],
        };
        let (z, x_hint) = if three {
            let z = match self.reference(id, 1) {
                Some(d) => self.direction(d)?,
                None => [0., 0., 1.],
            };
            // IfcFirstProjAxis: sem RefDirection, usa X global, ou Y se Z coincidir com X.
            let x = match self.reference(id, 2) {
                Some(d) => self.direction(d)?,
                None if (z[0] - 1.0).abs() <= 1e-12 => [0., 1., 0.],
                None => [1., 0., 0.],
            };
            (z, x)
        } else {
            let x = match self.reference(id, 1) {
                Some(d) => self.direction(d)?,
                None => [1., 0., 0.],
            };
            ([0., 0., 1.], x)
        };
        let projected = {
            let v = [
                x_hint[0] - dot(x_hint, z) * z[0],
                x_hint[1] - dot(x_hint, z) * z[1],
                x_hint[2] - dot(x_hint, z) * z[2],
            ];
            let n = norm(v);
            if n <= 1e-9 {
                return Err(self.bad(id, "eixos do posicionamento paralelos"));
            }
            scaled(v, 1.0 / n)
        };
        let y = cross(z, projected);
        Ok([
            [projected[0], y[0], z[0], origin[0]],
            [projected[1], y[1], z[1], origin[1]],
            [projected[2], y[2], z[2], origin[2]],
            [0., 0., 0., 1.],
        ])
    }

    /// Cadeia de IfcLocalPlacement até o sistema do projeto, com limite contra ciclos.
    fn object_placement(&self, id: u64) -> Result<Matrix, IfcReadError> {
        let mut chain = Vec::new();
        let mut current = Some(id);
        let mut seen = BTreeSet::new();
        while let Some(placement) = current {
            if !seen.insert(placement) || chain.len() >= MAX_PLACEMENT_CHAIN {
                return Err(self.bad(id, "cadeia de posicionamentos cíclica ou longa demais"));
            }
            if !self.is(placement, "IFCLOCALPLACEMENT") {
                return Err(self.bad(placement, "somente IfcLocalPlacement é interpretado"));
            }
            let relative = self
                .reference(placement, 1)
                .ok_or_else(|| self.bad(placement, "posicionamento relativo ausente"))?;
            chain.push(self.axis_placement(relative)?);
            current = self.reference(placement, 0);
        }
        Ok(chain
            .iter()
            .rev()
            .fold(IDENTITY, |acc, local| multiply(&acc, local)))
    }

    fn operator(&self, id: u64) -> Result<Matrix, IfcReadError> {
        let entity = self.get(id);
        if entity.name.contains("NONUNIFORM") {
            return Err(self.bad(id, "escala não uniforme não é interpretada"));
        }
        if !entity
            .name
            .starts_with("IFCCARTESIANTRANSFORMATIONOPERATOR3D")
        {
            return Err(self.bad(id, "operador de transformação não suportado"));
        }
        let axis1 = self
            .reference(id, 0)
            .map(|d| self.direction(d))
            .transpose()?;
        let axis2 = self
            .reference(id, 1)
            .map(|d| self.direction(d))
            .transpose()?;
        let origin = self
            .reference(id, 2)
            .map(|p| self.point(p))
            .transpose()?
            .ok_or_else(|| self.bad(id, "origem ausente"))?;
        let scale = self.number(id, 3).unwrap_or(1.0);
        if !(scale.is_finite() && scale > 0.0) {
            return Err(self.bad(id, "escala inválida"));
        }
        let axis3 = self
            .reference(id, 4)
            .map(|d| self.direction(d))
            .transpose()?;
        let z = axis3.unwrap_or([0., 0., 1.]);
        let x = axis1.unwrap_or([1., 0., 0.]);
        let x = {
            let v = [
                x[0] - dot(x, z) * z[0],
                x[1] - dot(x, z) * z[1],
                x[2] - dot(x, z) * z[2],
            ];
            scaled(v, 1.0 / norm(v).max(1e-12))
        };
        let y = axis2.unwrap_or_else(|| cross(z, x));
        Ok([
            [x[0] * scale, y[0] * scale, z[0] * scale, origin[0]],
            [x[1] * scale, y[1] * scale, z[1] * scale, origin[1]],
            [x[2] * scale, y[2] * scale, z[2] * scale, origin[2]],
            [0., 0., 0., 1.],
        ])
    }

    /// Centro do perfil no plano local da extrusão.
    fn profile_center(&self, id: u64) -> Result<([f64; 3], bool), IfcReadError> {
        let entity = self.get(id);
        if entity.name == "IFCARBITRARYCLOSEDPROFILEDEF" {
            let curve = self
                .reference(id, 2)
                .ok_or_else(|| self.bad(id, "contorno ausente"))?;
            if !self.is(curve, "IFCPOLYLINE") {
                return Err(self.bad(curve, "contorno de perfil não poligonal"));
            }
            let points = self.references(curve, 0);
            let mut sum = [0.0; 3];
            let mut count = 0.0;
            for (index, p) in points.iter().enumerate() {
                if index + 1 == points.len() && index > 0 && points[0] == *p {
                    break;
                }
                let q = self.point(*p)?;
                sum = [sum[0] + q[0], sum[1] + q[1], 0.0];
                count += 1.0;
            }
            if count < 3.0 {
                return Err(self.bad(curve, "contorno de perfil degenerado"));
            }
            return Ok((scaled(sum, 1.0 / count), true));
        }
        if entity.name.ends_with("PROFILEDEF") {
            // Perfis paramétricos: posição opcional no índice 2, centro na origem.
            return Ok(match self.reference(id, 2) {
                Some(position) => {
                    let m = self.axis_placement(position)?;
                    ([m[0][3], m[1][3], 0.0], false)
                }
                None => ([0.0; 3], false),
            });
        }
        Err(self.bad(id, "perfil não suportado"))
    }

    /// Eixo a partir de um item de representação, no sistema do objeto.
    fn item_axis(&self, item: u64, depth: usize) -> Result<Option<Axis>, IfcReadError> {
        if depth > 8 {
            return Err(self.bad(item, "aninhamento de representação excessivo"));
        }
        let name = self.get(item).name.as_str();
        match name {
            "IFCPOLYLINE" => {
                let points = self.references(item, 0);
                if points.len() < 2 {
                    return Err(self.bad(item, "eixo com menos de dois pontos"));
                }
                Ok(Some((
                    self.point(points[0])?,
                    self.point(*points.last().expect("dois pontos"))?,
                    AxisSource::AxisRepresentation,
                )))
            }
            "IFCINDEXEDPOLYCURVE" => {
                let list = self
                    .reference(item, 0)
                    .ok_or_else(|| self.bad(item, "lista de pontos ausente"))?;
                let Value::List(rows) = self.param(list, 0) else {
                    return Err(self.bad(list, "lista de coordenadas ausente"));
                };
                let row = |value: &Value| -> Result<[f64; 3], IfcReadError> {
                    let Value::List(c) = value else {
                        return Err(self.bad(list, "coordenada inválida"));
                    };
                    let mut out = [0.0; 3];
                    for (slot, v) in out.iter_mut().zip(c) {
                        *slot =
                            Self::real(v).ok_or_else(|| self.bad(list, "coordenada"))? * self.unit;
                    }
                    Ok(out)
                };
                if rows.len() < 2 {
                    return Err(self.bad(list, "eixo com menos de dois pontos"));
                }
                Ok(Some((
                    row(&rows[0])?,
                    row(rows.last().expect("dois pontos"))?,
                    AxisSource::AxisRepresentation,
                )))
            }
            "IFCEXTRUDEDAREASOLID" => {
                let profile = self
                    .reference(item, 0)
                    .ok_or_else(|| self.bad(item, "perfil ausente"))?;
                let position = match self.reference(item, 1) {
                    Some(p) => self.axis_placement(p)?,
                    None => IDENTITY,
                };
                let direction = self
                    .reference(item, 2)
                    .ok_or_else(|| self.bad(item, "direção de extrusão ausente"))?;
                let direction = self.direction(direction)?;
                let depth_m = self
                    .number(item, 3)
                    .ok_or_else(|| self.bad(item, "profundidade ausente"))?
                    * self.unit;
                if !(depth_m.is_finite() && depth_m > 0.0) {
                    return Err(self.bad(item, "profundidade não positiva"));
                }
                let (center, arbitrary) = self.profile_center(profile)?;
                let start = apply_point(&position, center);
                let end = apply_point(
                    &position,
                    [
                        center[0] + direction[0] * depth_m,
                        center[1] + direction[1] * depth_m,
                        center[2] + direction[2] * depth_m,
                    ],
                );
                Ok(Some((
                    start,
                    end,
                    if arbitrary {
                        AxisSource::ExtrudedArbitraryProfile
                    } else {
                        AxisSource::ExtrudedSolid
                    },
                )))
            }
            "IFCBOOLEANCLIPPINGRESULT" | "IFCBOOLEANRESULT" => {
                let first = self
                    .reference(item, 1)
                    .ok_or_else(|| self.bad(item, "primeiro operando ausente"))?;
                Ok(self
                    .item_axis(first, depth + 1)?
                    .map(|(a, b, _)| (a, b, AxisSource::ClippedExtrusion)))
            }
            "IFCMAPPEDITEM" => {
                let map = self
                    .reference(item, 0)
                    .ok_or_else(|| self.bad(item, "mapa de representação ausente"))?;
                let origin = match self.reference(map, 0) {
                    Some(p) => self.axis_placement(p)?,
                    None => IDENTITY,
                };
                let target = match self.reference(item, 1) {
                    Some(t) => self.operator(t)?,
                    None => IDENTITY,
                };
                let representation = self
                    .reference(map, 1)
                    .ok_or_else(|| self.bad(map, "representação mapeada ausente"))?;
                let transform = multiply(&target, &origin);
                for inner in self.references(representation, 3) {
                    if let Some((a, b, _)) = self.item_axis(inner, depth + 1)? {
                        return Ok(Some((
                            apply_point(&transform, a),
                            apply_point(&transform, b),
                            AxisSource::MappedExtrusion,
                        )));
                    }
                }
                Ok(None)
            }
            _ => Ok(None),
        }
    }

    /// Prefere a representação "Axis"; senão usa o primeiro sólido extrudado do corpo.
    fn element_axis(&self, element: u64) -> Result<Option<Axis>, IfcReadError> {
        let Some(shape) = self.reference(element, 6) else {
            return Ok(None);
        };
        let mut representations = self.references(shape, 2);
        representations.sort_by_key(|r| {
            match self
                .text(*r, 1)
                .unwrap_or_default()
                .to_ascii_uppercase()
                .as_str()
            {
                "AXIS" => 0,
                "BODY" => 1,
                _ => 2,
            }
        });
        for representation in representations {
            let identifier = self.text(representation, 1).unwrap_or_default();
            if !matches!(identifier.to_ascii_uppercase().as_str(), "AXIS" | "BODY") {
                continue;
            }
            for item in self.references(representation, 3) {
                if let Some(axis) = self.item_axis(item, 0)? {
                    return Ok(Some(axis));
                }
            }
        }
        Ok(None)
    }
}

fn schema_of(file: &StepFile) -> Result<(IfcSchema, String), IfcReadError> {
    let schema = file
        .header
        .iter()
        .find(|(name, _)| name == "FILE_SCHEMA")
        .and_then(|(_, params)| match params.first() {
            Some(Value::List(names)) if names.len() == 1 => match &names[0] {
                Value::Text(t) => Some(t.to_ascii_uppercase()),
                _ => None,
            },
            _ => None,
        })
        .ok_or_else(|| IfcReadError::UnsupportedSchema("FILE_SCHEMA ausente".into()))?;
    let kind = match schema.as_str() {
        "IFC2X3" => IfcSchema::Ifc2x3,
        "IFC4" => IfcSchema::Ifc4,
        s if s == "IFC4X3" || s.starts_with("IFC4X3_") => IfcSchema::Ifc4x3,
        other => return Err(IfcReadError::UnsupportedSchema(other.into())),
    };
    Ok((kind, schema))
}

fn generator(file: &StepFile) -> IfcGenerator {
    let text = |value: Option<&Value>| match value {
        Some(Value::Text(t)) => t.clone(),
        _ => String::new(),
    };
    let fields = file
        .header
        .iter()
        .find(|(name, _)| name == "FILE_NAME")
        .map(|(_, params)| params.clone())
        .unwrap_or_default();
    IfcGenerator {
        file_name: text(fields.first()),
        preprocessor_version: text(fields.get(4)),
        originating_system: text(fields.get(5)),
        // Preenchido com o IfcApplication, quando o arquivo o declarar.
        authoring_tool_hint: String::new(),
    }
}

fn prefix_factor(prefix: &Value) -> Option<f64> {
    Some(match prefix {
        Value::Omitted => 1.0,
        Value::Enumeration(p) => match p.as_str() {
            "KILO" => 1e3,
            "HECTO" => 1e2,
            "DECA" => 1e1,
            "DECI" => 1e-1,
            "CENTI" => 1e-2,
            "MILLI" => 1e-3,
            "MICRO" => 1e-6,
            _ => return None,
        },
        _ => return None,
    })
}

fn si_length(m: &Model, id: u64) -> Result<(String, f64), IfcReadError> {
    let unit = m.get(id);
    if unit.name != "IFCSIUNIT" {
        return Err(IfcReadError::Unit(format!("#{id} não é IfcSIUnit")));
    }
    match (m.param(id, 1), m.param(id, 3)) {
        (Value::Enumeration(kind), Value::Enumeration(name))
            if kind == "LENGTHUNIT" && name == "METRE" =>
        {
            let factor = prefix_factor(m.param(id, 2))
                .ok_or_else(|| IfcReadError::Unit(format!("prefixo desconhecido em #{id}")))?;
            let declared = match m.param(id, 2) {
                Value::Enumeration(p) => format!("{}METRE", p),
                _ => "METRE".into(),
            };
            Ok((declared, factor))
        }
        _ => Err(IfcReadError::Unit(format!(
            "#{id} não é unidade de comprimento"
        ))),
    }
}

fn length_unit(m: &Model) -> Result<IfcLengthUnit, IfcReadError> {
    let projects: Vec<_> =
        m.e.iter()
            .filter(|(_, e)| e.name == "IFCPROJECT")
            .map(|(id, _)| *id)
            .collect();
    let [project] = projects.as_slice() else {
        return Err(IfcReadError::Unit(format!(
            "o arquivo deve ter um IfcProject; encontrados {}",
            projects.len()
        )));
    };
    let assignment = m
        .reference(*project, 8)
        .filter(|a| m.is(*a, "IFCUNITASSIGNMENT"))
        .ok_or_else(|| IfcReadError::Unit("IfcProject sem IfcUnitAssignment".into()))?;
    let mut found = Vec::new();
    for unit in m.references(assignment, 0) {
        let entity = m.get(unit);
        let is_length = matches!(m.param(unit, 1), Value::Enumeration(k) if k == "LENGTHUNIT");
        if !is_length {
            continue;
        }
        match entity.name.as_str() {
            "IFCSIUNIT" => {
                let (declared, factor) = si_length(m, unit)?;
                found.push(IfcLengthUnit {
                    declared,
                    metres_per_unit: factor,
                });
            }
            "IFCCONVERSIONBASEDUNIT" => {
                let name = m.text(unit, 2).unwrap_or_default();
                let measure = m
                    .reference(unit, 3)
                    .filter(|x| m.is(*x, "IFCMEASUREWITHUNIT"))
                    .ok_or_else(|| IfcReadError::Unit(format!("#{unit} sem fator de conversão")))?;
                let value = m
                    .number(measure, 0)
                    .filter(|v| v.is_finite() && *v > 0.0)
                    .ok_or_else(|| IfcReadError::Unit(format!("#{measure} sem valor positivo")))?;
                let base = m
                    .reference(measure, 1)
                    .ok_or_else(|| IfcReadError::Unit(format!("#{measure} sem unidade base")))?;
                let (_, factor) = si_length(m, base)?;
                found.push(IfcLengthUnit {
                    declared: name.to_ascii_uppercase(),
                    metres_per_unit: value * factor,
                });
            }
            other => {
                return Err(IfcReadError::Unit(format!(
                    "{other} em #{unit} não é interpretada"
                )));
            }
        }
    }
    match found.len() {
        1 => Ok(found.remove(0)),
        0 => Err(IfcReadError::Unit(
            "nenhuma unidade de comprimento declarada; o leitor não presume milímetro ou metro"
                .into(),
        )),
        _ => Err(IfcReadError::Unit(
            "mais de uma unidade de comprimento declarada".into(),
        )),
    }
}

fn compound_angle(value: &Value) -> Option<f64> {
    let Value::List(parts) = value else {
        return None;
    };
    let numbers: Vec<f64> = parts.iter().filter_map(Model::real).collect();
    if numbers.len() < 3 || numbers.len() != parts.len() {
        return None;
    }
    let sign = if numbers.iter().any(|x| *x < 0.0) {
        -1.0
    } else {
        1.0
    };
    let abs: Vec<f64> = numbers.iter().map(|x| x.abs()).collect();
    let micro = abs.get(3).copied().unwrap_or(0.0);
    Some(sign * (abs[0] + abs[1] / 60.0 + (abs[2] + micro / 1e6) / 3600.0))
}

fn georeference(m: &Model) -> Result<Option<IfcGeoreference>, IfcReadError> {
    if let Some((id, _)) = m.e.iter().find(|(_, e)| e.name == "IFCMAPCONVERSION") {
        let id = *id;
        let crs = m.reference(id, 1);
        let crs_name = crs.and_then(|c| m.text(c, 0)).unwrap_or_default();
        // A unidade de mapa do IfcProjectedCRS prevalece; sem ela vale a do projeto.
        let map_unit = match crs.and_then(|c| m.reference(c, 6)) {
            Some(u) => si_length(m, u)?.1,
            None => m.unit,
        };
        let value = |index| m.number(id, index);
        let abscissa = value(5).unwrap_or(1.0);
        let ordinate = value(6).unwrap_or(0.0);
        if abscissa == 0.0 && ordinate == 0.0 {
            return Err(m.bad(id, "eixo X da conversão nulo"));
        }
        let scale = value(7).unwrap_or(1.0);
        if !(scale.is_finite() && scale > 0.0) {
            return Err(m.bad(id, "escala inválida"));
        }
        return Ok(Some(IfcGeoreference::MapConversion {
            crs_name,
            eastings_m: value(2).ok_or_else(|| m.bad(id, "Eastings ausente"))? * map_unit,
            northings_m: value(3).ok_or_else(|| m.bad(id, "Northings ausente"))? * map_unit,
            orthogonal_height_m: value(4).unwrap_or(0.0) * map_unit,
            rotation_radians: ordinate.atan2(abscissa),
            scale,
        }));
    }
    for (id, entity) in m.e {
        if entity.name != "IFCSITE" {
            continue;
        }
        if let (Some(lat), Some(lon)) = (
            compound_angle(m.param(*id, 9)),
            compound_angle(m.param(*id, 10)),
        ) {
            if lat.abs() > 90.0 || lon.abs() > 180.0 {
                return Err(m.bad(*id, "latitude ou longitude fora do domínio"));
            }
            return Ok(Some(IfcGeoreference::SiteLocation {
                latitude_degrees: lat,
                longitude_degrees: lon,
                elevation_m: m.number(*id, 11).unwrap_or(0.0) * m.unit,
            }));
        }
    }
    Ok(None)
}

fn material_names(m: &Model, id: u64, out: &mut BTreeSet<String>, depth: usize) {
    if depth > 6 {
        return;
    }
    let entity = m.get(id);
    match entity.name.as_str() {
        "IFCMATERIAL" => {
            if let Some(name) = m.text(id, 0) {
                out.insert(name);
            }
        }
        "IFCMATERIALLIST" => {
            for x in m.references(id, 0) {
                material_names(m, x, out, depth + 1);
            }
        }
        "IFCMATERIALLAYERSETUSAGE" | "IFCMATERIALPROFILESETUSAGE" => {
            if let Some(x) = m.reference(id, 0) {
                material_names(m, x, out, depth + 1);
            }
        }
        "IFCMATERIALLAYERSET" | "IFCMATERIALPROFILESET" | "IFCMATERIALCONSTITUENTSET" => {
            let index = if entity.name == "IFCMATERIALLAYERSET" {
                0
            } else {
                2
            };
            for x in m.references(id, index) {
                material_names(m, x, out, depth + 1);
            }
        }
        "IFCMATERIALLAYER" => {
            if let Some(x) = m.reference(id, 0) {
                material_names(m, x, out, depth + 1);
            }
        }
        "IFCMATERIALPROFILE" | "IFCMATERIALCONSTITUENT" => {
            if let Some(x) = m.reference(id, 2) {
                material_names(m, x, out, depth + 1);
            }
        }
        _ => {}
    }
}

fn value_text(value: &Value) -> Option<String> {
    match value {
        Value::Text(t) => Some(t.clone()),
        Value::Enumeration(e) => Some(e.clone()),
        Value::Integer(i) => Some(i.to_string()),
        Value::Real(r) => Some(r.to_string()),
        Value::Typed(_, inner) if inner.len() == 1 => value_text(&inner[0]),
        _ => None,
    }
}

/// Tipos interpretados como candidatos estruturais lineares.
fn structural_type(name: &str) -> Option<&'static str> {
    match name {
        "IFCCOLUMN" | "IFCCOLUMNSTANDARDCASE" => Some("IFCCOLUMN"),
        "IFCBEAM" | "IFCBEAMSTANDARDCASE" => Some("IFCBEAM"),
        "IFCMEMBER" | "IFCMEMBERSTANDARDCASE" => Some("IFCMEMBER"),
        _ => None,
    }
}

/// Entidades com GlobalId que representam produtos físicos ou espaciais.
fn is_product(name: &str) -> bool {
    const PRODUCTS: &[&str] = &[
        "IFCWALL",
        "IFCWALLSTANDARDCASE",
        "IFCSLAB",
        "IFCSLABSTANDARDCASE",
        "IFCFOOTING",
        "IFCPILE",
        "IFCPLATE",
        "IFCROOF",
        "IFCSTAIR",
        "IFCSTAIRFLIGHT",
        "IFCRAMP",
        "IFCRAMPFLIGHT",
        "IFCRAILING",
        "IFCDOOR",
        "IFCWINDOW",
        "IFCCOVERING",
        "IFCCURTAINWALL",
        "IFCBUILDINGELEMENTPROXY",
        "IFCBUILDINGELEMENTPART",
        "IFCREINFORCINGBAR",
        "IFCREINFORCINGMESH",
        "IFCTENDON",
        "IFCOPENINGELEMENT",
        "IFCFURNISHINGELEMENT",
        "IFCSPACE",
        "IFCFLOWSEGMENT",
        "IFCFLOWFITTING",
        "IFCFLOWTERMINAL",
        "IFCFLOWCONTROLLER",
        "IFCFLOWMOVINGDEVICE",
        "IFCFLOWSTORAGEDEVICE",
        "IFCFLOWTREATMENTDEVICE",
        "IFCENERGYCONVERSIONDEVICE",
        "IFCDISTRIBUTIONELEMENT",
        "IFCDISTRIBUTIONCONTROLELEMENT",
        "IFCDISTRIBUTIONPORT",
        "IFCPIPESEGMENT",
        "IFCPIPEFITTING",
        "IFCDUCTSEGMENT",
        "IFCDUCTFITTING",
        "IFCCABLESEGMENT",
        "IFCCABLECARRIERSEGMENT",
        "IFCSANITARYTERMINAL",
        "IFCLIGHTFIXTURE",
        "IFCELECTRICAPPLIANCE",
        "IFCVALVE",
        "IFCPUMP",
        "IFCTANK",
        "IFCSTRUCTURALCURVEMEMBER",
        "IFCSTRUCTURALSURFACEMEMBER",
        "IFCSTRUCTURALPOINTCONNECTION",
        "IFCSTRUCTURALCURVECONNECTION",
        "IFCELEMENTASSEMBLY",
        "IFCCHIMNEY",
        "IFCSHADINGDEVICE",
        "IFCMECHANICALFASTENER",
        "IFCDISCRETEACCESSORY",
        "IFCVIRTUALELEMENT",
        "IFCGEOGRAPHICELEMENT",
    ];
    PRODUCTS.contains(&name) || name.starts_with("IFCFLOW") || name.starts_with("IFCDISTRIBUTION")
}

/// Lê o arquivo IFC inteiro. Erros de sintaxe, referência ou unidade recusam
/// o arquivo; um elemento sem geometria interpretável vira pendência.
pub fn read_ifc(source: &str) -> Result<IfcReading, IfcReadError> {
    let file = parse_step(source)?;
    let (schema, schema_identifier) = schema_of(&file)?;
    let mut m = Model {
        e: &file.entities,
        unit: 1.0,
    };
    let length_unit = length_unit(&m)?;
    m.unit = length_unit.metres_per_unit;
    let georeference = georeference(&m)?;
    let mut generator = generator(&file);
    if let Some((id, _)) = m.e.iter().find(|(_, e)| e.name == "IFCAPPLICATION") {
        let name = m.text(*id, 2).unwrap_or_default();
        let version = m.text(*id, 1).unwrap_or_default();
        generator.authoring_tool_hint = format!("{name} {version}").trim().to_owned();
    }

    let mut inventory: BTreeMap<String, usize> = BTreeMap::new();
    for entity in m.e.values() {
        *inventory.entry(entity.name.clone()).or_default() += 1;
    }

    // Pavimentos e contenção espacial.
    let mut storeys = Vec::new();
    let mut storey_name = BTreeMap::new();
    for (id, entity) in m.e {
        if entity.name == "IFCBUILDINGSTOREY" {
            let name = m.text(*id, 2).unwrap_or_else(|| format!("#{id}"));
            storey_name.insert(*id, name.clone());
            storeys.push(IfcStorey {
                guid: m.text(*id, 0).unwrap_or_default(),
                name,
                elevation_m: m.number(*id, 9).map(|x| x * m.unit),
            });
        }
    }
    let mut container: BTreeMap<u64, String> = BTreeMap::new();
    let mut materials: BTreeMap<u64, BTreeSet<String>> = BTreeMap::new();
    let mut properties: BTreeMap<u64, BTreeMap<String, String>> = BTreeMap::new();
    for (id, entity) in m.e {
        match entity.name.as_str() {
            "IFCRELCONTAINEDINSPATIALSTRUCTURE" => {
                if let Some(name) = m.reference(*id, 5).and_then(|s| storey_name.get(&s)) {
                    for element in m.references(*id, 4) {
                        container.insert(element, name.clone());
                    }
                }
            }
            "IFCRELASSOCIATESMATERIAL" => {
                if let Some(material) = m.reference(*id, 5) {
                    let mut names = BTreeSet::new();
                    material_names(&m, material, &mut names, 0);
                    for element in m.references(*id, 4) {
                        materials.entry(element).or_default().extend(names.clone());
                    }
                }
            }
            "IFCRELDEFINESBYPROPERTIES" => {
                let Some(set) = m.reference(*id, 5).filter(|s| m.is(*s, "IFCPROPERTYSET")) else {
                    continue;
                };
                let set_name = m.text(set, 2).unwrap_or_default();
                let mut values = BTreeMap::new();
                for property in m.references(set, 4) {
                    if m.is(property, "IFCPROPERTYSINGLEVALUE")
                        && let (Some(name), Some(value)) =
                            (m.text(property, 0), value_text(m.param(property, 2)))
                    {
                        values.insert(format!("{set_name}.{name}"), value);
                    }
                }
                for element in m.references(*id, 4) {
                    let target = properties.entry(element).or_default();
                    for (k, v) in &values {
                        if target.len() < MAX_PROPERTIES_PER_ELEMENT {
                            target.insert(k.clone(), v.clone());
                        }
                    }
                }
            }
            _ => {}
        }
    }

    let mut candidates = Vec::new();
    let mut details = Vec::new();
    let mut uninterpreted = Vec::new();
    let mut missing = Vec::new();
    let mut guids = BTreeSet::new();
    for (id, entity) in m.e {
        let structural = structural_type(&entity.name);
        if structural.is_none() && !is_product(&entity.name) {
            continue;
        }
        let guid = m
            .text(*id, 0)
            .ok_or_else(|| m.bad(*id, "GlobalId ausente"))?;
        crate::identity::IfcGuid::try_from(guid.clone())
            .map_err(|_| m.bad(*id, format!("GlobalId inválido {guid}")))?;
        if !guids.insert(guid.clone()) {
            return Err(m.bad(*id, format!("GlobalId {guid} repetido no arquivo")));
        }
        let name = m.text(*id, 2).unwrap_or_else(|| format!("#{id}"));
        let storey = container.get(id).cloned();
        let Some(kind) = structural else {
            if uninterpreted.len() < MAX_INVENTORY {
                uninterpreted.push(IfcUninterpreted {
                    guid,
                    entity_type: entity.name.clone(),
                    name,
                    storey,
                    reason:
                        "Tipo preservado como referência; não há promoção estrutural automática."
                            .into(),
                });
            }
            continue;
        };
        let axis = match m.reference(*id, 5) {
            Some(placement) => m
                .object_placement(placement)
                .and_then(|world| m.element_axis(*id).map(|axis| (world, axis))),
            None => Err(m.bad(*id, "posicionamento do objeto ausente")),
        };
        let (world, axis) = match axis {
            Ok((world, Some(axis))) => (world, axis),
            Ok((_, None)) => {
                missing.push(IfcMissing {
                    guid: guid.clone(),
                    field: "eixo".into(),
                    message: "Sem representação Axis nem sólido extrudado interpretável.".into(),
                });
                uninterpreted.push(IfcUninterpreted {
                    guid,
                    entity_type: entity.name.clone(),
                    name,
                    storey,
                    reason: "Eixo não extraível; permanece referência.".into(),
                });
                continue;
            }
            Err(error) => {
                missing.push(IfcMissing {
                    guid: guid.clone(),
                    field: "geometria".into(),
                    message: error.to_string(),
                });
                uninterpreted.push(IfcUninterpreted {
                    guid,
                    entity_type: entity.name.clone(),
                    name,
                    storey,
                    reason: "Geometria fora do perfil interpretado; permanece referência.".into(),
                });
                continue;
            }
        };
        let (start, end, source) = axis;
        let start_m = apply_point(&world, start);
        let end_m = apply_point(&world, end);
        let direction = [
            end_m[0] - start_m[0],
            end_m[1] - start_m[1],
            end_m[2] - start_m[2],
        ];
        if norm(direction) <= 1e-9 {
            missing.push(IfcMissing {
                guid: guid.clone(),
                field: "eixo".into(),
                message: "Eixo de comprimento nulo.".into(),
            });
            continue;
        }
        let element_materials: Vec<String> = materials
            .get(id)
            .map(|x| x.iter().cloned().collect())
            .unwrap_or_default();
        if element_materials.is_empty() {
            missing.push(IfcMissing {
                guid: guid.clone(),
                field: "material".into(),
                message: "Nenhum material associado ao elemento.".into(),
            });
        }
        if storey.is_none() {
            missing.push(IfcMissing {
                guid: guid.clone(),
                field: "pavimento".into(),
                message: "Elemento não contido em pavimento.".into(),
            });
        }
        if matches!(
            source,
            AxisSource::ExtrudedArbitraryProfile | AxisSource::ClippedExtrusion
        ) {
            missing.push(IfcMissing {
                guid: guid.clone(),
                field: "eixo".into(),
                message: match source {
                    AxisSource::ClippedExtrusion => {
                        "Eixo da extrusão base; recortes booleanos não alteram o eixo lido.".into()
                    }
                    _ => "Eixo pelo centro dos vértices do perfil arbitrário; confira a excentricidade.".into(),
                },
            });
        }
        if candidates.len() >= MAX_CANDIDATES {
            return Err(IfcReadError::ResourceLimit("2 000 candidatos estruturais"));
        }
        candidates.push(IfcCandidate {
            guid: guid.clone(),
            name,
            entity_type: kind.into(),
            start_m,
            end_m,
        });
        details.push(IfcCandidateDetail {
            guid,
            storey,
            materials: element_materials,
            properties: properties.remove(id).unwrap_or_default(),
            axis_source: source,
        });
    }
    Ok(IfcReading {
        schema,
        schema_identifier,
        generator,
        length_unit,
        georeference,
        storeys,
        candidates,
        details,
        uninterpreted,
        missing,
        inventory,
        entity_count: m.e.len(),
        coordinates: "Sistema local do IfcProject, em metros. A georreferência é registrada e não é aplicada às coordenadas.".into(),
    })
}
