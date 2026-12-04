//! Importa referências DXF textuais sem promover traços a elementos estruturais.
use crate::precalculation::ReferenceTrace;
use crate::{DomainError, validate_name, validate_point};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use uuid::Uuid;

pub const MAX_DXF_BYTES: usize = 2 * 1024 * 1024;
const MAX_PAIRS: usize = 80_000;
const MAX_VALUE_BYTES: usize = 4_096;
const MAX_TRACES: usize = 2_000;
const MAX_ENTITY_VISITS: usize = 40_000;
const MAX_BLOCK_DEPTH: usize = 16;

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct DxfUnits {
    pub insunits_code: Option<u16>,
    pub metres_per_unit: Option<f64>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct DxfLayer {
    pub name: String,
    pub declared: bool,
    pub off: bool,
    pub frozen: bool,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct DxfImport {
    pub sha256: String,
    pub units: DxfUnits,
    pub layers: Vec<DxfLayer>,
    /// Coordenadas originais do desenho, após expansão de blocos, sem passar para metros.
    pub traces: Vec<ReferenceTrace>,
    /// Tipo de entidade ou motivo explícito para omissão. Nunca completa a geometria por aproximação.
    pub omissions: BTreeMap<String, usize>,
}

fn invalid(message: impl Into<String>) -> DomainError {
    DomainError::InvalidModel(format!("DXF: {}", message.into()))
}

#[derive(Clone, Copy)]
struct Pair<'a> {
    code: u16,
    value: &'a str,
}

fn group_pairs(bytes: &[u8]) -> Result<Vec<Pair<'_>>, DomainError> {
    if bytes.len() > MAX_DXF_BYTES {
        return Err(invalid("o arquivo excede 2 MiB."));
    }
    if bytes.contains(&0) {
        return Err(invalid("somente DXF textual UTF-8 ou ASCII é suportado."));
    }
    let raw = std::str::from_utf8(bytes)
        .map_err(|_| invalid("somente DXF textual UTF-8 ou ASCII é suportado."))?;
    let mut lines = raw
        .trim_start_matches('\u{feff}')
        .trim_end_matches([' ', '\t', '\r', '\n'])
        .lines()
        .enumerate();
    let mut result = Vec::new();
    while let Some((line, code)) = lines.next() {
        let code: u16 = code
            .trim()
            .parse()
            .map_err(|_| invalid(format!("código de grupo inválido na linha {}.", line + 1)))?;
        let (_, value) = lines
            .next()
            .ok_or_else(|| invalid("código de grupo final sem valor."))?;
        if line / 2 >= MAX_PAIRS || value.len() > MAX_VALUE_BYTES {
            return Err(invalid(
                "a quantidade ou o tamanho dos grupos excede o limite.",
            ));
        }
        if code != 999 {
            result.push(Pair {
                code,
                value: value.trim(),
            });
        }
    }
    Ok(result)
}

fn group_sections<'a, 'b>(
    pairs: &'a [Pair<'b>],
) -> Result<BTreeMap<String, &'a [Pair<'b>]>, DomainError> {
    let mut sections = BTreeMap::new();
    let mut cursor = 0;
    while let Some(pair) = pairs.get(cursor) {
        let marker = |p: &Pair<'_>, token: &str| p.code == 0 && p.value.eq_ignore_ascii_case(token);
        if marker(pair, "EOF") {
            if cursor + 1 == pairs.len() {
                return Ok(sections);
            }
            return Err(invalid("há grupos após EOF."));
        }
        if !marker(pair, "SECTION") {
            return Err(invalid("esperava SECTION ou EOF."));
        }
        let name = pairs
            .get(cursor + 1)
            .filter(|p| p.code == 2 && !p.value.is_empty() && p.value.len() <= 64)
            .ok_or_else(|| invalid("SECTION sem nome válido."))?
            .value
            .to_ascii_uppercase();
        let start = cursor + 2;
        cursor = start;
        loop {
            let next = pairs
                .get(cursor)
                .ok_or_else(|| invalid("SECTION sem ENDSEC."))?;
            if marker(next, "ENDSEC") {
                break;
            }
            if marker(next, "SECTION") || marker(next, "EOF") {
                return Err(invalid("SECTION sem ENDSEC."));
            }
            cursor += 1;
        }
        if sections.insert(name, &pairs[start..cursor]).is_some() {
            return Err(invalid("há seções duplicadas."));
        }
        cursor += 1;
    }
    Err(invalid("marcador EOF ausente."))
}

