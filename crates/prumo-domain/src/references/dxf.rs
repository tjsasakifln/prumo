//! Bounded reader for ASCII DXF drawings used only as references.
//!
//! It reads the header units ($INSUNITS), the LAYER table (on/off/frozen) and
//! LINE, LWPOLYLINE, POLYLINE/VERTEX, CIRCLE, ARC, TEXT, MTEXT, DIMENSION and
//! INSERT with limited block nesting. Anything else is counted and reported,
//! never guessed. Units absent from the header stay absent: the user chooses.
use super::{
    Affine, DrawingUnit, Limits, NativeUnits, P2, Parsed, ParsedEntity, Primitive, SourceLayer,
};
use std::collections::{BTreeMap, BTreeSet};

/// Upper bound on records walked while expanding INSERTs (all levels).
const MAX_VISITED_RECORDS: usize = 400_000;

type Fields = Vec<(i32, String)>;

#[derive(Clone, Debug)]
struct Record {
    kind: String,
    fields: Fields,
    line: usize,
}

impl Record {
    fn text(&self, code: i32) -> Option<&str> {
        self.fields
            .iter()
            .find(|(c, _)| *c == code)
            .map(|(_, v)| v.as_str())
    }
    fn number(&self, code: i32) -> Result<Option<f64>, String> {
        self.text(code)
            .map(|value| number(value, self.line, code))
            .transpose()
    }
    fn required(&self, code: i32) -> Result<f64, String> {
        self.number(code)?.ok_or_else(|| {
            format!(
                "Entidade {} (linha {}) sem o código de grupo {code}.",
                self.kind, self.line
            )
        })
    }
    fn integer(&self, code: i32) -> Result<i64, String> {
        self.text(code).map_or(Ok(0), |value| {
            value.trim().parse::<i64>().map_err(|_| {
                format!(
                    "Valor inteiro inválido no código {code} da entidade {} (linha {}).",
                    self.kind, self.line
                )
            })
        })
    }
    fn layer(&self) -> String {
        self.text(8)
            .map(str::trim)
            .filter(|x| !x.is_empty())
            .unwrap_or("0")
            .to_owned()
    }
}

fn number(value: &str, line: usize, code: i32) -> Result<f64, String> {
    value
        .trim()
        .parse::<f64>()
        .ok()
        .filter(|x| x.is_finite() && x.abs() <= 1.0e12)
        .ok_or_else(|| {
            format!("Número inválido ou fora do domínio no código {code} (linha {line}).")
        })
}

fn decode_text(bytes: &[u8]) -> String {
    // DXF before R2007 is usually in a Windows code page. Without a code-page
    // table we keep ASCII exact and map other bytes as Latin-1; names may differ
    // from the author's display, which the report states.
    match std::str::from_utf8(bytes) {
        Ok(text) => text.to_owned(),
        Err(_) => bytes.iter().map(|b| *b as char).collect(),
    }
}

