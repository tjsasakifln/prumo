//! PRU-017: CAD, PDF and image references with checkable scale.
//!
//! A reference is context, never structure. Its authorised original is kept
//! byte for byte (base64 in the project extension, with SHA-256) and parsed on
//! demand by bounded Rust readers. The original coordinates are never rewritten:
//! units, scale, calibration, placement and layer visibility are separate,
//! traceable data. Nothing here creates an analytical element; only an explicit
//! conversion, after a dimensional preview, creates parametric pieces through
//! the ordinary framing and surface commands. Those pieces stay "modelled, not
//! calculated" and carry the reference hash and entity indices as their origin.
mod codec;
mod dxf;
mod pdf;
mod raster;

pub use codec::{decode as decode_base64, encode as encode_base64};
pub use raster::{TraceDirection, VectorizeOptions};

use crate::catalogue::{self, CatalogPayload, SectionShape};
use crate::framing::{
    FramingEdit, FramingInput, MemberKind, MemberPath, SectionAlignment, SectionStation,
    SectionVariation,
};
use crate::identity::SourceOrigin;
use crate::layout::LayoutPoint;
use crate::model::{PhysicalRole, record_identity};
use crate::surfaces::{LocalPoint, SurfaceFrame, SurfaceKind, SurfaceSpec};
use crate::units::{Point3, PointInput};
use crate::{DomainError, LengthUnit, Project, validate_name};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use uuid::Uuid;

pub const REFERENCES_KEY: &str = "prumo.references.v1";
pub const PARSER_VERSION: &str = "prumo-referencias-1";
/// Original bytes per reference. Larger drawings need the package blob store
/// planned for a later issue; they are refused, never truncated.
pub const MAX_SOURCE_BYTES: usize = 1024 * 1024;
pub const MAX_TOTAL_SOURCE_BYTES: usize = 4 * 1024 * 1024;
pub const MAX_REFERENCES: usize = 32;
pub const MAX_CHECKS: usize = 64;
pub const MAX_TRACES: usize = 2_000;
pub const MAX_CONVERSION_ITEMS: usize = 256;
pub const MAX_INSPECTED_ENTITIES: usize = 5_000;
/// Relative difference above which a dimension check is reported as divergent.
/// Fixed before any comparison; it is a reading limit, not an engineering tolerance.
pub const CHECK_LIMIT: f64 = 0.01;
/// Relative difference between scales in two directions reported as distortion.
pub const ANISOTROPY_LIMIT: f64 = 0.01;
/// Minimum normalised determinant for two distances to be independent (1 for
/// orthogonal axis-aligned distances, 0 for parallel or both at 45 degrees).
pub const INDEPENDENCE_LIMIT: f64 = 0.25;
/// Relative difference between a drawn outline and the chosen section.
pub const CONVERSION_LIMIT: f64 = 0.02;
/// One PDF point (1/72 inch) on paper, in metres.
pub const PDF_POINT_M: f64 = 0.0254 / 72.0;
pub const TRACE_LAYER: &str = "Vetorização aceita";

fn invalid(message: impl Into<String>) -> DomainError {
    DomainError::InvalidModel(message.into())
}

/// Resource limits applied by every reader. They are fixed constants of this
/// version; a file above any of them is refused with the limit in the message.
#[derive(Clone, Debug)]
pub struct Limits {
    pub max_source_bytes: usize,
    pub max_entities: usize,
    pub max_points: usize,
    pub max_dxf_pairs: usize,
    pub max_block_depth: usize,
    pub max_decompressed_bytes: usize,
    pub max_pdf_objects: usize,
    pub max_operations: usize,
    pub max_raster_side: u32,
    pub max_pixels: usize,
}
pub const LIMITS: Limits = Limits {
    max_source_bytes: MAX_SOURCE_BYTES,
    max_entities: 20_000,
    max_points: 200_000,
    max_dxf_pairs: 2_000_000,
    max_block_depth: 8,
    max_decompressed_bytes: 32 * 1024 * 1024,
    max_pdf_objects: 50_000,
    max_operations: 1_000_000,
    max_raster_side: 8_192,
    max_pixels: 16 * 1024 * 1024,
};

pub type P2 = [f64; 2];

/// 2D affine map in the PDF convention: x' = a x + c y + e, y' = b x + d y + f.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Affine(pub [f64; 6]);
impl Affine {
    pub const IDENTITY: Self = Self([1.0, 0.0, 0.0, 1.0, 0.0, 0.0]);
    pub fn translate(t: P2) -> Self {
        Self([1.0, 0.0, 0.0, 1.0, t[0], t[1]])
    }
    pub fn scale(sx: f64, sy: f64) -> Self {
        Self([sx, 0.0, 0.0, sy, 0.0, 0.0])
    }
    pub fn rotate(angle: f64) -> Self {
        let (s, c) = angle.sin_cos();
        Self([c, s, -s, c, 0.0, 0.0])
    }
    pub fn apply(&self, p: P2) -> P2 {
        let [a, b, c, d, e, f] = self.0;
        [a * p[0] + c * p[1] + e, b * p[0] + d * p[1] + f]
    }
    pub fn linear(&self, p: P2) -> P2 {
        let [a, b, c, d, ..] = self.0;
        [a * p[0] + c * p[1], b * p[0] + d * p[1]]
    }
    /// `self` first, then `outer`.
    pub fn then(self, outer: Self) -> Self {
        let [a, b, c, d, e, f] = self.0;
        let [aa, bb, cc, dd, ee, ff] = outer.0;
        Self([
            a * aa + b * cc,
            a * bb + b * dd,
            c * aa + d * cc,
            c * bb + d * dd,
            e * aa + f * cc + ee,
            e * bb + f * dd + ff,
        ])
    }
    pub fn mean_scale(&self) -> f64 {
        let [a, b, c, d, ..] = self.0;
        (a * d - b * c).abs().sqrt()
    }
    /// Uniform scale and rotation, if the map is a direct similarity.
    pub fn similarity(&self) -> Option<(f64, f64)> {
        let [a, b, c, d, ..] = self.0;
        let s1 = a.hypot(b);
        let s2 = c.hypot(d);
        let det = a * d - b * c;
        let orthogonal = (a * c + b * d).abs() <= 1e-12 * s1 * s2;
        (det > 0.0 && orthogonal && (s1 - s2).abs() <= 1e-12 * s1.max(s2)).then(|| (s1, b.atan2(a)))
    }
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Primitive {
    Line {
        a: P2,
        b: P2,
    },
    Polyline {
        points: Vec<P2>,
        closed: bool,
    },
    Circle {
        center: P2,
        radius: f64,
    },
    Arc {
        center: P2,
        radius: f64,
        start_degrees: f64,
        end_degrees: f64,
    },
    Text {
        at: P2,
        height: f64,
        value: String,
    },
    /// Linear dimension: definition points and the annotated value in drawing units.
    Dimension {
        a: P2,
        b: P2,
        measurement: Option<f64>,
        text: Option<String>,
    },
    /// Raster placed on the drawing: pixel (column, row) edge coordinates map to
    /// origin + u * column / width + v * (1 - row / height).
    Image {
        origin: P2,
        u: P2,
        v: P2,
        width_px: u32,
        height_px: u32,
        raster: Option<usize>,
    },
}
impl Primitive {
    pub fn point_count(&self) -> usize {
        match self {
            Primitive::Polyline { points, .. } => points.len(),
            Primitive::Line { .. } | Primitive::Dimension { .. } => 2,
            _ => 1,
        }
    }
    pub fn kind(&self) -> &'static str {
        match self {
            Primitive::Line { .. } => "line",
            Primitive::Polyline { .. } => "polyline",
            Primitive::Circle { .. } => "circle",
            Primitive::Arc { .. } => "arc",
            Primitive::Text { .. } => "text",
            Primitive::Dimension { .. } => "dimension",
            Primitive::Image { .. } => "image",
        }
    }
    /// Characteristic points in drawing coordinates (for display and placement).
    pub fn key_points(&self) -> Vec<P2> {
        match self {
            Primitive::Line { a, b } | Primitive::Dimension { a, b, .. } => vec![*a, *b],
            Primitive::Polyline { points, .. } => points.clone(),
            Primitive::Circle { center, .. } => vec![*center],
            Primitive::Arc {
                center,
                radius,
                start_degrees,
                end_degrees,
            } => {
                let at = |deg: f64| {
                    let (s, c) = deg.to_radians().sin_cos();
                    [center[0] + radius * c, center[1] + radius * s]
                };
                vec![at(*start_degrees), at(*end_degrees)]
            }
            Primitive::Text { at, .. } => vec![*at],
            Primitive::Image { origin, u, v, .. } => vec![
                *origin,
                [origin[0] + u[0], origin[1] + u[1]],
                [origin[0] + u[0] + v[0], origin[1] + u[1] + v[1]],
                [origin[0] + v[0], origin[1] + v[1]],
            ],
        }
    }
}