fn value<'a>(fields: &[Pair<'a>], code: u16) -> Result<Option<&'a str>, DomainError> {
    let mut matching = fields.iter().filter(|p| p.code == code).map(|p| p.value);
    let first = matching.next();
    if matching.next().is_some() {
        Err(invalid(format!("código {code} repetido no registro.")))
    } else {
        Ok(first)
    }
}

fn integer<T: std::str::FromStr>(
    fields: &[Pair<'_>],
    code: u16,
    fallback: T,
) -> Result<T, DomainError> {
    value(fields, code)?.map_or(Ok(fallback), |raw| {
        raw.parse()
            .map_err(|_| invalid(format!("inteiro inválido no código {code}.")))
    })
}

fn number(raw: &str, code: u16) -> Result<f64, DomainError> {
    raw.parse::<f64>()
        .ok()
        .filter(|x| x.is_finite())
        .ok_or_else(|| invalid(format!("número não finito ou inválido no código {code}.")))
}

fn decimal(fields: &[Pair<'_>], code: u16, default: Option<f64>) -> Result<f64, DomainError> {
    match value(fields, code)? {
        Some(raw) => number(raw, code),
        None => default.ok_or_else(|| invalid(format!("código obrigatório {code} ausente."))),
    }
}

fn point(fields: &[Pair<'_>], base_code: u16) -> Result<[f64; 3], DomainError> {
    let point = [
        decimal(fields, base_code, None)?,
        decimal(fields, base_code + 10, None)?,
        decimal(fields, base_code + 20, Some(0.0))?,
    ];
    validate_point(point).map_err(|_| invalid("coordenada fora do domínio do importador."))?;
    Ok(point)
}

fn object_name<'a>(fields: &[Pair<'a>], code: u16) -> Result<&'a str, DomainError> {
    let name = value(fields, code)?.ok_or_else(|| invalid(format!("nome {code} ausente.")))?;
    validate_name(name).map_err(|_| invalid(format!("nome {code} inválido.")))?;
    Ok(name)
}

fn extract_units(header: &[Pair<'_>]) -> Result<DxfUnits, DomainError> {
    let mut unit_group = header
        .iter()
        .enumerate()
        .filter(|(_, p)| p.code == 9 && p.value.eq_ignore_ascii_case("$INSUNITS"));
    let insunits_code = if let Some((index, _)) = unit_group.next() {
        if unit_group.next().is_some() {
            return Err(invalid("$INSUNITS repetido."));
        }
        let parents = &header[index + 1..];
        let until = parents
            .iter()
            .position(|p| p.code == 9)
            .unwrap_or(parents.len());
        Some(
            value(&parents[..until], 70)?
                .and_then(|u| u.parse().ok())
                .ok_or_else(|| invalid("$INSUNITS sem código 70 inteiro."))?,
        )
    } else {
        None
    };
    let metres_per_unit = match insunits_code {
        Some(1) => Some(0.0254),
        Some(2) => Some(0.3048),
        Some(3) => Some(1609.344),
        Some(4) => Some(0.001),
        Some(5) => Some(0.01),
        Some(6) => Some(1.0),
        Some(7) => Some(1000.0),
        Some(8) => Some(2.54e-8),
        Some(9) => Some(2.54e-5),
        Some(10) => Some(0.9144),
        Some(11) => Some(1e-10),
        Some(12) => Some(1e-9),
        Some(13) => Some(1e-6),
        Some(14) => Some(0.1),
        Some(15) => Some(10.0),
        Some(16) => Some(100.0),
        Some(17) => Some(1e9),
        Some(18) => Some(149_597_870_700.0),
        Some(19) => Some(9.460_730_472_580_8e15),
        Some(20) => Some(3.085_677_581_491_367e16),
        Some(21) => Some(1200.0 / 3937.0),
        Some(22) => Some(100.0 / 3937.0),
        Some(23) => Some(3600.0 / 3937.0),
        Some(24) => Some(6_336_000.0 / 3937.0),
        // 0, ausência de cabeçalho e códigos desconhecidos nunca presumem uma unidade.
        _ => None,
    };
    Ok(DxfUnits {
        insunits_code,
        metres_per_unit,
    })
}

#[derive(Clone, Copy)]
struct Record<'p, 'd> {
    kind: &'d str,
    fields: &'p [Pair<'d>],
}

fn records<'p, 'd>(section: &'p [Pair<'d>]) -> Result<Vec<Record<'p, 'd>>, DomainError> {
    let mut records = Vec::new();
    let mut cursor = 0;
    while let Some(kind) = section.get(cursor) {
        if kind.code != 0 || kind.value.is_empty() || kind.value.len() > 64 {
            return Err(invalid("registro sem marcador de entidade válido."));
        }
        let start = cursor + 1;
        let advance = section[start..]
            .iter()
            .position(|p| p.code == 0)
            .unwrap_or(section.len() - start);
        cursor = start + advance;
        records.push(Record {
            kind: kind.value,
            fields: &section[start..cursor],
        });
    }
    Ok(records)
}