pub(super) fn parse(bytes: &[u8], limits: &Limits) -> Result<Parsed, String> {
    if bytes.starts_with(b"AutoCAD Binary DXF") {
        return Err(
            "DXF binário não é aceito nesta versão; exporte o desenho como DXF ASCII.".into(),
        );
    }
    let text = decode_text(bytes);
    let lines: Vec<&str> = text.split('\n').map(|x| x.trim_end_matches('\r')).collect();
    let mut lines = &lines[..];
    while lines.last().is_some_and(|x| x.trim().is_empty()) {
        lines = &lines[..lines.len() - 1];
    }
    if !lines.len().is_multiple_of(2) {
        return Err(
            "DXF malformado: número ímpar de linhas; cada código de grupo exige um valor.".into(),
        );
    }
    if lines.len() / 2 > limits.max_dxf_pairs {
        return Err(format!(
            "DXF excede o limite de {} pares de grupo.",
            limits.max_dxf_pairs
        ));
    }
    let mut pairs = Vec::with_capacity(lines.len() / 2);
    for (index, pair) in lines.chunks(2).enumerate() {
        let code = pair[0].trim().parse::<i32>().map_err(|_| {
            format!(
                "DXF malformado: código de grupo inválido na linha {}.",
                index * 2 + 1
            )
        })?;
        pairs.push((code, pair[1].to_owned(), index * 2 + 1));
    }
    let mut header_units: Option<i64> = None;
    let mut layers: BTreeMap<String, SourceLayer> = BTreeMap::new();
    let mut blocks: BTreeMap<String, (P2, Vec<Record>)> = BTreeMap::new();
    let mut entities: Vec<Record> = Vec::new();
    let mut eof = false;
    let mut i = 0;
    while i < pairs.len() {
        let (code, value, line) = (&pairs[i].0, pairs[i].1.trim(), pairs[i].2);
        match (*code, value) {
            (999, _) => i += 1,
            (0, "EOF") => {
                eof = true;
                break;
            }
            (0, "SECTION") => {
                let name = pairs
                    .get(i + 1)
                    .filter(|p| p.0 == 2)
                    .map(|p| p.1.trim().to_owned())
                    .ok_or_else(|| format!("DXF malformado: seção sem nome (linha {line})."))?;
                i += 2;
                let start = i;
                while i < pairs.len() && !(pairs[i].0 == 0 && pairs[i].1.trim() == "ENDSEC") {
                    i += 1;
                }
                if i >= pairs.len() {
                    return Err(format!(
                        "DXF malformado: seção {name} sem ENDSEC (linha {line})."
                    ));
                }
                let body = &pairs[start..i];
                i += 1;
                match name.as_str() {
                    "HEADER" => {
                        for (k, pair) in body.iter().enumerate() {
                            if pair.0 == 9 && pair.1.trim() == "$INSUNITS" {
                                let value =
                                    body.get(k + 1).filter(|p| p.0 == 70).ok_or_else(|| {
                                        format!("$INSUNITS sem valor (linha {}).", pair.2)
                                    })?;
                                header_units =
                                    Some(value.1.trim().parse::<i64>().map_err(|_| {
                                        format!("$INSUNITS inválido (linha {}).", value.2)
                                    })?);
                            }
                        }
                    }
                    "TABLES" => {
                        for record in records(body)? {
                            if record.kind == "LAYER" {
                                let name = record
                                    .text(2)
                                    .map(str::trim)
                                    .filter(|x| !x.is_empty())
                                    .ok_or_else(|| {
                                        format!("Camada sem nome (linha {}).", record.line)
                                    })?
                                    .to_owned();
                                let color = record.integer(62)?;
                                let flags = record.integer(70)?;
                                layers.insert(
                                    name.clone(),
                                    SourceLayer {
                                        name,
                                        off: color < 0,
                                        frozen: flags & 1 != 0,
                                        declared: true,
                                    },
                                );
                            }
                        }
                    }
                    "BLOCKS" => {
                        let list = records(body)?;
                        let mut k = 0;
                        while k < list.len() {
                            if list[k].kind == "BLOCK" {
                                let block = &list[k];
                                let name = block
                                    .text(2)
                                    .map(str::trim)
                                    .filter(|x| !x.is_empty())
                                    .ok_or_else(|| {
                                        format!("Bloco sem nome (linha {}).", block.line)
                                    })?
                                    .to_owned();
                                let base = [
                                    block.number(10)?.unwrap_or(0.0),
                                    block.number(20)?.unwrap_or(0.0),
                                ];
                                let mut inner = Vec::new();
                                k += 1;
                                while k < list.len() && list[k].kind != "ENDBLK" {
                                    inner.push(list[k].clone());
                                    k += 1;
                                }
                                if k >= list.len() {
                                    return Err(format!(
                                        "Bloco {name} sem ENDBLK (linha {}).",
                                        block.line
                                    ));
                                }
                                if blocks.insert(name.clone(), (base, inner)).is_some() {
                                    return Err(format!("Bloco {name} definido duas vezes."));
                                }
                            }
                            k += 1;
                        }
                    }
                    "ENTITIES" => entities = records(body)?,
                    _ => {}
                }
            }
            _ => {
                return Err(format!(
                    "DXF malformado: esperado SECTION ou EOF na linha {line}."
                ));
            }
        }
    }
    if !eof {
        return Err("DXF malformado ou truncado: marcador EOF ausente.".into());
    }
    let native = match header_units {
        None | Some(0) => NativeUnits::Missing {
            insunits: header_units,
        },
        Some(code) => match DrawingUnit::from_insunits(code) {
            Some(unit) => NativeUnits::Declared {
                unit,
                insunits: code,
            },
            None => NativeUnits::Missing {
                insunits: Some(code),
            },
        },
    };
    let mut context = Context {
        blocks: &blocks,
        limits,
        out: Vec::new(),
        points: 0,
        visited: 0,
        ignored: BTreeMap::new(),
        warnings: BTreeSet::new(),
        stack: Vec::new(),
    };
    context.emit(&entities, Affine::IDENTITY, None, 0)?;
    let mut warnings: Vec<String> = context.warnings.into_iter().collect();
    if let NativeUnits::Missing { insunits } = native {
        warnings.push(match insunits {
            None | Some(0) => "O DXF não declara unidade ($INSUNITS ausente ou 0). Escolha explicitamente a unidade do desenho ou calibre por duas distâncias; nenhuma unidade é suposta.".into(),
            Some(code) => format!("Unidade $INSUNITS={code} não suportada. Escolha explicitamente a unidade do desenho."),
        });
    }
    for (kind, count) in &context.ignored {
        warnings.push(format!(
            "{count} entidade(s) {kind} não importada(s) por não pertencerem ao recorte suportado."
        ));
    }
    let mut out = context.out;
    for entity in &out {
        layers
            .entry(entity.layer.clone())
            .or_insert_with(|| SourceLayer {
                name: entity.layer.clone(),
                off: false,
                frozen: false,
                declared: false,
            });
    }
    for (index, entity) in out.iter_mut().enumerate() {
        entity.index = index;
    }
    Ok(Parsed {
        entities: out,
        layers: layers.into_values().collect(),
        native,
        rasters: Vec::new(),
        warnings,
    })
}