#[derive(Clone, Debug)]
pub(crate) struct ParsedEntity {
    pub index: usize,
    pub layer: String,
    pub primitive: Primitive,
}
#[derive(Clone, Debug)]
pub(crate) struct SourceLayer {
    pub name: String,
    pub off: bool,
    pub frozen: bool,
    pub declared: bool,
}
#[derive(Clone, Debug)]
pub(crate) struct Raster {
    pub width: u32,
    pub height: u32,
    pub gray: Vec<u8>,
}
#[derive(Clone, Debug)]
pub(crate) struct Parsed {
    pub entities: Vec<ParsedEntity>,
    pub layers: Vec<SourceLayer>,
    pub native: NativeUnits,
    pub rasters: Vec<Raster>,
    pub warnings: Vec<String>,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum DrawingUnit {
    Millimetre,
    Centimetre,
    Decimetre,
    Metre,
    Kilometre,
    Inch,
    Foot,
}
impl DrawingUnit {
    pub const ALL: [DrawingUnit; 7] = [
        DrawingUnit::Millimetre,
        DrawingUnit::Centimetre,
        DrawingUnit::Decimetre,
        DrawingUnit::Metre,
        DrawingUnit::Kilometre,
        DrawingUnit::Inch,
        DrawingUnit::Foot,
    ];
    pub const fn metres(self) -> f64 {
        match self {
            DrawingUnit::Millimetre => 0.001,
            DrawingUnit::Centimetre => 0.01,
            DrawingUnit::Decimetre => 0.1,
            DrawingUnit::Metre => 1.0,
            DrawingUnit::Kilometre => 1000.0,
            DrawingUnit::Inch => 0.0254,
            DrawingUnit::Foot => 0.3048,
        }
    }
    pub const fn symbol(self) -> &'static str {
        match self {
            DrawingUnit::Millimetre => "mm",
            DrawingUnit::Centimetre => "cm",
            DrawingUnit::Decimetre => "dm",
            DrawingUnit::Metre => "m",
            DrawingUnit::Kilometre => "km",
            DrawingUnit::Inch => "pol",
            DrawingUnit::Foot => "pé",
        }
    }
    /// DXF $INSUNITS codes with an exact metric definition.
    pub const fn from_insunits(code: i64) -> Option<Self> {
        Some(match code {
            1 => DrawingUnit::Inch,
            2 => DrawingUnit::Foot,
            4 => DrawingUnit::Millimetre,
            5 => DrawingUnit::Centimetre,
            6 => DrawingUnit::Metre,
            7 => DrawingUnit::Kilometre,
            14 => DrawingUnit::Decimetre,
            _ => return None,
        })
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum NativeUnits {
    /// Unit declared by the DXF header.
    Declared { unit: DrawingUnit, insunits: i64 },
    /// DXF without a supported $INSUNITS: an explicit choice is required.
    Missing { insunits: Option<i64> },
    /// PDF user space: points on paper. The drawing scale is not in the file.
    PdfPoint { page: usize, page_count: usize },
    /// Raster pixels without physical size.
    Pixel { width: u32, height: u32 },
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ReferenceFormat {
    Dxf,
    Pdf,
    Png,
    Jpeg,
}
impl ReferenceFormat {
    pub fn detect(bytes: &[u8]) -> Result<Self, DomainError> {
        if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
            return Ok(Self::Png);
        }
        if bytes[..bytes.len().min(1024)]
            .windows(5)
            .any(|w| w == b"%PDF-")
        {
            return Ok(Self::Pdf);
        }
        if bytes.starts_with(b"\xff\xd8\xff") {
            return Ok(Self::Jpeg);
        }
        let head = String::from_utf8_lossy(&bytes[..bytes.len().min(4096)]);
        let mut lines = head.lines().map(str::trim).filter(|l| !l.is_empty());
        if bytes.starts_with(b"AutoCAD Binary DXF")
            || (lines.next() == Some("0") && matches!(lines.next(), Some("SECTION")))
            || head.trim_start().starts_with("999")
        {
            return Ok(Self::Dxf);
        }
        Err(invalid(
            "Formato de referência não reconhecido. Aceitos: DXF ASCII, PDF, PNG e JPEG.",
        ))
    }
    pub const fn media_type(self) -> &'static str {
        match self {
            Self::Dxf => "image/vnd.dxf",
            Self::Pdf => "application/pdf",
            Self::Png => "image/png",
            Self::Jpeg => "image/jpeg",
        }
    }
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct LengthValue {
    #[serde(deserialize_with = "crate::numeric::scalar")]
    pub value: f64,
    pub unit: LengthUnit,
}
impl LengthValue {
    pub const fn metres(value: f64) -> Self {
        Self {
            value,
            unit: LengthUnit::Metre,
        }
    }
    pub fn to_metres(self) -> f64 {
        self.value * self.unit.metres_per_unit()
    }
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct OriginalFile {
    pub file_name: String,
    pub media_type: String,
    pub byte_len: u64,
    pub sha256: String,
    /// The authorised original, byte for byte. Empty only in change summaries.
    pub content_base64: String,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct LayerState {
    pub name: String,
    pub visible: bool,
    pub source_off: bool,
    pub source_frozen: bool,
    /// Present in the source layer table (DXF) or optional content (PDF).
    pub declared: bool,
    pub entities: usize,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum CalibrationMode {
    /// One scale for both directions. Divergent distances are reported.
    Uniform,
    /// Independent scales along the drawing X and Y axes, from two independent distances.
    Affine,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum DistanceInput {
    /// Two drawing points and the real distance between them.
    Points {
        #[serde(deserialize_with = "crate::numeric::vector2")]
        a: P2,
        #[serde(deserialize_with = "crate::numeric::vector2")]
        b: P2,
        length: LengthValue,
    },
    /// A linear dimension (cota) of the drawing and the real value it represents.
    Dimension { entity: usize, length: LengthValue },
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct KnownDistance {
    pub a: P2,
    pub b: P2,
    pub length: LengthValue,
    pub dimension_entity: Option<usize>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct CalibrationInput {
    pub mode: CalibrationMode,
    pub distances: Vec<DistanceInput>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct DistanceReport {
    pub native_length: f64,
    pub direction_degrees: f64,
    pub real_m: f64,
    pub scale_m_per_unit: f64,
    /// Relative difference of the calibrated length to the real one.
    pub residual: f64,
    pub dimension_entity: Option<usize>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct CalibrationReport {
    pub mode: CalibrationMode,
    pub distances: Vec<DistanceReport>,
    pub scale_x_m_per_unit: f64,
    pub scale_y_m_per_unit: f64,
    /// |sx − sy| / max(sx, sy), or the divergence between the two distances.
    pub anisotropy: Option<f64>,
    pub independence: Option<f64>,
    pub limit: f64,
    pub warnings: Vec<String>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum ScaleBasis {
    /// No physical scale: measures and conversion are refused.
    Unknown {},
    DeclaredUnit {
        unit: DrawingUnit,
        insunits: i64,
    },
    ChosenUnit {
        unit: DrawingUnit,
    },
    /// PDF points on paper times the declared drawing scale 1:denominator.
    PaperScale {
        #[serde(deserialize_with = "crate::numeric::scalar")]
        denominator: f64,
    },
    Calibrated {
        #[serde(deserialize_with = "crate::numeric::vector2")]
        metres_per_unit: P2,
        distances: Vec<KnownDistance>,
        report: CalibrationReport,
    },
}
impl ScaleBasis {
    pub fn metres_per_unit(&self) -> Option<P2> {
        match self {
            ScaleBasis::Unknown {} => None,
            ScaleBasis::DeclaredUnit { unit, .. } | ScaleBasis::ChosenUnit { unit } => {
                Some([unit.metres(); 2])
            }
            ScaleBasis::PaperScale { denominator } => Some([PDF_POINT_M * denominator; 2]),
            ScaleBasis::Calibrated {
                metres_per_unit, ..
            } => Some(*metres_per_unit),
        }
    }
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Placement {
    /// Drawing point that is placed at `origin_m`.
    pub anchor: P2,
    pub origin_m: Point3,
    /// Rotation of the drawing X axis about the engineering Z axis, in degrees.
    pub rotation_degrees: f64,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct PlacementInput {
    #[serde(deserialize_with = "crate::numeric::vector2")]
    pub anchor: P2,
    pub origin: PointInput,
    #[serde(deserialize_with = "crate::numeric::scalar")]
    pub rotation_degrees: f64,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct PlacementEvent {
    pub revision: u64,
    pub actor: String,
    pub operation: String,
    pub placement: Placement,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct DimensionCheck {
    pub name: String,
    #[serde(deserialize_with = "crate::numeric::vector2")]
    pub a: P2,
    #[serde(deserialize_with = "crate::numeric::vector2")]
    pub b: P2,
    pub length: LengthValue,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct TraceInput {
    #[serde(deserialize_with = "crate::numeric::vector2")]
    pub a: P2,
    #[serde(deserialize_with = "crate::numeric::vector2")]
    pub b: P2,
    #[serde(deserialize_with = "crate::numeric::scalar")]
    pub confidence: f64,
    #[serde(deserialize_with = "crate::numeric::scalar")]
    pub geometric_difference_px: f64,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct AcceptedTrace {
    pub a: P2,
    pub b: P2,
    pub confidence: f64,
    pub geometric_difference_px: f64,
    pub revision: u64,
    pub actor: String,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum ConversionItem {
    /// Vertical column from a closed rectangular outline or a circle.
    Column {
        name: String,
        entity: usize,
        section_id: Uuid,
        base_offset: LengthValue,
        height: LengthValue,
    },
    /// Horizontal beam from one axis line or two parallel face lines.
    Beam {
        name: String,
        entities: Vec<usize>,
        section_id: Uuid,
        elevation_offset: LengthValue,
    },
    /// Slab contour from a closed outline.
    Slab {
        name: String,
        entity: usize,
        thickness: LengthValue,
        elevation_offset: LengthValue,
    },
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ConversionInput {
    pub material_id: Uuid,
    pub items: Vec<ConversionItem>,
    /// Required to create pieces whose drawn size differs from the chosen
    /// section by more than `CONVERSION_LIMIT`.
    pub accept_dimensional_differences: bool,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ConvertedItem {
    pub object_id: Uuid,
    pub kind: String,
    pub name: String,
    pub entities: Vec<usize>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ConversionRecord {
    pub id: Uuid,
    pub revision: u64,
    pub actor: String,
    pub reference_sha256: String,
    pub preview_sha256: String,
    pub scale: ScaleBasis,
    pub placement: Placement,
    pub items: Vec<ConvertedItem>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ReferenceRecord {
    pub id: Uuid,
    pub name: String,
    pub format: ReferenceFormat,
    /// One-based page for PDF; 1 otherwise.
    pub page: usize,
    pub parser: String,
    pub original: OriginalFile,
    pub native: NativeUnits,
    pub entity_count: usize,
    pub layers: Vec<LayerState>,
    pub scale: ScaleBasis,
    pub placement: Placement,
    pub history: Vec<PlacementEvent>,
    pub checks: Vec<DimensionCheck>,
    pub traces: Vec<AcceptedTrace>,
    pub conversions: Vec<ConversionRecord>,
    pub import_warnings: Vec<String>,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ReferencesState {
    pub references: Vec<ReferenceRecord>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ImportInput {
    pub name: String,
    pub file_name: String,
    pub content_base64: String,
    /// Explicit drawing unit for a DXF without $INSUNITS. Never guessed.
    pub unit: Option<DrawingUnit>,
    /// Declared drawing scale 1:N of a PDF sheet.
    #[serde(default, deserialize_with = "optional_scalar")]
    pub paper_scale_denominator: Option<f64>,
    /// One-based PDF page; 1 when omitted.
    pub page: Option<usize>,
    pub placement: Option<PlacementInput>,
}

fn optional_scalar<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<f64>, D::Error> {
    #[derive(Deserialize)]
    #[serde(transparent)]
    struct Number(#[serde(deserialize_with = "crate::numeric::scalar")] f64);
    Ok(Option::<Number>::deserialize(deserializer)?.map(|x| x.0))
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(tag = "operation", rename_all = "snake_case", deny_unknown_fields)]
pub enum ReferenceEdit {
    Import {
        id: Uuid,
        reference: Box<ImportInput>,
    },
    SetUnit {
        reference_id: Uuid,
        unit: DrawingUnit,
    },
    SetPaperScale {
        reference_id: Uuid,
        #[serde(deserialize_with = "crate::numeric::scalar")]
        denominator: f64,
    },
    Calibrate {
        reference_id: Uuid,
        calibration: CalibrationInput,
    },
    Place {
        reference_id: Uuid,
        placement: PlacementInput,
    },
    /// Relative move: translation in engineering axes, then rotation about the
    /// placed anchor. Original drawing coordinates are unchanged.
    Move {
        reference_id: Uuid,
        translation: PointInput,
        #[serde(deserialize_with = "crate::numeric::scalar")]
        rotation_degrees: f64,
    },
    SetLayerVisibility {
        reference_id: Uuid,
        layer: String,
        visible: bool,
    },
    SetChecks {
        reference_id: Uuid,
        checks: Vec<DimensionCheck>,
    },
    /// Explicit acceptance of reviewed vectorisation proposals as reference traces.
    AcceptTraces {
        reference_id: Uuid,
        traces: Vec<TraceInput>,
    },
    /// Creates parametric pieces; requires the hash of the reviewed preview.
    Convert {
        id: Uuid,
        reference_id: Uuid,
        conversion: ConversionInput,
        preview_sha256: String,
    },
    Remove {
        reference_id: Uuid,
    },
}

pub fn state(project: &Project) -> Result<ReferencesState, DomainError> {
    project.extensions.get(REFERENCES_KEY).map_or_else(
        || Ok(ReferencesState::default()),
        |value| serde_json::from_value(value.clone()).map_err(|e| invalid(e.to_string())),
    )
}

fn store(project: &mut Project, state: &ReferencesState) -> Result<(), DomainError> {
    if state.references.is_empty() {
        project.extensions.remove(REFERENCES_KEY);
    } else {
        project.extensions.insert(
            REFERENCES_KEY.into(),
            serde_json::to_value(state).map_err(|e| invalid(e.to_string()))?,
        );
    }
    Ok(())
}

pub fn register_ids(project: &Project, ids: &mut BTreeSet<Uuid>) -> Result<(), DomainError> {
    for reference in state(project)?.references {
        crate::insert_id(ids, reference.id)?;
        for conversion in reference.conversions {
            crate::insert_id(ids, conversion.id)?;
        }
    }
    Ok(())
}

/// Change-tracking values. The original content is represented by its hash.
pub fn active_values(project: &Project) -> Result<BTreeMap<Uuid, serde_json::Value>, DomainError> {
    let mut values = BTreeMap::new();
    for mut reference in state(project)?.references {
        reference.original.content_base64.clear();
        for conversion in std::mem::take(&mut reference.conversions) {
            values.insert(
                conversion.id,
                serde_json::to_value(&conversion).map_err(|e| invalid(e.to_string()))?,
            );
        }
        values.insert(
            reference.id,
            serde_json::to_value(&reference).map_err(|e| invalid(e.to_string()))?,
        );
    }
    Ok(values)
}

fn sha256_hex(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

fn finite2(p: P2) -> bool {
    p.iter().all(|x| x.is_finite() && x.abs() <= 1.0e12)
}

fn label(reference: &ReferenceRecord) -> String {
    format!("Referência '{}' ({})", reference.name, reference.id)
}

pub fn validate_project(project: &Project) -> Result<(), DomainError> {
    let state = state(project)?;
    if state.references.len() > MAX_REFERENCES {
        return Err(invalid(format!(
            "O projeto excede o limite de {MAX_REFERENCES} referências."
        )));
    }
    let mut total = 0usize;
    for reference in &state.references {
        let context = label(reference);
        validate_name(&reference.name)?;
        validate_name(&reference.original.file_name)?;
        let bytes = decode_base64(&reference.original.content_base64, MAX_SOURCE_BYTES)
            .map_err(|e| invalid(format!("{context}: {e}")))?;
        total += bytes.len();
        if bytes.len() as u64 != reference.original.byte_len
            || sha256_hex(&bytes) != reference.original.sha256
        {
            return Err(invalid(format!(
                "{context}: o original não confere com o tamanho e o SHA-256 registrados."
            )));
        }
        if ReferenceFormat::detect(&bytes)? != reference.format
            || reference.original.media_type != reference.format.media_type()
        {
            return Err(invalid(format!(
                "{context}: formato registrado incoerente."
            )));
        }
        let mut names = BTreeSet::new();
        for layer in &reference.layers {
            if layer.name.trim().is_empty() || !names.insert(layer.name.as_str()) {
                return Err(invalid(format!("{context}: camada vazia ou repetida.")));
            }
        }
        if let Some(scale) = reference.scale.metres_per_unit()
            && !scale
                .iter()
                .all(|x| x.is_finite() && *x > 0.0 && *x <= 1.0e6)
        {
            return Err(invalid(format!("{context}: escala inválida.")));
        }
        let p = &reference.placement;
        if !finite2(p.anchor) || !p.rotation_degrees.is_finite() {
            return Err(invalid(format!("{context}: posicionamento inválido.")));
        }
        crate::validate_point(p.origin_m.as_array())?;
        if reference.checks.len() > MAX_CHECKS || reference.traces.len() > MAX_TRACES {
            return Err(invalid(format!(
                "{context}: excesso de conferências ou traços aceitos."
            )));
        }
        for check in &reference.checks {
            validate_name(&check.name)?;
            if !finite2(check.a) || !finite2(check.b) || check.length.to_metres() <= 0.0 {
                return Err(invalid(format!(
                    "{context}: conferência '{}' inválida.",
                    check.name
                )));
            }
        }
        for trace in &reference.traces {
            if !finite2(trace.a) || !finite2(trace.b) {
                return Err(invalid(format!("{context}: traço aceito inválido.")));
            }
        }
    }
    if total > MAX_TOTAL_SOURCE_BYTES {
        return Err(invalid(format!(
            "Os originais de referência somam {total} bytes e excedem o limite de {MAX_TOTAL_SOURCE_BYTES} bytes do projeto."
        )));
    }
    Ok(())
}

fn parse_bytes(format: ReferenceFormat, bytes: &[u8], page: usize) -> Result<Parsed, DomainError> {
    if bytes.len() > LIMITS.max_source_bytes {
        return Err(invalid(format!(
            "O arquivo tem {} bytes e excede o limite de {} bytes.",
            bytes.len(),
            LIMITS.max_source_bytes
        )));
    }
    match format {
        ReferenceFormat::Dxf => dxf::parse(bytes, &LIMITS),
        ReferenceFormat::Pdf => pdf::parse(bytes, page.saturating_sub(1), &LIMITS),
        ReferenceFormat::Png => raster::parse_png(bytes, &LIMITS),
        ReferenceFormat::Jpeg => raster::parse_jpeg(bytes, &LIMITS),
    }
    .map_err(invalid)
}

/// Parsed view of a stored reference, re-read from its preserved original.
struct Loaded {
    record: ReferenceRecord,
    parsed: Parsed,
}
impl Loaded {
    fn new(record: ReferenceRecord) -> Result<Self, DomainError> {
        let bytes =
            decode_base64(&record.original.content_base64, MAX_SOURCE_BYTES).map_err(invalid)?;
        let parsed = parse_bytes(record.format, &bytes, record.page)?;
        if parsed.entities.len() != record.entity_count {
            return Err(invalid(format!(
                "{}: a releitura do original não reproduz as {} entidades registradas.",
                label(&record),
                record.entity_count
            )));
        }
        Ok(Self { record, parsed })
    }
    /// Parsed entities followed by accepted traces, with their layer.
    fn entity(&self, index: usize) -> Result<(String, Primitive), DomainError> {
        if let Some(entity) = self.parsed.entities.get(index) {
            return Ok((entity.layer.clone(), entity.primitive.clone()));
        }
        self.record
            .traces
            .get(index - self.parsed.entities.len())
            .map(|t| (TRACE_LAYER.to_owned(), Primitive::Line { a: t.a, b: t.b }))
            .ok_or_else(|| {
                invalid(format!(
                    "{}: entidade {index} inexistente.",
                    label(&self.record)
                ))
            })
    }
    fn visible(&self, layer: &str) -> bool {
        self.record
            .layers
            .iter()
            .find(|l| l.name == layer)
            .is_none_or(|l| l.visible)
    }
    fn selectable(&self, index: usize) -> Result<Primitive, DomainError> {
        let (layer, primitive) = self.entity(index)?;
        if !self.visible(&layer) {
            return Err(invalid(format!(
                "{}: a entidade {index} está na camada desligada '{layer}'. Ligue a camada antes de selecioná-la.",
                label(&self.record)
            )));
        }
        Ok(primitive)
    }
    fn count(&self) -> usize {
        self.parsed.entities.len() + self.record.traces.len()
    }
}

/// Engineering coordinates of a drawing point under the stored scale and placement.
pub fn to_world(reference: &ReferenceRecord, p: P2) -> Option<[f64; 3]> {
    let [sx, sy] = reference.scale.metres_per_unit()?;
    let placement = &reference.placement;
    let local = [
        (p[0] - placement.anchor[0]) * sx,
        (p[1] - placement.anchor[1]) * sy,
    ];
    let (s, c) = placement.rotation_degrees.to_radians().sin_cos();
    let o = placement.origin_m.as_array();
    Some([
        o[0] + c * local[0] - s * local[1],
        o[1] + s * local[0] + c * local[1],
        o[2],
    ])
}

fn distance(a: [f64; 3], b: [f64; 3]) -> f64 {
    ((a[0] - b[0]).powi(2) + (a[1] - b[1]).powi(2) + (a[2] - b[2]).powi(2)).sqrt()
}
fn native_distance(a: P2, b: P2) -> f64 {
    (b[0] - a[0]).hypot(b[1] - a[1])
}

fn normalise_degrees(value: f64) -> f64 {
    let r = value.rem_euclid(360.0);
    if r > 180.0 { r - 360.0 } else { r }
}

fn placement(input: &PlacementInput) -> Result<Placement, DomainError> {
    if !finite2(input.anchor) || !input.rotation_degrees.is_finite() {
        return Err(invalid("Posicionamento exige âncora e rotação finitas."));
    }
    Ok(Placement {
        anchor: input.anchor,
        origin_m: input.origin.to_si()?,
        rotation_degrees: normalise_degrees(input.rotation_degrees),
    })
}

fn resolve_distance(loaded: &Loaded, input: &DistanceInput) -> Result<KnownDistance, DomainError> {
    let (a, b, length, entity) = match input {
        DistanceInput::Points { a, b, length } => (*a, *b, *length, None),
        DistanceInput::Dimension { entity, length } => match loaded.selectable(*entity)? {
            Primitive::Dimension { a, b, .. } => (a, b, *length, Some(*entity)),
            _ => {
                return Err(invalid(format!(
                    "{}: a entidade {entity} não é uma cota linear.",
                    label(&loaded.record)
                )));
            }
        },
    };
    if !finite2(a) || !finite2(b) || native_distance(a, b) <= 1.0e-12 {
        return Err(invalid(
            "Distância conhecida exige dois pontos distintos do desenho.",
        ));
    }
    let real = length.to_metres();
    if !real.is_finite() || real <= 0.0 {
        return Err(invalid("A distância real deve ser positiva."));
    }
    Ok(KnownDistance {
        a,
        b,
        length,
        dimension_entity: entity,
    })
}

fn calibrate(
    loaded: &Loaded,
    input: &CalibrationInput,
) -> Result<(P2, Vec<KnownDistance>, CalibrationReport), DomainError> {
    let context = label(&loaded.record);
    let distances = input
        .distances
        .iter()
        .map(|d| resolve_distance(loaded, d))
        .collect::<Result<Vec<_>, _>>()?;
    match (input.mode, distances.len()) {
        (CalibrationMode::Uniform, 1 | 2) | (CalibrationMode::Affine, 2) => {}
        (CalibrationMode::Affine, _) => {
            return Err(invalid(format!(
                "{context}: a calibração afim exige exatamente duas distâncias independentes."
            )));
        }
        _ => {
            return Err(invalid(format!(
                "{context}: a calibração uniforme usa uma ou duas distâncias."
            )));
        }
    }
    let scales: Vec<f64> = distances
        .iter()
        .map(|d| d.length.to_metres() / native_distance(d.a, d.b))
        .collect();
    let mut warnings = Vec::new();
    let (sx, sy, anisotropy, independence) = match input.mode {
        CalibrationMode::Uniform => {
            let s = scales.iter().sum::<f64>() / scales.len() as f64;
            let divergence = (scales.len() == 2)
                .then(|| (scales[0] - scales[1]).abs() / scales[0].max(scales[1]));
            match divergence {
                Some(d) if d > ANISOTROPY_LIMIT => warnings.push(format!(
                    "As duas distâncias indicam escalas diferentes em {:.2} % (limite {:.2} %): escala incorreta em uma das medidas ou imagem distorcida. Confira as cotas ou use a calibração afim.",
                    d * 100.0,
                    ANISOTROPY_LIMIT * 100.0
                )),
                None => warnings.push(
                    "Uma única distância não permite identificar distorção. Registre uma conferência de cota em outra direção."
                        .into(),
                ),
                _ => {}
            }
            (s, s, divergence, None)
        }
        CalibrationMode::Affine => {
            let d: Vec<P2> = distances
                .iter()
                .map(|k| [(k.b[0] - k.a[0]).powi(2), (k.b[1] - k.a[1]).powi(2)])
                .collect();
            let l: Vec<f64> = distances
                .iter()
                .map(|k| k.length.to_metres().powi(2))
                .collect();
            let n1 = d[0][0] + d[0][1];
            let n2 = d[1][0] + d[1][1];
            let det = d[0][0] * d[1][1] - d[1][0] * d[0][1];
            let independence = det.abs() / (n1 * n2);
            if independence < INDEPENDENCE_LIMIT {
                return Err(invalid(format!(
                    "{context}: as duas distâncias não são independentes (índice {independence:.3} < {INDEPENDENCE_LIMIT}). Escolha medidas próximas das direções X e Y do desenho."
                )));
            }
            let sx2 = (l[0] * d[1][1] - l[1] * d[0][1]) / det;
            let sy2 = (d[0][0] * l[1] - d[1][0] * l[0]) / det;
            if !(sx2 > 0.0 && sy2 > 0.0) {
                return Err(invalid(format!(
                    "{context}: as distâncias informadas não admitem escala positiva nas duas direções. Confira os pontos e as medidas."
                )));
            }
            let (sx, sy) = (sx2.sqrt(), sy2.sqrt());
            let anisotropy = (sx - sy).abs() / sx.max(sy);
            if anisotropy > ANISOTROPY_LIMIT {
                warnings.push(format!(
                    "Escalas X e Y diferem em {:.2} % (limite {:.2} %): desenho ou imagem distorcidos. A afinidade foi registrada; confira cotas em outras direções.",
                    anisotropy * 100.0,
                    ANISOTROPY_LIMIT * 100.0
                ));
            }
            (sx, sy, Some(anisotropy), Some(independence))
        }
    };
    if !(sx.is_finite()
        && sy.is_finite()
        && sx > 1.0e-12
        && sy > 1.0e-12
        && sx <= 1.0e6
        && sy <= 1.0e6)
    {
        return Err(invalid(format!(
            "{context}: escala resultante fora do domínio."
        )));
    }
    let reports = distances
        .iter()
        .zip(&scales)
        .map(|(k, s)| {
            let dx = (k.b[0] - k.a[0]) * sx;
            let dy = (k.b[1] - k.a[1]) * sy;
            let real = k.length.to_metres();
            DistanceReport {
                native_length: native_distance(k.a, k.b),
                direction_degrees: (k.b[1] - k.a[1]).atan2(k.b[0] - k.a[0]).to_degrees(),
                real_m: real,
                scale_m_per_unit: *s,
                residual: (dx.hypot(dy) - real).abs() / real,
                dimension_entity: k.dimension_entity,
            }
        })
        .collect();
    Ok((
        [sx, sy],
        distances,
        CalibrationReport {
            mode: input.mode,
            distances: reports,
            scale_x_m_per_unit: sx,
            scale_y_m_per_unit: sy,
            anisotropy,
            independence,
            limit: ANISOTROPY_LIMIT,
            warnings,
        },
    ))
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum CheckStatus {
    Agrees,
    Diverges,
    ScaleUnknown,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct CheckResult {
    pub name: String,
    /// "user" for a known real length; "dxf_dimension" for an annotated cota.
    pub source: String,
    pub entity: Option<usize>,
    pub native_length: f64,
    pub measured_m: Option<f64>,
    pub stated_m: Option<f64>,
    /// Annotated value in drawing units (DXF dimensions only).
    pub stated_drawing_units: Option<f64>,
    pub relative_difference: Option<f64>,
    pub limit: f64,
    pub status: CheckStatus,
    pub message: String,
}

fn parse_annotation(text: &str) -> Option<f64> {
    let cleaned: String = text
        .chars()
        .filter(|c| c.is_ascii_digit() || matches!(c, ',' | '.' | '-'))
        .collect();
    let cleaned = if cleaned.contains(',') && !cleaned.contains('.') {
        cleaned.replace(',', ".")
    } else {
        cleaned.replace(',', "")
    };
    cleaned
        .parse::<f64>()
        .ok()
        .filter(|x| x.is_finite() && *x > 0.0)
}

fn check_results(loaded: &Loaded, scale: Option<P2>) -> Vec<CheckResult> {
    let reference = &loaded.record;
    let measure = |a: P2, b: P2| -> Option<f64> {
        let [sx, sy] = scale?;
        Some(((b[0] - a[0]) * sx).hypot((b[1] - a[1]) * sy))
    };
    let verdict = |relative: Option<f64>| match relative {
        None => CheckStatus::ScaleUnknown,
        Some(r) if r > CHECK_LIMIT => CheckStatus::Diverges,
        Some(_) => CheckStatus::Agrees,
    };
    let mut out = Vec::new();
    for check in &reference.checks {
        let stated = check.length.to_metres();
        let measured = measure(check.a, check.b);
        let relative = measured.map(|m| (m - stated).abs() / stated);
        let status = verdict(relative);
        out.push(CheckResult {
            name: check.name.clone(),
            source: "user".into(),
            entity: None,
            native_length: native_distance(check.a, check.b),
            measured_m: measured,
            stated_m: Some(stated),
            stated_drawing_units: None,
            relative_difference: relative,
            limit: CHECK_LIMIT,
            status,
            message: match (status, measured) {
                (CheckStatus::ScaleUnknown, _) => "Sem escala definida: escolha a unidade, declare a escala ou calibre antes de conferir.".into(),
                (CheckStatus::Diverges, Some(m)) => format!(
                    "Medida no desenho {m:.4} m diverge da cota {stated:.4} m em {:.2} % (limite {:.2} %): escala incorreta ou desenho distorcido.",
                    relative.unwrap_or(0.0) * 100.0,
                    CHECK_LIMIT * 100.0
                ),
                (_, Some(m)) => format!("Medida {m:.4} m confere com a cota {stated:.4} m."),
                _ => String::new(),
            },
        });
    }
    for entity in &loaded.parsed.entities {
        let Primitive::Dimension {
            a,
            b,
            measurement,
            text,
        } = &entity.primitive
        else {
            continue;
        };
        if !loaded.visible(&entity.layer) {
            continue;
        }
        let native = native_distance(*a, *b);
        let stated = text
            .as_deref()
            .and_then(parse_annotation)
            .or(*measurement)
            .filter(|x| *x > 0.0);
        let relative = stated.map(|s| (native - s).abs() / s);
        let unit = match &reference.scale {
            ScaleBasis::DeclaredUnit { unit, .. } | ScaleBasis::ChosenUnit { unit } => {
                Some(unit.metres())
            }
            _ => None,
        };
        let status = match relative {
            None => CheckStatus::ScaleUnknown,
            Some(r) if r > CHECK_LIMIT => CheckStatus::Diverges,
            Some(_) => CheckStatus::Agrees,
        };
        out.push(CheckResult {
            name: format!("Cota {}", entity.index),
            source: "dxf_dimension".into(),
            entity: Some(entity.index),
            native_length: native,
            measured_m: measure(*a, *b),
            stated_m: stated.zip(unit).map(|(s, u)| s * u),
            stated_drawing_units: stated,
            relative_difference: relative,
            limit: CHECK_LIMIT,
            status,
            message: match status {
                CheckStatus::Diverges => format!(
                    "O texto da cota ({}) não corresponde à geometria ({native:.4} unidades do desenho): desenho fora de escala ou cota sobrescrita.",
                    stated.unwrap_or(0.0)
                ),
                CheckStatus::Agrees => "Geometria confere com o valor da cota.".into(),
                CheckStatus::ScaleUnknown => "Cota sem valor numérico legível.".into(),
            },
        });
    }
    out
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct EntityView {
    pub index: usize,
    pub layer: String,
    pub visible: bool,
    pub kind: String,
    pub primitive: Primitive,
    /// Key points in engineering coordinates, when the scale is known.
    pub world_m: Option<Vec<[f64; 3]>>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct OriginalSummary {
    pub file_name: String,
    pub media_type: String,
    pub byte_len: u64,
    pub sha256: String,
    /// The stored bytes were decoded and hashed again during this inspection.
    pub preserved_byte_for_byte: bool,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ReferenceInspection {
    pub reference_id: Uuid,
    pub name: String,
    pub format: ReferenceFormat,
    pub page: usize,
    pub parser: String,
    /// Always "reference": not a structural piece, never in the analytical model.
    pub status: String,
    pub calculable: bool,
    pub engineering_release: bool,
    pub original: OriginalSummary,
    pub native: NativeUnits,
    pub scale: ScaleBasis,
    pub metres_per_unit: Option<P2>,
    pub placement: Placement,
    pub history: Vec<PlacementEvent>,
    pub layers: Vec<LayerState>,
    pub counts: BTreeMap<String, usize>,
    pub entities: Vec<EntityView>,
    pub entities_truncated: bool,
    pub checks: Vec<CheckResult>,
    pub conversions: Vec<ConversionRecord>,
    pub warnings: Vec<String>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ReferenceSummary {
    pub reference_id: Uuid,
    pub name: String,
    pub format: ReferenceFormat,
    pub file_name: String,
    pub sha256: String,
    pub scale_known: bool,
    pub entity_count: usize,
    pub status: String,
}

pub fn overview(project: &Project) -> Result<Vec<ReferenceSummary>, DomainError> {
    Ok(state(project)?
        .references
        .into_iter()
        .map(|r| ReferenceSummary {
            reference_id: r.id,
            scale_known: r.scale.metres_per_unit().is_some(),
            name: r.name,
            format: r.format,
            file_name: r.original.file_name,
            sha256: r.original.sha256,
            entity_count: r.entity_count + r.traces.len(),
            status: "reference".into(),
        })
        .collect())
}

fn find(project: &Project, id: Uuid) -> Result<ReferenceRecord, DomainError> {
    state(project)?
        .references
        .into_iter()
        .find(|r| r.id == id)
        .ok_or(DomainError::UnknownReference(id))
}

pub fn inspect(project: &Project, id: Uuid) -> Result<ReferenceInspection, DomainError> {
    let loaded = Loaded::new(find(project, id)?)?;
    let record = &loaded.record;
    let scale = record.scale.metres_per_unit();
    let mut counts = BTreeMap::new();
    let mut entities = Vec::new();
    for index in 0..loaded.count() {
        let (layer, primitive) = loaded.entity(index)?;
        *counts.entry(primitive.kind().to_owned()).or_insert(0) += 1;
        if entities.len() < MAX_INSPECTED_ENTITIES {
            entities.push(EntityView {
                index,
                visible: loaded.visible(&layer),
                kind: primitive.kind().into(),
                world_m: scale.map(|_| {
                    primitive
                        .key_points()
                        .into_iter()
                        .filter_map(|p| to_world(record, p))
                        .collect()
                }),
                layer,
                primitive,
            });
        }
    }
    let mut warnings = record.import_warnings.clone();
    if scale.is_none() {
        warnings.push("Escala desconhecida: medidas e conversão ficam bloqueadas até escolher unidade, declarar escala ou calibrar.".into());
    }
    if let ScaleBasis::Calibrated { report, .. } = &record.scale {
        warnings.extend(report.warnings.iter().cloned());
    }
    Ok(ReferenceInspection {
        reference_id: record.id,
        name: record.name.clone(),
        format: record.format,
        page: record.page,
        parser: record.parser.clone(),
        status: "reference".into(),
        calculable: false,
        engineering_release: false,
        original: OriginalSummary {
            file_name: record.original.file_name.clone(),
            media_type: record.original.media_type.clone(),
            byte_len: record.original.byte_len,
            sha256: record.original.sha256.clone(),
            preserved_byte_for_byte: true,
        },
        native: record.native,
        scale: record.scale.clone(),
        metres_per_unit: scale,
        placement: record.placement,
        history: record.history.clone(),
        layers: record.layers.clone(),
        counts,
        entities_truncated: loaded.count() > entities.len(),
        entities,
        checks: check_results(&loaded, scale),
        conversions: record.conversions.clone(),
        warnings,
    })
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct CalibrationPreview {
    pub reference_id: Uuid,
    pub before_metres_per_unit: Option<P2>,
    pub report: CalibrationReport,
    /// Checks under the current scale and under the proposed one.
    pub checks_before: Vec<CheckResult>,
    pub checks_after: Vec<CheckResult>,
}

pub fn calibration_preview(
    project: &Project,
    id: Uuid,
    input: &CalibrationInput,
) -> Result<CalibrationPreview, DomainError> {
    let loaded = Loaded::new(find(project, id)?)?;
    let (scale, _, report) = calibrate(&loaded, input)?;
    Ok(CalibrationPreview {
        reference_id: id,
        before_metres_per_unit: loaded.record.scale.metres_per_unit(),
        checks_before: check_results(&loaded, loaded.record.scale.metres_per_unit()),
        checks_after: check_results(&loaded, Some(scale)),
        report,
    })
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct TraceProposal {
    pub image_entity: usize,
    pub direction: TraceDirection,
    pub a: P2,
    pub b: P2,
    pub a_px: P2,
    pub b_px: P2,
    pub thickness_px: u32,
    pub confidence: f64,
    pub geometric_difference_px: f64,
    pub geometric_difference_m: Option<f64>,
    pub length_m: Option<f64>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct VectorizationReport {
    pub reference_id: Uuid,
    pub options: VectorizeOptions,
    pub proposals: Vec<TraceProposal>,
    pub truncated: bool,
    /// Always false: proposals become traces only through `accept_traces`.
    pub applied: bool,
    pub warnings: Vec<String>,
}

pub fn vectorize(
    project: &Project,
    id: Uuid,
    options: VectorizeOptions,
) -> Result<VectorizationReport, DomainError> {
    if options.min_length_px < 2 || options.max_thickness_px == 0 {
        return Err(invalid(
            "Vetorização exige comprimento mínimo de 2 px e espessura máxima positiva.",
        ));
    }
    let loaded = Loaded::new(find(project, id)?)?;
    let mut proposals = Vec::new();
    let mut truncated = false;
    let mut warnings = Vec::new();
    for entity in &loaded.parsed.entities {
        let Primitive::Image {
            origin,
            u,
            v,
            width_px,
            height_px,
            raster,
        } = entity.primitive
        else {
            continue;
        };
        if !loaded.visible(&entity.layer) {
            continue;
        }
        let Some(raster) = raster.and_then(|r| loaded.parsed.rasters.get(r)) else {
            warnings.push(format!(
                "Imagem {} sem amostras decodificadas; sem proposta.",
                entity.index
            ));
            continue;
        };
        let map = |p: P2| -> P2 {
            let s = p[0] / f64::from(width_px);
            let t = 1.0 - p[1] / f64::from(height_px);
            [
                origin[0] + s * u[0] + t * v[0],
                origin[1] + s * u[1] + t * v[1],
            ]
        };
        let (bands, cut) = raster::detect(
            raster,
            options,
            MAX_TRACES - proposals.len().min(MAX_TRACES),
        );
        truncated |= cut;
        for band in bands {
            let (a, b) = (map(band.a_px), map(band.b_px));
            let world = to_world(&loaded.record, a).zip(to_world(&loaded.record, b));
            // Metres per pixel along the band, for the geometric difference.
            let per_pixel = world
                .map(|(wa, wb)| distance(wa, wb) / native_distance(band.a_px, band.b_px).max(1.0));
            proposals.push(TraceProposal {
                image_entity: entity.index,
                direction: band.direction,
                a,
                b,
                a_px: band.a_px,
                b_px: band.b_px,
                thickness_px: band.thickness_px,
                confidence: band.confidence,
                geometric_difference_px: band.geometric_difference_px,
                geometric_difference_m: per_pixel.map(|m| m * band.geometric_difference_px),
                length_m: world.map(|(wa, wb)| distance(wa, wb)),
            });
        }
    }
    if proposals.is_empty() {
        warnings.push("Nenhum segmento horizontal ou vertical acima do comprimento mínimo. Traços inclinados não são detectados nesta versão.".into());
    }
    Ok(VectorizationReport {
        reference_id: id,
        options,
        proposals,
        truncated,
        applied: false,
        warnings,
    })
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct DimensionalCheck {
    pub quantity: String,
    pub drawn_m: f64,
    pub section_m: f64,
    pub relative_difference: f64,
    pub within_limit: bool,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ItemPreview {
    pub kind: String,
    pub name: String,
    pub entities: Vec<usize>,
    pub start_m: Option<[f64; 3]>,
    pub end_m: Option<[f64; 3]>,
    pub outline_m: Vec<[f64; 3]>,
    pub roll_degrees: Option<f64>,
    pub length_m: Option<f64>,
    pub area_m2: Option<f64>,
    pub checks: Vec<DimensionalCheck>,
    pub notes: Vec<String>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ConversionPreview {
    pub reference_id: Uuid,
    pub revision: u64,
    pub reference_sha256: String,
    pub material_name: String,
    pub items: Vec<ItemPreview>,
    pub divergent_checks: usize,
    pub warnings: Vec<String>,
    /// The created pieces will be "modelled, not calculated".
    pub resulting_state: String,
    pub preview_sha256: String,
}

enum Planned {
    Member(Box<FramingInput>),
    Slab(Box<SurfaceSpec>),
}

fn world2(reference: &ReferenceRecord, p: P2) -> Result<[f64; 3], DomainError> {
    to_world(reference, p).ok_or_else(|| {
        invalid(format!(
            "{}: escala desconhecida. Escolha a unidade, declare a escala ou calibre antes de converter.",
            label(reference)
        ))
    })
}

fn section_size(project: &Project, id: Uuid) -> Result<(String, Option<(f64, f64)>), DomainError> {
    let catalogue = catalogue::project_catalogue(project)?;
    let entry = catalogue.latest(id)?;
    let CatalogPayload::Section { shape } = &entry.payload else {
        return Err(invalid(format!(
            "O item de catálogo '{}' não é uma seção.",
            entry.name
        )));
    };
    let size = match shape {
        SectionShape::Rectangle { width_m, height_m }
        | SectionShape::ISection {
            width_m, height_m, ..
        }
        | SectionShape::Box {
            width_m, height_m, ..
        } => Some((*width_m, *height_m)),
        SectionShape::Circle { diameter_m } => Some((*diameter_m, *diameter_m)),
        _ => None,
    };
    Ok((entry.name.clone(), size))
}

fn relative(drawn: f64, section: f64) -> f64 {
    (drawn - section).abs() / section
}

fn check(quantity: &str, drawn: f64, section: f64) -> DimensionalCheck {
    let r = relative(drawn, section);
    DimensionalCheck {
        quantity: quantity.into(),
        drawn_m: drawn,
        section_m: section,
        relative_difference: r,
        within_limit: r <= CONVERSION_LIMIT,
    }
}

fn plan(
    project: &Project,
    id: Uuid,
    input: &ConversionInput,
) -> Result<(ConversionPreview, Vec<Planned>), DomainError> {
    let loaded = Loaded::new(find(project, id)?)?;
    let reference = &loaded.record;
    let context = label(reference);
    if input.items.is_empty() || input.items.len() > MAX_CONVERSION_ITEMS {
        return Err(invalid(format!(
            "{context}: selecione de 1 a {MAX_CONVERSION_ITEMS} peças para converter."
        )));
    }
    let material = project
        .model
        .materials
        .iter()
        .find(|m| m.id == input.material_id)
        .ok_or_else(|| invalid("Escolha um material cadastrado no modelo antes de converter."))?;
    let z0 = reference.placement.origin_m.as_array()[2];
    let mut items = Vec::new();
    let mut planned = Vec::new();
    let mut used = BTreeSet::new();
    for item in &input.items {
        let entities: Vec<usize> = match item {
            ConversionItem::Column { entity, .. } | ConversionItem::Slab { entity, .. } => {
                vec![*entity]
            }
            ConversionItem::Beam { entities, .. } => entities.clone(),
        };
        for e in &entities {
            if !used.insert(*e) {
                return Err(invalid(format!(
                    "{context}: a entidade {e} foi selecionada para mais de uma peça."
                )));
            }
        }
        match item {
            ConversionItem::Column {
                name,
                entity,
                section_id,
                base_offset,
                height,
            } => {
                validate_name(name)?;
                let (section_name, size) = section_size(project, *section_id)?;
                let height = height.to_metres();
                if !(height > crate::MIN_MEMBER_LENGTH_M && height.is_finite()) {
                    return Err(invalid(format!(
                        "Pilar '{name}': altura deve ser positiva."
                    )));
                }
                let mut checks = Vec::new();
                let mut notes = Vec::new();
                let (centre, outline, roll) = match loaded.selectable(*entity)? {
                    Primitive::Circle { center, radius } => {
                        let c = world2(reference, center)?;
                        let edge = world2(reference, [center[0] + radius, center[1]])?;
                        let edge_y = world2(reference, [center[0], center[1] + radius])?;
                        let (dx, dy) = (2.0 * distance(c, edge), 2.0 * distance(c, edge_y));
                        if relative(dx, dy) > CONVERSION_LIMIT {
                            notes.push(
                                "O círculo ficou elíptico com a escala afim; confira a calibração."
                                    .into(),
                            );
                        }
                        if let Some((w, _)) = size {
                            checks.push(check("diâmetro", (dx + dy) / 2.0, w));
                        }
                        (c, vec![], 0.0)
                    }
                    Primitive::Polyline {
                        points,
                        closed: true,
                    } if points.len() == 4 => {
                        let w: Vec<[f64; 3]> = points
                            .iter()
                            .map(|p| world2(reference, *p))
                            .collect::<Result<_, _>>()?;
                        let e1 = [w[1][0] - w[0][0], w[1][1] - w[0][1]];
                        let e2 = [w[2][0] - w[1][0], w[2][1] - w[1][1]];
                        let (l1, l2) = (e1[0].hypot(e1[1]), e2[0].hypot(e2[1]));
                        let cos = (e1[0] * e2[0] + e1[1] * e2[1]) / (l1 * l2);
                        let opposite = distance(w[2], w[3]);
                        if cos.abs() > 0.02 || relative(opposite, l1) > CONVERSION_LIMIT {
                            return Err(invalid(format!(
                                "Pilar '{name}': o contorno {entity} não é retangular em coordenadas de engenharia; confira a calibração ou desenhe o pilar."
                            )));
                        }
                        let centre = [
                            w.iter().map(|p| p[0]).sum::<f64>() / 4.0,
                            w.iter().map(|p| p[1]).sum::<f64>() / 4.0,
                            z0,
                        ];
                        let angle = e1[1].atan2(e1[0]).to_degrees();
                        let roll = match size {
                            Some((sw, sh)) => {
                                let straight = relative(l1, sw).max(relative(l2, sh));
                                let swapped = relative(l2, sw).max(relative(l1, sh));
                                if straight <= swapped {
                                    checks.push(check("largura", l1, sw));
                                    checks.push(check("altura da seção", l2, sh));
                                    angle
                                } else {
                                    checks.push(check("largura", l2, sw));
                                    checks.push(check("altura da seção", l1, sh));
                                    angle + 90.0
                                }
                            }
                            None => {
                                notes.push(format!("A seção '{section_name}' não tem largura e altura comparáveis; confira visualmente."));
                                angle
                            }
                        };
                        (centre, w, normalise_degrees(roll))
                    }
                    other => {
                        return Err(invalid(format!(
                            "Pilar '{name}': a entidade {entity} ({}) não é um contorno fechado de 4 vértices nem um círculo.",
                            other.kind()
                        )));
                    }
                };
                let base = z0 + base_offset.to_metres();
                let start = [centre[0], centre[1], base];
                let end = [centre[0], centre[1], base + height];
                planned.push(Planned::Member(Box::new(member(
                    name,
                    MemberKind::Column,
                    start,
                    end,
                    input.material_id,
                    *section_id,
                    roll,
                ))));
                items.push(ItemPreview {
                    kind: "column".into(),
                    name: name.clone(),
                    entities,
                    start_m: Some(start),
                    end_m: Some(end),
                    outline_m: outline,
                    roll_degrees: Some(roll),
                    length_m: Some(height),
                    area_m2: None,
                    checks,
                    notes,
                });
            }
            ConversionItem::Beam {
                name,
                entities: selected,
                section_id,
                elevation_offset,
            } => {
                validate_name(name)?;
                let (_, size) = section_size(project, *section_id)?;
                let z = z0 + elevation_offset.to_metres();
                let line = |index: usize| -> Result<([f64; 3], [f64; 3]), DomainError> {
                    match loaded.selectable(index)? {
                        Primitive::Line { a, b } => {
                            Ok((world2(reference, a)?, world2(reference, b)?))
                        }
                        other => Err(invalid(format!(
                            "Viga '{name}': a entidade {index} ({}) não é um segmento.",
                            other.kind()
                        ))),
                    }
                };
                let mut checks = Vec::new();
                let mut notes = Vec::new();
                let (start, end) = match selected.as_slice() {
                    [axis] => {
                        let (a, b) = line(*axis)?;
                        notes.push(
                            "Eixo selecionado: a largura da viga não é conferível pelo desenho."
                                .into(),
                        );
                        ([a[0], a[1], z], [b[0], b[1], z])
                    }
                    [first, second] => {
                        let (a1, b1) = line(*first)?;
                        let (a2, b2) = line(*second)?;
                        let d1 = [b1[0] - a1[0], b1[1] - a1[1]];
                        let d2 = [b2[0] - a2[0], b2[1] - a2[1]];
                        let (n1, n2) = (d1[0].hypot(d1[1]), d2[0].hypot(d2[1]));
                        if n1 <= 1e-9 || n2 <= 1e-9 {
                            return Err(DomainError::DegenerateMember);
                        }
                        let u = [d1[0] / n1, d1[1] / n1];
                        let cross = (u[0] * d2[1] - u[1] * d2[0]) / n2;
                        if cross.abs() > 1.0_f64.to_radians().sin() {
                            return Err(invalid(format!(
                                "Viga '{name}': as linhas {first} e {second} não são paralelas (desvio acima de 1°)."
                            )));
                        }
                        let n = [-u[1], u[0]];
                        let along = |p: [f64; 3]| (p[0] - a1[0]) * u[0] + (p[1] - a1[1]) * u[1];
                        let offset = (a2[0] - a1[0]) * n[0] + (a2[1] - a1[1]) * n[1];
                        let (s1, e1) = (along(a1).min(along(b1)), along(a1).max(along(b1)));
                        let (s2, e2) = (along(a2).min(along(b2)), along(a2).max(along(b2)));
                        let (t0, t1) = (s1.max(s2), e1.min(e2));
                        if t1 - t0 <= crate::MIN_MEMBER_LENGTH_M {
                            return Err(invalid(format!(
                                "Viga '{name}': as linhas {first} e {second} não se sobrepõem ao longo do eixo."
                            )));
                        }
                        if (e1 - s1 - (e2 - s2)).abs() > CONVERSION_LIMIT * (t1 - t0) {
                            notes.push("As faces têm comprimentos diferentes; o eixo usa apenas o trecho comum.".into());
                        }
                        let width = offset.abs();
                        if let Some((sw, _)) = size {
                            checks.push(check("largura", width, sw));
                        }
                        let at = |t: f64| {
                            [
                                a1[0] + u[0] * t + n[0] * offset / 2.0,
                                a1[1] + u[1] * t + n[1] * offset / 2.0,
                                z,
                            ]
                        };
                        (at(t0), at(t1))
                    }
                    _ => {
                        return Err(invalid(format!(
                            "Viga '{name}': selecione um eixo ou duas linhas de face paralelas."
                        )));
                    }
                };
                let length = distance(start, end);
                planned.push(Planned::Member(Box::new(member(
                    name,
                    MemberKind::Beam,
                    start,
                    end,
                    input.material_id,
                    *section_id,
                    0.0,
                ))));
                items.push(ItemPreview {
                    kind: "beam".into(),
                    name: name.clone(),
                    entities,
                    start_m: Some(start),
                    end_m: Some(end),
                    outline_m: vec![],
                    roll_degrees: Some(0.0),
                    length_m: Some(length),
                    area_m2: None,
                    checks,
                    notes,
                });
            }
            ConversionItem::Slab {
                name,
                entity,
                thickness,
                elevation_offset,
            } => {
                validate_name(name)?;
                let thickness = thickness.to_metres();
                if !(thickness > 0.0 && thickness.is_finite()) {
                    return Err(invalid(format!(
                        "Laje '{name}': espessura deve ser positiva."
                    )));
                }
                let Primitive::Polyline {
                    points,
                    closed: true,
                } = loaded.selectable(*entity)?
                else {
                    return Err(invalid(format!(
                        "Laje '{name}': a entidade {entity} não é um contorno fechado."
                    )));
                };
                if points.len() < 3 {
                    return Err(invalid(format!(
                        "Laje '{name}': contorno com menos de 3 vértices."
                    )));
                }
                let z = z0 + elevation_offset.to_metres();
                let mut world: Vec<[f64; 3]> = points
                    .iter()
                    .map(|p| world2(reference, *p).map(|w| [w[0], w[1], z]))
                    .collect::<Result<_, _>>()?;
                let signed: f64 = (0..world.len())
                    .map(|i| {
                        let (p, q) = (world[i], world[(i + 1) % world.len()]);
                        p[0] * q[1] - q[0] * p[1]
                    })
                    .sum::<f64>()
                    / 2.0;
                let mut notes = Vec::new();
                if signed < 0.0 {
                    world.reverse();
                    notes.push("Contorno em sentido horário invertido para anti-horário.".into());
                }
                let origin = world[0];
                let spec = SurfaceSpec {
                    name: name.clone(),
                    role: PhysicalRole::AnalyticalSource,
                    material_id: Some(input.material_id),
                    environment_id: None,
                    frame: SurfaceFrame {
                        origin_m: Point3::try_from(origin)?,
                        u: [1.0, 0.0, 0.0],
                        v: [0.0, 1.0, 0.0],
                    },
                    kind: SurfaceKind::SolidSlab {},
                    outline: world
                        .iter()
                        .map(|p| LocalPoint::new(p[0] - origin[0], p[1] - origin[1]))
                        .collect(),
                    openings: vec![],
                    thickness_m: thickness,
                    regions: vec![],
                    supports: vec![],
                    edge_conditions: vec![],
                };
                crate::surfaces::preview(project, &spec)?;
                planned.push(Planned::Slab(Box::new(spec)));
                items.push(ItemPreview {
                    kind: "slab".into(),
                    name: name.clone(),
                    entities,
                    start_m: None,
                    end_m: None,
                    outline_m: world,
                    roll_degrees: None,
                    length_m: None,
                    area_m2: Some(signed.abs()),
                    checks: vec![],
                    notes,
                });
            }
        }
    }
    let divergent_checks = items
        .iter()
        .flat_map(|i| &i.checks)
        .filter(|c| !c.within_limit)
        .count();
    let mut warnings = Vec::new();
    if let ScaleBasis::Calibrated { report, .. } = &reference.scale {
        warnings.extend(report.warnings.iter().cloned());
    }
    let divergent_user_checks = check_results(&loaded, reference.scale.metres_per_unit())
        .into_iter()
        .filter(|c| c.status == CheckStatus::Diverges)
        .count();
    if divergent_user_checks > 0 {
        warnings.push(format!(
            "{divergent_user_checks} conferência(s) de cota divergem da escala atual. Corrija a escala antes de converter."
        ));
    }
    if divergent_checks > 0 {
        warnings.push(format!(
            "{divergent_checks} medida(s) desenhada(s) diferem da seção escolhida acima de {:.0} %.",
            CONVERSION_LIMIT * 100.0
        ));
    }
    let mut preview = ConversionPreview {
        reference_id: id,
        revision: project.revision,
        reference_sha256: reference.original.sha256.clone(),
        material_name: material.name.clone(),
        items,
        divergent_checks,
        warnings,
        resulting_state: "modelled_not_calculated".into(),
        preview_sha256: String::new(),
    };
    let digest = serde_json::to_vec(&(
        &preview,
        input,
        &reference.scale,
        &reference.placement,
        &reference.layers,
    ))
    .map_err(|e| invalid(e.to_string()))?;
    preview.preview_sha256 = sha256_hex(&digest);
    Ok((preview, planned))
}

fn member(
    name: &str,
    kind: MemberKind,
    start: [f64; 3],
    end: [f64; 3],
    material_id: Uuid,
    section_id: Uuid,
    roll: f64,
) -> FramingInput {
    let at = |values: [f64; 3]| LayoutPoint::Coordinates {
        position: PointInput {
            values,
            unit: LengthUnit::Metre,
        },
    };
    FramingInput {
        name: name.into(),
        kind,
        path: MemberPath::Straight {
            start: at(start),
            end: at(end),
        },
        material_id,
        sections: vec![SectionStation {
            fraction: 0.0,
            section_id,
        }],
        variation: SectionVariation::Constant,
        alignment: SectionAlignment::Centroid,
        eccentricity: PointInput {
            values: [0.0; 3],
            unit: LengthUnit::Metre,
        },
        roll_degrees: roll,
        connections: [None, None],
    }
}

pub fn conversion_preview(
    project: &Project,
    id: Uuid,
    input: &ConversionInput,
) -> Result<ConversionPreview, DomainError> {
    plan(project, id, input).map(|(preview, _)| preview)
}

fn derived_id(id: Uuid, kind: &str, index: usize) -> Uuid {
    let mut digest = Sha256::new();
    digest.update(id.as_bytes());
    digest.update(kind.as_bytes());
    digest.update((index as u64).to_be_bytes());
    let hash = digest.finalize();
    let mut bytes = [0u8; 16];
    bytes.copy_from_slice(&hash[..16]);
    bytes[6] = (bytes[6] & 0x0f) | 0x50;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    Uuid::from_bytes(bytes)
}

fn truncate(text: &str, max: usize) -> String {
    text.chars().take(max).collect()
}

fn import(
    project: &mut Project,
    state: &mut ReferencesState,
    id: Uuid,
    input: ImportInput,
    actor: &str,
    revision: u64,
) -> Result<(), DomainError> {
    validate_name(&input.name)?;
    validate_name(&input.file_name)?;
    if id.is_nil() || project.model.identities.contains_key(&id) || id == project.id {
        return Err(DomainError::DuplicateIdentity(id));
    }
    if state.references.len() >= MAX_REFERENCES {
        return Err(invalid(format!(
            "O projeto já tem {MAX_REFERENCES} referências; retire uma antes de importar."
        )));
    }
    let bytes = decode_base64(&input.content_base64, MAX_SOURCE_BYTES)
        .map_err(|e| invalid(format!("Referência '{}': {e}", input.name)))?;
    let format = ReferenceFormat::detect(&bytes)?;
    let page = input.page.unwrap_or(1);
    if page == 0 || (format != ReferenceFormat::Pdf && page != 1) {
        return Err(invalid(
            "A página deve ser 1 ou, em PDF, uma página existente.",
        ));
    }
    let parsed = parse_bytes(format, &bytes, page)
        .map_err(|e| invalid(format!("Referência '{}' recusada: {e}", input.name)))?;
    let scale = match (parsed.native, input.unit, input.paper_scale_denominator) {
        (_, Some(_), Some(_)) => {
            return Err(invalid(
                "Informe unidade do desenho ou escala de folha, não ambas.",
            ));
        }
        (NativeUnits::Declared { unit, insunits }, chosen, None) => {
            if chosen.is_some_and(|c| c != unit) {
                return Err(invalid(format!(
                    "O DXF declara a unidade {}; para outra escala, calibre por distâncias conhecidas.",
                    unit.symbol()
                )));
            }
            ScaleBasis::DeclaredUnit { unit, insunits }
        }
        (NativeUnits::Missing { .. }, Some(unit), None) => ScaleBasis::ChosenUnit { unit },
        (NativeUnits::Missing { .. }, None, None) => ScaleBasis::Unknown {},
        (NativeUnits::PdfPoint { .. }, None, Some(denominator)) => paper_scale(denominator)?,
        (NativeUnits::PdfPoint { .. } | NativeUnits::Pixel { .. }, None, None) => {
            ScaleBasis::Unknown {}
        }
        _ => {
            return Err(invalid(
                "Unidade de desenho vale para DXF sem unidade; escala de folha vale para PDF. Imagens são calibradas.",
            ));
        }
    };
    let mut counts: BTreeMap<&str, usize> = BTreeMap::new();
    for entity in &parsed.entities {
        *counts.entry(entity.layer.as_str()).or_default() += 1;
    }
    let layers = parsed
        .layers
        .iter()
        .map(|l| LayerState {
            name: l.name.clone(),
            visible: !(l.off || l.frozen),
            source_off: l.off,
            source_frozen: l.frozen,
            declared: l.declared,
            entities: counts.get(l.name.as_str()).copied().unwrap_or(0),
        })
        .collect();
    let placement = match &input.placement {
        Some(p) => placement(p)?,
        None => Placement {
            anchor: [0.0, 0.0],
            origin_m: Point3::ORIGIN,
            rotation_degrees: 0.0,
        },
    };
    record_identity(project, id, actor, revision, false)?;
    state.references.push(ReferenceRecord {
        id,
        name: input.name,
        format,
        page,
        parser: PARSER_VERSION.into(),
        original: OriginalFile {
            file_name: input.file_name,
            media_type: format.media_type().into(),
            byte_len: bytes.len() as u64,
            sha256: sha256_hex(&bytes),
            content_base64: input.content_base64,
        },
        native: parsed.native,
        entity_count: parsed.entities.len(),
        layers,
        scale,
        placement,
        history: vec![PlacementEvent {
            revision,
            actor: actor.into(),
            operation: "import".into(),
            placement,
        }],
        checks: vec![],
        traces: vec![],
        conversions: vec![],
        import_warnings: parsed.warnings,
    });
    Ok(())
}

fn paper_scale(denominator: f64) -> Result<ScaleBasis, DomainError> {
    if !(denominator.is_finite() && (1.0e-3..=1.0e6).contains(&denominator)) {
        return Err(invalid(
            "A escala de folha 1:N exige N entre 0,001 e 1 000 000.",
        ));
    }
    Ok(ScaleBasis::PaperScale { denominator })
}

pub fn apply(
    project: &mut Project,
    edit: ReferenceEdit,
    actor: &str,
    revision: u64,
) -> Result<(), DomainError> {
    validate_name(actor)?;
    let mut candidate = project.clone();
    let mut state = state(&candidate)?;
    let position = |state: &ReferencesState, id: Uuid| {
        state
            .references
            .iter()
            .position(|r| r.id == id)
            .ok_or(DomainError::UnknownReference(id))
    };
    match edit {
        ReferenceEdit::Import { id, reference } => {
            import(&mut candidate, &mut state, id, *reference, actor, revision)?;
        }
        ReferenceEdit::SetUnit { reference_id, unit } => {
            let index = position(&state, reference_id)?;
            let reference = &mut state.references[index];
            if !matches!(reference.native, NativeUnits::Missing { .. }) {
                return Err(invalid(format!(
                    "{}: a unidade só pode ser escolhida em DXF sem unidade declarada. Use calibração nos demais casos.",
                    label(reference)
                )));
            }
            reference.scale = ScaleBasis::ChosenUnit { unit };
        }
        ReferenceEdit::SetPaperScale {
            reference_id,
            denominator,
        } => {
            let index = position(&state, reference_id)?;
            let reference = &mut state.references[index];
            if !matches!(reference.native, NativeUnits::PdfPoint { .. }) {
                return Err(invalid(format!(
                    "{}: escala de folha vale apenas para PDF.",
                    label(reference)
                )));
            }
            reference.scale = paper_scale(denominator)?;
        }
        ReferenceEdit::Calibrate {
            reference_id,
            calibration,
        } => {
            let index = position(&state, reference_id)?;
            let loaded = Loaded::new(state.references[index].clone())?;
            let (metres_per_unit, distances, report) = calibrate(&loaded, &calibration)?;
            state.references[index].scale = ScaleBasis::Calibrated {
                metres_per_unit,
                distances,
                report,
            };
        }
        ReferenceEdit::Place {
            reference_id,
            placement: input,
        } => {
            let index = position(&state, reference_id)?;
            let reference = &mut state.references[index];
            reference.placement = placement(&input)?;
            reference.history.push(PlacementEvent {
                revision,
                actor: actor.into(),
                operation: "place".into(),
                placement: reference.placement,
            });
        }
        ReferenceEdit::Move {
            reference_id,
            translation,
            rotation_degrees,
        } => {
            let index = position(&state, reference_id)?;
            let reference = &mut state.references[index];
            if !rotation_degrees.is_finite() {
                return Err(DomainError::InvalidFrame);
            }
            let delta = translation.to_si()?.as_array();
            let o = reference.placement.origin_m.as_array();
            reference.placement.origin_m =
                Point3::try_from([o[0] + delta[0], o[1] + delta[1], o[2] + delta[2]])?;
            reference.placement.rotation_degrees =
                normalise_degrees(reference.placement.rotation_degrees + rotation_degrees);
            reference.history.push(PlacementEvent {
                revision,
                actor: actor.into(),
                operation: "move".into(),
                placement: reference.placement,
            });
        }
        ReferenceEdit::SetLayerVisibility {
            reference_id,
            layer,
            visible,
        } => {
            let index = position(&state, reference_id)?;
            let reference = &mut state.references[index];
            let context = label(reference);
            let entry = reference
                .layers
                .iter_mut()
                .find(|l| l.name == layer)
                .ok_or_else(|| invalid(format!("{context}: camada '{layer}' inexistente.")))?;
            if entry.visible == visible {
                return Err(invalid(format!(
                    "{context}: a camada '{layer}' já está {}.",
                    if visible { "ligada" } else { "desligada" }
                )));
            }
            entry.visible = visible;
        }
        ReferenceEdit::SetChecks {
            reference_id,
            checks,
        } => {
            let index = position(&state, reference_id)?;
            if checks.len() > MAX_CHECKS {
                return Err(invalid(format!("Limite de {MAX_CHECKS} conferências.")));
            }
            let mut names = BTreeSet::new();
            for check in &checks {
                validate_name(&check.name)?;
                if !names.insert(check.name.as_str()) {
                    return Err(invalid(format!("Conferência '{}' repetida.", check.name)));
                }
                if native_distance(check.a, check.b) <= 1e-12 || check.length.to_metres() <= 0.0 {
                    return Err(invalid(format!(
                        "Conferência '{}': informe dois pontos distintos e medida positiva.",
                        check.name
                    )));
                }
            }
            state.references[index].checks = checks;
        }
        ReferenceEdit::AcceptTraces {
            reference_id,
            traces,
        } => {
            let index = position(&state, reference_id)?;
            let reference = &mut state.references[index];
            if traces.is_empty() || reference.traces.len() + traces.len() > MAX_TRACES {
                return Err(invalid(format!(
                    "Aceite de 1 a {MAX_TRACES} traços por referência."
                )));
            }
            for trace in traces {
                if !finite2(trace.a)
                    || !finite2(trace.b)
                    || native_distance(trace.a, trace.b) <= 1e-12
                    || !(0.0..=1.0).contains(&trace.confidence)
                    || trace.geometric_difference_px < 0.0
                {
                    return Err(invalid("Traço proposto inválido."));
                }
                reference.traces.push(AcceptedTrace {
                    a: trace.a,
                    b: trace.b,
                    confidence: trace.confidence,
                    geometric_difference_px: trace.geometric_difference_px,
                    revision,
                    actor: actor.into(),
                });
            }
            let count = reference.traces.len();
            match reference.layers.iter_mut().find(|l| l.name == TRACE_LAYER) {
                Some(layer) => layer.entities = count,
                None => reference.layers.push(LayerState {
                    name: TRACE_LAYER.into(),
                    visible: true,
                    source_off: false,
                    source_frozen: false,
                    declared: false,
                    entities: count,
                }),
            }
        }
        ReferenceEdit::Convert {
            id,
            reference_id,
            conversion,
            preview_sha256,
        } => {
            if id.is_nil() || candidate.model.identities.contains_key(&id) {
                return Err(DomainError::DuplicateIdentity(id));
            }
            let (preview, planned) = plan(&candidate, reference_id, &conversion)?;
            if preview.preview_sha256 != preview_sha256 {
                return Err(invalid(
                    "A conversão exige a prévia vigente: gere a prévia, confira as medidas e confirme com o seu código.",
                ));
            }
            if preview.divergent_checks > 0 && !conversion.accept_dimensional_differences {
                return Err(invalid(format!(
                    "{} medida(s) desenhada(s) diferem da seção escolhida. Ajuste a seção ou aceite explicitamente as diferenças.",
                    preview.divergent_checks
                )));
            }
            let index = position(&state, reference_id)?;
            let reference = state.references[index].clone();
            let mut converted = Vec::new();
            for (k, (piece, item)) in planned.into_iter().zip(&preview.items).enumerate() {
                let object_id = match piece {
                    Planned::Member(input) => {
                        let object_id = derived_id(id, "piece", k);
                        crate::framing::apply(
                            &mut candidate,
                            FramingEdit::PutMember {
                                id: object_id,
                                input,
                            },
                            actor,
                            revision,
                        )?;
                        object_id
                    }
                    Planned::Slab(spec) => {
                        crate::surfaces::put_surface(&mut candidate, None, *spec, actor, revision)?
                    }
                };
                let entities = item
                    .entities
                    .iter()
                    .map(|e| format!("e{e}"))
                    .collect::<Vec<_>>()
                    .join(",");
                candidate
                    .model
                    .identities
                    .get_mut(&object_id)
                    .ok_or(DomainError::UnknownReference(object_id))?
                    .origin = SourceOrigin::Imported {
                    system: REFERENCES_KEY.into(),
                    reference: truncate(
                        &format!(
                            "{} sha256:{}",
                            reference.name,
                            &reference.original.sha256[..16]
                        ),
                        crate::MAX_NAME_CHARACTERS,
                    ),
                    external_id: truncate(
                        &format!("{reference_id}#{entities}"),
                        crate::MAX_NAME_CHARACTERS,
                    ),
                };
                converted.push(ConvertedItem {
                    object_id,
                    kind: item.kind.clone(),
                    name: item.name.clone(),
                    entities: item.entities.clone(),
                });
            }
            record_identity(&mut candidate, id, actor, revision, false)?;
            state.references[index].conversions.push(ConversionRecord {
                id,
                revision,
                actor: actor.into(),
                reference_sha256: reference.original.sha256.clone(),
                preview_sha256,
                scale: reference.scale.clone(),
                placement: reference.placement,
                items: converted,
            });
        }
        ReferenceEdit::Remove { reference_id } => {
            let index = position(&state, reference_id)?;
            let removed = state.references.remove(index);
            for id in std::iter::once(removed.id).chain(removed.conversions.iter().map(|c| c.id)) {
                candidate
                    .model
                    .identities
                    .get_mut(&id)
                    .ok_or(DomainError::UnknownReference(id))?
                    .retired_revision = Some(revision);
            }
        }
    }
    store(&mut candidate, &state)?;
    validate_project(&candidate)?;
    *project = candidate;
    Ok(())
}