fn table_layers(records: &[Record<'_, '_>]) -> Result<BTreeMap<String, DxfLayer>, DomainError> {
    let mut layers = BTreeMap::new();
    for entry in records
        .iter()
        .filter(|e| e.kind.eq_ignore_ascii_case("LAYER"))
    {
        let name = object_name(entry.fields, 2)?;
        let flags = integer::<u16>(entry.fields, 70, 0)?;
        let color = integer::<i16>(entry.fields, 62, 7)?;
        if layers
            .insert(
                name.to_ascii_uppercase(),
                DxfLayer {
                    name: name.into(),
                    declared: true,
                    off: color < 0,
                    frozen: flags & 1 != 0,
                },
            )
            .is_some()
        {
            return Err(invalid("camada duplicada."));
        }
    }
    Ok(layers)
}

struct Block<'p, 'd> {
    origin: [f64; 3],
    external: bool,
    records: &'p [Record<'p, 'd>],
}

fn blocks<'p, 'd>(
    records: &'p [Record<'p, 'd>],
) -> Result<BTreeMap<String, Block<'p, 'd>>, DomainError> {
    let mut blocks = BTreeMap::new();
    let mut cursor = 0;
    while let Some(header) = records.get(cursor) {
        if !header.kind.eq_ignore_ascii_case("BLOCK") {
            return Err(invalid("esperava definição de bloco."));
        }
        let name = object_name(header.fields, 2)?;
        let flags = integer::<u16>(header.fields, 70, 0)?;
        let external = flags & (4 | 8 | 16 | 32 | 64) != 0
            || value(header.fields, 1)?.is_some_and(|p| !p.is_empty());
        let origin = point(header.fields, 10)?;
        let start = cursor + 1;
        cursor = start;
        loop {
            let next = records
                .get(cursor)
                .ok_or_else(|| invalid("bloco sem ENDBLK."))?;
            if next.kind.eq_ignore_ascii_case("ENDBLK") {
                break;
            }
            if next.kind.eq_ignore_ascii_case("BLOCK") {
                return Err(invalid("bloco interrompido por outra definição."));
            }
            cursor += 1;
        }
        if blocks
            .insert(
                name.to_ascii_uppercase(),
                Block {
                    origin,
                    external,
                    records: &records[start..cursor],
                },
            )
            .is_some()
        {
            return Err(invalid("nome de bloco duplicado."));
        }
        cursor += 1;
    }
    Ok(blocks)
}

#[derive(Clone, Copy)]
struct Transform {
    linear: [[f64; 3]; 3],
    origin: [f64; 3],
    insertion: [f64; 3],
}

