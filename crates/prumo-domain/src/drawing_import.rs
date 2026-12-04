//! PRU-017: importação de PDF vetorial, PDF raster e imagem PNG ou JPEG como
//! referência calibrada, e promoção de contornos fechados a lajes editáveis.
use crate::precalculation::{
    Calibration, DrawingReference, PrecalculationState, ReferenceFormat, ReferenceTrace,
};
use crate::raster_reference::{self, AffineFit, ControlPoint, Raster, VectorizeOptions};
use crate::{DomainError, Project, validate_name};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use uuid::Uuid;

/// Limite do arquivo codificado em base64 dentro de um comando.
pub const MAX_DRAWING_FILE_BYTES: usize = 16 * 1024 * 1024;

fn invalid(message: impl Into<String>) -> DomainError {
    DomainError::InvalidModel(message.into())
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct TraceProposal {
    /// Fração de pixels escuros na faixa que originou a proposta (0 a 1).
    #[serde(deserialize_with = "crate::numeric::scalar")]
    pub confidence: f64,
    /// Diferença geométrica possível entre a proposta e o traço, na unidade do desenho.
    #[serde(deserialize_with = "crate::numeric::scalar")]
    pub difference: f64,
    /// Forma reconhecida: faixa ortogonal, segmento inclinado ou corda de arco.
    #[serde(default)]
    pub shape: raster_reference::ProposalShape,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct DrawingFileRecord {
    pub format: ReferenceFormat,
    pub byte_length: usize,
    /// "pt" para PDF (1/72 pol vezes UserUnit) ou "px" para imagem.
    pub drawing_unit: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub page_size: Option<[f64; 2]>,
    /// PDF: página lida, total de páginas e giro de exibição aplicado.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pdf_page: Option<PdfPageRecord>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub raster_size_px: Option<[u32; 2]>,
    pub layers: Vec<String>,
    pub omissions: BTreeMap<String, usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fit: Option<AffineFit>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vectorized: Option<VectorizeOptions>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub proposals: BTreeMap<Uuid, TraceProposal>,
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct PdfPageRecord {
    pub page: u32,
    pub page_count: u32,
    pub rotation_degrees: u16,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ContourRecord {
    pub object_id: Uuid,
    pub reference_id: Uuid,
    pub reference_sha256: String,
    pub trace_ids: Vec<Uuid>,
}

pub fn decode_base64(text: &str) -> Result<Vec<u8>, DomainError> {
    let mut out = Vec::with_capacity(text.len() * 3 / 4);
    let mut buffer = 0u32;
    let mut bits = 0;
    let mut padding = 0;
    for byte in text.bytes() {
        let value = match byte {
            b'A'..=b'Z' => byte - b'A',
            b'a'..=b'z' => byte - b'a' + 26,
            b'0'..=b'9' => byte - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            b'=' => {
                padding += 1;
                continue;
            }
            b' ' | b'\n' | b'\r' | b'\t' => continue,
            _ => return Err(invalid("Conteúdo base64 inválido.")),
        };
        if padding > 0 {
            return Err(invalid("Conteúdo base64 com dados após o preenchimento."));
        }
        buffer = (buffer << 6) | u32::from(value);
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((buffer >> bits) as u8);
            buffer &= (1 << bits) - 1;
        }
        if out.len() > MAX_DRAWING_FILE_BYTES {
            return Err(invalid("O arquivo excede 16 MiB."));
        }
    }
    if padding > 2 || buffer != 0 {
        return Err(invalid("Conteúdo base64 truncado."));
    }
    Ok(out)
}

fn trace_id(sha: &str, index: usize) -> Uuid {
    let hash = crate::canonical::hash_bytes(format!("{sha}:{index}").as_bytes());
    let mut bytes = [0u8; 16];
    for (i, byte) in bytes.iter_mut().enumerate() {
        *byte = u8::from_str_radix(&hash[2 * i..2 * i + 2], 16).expect("sha hex");
    }
    bytes[6] = (bytes[6] & 0x0f) | 0x50;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    Uuid::from_bytes(bytes)
}

pub struct DrawingFileInput {
    pub id: Uuid,
    pub label: String,
    pub format: ReferenceFormat,
    pub source_base64: String,
    pub expected_sha256: Option<String>,
    pub calibration: Calibration,
    pub origin_m: [f64; 3],
    pub control_points: Vec<ControlPoint>,
    pub residual_limit_m: Option<f64>,
    pub vectorize: Option<VectorizeOptions>,
    /// Página do PDF, a partir de 1; ausente lê a primeira.
    pub page: Option<u32>,
}

/// Mapeia pixels (Y para baixo) para a unidade do desenho (Y para cima).
type PixelMap = Box<dyn Fn([f64; 2]) -> [f64; 2]>;

pub(crate) fn import_drawing_file(
    state: &mut PrecalculationState,
    input: DrawingFileInput,
) -> Result<DrawingReference, DomainError> {
    validate_name(&input.label)?;
    let bytes = decode_base64(&input.source_base64)?;
    let sha256 = crate::canonical::hash_bytes(&bytes);
    let mut layers = Vec::new();
    let mut omissions = BTreeMap::new();
    let mut traces = Vec::new();
    let mut page_size = None;
    let mut pdf_page = None;
    let mut raster: Option<(Raster, PixelMap)> = None;
    let drawing_unit;
    match input.format {
        ReferenceFormat::Dxf => {
            return Err(invalid("Use a importação DXF própria para arquivos DXF."));
        }
        ReferenceFormat::PdfVector | ReferenceFormat::PdfRaster => {
            let reading = crate::pdf_reference::read_pdf_page(&bytes, input.page.unwrap_or(1))
                .map_err(|e| invalid(format!("PDF recusado: {e}")))?;
            pdf_page = Some(PdfPageRecord {
                page: reading.page,
                page_count: reading.page_count,
                rotation_degrees: reading.rotation_degrees,
            });
            let detected = match reading.kind {
                crate::pdf_reference::PdfKind::Vector => ReferenceFormat::PdfVector,
                crate::pdf_reference::PdfKind::Raster => ReferenceFormat::PdfRaster,
            };
            if detected != input.format {
                return Err(invalid(format!(
                    "O PDF foi identificado como {detected:?}, não {:?}. Confira o tipo de referência.",
                    input.format
                )));
            }
            drawing_unit = "pt";
            page_size = Some([reading.page_width_pt, reading.page_height_pt]);
            layers = reading.layers.iter().cloned().collect();
            omissions = reading.omissions.clone();
            if reading.segments.len() > 2_000 {
                return Err(invalid(format!(
                    "O PDF tem {} traços; o limite por referência é 2 000. Recorte a página.",
                    reading.segments.len()
                )));
            }
            for (index, segment) in reading.segments.iter().enumerate() {
                traces.push(ReferenceTrace {
                    id: trace_id(&sha256, index),
                    layer: segment.layer.clone(),
                    a: [segment.a[0], segment.a[1], 0.0],
                    b: [segment.b[0], segment.b[1], 0.0],
                    visible: true,
                });
            }
            if detected == ReferenceFormat::PdfRaster {
                if reading.images.len() > 1 {
                    *omissions.entry("imagens_adicionais".into()).or_default() +=
                        reading.images.len() - 1;
                }
                let image = &reading.images[0];
                match &image.luma {
                    Some(luma) => {
                        let (w, h) = (f64::from(image.width_px), f64::from(image.height_px));
                        let m = image.matrix;
                        raster = Some((
                            Raster {
                                width: image.width_px,
                                height: image.height_px,
                                luma: luma.clone(),
                            },
                            Box::new(move |p: [f64; 2]| {
                                let (u, v) = (p[0] / w, 1.0 - p[1] / h);
                                [m[0] * u + m[2] * v + m[4], m[1] * u + m[3] * v + m[5]]
                            }),
                        ));
                    }
                    None => {
                        *omissions
                            .entry(format!("imagem_nao_decodificada_{}", image.filter))
                            .or_default() += 1;
                    }
                }
            }
        }
        ReferenceFormat::Image => {
            if input.page.is_some() {
                return Err(invalid("A escolha de página vale somente para PDF."));
            }
            drawing_unit = "px";
            let decoded = raster_reference::decode_image(&bytes)?;
            let h = f64::from(decoded.height);
            raster = Some((decoded, Box::new(move |p: [f64; 2]| [p[0], h - p[1]])));
        }
    }
    let mut proposals = BTreeMap::new();
    let mut raster_size_px = None;
    if let Some((raster, map)) = &raster {
        raster_size_px = Some([raster.width, raster.height]);
        if let Some(options) = &input.vectorize {
            let vectorization = raster_reference::vectorize(raster, options)?;
            if vectorization.unrecognized > 0 {
                *omissions
                    .entry("componente_nao_vetorizado".into())
                    .or_default() += vectorization.unrecognized;
            }
            // Diferença convertida para a unidade do desenho pela maior escala local do mapa.
            let unit = {
                let o = map([0.0, 0.0]);
                let x = map([1.0, 0.0]);
                let y = map([0.0, 1.0]);
                (x[0] - o[0])
                    .hypot(x[1] - o[1])
                    .max((y[0] - o[0]).hypot(y[1] - o[1]))
            };
            for (index, proposal) in vectorization.proposals.into_iter().enumerate() {
                let a = map(proposal.a_px);
                let b = map(proposal.b_px);
                let shape = match proposal.shape {
                    raster_reference::ProposalShape::Inclined { .. } => {
                        raster_reference::ProposalShape::Inclined {
                            angle_degrees: (b[1] - a[1])
                                .atan2(b[0] - a[0])
                                .to_degrees()
                                .rem_euclid(180.0),
                        }
                    }
                    raster_reference::ProposalShape::PolylineSegment {
                        polyline,
                        segment,
                        segments,
                        ..
                    } => raster_reference::ProposalShape::PolylineSegment {
                        polyline,
                        segment,
                        segments,
                        angle_degrees: (b[1] - a[1])
                            .atan2(b[0] - a[0])
                            .to_degrees()
                            .rem_euclid(180.0),
                    },
                    raster_reference::ProposalShape::ArcChord {
                        arc,
                        chord,
                        chords,
                        radius,
                        sweep_degrees,
                    } => raster_reference::ProposalShape::ArcChord {
                        arc,
                        chord,
                        chords,
                        radius: radius * unit,
                        sweep_degrees,
                    },
                    other => other,
                };
                let id = trace_id(&sha256, 100_000 + index);
                traces.push(ReferenceTrace {
                    id,
                    layer: "Vetorização assistida".into(),
                    a: [a[0], a[1], 0.0],
                    b: [b[0], b[1], 0.0],
                    visible: true,
                });
                proposals.insert(
                    id,
                    TraceProposal {
                        confidence: proposal.confidence,
                        difference: proposal.half_width_px * unit,
                        shape,
                    },
                );
            }
            if traces.len() > 2_000 {
                return Err(invalid(
                    "A referência excede 2 000 traços; aumente o limiar ou o comprimento mínimo.",
                ));
            }
        }
    } else if input.vectorize.is_some() {
        return Err(invalid(
            "A vetorização assistida exige imagem decodificável (PNG, JPEG ou imagem PDF em tons de cinza ou RGB).",
        ));
    }
    let fit = if input.control_points.is_empty() {
        None
    } else {
        Some(raster_reference::fit_affine(
            &input.control_points,
            input
                .residual_limit_m
                .ok_or_else(|| invalid("Informe o resíduo admissível dos pontos de controle."))?,
        )?)
    };
    let reference = DrawingReference {
        id: input.id,
        label: input.label,
        format: input.format,
        sha256,
        calibration: input.calibration,
        origin_m: input.origin_m,
        traces,
    };
    state.drawing_files.insert(
        input.id,
        DrawingFileRecord {
            format: input.format,
            byte_length: bytes.len(),
            drawing_unit: drawing_unit.into(),
            page_size,
            pdf_page,
            raster_size_px,
            layers,
            omissions,
            fit,
            vectorized: input.vectorize,
            proposals,
        },
    );
    Ok(reference)
}

/// Uma referência raster só gera peças após conferência por pontos de controle sem deformação.
pub(crate) fn ensure_promotable(
    state: &PrecalculationState,
    reference_id: Uuid,
) -> Result<(), DomainError> {
    let Some(record) = state.drawing_files.get(&reference_id) else {
        return Ok(());
    };
    match (&record.fit, record.format) {
        (Some(fit), _) if fit.deformed => Err(invalid(format!(
            "Referência deformada: {} Corrija a imagem ou os pontos de controle antes de promover.",
            fit.reasons.join(" ")
        ))),
        (None, ReferenceFormat::PdfRaster | ReferenceFormat::Image) => Err(invalid(
            "Confira a imagem com pelo menos três pontos de controle antes de promover peças.",
        )),
        _ => Ok(()),
    }
}

pub struct ContourInput {
    pub reference_id: Uuid,
    pub trace_ids: Vec<Uuid>,
    pub name: String,
    pub material_id: Uuid,
    pub thickness_m: f64,
}

/// Promove uma sequência fechada de traços a laje maciça editável.
pub(crate) fn promote_contour(
    project: &mut Project,
    state: &mut PrecalculationState,
    input: ContourInput,
    actor: &str,
    revision: u64,
) -> Result<Uuid, DomainError> {
    let ContourInput {
        reference_id,
        trace_ids,
        name,
        material_id,
        thickness_m,
    } = input;
    let trace_ids = trace_ids.as_slice();
    validate_name(&name)?;
    ensure_promotable(state, reference_id)?;
    let drawing = state
        .drawings
        .iter()
        .find(|d| d.id == reference_id)
        .ok_or(DomainError::UnknownReference(reference_id))?;
    let (scale, _, discrepancy) = drawing.calibration.factors()?;
    if discrepancy > 0.01 {
        return Err(invalid(
            "Escalas discrepantes em mais de 1%. Corrija a referência antes da promoção.",
        ));
    }
    if trace_ids.len() < 3 || trace_ids.len() > 512 {
        return Err(invalid("O contorno exige de 3 a 512 traços."));
    }
    let traces: Vec<&ReferenceTrace> = trace_ids
        .iter()
        .map(|id| {
            drawing
                .traces
                .iter()
                .find(|t| t.id == *id && t.visible)
                .ok_or(DomainError::UnknownReference(*id))
        })
        .collect::<Result<_, _>>()?;
    let extent = traces
        .iter()
        .flat_map(|t| [t.a, t.b])
        .flat_map(|p| [p[0].abs(), p[1].abs()])
        .fold(1.0_f64, f64::max);
    let tolerance = extent * 1e-9;
    let same = |p: [f64; 3], q: [f64; 3]| (p[0] - q[0]).hypot(p[1] - q[1]) <= tolerance;
    // Encadeia os traços na ordem dada, aceitando sentido invertido.
    let mut vertices = Vec::new();
    let (first, second) = (traces[0], traces[1]);
    let mut current = if same(first.b, second.a) || same(first.b, second.b) {
        vertices.push(first.a);
        first.b
    } else if same(first.a, second.a) || same(first.a, second.b) {
        vertices.push(first.b);
        first.a
    } else {
        return Err(invalid(format!(
            "Traços {} e {} não se tocam; o contorno não é contínuo.",
            first.id, second.id
        )));
    };
    for trace in &traces[1..] {
        vertices.push(current);
        current = if same(trace.a, current) {
            trace.b
        } else if same(trace.b, current) {
            trace.a
        } else {
            return Err(invalid(format!(
                "Traço {} não continua o contorno; o contorno não é contínuo.",
                trace.id
            )));
        };
    }
    if !same(current, vertices[0]) {
        return Err(invalid("O contorno não fecha sobre o primeiro vértice."));
    }
    let mapped: Vec<[f64; 3]> = vertices
        .iter()
        .map(|p| {
            [
                drawing.origin_m[0] + p[0] * scale,
                drawing.origin_m[1] + p[1] * scale,
                drawing.origin_m[2],
            ]
        })
        .collect();
    let origin = mapped[0];
    let outline = mapped
        .iter()
        .map(|p| crate::surfaces::LocalPoint::new(p[0] - origin[0], p[1] - origin[1]))
        .collect();
    let sha = drawing.sha256.clone();
    let format = drawing.format;
    let object_id = crate::surfaces::put_surface(
        project,
        None,
        crate::surfaces::SurfaceSpec {
            name,
            role: crate::model::PhysicalRole::AnalyticalSource,
            material_id: Some(material_id),
            environment_id: None,
            frame: crate::surfaces::SurfaceFrame {
                origin_m: crate::units::Point3::try_from(origin)?,
                ..crate::surfaces::SurfaceFrame::default()
            },
            kind: crate::surfaces::SurfaceKind::SolidSlab {},
            outline,
            openings: vec![],
            thickness_m,
            regions: vec![],
            supports: vec![],
            edge_conditions: vec![],
        },
        actor,
        revision,
    )?;
    project
        .model
        .identities
        .get_mut(&object_id)
        .ok_or(DomainError::UnknownReference(object_id))?
        .origin = crate::identity::SourceOrigin::Imported {
        system: format!("{format:?}"),
        reference: sha.clone(),
        external_id: format!("contorno:{}+{}", trace_ids[0], trace_ids.len() - 1),
    };
    state.contours.push(ContourRecord {
        object_id,
        reference_id,
        reference_sha256: sha,
        trace_ids: trace_ids.to_vec(),
    });
    Ok(object_id)
}