fn records(body: &[(i32, String, usize)]) -> Result<Vec<Record>, String> {
    let mut out: Vec<Record> = Vec::new();
    for (code, value, line) in body {
        if *code == 0 {
            out.push(Record {
                kind: value.trim().to_owned(),
                fields: Vec::new(),
                line: *line,
            });
        } else if *code == 999 {
            continue;
        } else if let Some(record) = out.last_mut() {
            record.fields.push((*code, value.clone()));
        } else {
            return Err(format!(
                "DXF malformado: código {code} fora de entidade (linha {line})."
            ));
        }
    }
    Ok(out)
}

struct Context<'a> {
    blocks: &'a BTreeMap<String, (P2, Vec<Record>)>,
    limits: &'a Limits,
    out: Vec<ParsedEntity>,
    points: usize,
    /// Records walked, counting every block expansion: bounds the work of
    /// wide INSERT fan-out even when the blocks emit nothing.
    visited: usize,
    ignored: BTreeMap<String, usize>,
    warnings: BTreeSet<String>,
    stack: Vec<String>,
}

impl Context<'_> {
    fn push(&mut self, layer: String, primitive: Primitive) -> Result<(), String> {
        self.points += primitive.point_count();
        if self.out.len() >= self.limits.max_entities || self.points > self.limits.max_points {
            return Err(format!(
                "O desenho excede o limite de {} entidades ou {} pontos após expandir blocos.",
                self.limits.max_entities, self.limits.max_points
            ));
        }
        self.out.push(ParsedEntity {
            index: 0,
            layer,
            primitive,
        });
        Ok(())
    }

    fn emit(
        &mut self,
        records: &[Record],
        transform: Affine,
        insert_layer: Option<&str>,
        depth: usize,
    ) -> Result<(), String> {
        let mut k = 0;
        while k < records.len() {
            let record = &records[k];
            k += 1;
            self.visited += 1;
            if self.visited > MAX_VISITED_RECORDS {
                return Err(format!(
                    "Expansão de blocos excede {MAX_VISITED_RECORDS} registros percorridos; simplifique as inserções."
                ));
            }
            let mut layer = record.layer();
            if layer == "0"
                && let Some(parent) = insert_layer
            {
                layer = parent.to_owned();
            }
            match record.kind.as_str() {
                "LINE" => {
                    let a = transform.apply([record.required(10)?, record.required(20)?]);
                    let b = transform.apply([record.required(11)?, record.required(21)?]);
                    self.push(layer, Primitive::Line { a, b })?;
                }
                "LWPOLYLINE" => {
                    let mut points = Vec::new();
                    let mut pending_x = None;
                    for (code, value) in &record.fields {
                        match code {
                            10 => pending_x = Some(number(value, record.line, 10)?),
                            20 => {
                                let x = pending_x.take().ok_or_else(|| {
                                    format!("LWPOLYLINE com Y sem X (linha {}).", record.line)
                                })?;
                                points.push(transform.apply([x, number(value, record.line, 20)?]));
                            }
                            42 if number(value, record.line, 42)? != 0.0 => {
                                self.warnings.insert("Arcos de polilinha (bulge) foram representados pela corda; confira antes de converter.".into());
                            }
                            _ => {}
                        }
                    }
                    self.polyline(layer, points, record.integer(70)? & 1 != 0, record)?;
                }
                "POLYLINE" => {
                    let flags = record.integer(70)?;
                    let mut points = Vec::new();
                    while k < records.len() && records[k].kind == "VERTEX" {
                        let vertex = &records[k];
                        points.push(transform.apply([vertex.required(10)?, vertex.required(20)?]));
                        if vertex.number(42)?.unwrap_or(0.0) != 0.0 {
                            self.warnings.insert("Arcos de polilinha (bulge) foram representados pela corda; confira antes de converter.".into());
                        }
                        k += 1;
                    }
                    if k < records.len() && records[k].kind == "SEQEND" {
                        k += 1;
                    } else {
                        return Err(format!("POLYLINE sem SEQEND (linha {}).", record.line));
                    }
                    if flags & (16 | 64) != 0 {
                        *self.ignored.entry("POLYLINE de malha".into()).or_default() += 1;
                        continue;
                    }
                    self.polyline(layer, points, flags & 1 != 0, record)?;
                }
                "CIRCLE" => {
                    let center = [record.required(10)?, record.required(20)?];
                    let radius = positive(record.required(40)?, record)?;
                    self.arc(layer, transform, center, radius, 0.0, 360.0, true)?;
                }
                "ARC" => {
                    let center = [record.required(10)?, record.required(20)?];
                    let radius = positive(record.required(40)?, record)?;
                    let start = record.required(50)?;
                    let end = record.required(51)?;
                    self.arc(layer, transform, center, radius, start, end, false)?;
                }
                "TEXT" | "MTEXT" => {
                    let at = transform.apply([record.required(10)?, record.required(20)?]);
                    let height = record.number(40)?.unwrap_or(0.0).abs() * transform.mean_scale();
                    let mut value: String = record
                        .fields
                        .iter()
                        .filter(|(c, _)| *c == 3)
                        .map(|(_, v)| v.as_str())
                        .collect();
                    value.push_str(record.text(1).unwrap_or(""));
                    let value: String = value
                        .chars()
                        .filter(|c| !c.is_control())
                        .take(500)
                        .collect();
                    self.push(layer, Primitive::Text { at, height, value })?;
                }
                "DIMENSION" => {
                    let kind = record.integer(70)? & 7;
                    if kind > 1 {
                        *self
                            .ignored
                            .entry("DIMENSION angular, radial ou ordenada".into())
                            .or_default() += 1;
                        continue;
                    }
                    let a = [record.required(13)?, record.required(23)?];
                    let mut b = [record.required(14)?, record.required(24)?];
                    if kind == 0 {
                        // Rotated linear dimension: measured along code 50.
                        let angle = record.number(50)?.unwrap_or(0.0).to_radians();
                        let direction = [angle.cos(), angle.sin()];
                        let along = (b[0] - a[0]) * direction[0] + (b[1] - a[1]) * direction[1];
                        b = [a[0] + direction[0] * along, a[1] + direction[1] * along];
                    }
                    let measurement = record.number(42)?;
                    let text = record
                        .text(1)
                        .map(str::trim)
                        .filter(|x| !x.is_empty() && *x != "<>")
                        .map(|x| x.chars().filter(|c| !c.is_control()).take(80).collect());
                    let scale = transform.mean_scale();
                    self.push(
                        layer,
                        Primitive::Dimension {
                            a: transform.apply(a),
                            b: transform.apply(b),
                            measurement: measurement.map(|m| m * scale),
                            text,
                        },
                    )?;
                }
                "INSERT" => {
                    let name = record
                        .text(2)
                        .map(str::trim)
                        .ok_or_else(|| {
                            format!("INSERT sem nome de bloco (linha {}).", record.line)
                        })?
                        .to_owned();
                    if record.integer(70)?.max(1) > 1 || record.integer(71)?.max(1) > 1 {
                        self.warnings.insert(
                            "Inserções em matriz (MINSERT) foram lidas como uma única ocorrência."
                                .into(),
                        );
                    }
                    let blocks = self.blocks;
                    let Some((base, inner)) = blocks.get(&name) else {
                        return Err(format!(
                            "INSERT referencia o bloco inexistente {name} (linha {}).",
                            record.line
                        ));
                    };
                    if depth + 1 > self.limits.max_block_depth {
                        return Err(format!(
                            "Aninhamento de blocos excede o limite de {} níveis ({name}).",
                            self.limits.max_block_depth
                        ));
                    }
                    if self.stack.contains(&name) {
                        return Err(format!("Bloco recursivo: {name} insere a si mesmo."));
                    }
                    let sx = record.number(41)?.unwrap_or(1.0);
                    let sy = record.number(42)?.unwrap_or(1.0);
                    if sx == 0.0 || sy == 0.0 {
                        return Err(format!(
                            "INSERT {name} com escala nula (linha {}).",
                            record.line
                        ));
                    }
                    let rotation = record.number(50)?.unwrap_or(0.0);
                    let position = [
                        record.number(10)?.unwrap_or(0.0),
                        record.number(20)?.unwrap_or(0.0),
                    ];
                    let local = Affine::translate([-base[0], -base[1]])
                        .then(Affine::scale(sx, sy))
                        .then(Affine::rotate(rotation.to_radians()))
                        .then(Affine::translate(position));
                    self.stack.push(name);
                    self.emit(inner, local.then(transform), Some(&layer), depth + 1)?;
                    self.stack.pop();
                }
                "VERTEX" | "SEQEND" => {
                    return Err(format!(
                        "{} fora de POLYLINE (linha {}).",
                        record.kind, record.line
                    ));
                }
                other => {
                    *self.ignored.entry(other.to_owned()).or_default() += 1;
                }
            }
        }
        Ok(())
    }

    fn polyline(
        &mut self,
        layer: String,
        points: Vec<P2>,
        closed: bool,
        record: &Record,
    ) -> Result<(), String> {
        if points.len() < 2 {
            return Err(format!(
                "{} com menos de dois vértices (linha {}).",
                record.kind, record.line
            ));
        }
        if points.len() == 2 && !closed {
            return self.push(
                layer,
                Primitive::Line {
                    a: points[0],
                    b: points[1],
                },
            );
        }
        self.push(layer, Primitive::Polyline { points, closed })
    }

    #[allow(clippy::too_many_arguments)]
    fn arc(
        &mut self,
        layer: String,
        transform: Affine,
        center: P2,
        radius: f64,
        start: f64,
        end: f64,
        full: bool,
    ) -> Result<(), String> {
        if let Some((scale, rotation)) = transform.similarity() {
            let center = transform.apply(center);
            let radius = radius * scale;
            if full {
                return self.push(layer, Primitive::Circle { center, radius });
            }
            let turn = rotation.to_degrees();
            return self.push(
                layer,
                Primitive::Arc {
                    center,
                    radius,
                    start_degrees: start + turn,
                    end_degrees: end + turn,
                },
            );
        }
        // Non-uniform or mirrored insertion: the curve is no longer a circle in
        // drawing space. Keep its exact images at 64 stations per turn.
        let mut sweep = if full {
            360.0
        } else {
            (end - start).rem_euclid(360.0)
        };
        if sweep == 0.0 {
            sweep = 360.0;
        }
        let steps = ((sweep / 360.0 * 64.0).ceil() as usize).max(2);
        let points: Vec<P2> = (0..=steps)
            .take(if full { steps } else { steps + 1 })
            .map(|i| {
                let angle = (start + sweep * i as f64 / steps as f64).to_radians();
                transform.apply([
                    center[0] + radius * angle.cos(),
                    center[1] + radius * angle.sin(),
                ])
            })
            .collect();
        self.warnings.insert("Círculos e arcos em blocos com escala não uniforme ou espelhados foram discretizados em 64 trechos por volta.".into());
        self.push(
            layer,
            Primitive::Polyline {
                points,
                closed: full,
            },
        )
    }
}

fn positive(value: f64, record: &Record) -> Result<f64, String> {
    if value > 0.0 {
        Ok(value)
    } else {
        Err(format!(
            "{} com raio não positivo (linha {}).",
            record.kind, record.line
        ))
    }
}