impl Transform {
    fn insertion(fields: &[Pair<'_>], origin: [f64; 3]) -> Result<Self, DomainError> {
        let [sx, sy, sz] = [
            decimal(fields, 41, Some(1.0))?,
            decimal(fields, 42, Some(1.0))?,
            decimal(fields, 43, Some(1.0))?,
        ];
        if [sx, sy, sz]
            .into_iter()
            .any(|v| !(1e-9..=1e6).contains(&v.abs()))
        {
            return Err(invalid("escala do bloco fora do domínio."));
        }
        let angle = decimal(fields, 50, Some(0.0))?.rem_euclid(360.0);
        let (sin, cos) = match angle {
            0.0 => (0.0, 1.0),
            90.0 => (1.0, 0.0),
            180.0 => (0.0, -1.0),
            270.0 => (-1.0, 0.0),
            _ => angle.to_radians().sin_cos(),
        };
        let linear = [
            [cos * sx, -sin * sy, 0.0],
            [sin * sx, cos * sy, 0.0],
            [0.0, 0.0, sz],
        ];
        Ok(Self {
            linear,
            origin,
            insertion: point(fields, 10)?,
        })
    }

    fn apply(self, p: [f64; 3]) -> [f64; 3] {
        // Subtract the local base before scaling. Collapsing the chain into
        // M·p+t first can erase a small dimension near a remote block origin.
        let local = std::array::from_fn(|i| p[i] - self.origin[i]);
        std::array::from_fn(|i| dot(self.linear[i], local) + self.insertion[i])
    }
}

fn dot(a: [f64; 3], b: [f64; 3]) -> f64 {
    a[0].mul_add(b[0], a[1].mul_add(b[1], a[2] * b[2]))
}

fn default_ocs(fields: &[Pair<'_>]) -> Result<bool, DomainError> {
    Ok([
        decimal(fields, 210, Some(0.0))?,
        decimal(fields, 220, Some(0.0))?,
        decimal(fields, 230, Some(1.0))?,
    ] == [0.0, 0.0, 1.0])
}

struct Vertex {
    x: f64,
    y: Option<f64>,
    bulge: Option<f64>,
}

fn straight_polyline(fields: &[Pair<'_>]) -> Result<Option<Vec<[f64; 3]>>, DomainError> {
    let n = integer::<usize>(fields, 90, 0)?;
    if !(2..=MAX_TRACES).contains(&n) {
        return Err(invalid(
            "quantidade de vértices de polilinha fora do domínio.",
        ));
    }
    let mut vertices: Vec<Vertex> = Vec::with_capacity(n);
    for field in fields {
        match field.code {
            10 => {
                if vertices.len() == n {
                    return Err(invalid("polilinha possui mais vértices que o declarado."));
                }
                vertices.push(Vertex {
                    x: number(field.value, 10)?,
                    y: None,
                    bulge: None,
                });
            }
            20 | 42 => {
                let vertex = vertices
                    .last_mut()
                    .ok_or_else(|| invalid("atributo de polilinha fora de um vértice."))?;
                let slot = if field.code == 20 {
                    &mut vertex.y
                } else {
                    &mut vertex.bulge
                };
                if slot.replace(number(field.value, field.code)?).is_some() {
                    return Err(invalid("atributo repetido no vértice da polilinha."));
                }
            }
            _ => {}
        }
    }
    if vertices.len() != n || vertices.iter().any(|v| v.y.is_none()) {
        return Err(invalid(
            "a polilinha não contém todos os vértices esperados.",
        ));
    }
    if !default_ocs(fields)?
        || vertices
            .iter()
            .any(|v| v.bulge.is_some_and(|bulge| bulge != 0.0))
    {
        return Ok(None);
    }
    let z = decimal(fields, 38, Some(0.0))?;
    let points: Vec<_> = vertices
        .into_iter()
        .map(|v| [v.x, v.y.unwrap_or(0.0), z])
        .collect();
    for p in &points {
        validate_point(*p).map_err(|_| invalid("vértice de polilinha fora do domínio."))?;
    }
    Ok(Some(points))
}

struct Expander<'p, 'd> {
    blocks: BTreeMap<String, Block<'p, 'd>>,
    layers: BTreeMap<String, DxfLayer>,
    omissions: BTreeMap<String, usize>,
    traces: Vec<ReferenceTrace>,
    visited_entities: usize,
    fingerprint: [u8; 32],
}

impl Expander<'_, '_> {
    fn omit(&mut self, kind: &str) {
        let key = if (self.omissions.len() < 32 || self.omissions.contains_key(kind))
            && kind
                .bytes()
                .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == b'_')
        {
            kind
        } else {
            "OUTRAS_ENTIDADES"
        };
        *self.omissions.entry(key.into()).or_insert(0) += 1;
    }

    fn push_trace(
        &mut self,
        qualifier: (&str, bool),
        [a, b]: [[f64; 3]; 2],
        stack: &[(String, Transform)],
    ) -> Result<(), DomainError> {
        let [a, b] = [a, b].map(|point| {
            stack
                .iter()
                .rev()
                .fold(point, |local, (_, transform)| transform.apply(local))
        });
        for point in [a, b] {
            validate_point(point).map_err(|_| invalid("traço transformado fora do domínio."))?;
        }
        let length = (a[0] - b[0]).hypot(a[1] - b[1]).hypot(a[2] - b[2]);
        if length <= 1e-6 {
            self.omit("TRACO_DEGENERADO_OU_MUITO_CURTO");
            return Ok(());
        }
        if self.traces.len() >= MAX_TRACES {
            return Err(invalid("a expansão ultrapassa 2.000 traços."));
        }
        let mut digest = Sha256::new();
        digest.update(self.fingerprint);
        digest.update((self.traces.len() as u64).to_be_bytes());
        let hash = digest.finalize();
        let mut bytes = [0; 16];
        bytes.copy_from_slice(&hash[..16]);
        bytes[6] = (bytes[6] & 0x0f) | 0x80;
        bytes[8] = (bytes[8] & 0x3f) | 0x80;
        self.traces.push(ReferenceTrace {
            id: Uuid::from_bytes(bytes),
            layer: qualifier.0.into(),
            a,
            b,
            visible: qualifier.1,
        });
        Ok(())
    }

    fn expand(
        &mut self,
        entries: &[Record<'_, '_>],
        parent_layer: Option<&str>,
        parent_visible: bool,
        stack: &mut Vec<(String, Transform)>,
    ) -> Result<(), DomainError> {
        for entry in entries {
            self.visited_entities += 1;
            if self.visited_entities > MAX_ENTITY_VISITS {
                return Err(invalid("limite de expansão de entidades excedido."));
            }
            let fields = entry.fields;
            if integer::<u16>(fields, 67, 0)? != 0 {
                self.omit("ESPACO_DE_PAPEL");
                continue;
            }
            let raw = value(fields, 8)?.unwrap_or("0");
            validate_name(raw).map_err(|_| invalid("nome de camada inválido."))?;
            let raw = if raw == "0" {
                parent_layer.unwrap_or(raw)
            } else {
                raw
            };
            let layer = self
                .layers
                .entry(raw.to_ascii_uppercase())
                .or_insert_with(|| DxfLayer {
                    name: raw.into(),
                    declared: false,
                    off: false,
                    frozen: false,
                });
            let layer_name = layer.name.clone();
            let entity_visible = integer::<u16>(fields, 60, 0)? == 0;
            let visible = parent_visible && !layer.off && !layer.frozen && entity_visible;
            match entry.kind.to_ascii_uppercase().as_str() {
                "LINE" => self.push_trace(
                    (&layer_name, visible),
                    [point(fields, 10)?, point(fields, 11)?],
                    stack,
                )?,
                "LWPOLYLINE" => {
                    if let Some(points) = straight_polyline(fields)? {
                        for edge in points.windows(2) {
                            self.push_trace((&layer_name, visible), [edge[0], edge[1]], stack)?;
                        }
                        if integer::<u16>(fields, 70, 0)? & 1 != 0 {
                            self.push_trace(
                                (&layer_name, visible),
                                [points[points.len() - 1], points[0]],
                                stack,
                            )?;
                        }
                    } else {
                        self.omit("LWPOLYLINE_CURVA_OU_OCS");
                    }
                }
                "INSERT" => {
                    let name = object_name(fields, 2)?.to_ascii_uppercase();
                    if integer::<u16>(fields, 70, 1)? != 1
                        || integer::<u16>(fields, 71, 1)? != 1
                        || !default_ocs(fields)?
                    {
                        self.omit("INSERT_MATRIZ_OU_OCS");
                        continue;
                    }
                    let Block {
                        origin,
                        external,
                        records,
                    } = *self
                        .blocks
                        .get(&name)
                        .ok_or_else(|| invalid("INSERT faz referência a um bloco indefinido."))?;
                    if external {
                        self.omit("BLOCO_EXTERNO");
                        continue;
                    }
                    if stack.len() >= MAX_BLOCK_DEPTH
                        || stack.iter().any(|(active, _)| active == &name)
                    {
                        return Err(invalid("blocos com ciclo ou profundidade superior a 16."));
                    }
                    let transform = Transform::insertion(fields, origin)?;
                    stack.push((name, transform));
                    self.expand(records, Some(&layer_name), visible, stack)?;
                    stack.pop();
                }
                unsupported => self.omit(unsupported),
            }
        }
        Ok(())
    }
}

/// Analisa apenas uma referência textual. A função não acessa caminhos, rede ou o projeto.
pub fn parse_dxf_reference(bytes: &[u8]) -> Result<DxfImport, DomainError> {
    let pairs = group_pairs(bytes)?;
    let sections = group_sections(&pairs)?;
    let header = sections.get("HEADER").copied().unwrap_or_default();
    let units = extract_units(header)?;
    let tables = records(sections.get("TABLES").copied().unwrap_or_default())?;
    let layers = table_layers(&tables)?;
    let block_records = records(sections.get("BLOCKS").copied().unwrap_or_default())?;
    let blocks = blocks(&block_records)?;
    let model_space = sections
        .get("ENTITIES")
        .ok_or_else(|| invalid("seção ENTITIES ausente."))?;
    let entities = records(model_space)?;
    let mut expander = Expander {
        blocks,
        layers,
        omissions: BTreeMap::new(),
        traces: Vec::new(),
        visited_entities: 0,
        fingerprint: Sha256::digest(bytes).into(),
    };
    expander.expand(&entities, None, true, &mut Vec::new())?;
    Ok(DxfImport {
        sha256: crate::canonical::hash_bytes(bytes),
        units,
        layers: expander.layers.into_values().collect(),
        traces: expander.traces,
        omissions: expander.omissions,
    })
}
