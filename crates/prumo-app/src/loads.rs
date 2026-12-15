//! PRU-025: transferência de cargas aos elementos analíticos.
//!
//! Recebe as ações por uma interface explícita ([`LoadModelOptions`]) e as
//! converte em cargas do contrato do motor, sempre sobre elementos do modelo
//! analítico (nunca direto aos apoios):
//!
//! - peso próprio por objeto físico, a partir da densidade do material do
//!   projeto e da geometria; cada objeto físico conta uma vez, e as
//!   sobreposições declaradas (pilar dentro da espessura da laje, viga sob a
//!   laje distribuída por área tributária) são deduzidas da barra;
//! - cargas de área, de linha, pontuais e de parede na posição real, sobre
//!   cascas (pressão por elemento ou forças nodais estaticamente equivalentes
//!   pelas funções de forma) ou sobre barras (carga distribuída ou pares de
//!   forças com o binário da excentricidade);
//! - lajes não modeladas como casca, por área tributária declarada: células
//!   da bissetriz das bordas apoiadas em laje convexa, sem aberturas, com
//!   todas as bordas apoiadas em vigas declaradas.
//!
//! Domínio de validade: cargas em superfície não analítica, sobre abertura,
//! fora do contorno, fora da barra, parede fora do apoio declarado e regra
//! tributária fora do domínio são recusadas com código e entidade.
//!
//! As cargas do domínio hoje são as ações nodais (caso `acoes`). A PRU-031
//! definirá casos de ação persistidos; esta interface é o ponto de entrada.
use crate::analysis::TranslationIssue;
use crate::shells::SurfaceMesh;
use crate::{AppError, invalid_input};
use prumo_domain::Project;
use prumo_domain::catalogue::{CatalogPayload, SectionShape, project_catalogue};
use prumo_domain::dependencies::{SourceKey, SourceKind};
use prumo_domain::model::PhysicalRole;
use prumo_domain::surfaces::{self, EdgeBehavior, LocalPoint};
use prumo_solver as solver;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use uuid::Uuid;

/// Gravidade padrão (valor convencional adotado pela 3ª CGPM, 1901), o mesmo
/// usado nas quantidades das superfícies. Não é valor normativo de projeto.
pub const GRAVITY_M_S2: f64 = 9.80665;
pub const DEFAULT_SELF_WEIGHT_CASE: &str = "peso_proprio";
pub const TRACE_PREFIX: &str = "rastreio:";
pub const MAX_LOAD_REQUESTS: usize = 2_000;
pub const MAX_TRACES: usize = 16;
pub const MAX_LOAD_CASES: usize = 64;
pub const MAX_REGION_VERTICES: usize = 512;
/// Subtrechos de uma carga de linha parcial sobre barra (dois pontos cada).
pub const MEMBER_SUBSEGMENTS: usize = 8;
/// Folga entre a base de uma parede e a face da laje ou viga declarada.
pub const WALL_CONTACT_TOLERANCE_M: f64 = 0.02;
/// Distância máxima, em planta, entre a borda tributária e o eixo da viga.
pub const ALIGNMENT_TOLERANCE_M: f64 = 1.0e-3;
/// Concordância exigida entre a resultante declarada de uma ação e a soma das
/// cargas em que ela foi distribuída (relativa).
pub const DISTRIBUTION_TOLERANCE: f64 = 1.0e-8;
const GEOMETRY_EPS: f64 = 1.0e-9;

type V2 = [f64; 2];
type V3 = [f64; 3];

// ---------------------------------------------------------------- pedidos

/// Ações a transferir. Vazio: só as ações nodais do modelo (caso `acoes`).
#[derive(Clone, Debug, Default, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct LoadModelOptions {
    /// Peso próprio automático de barras e superfícies.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub self_weight: Option<SelfWeightOptions>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub area_loads: Vec<AreaLoad>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub line_loads: Vec<LineLoad>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub point_loads: Vec<PointLoad>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub wall_loads: Vec<WallLoad>,
    /// Superfícies analíticas distribuídas por área tributária (não viram casca).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tributary_surfaces: Vec<Uuid>,
    /// Ações rastreadas isoladamente até os apoios: identificador do pedido,
    /// da ação nodal (UUID) ou `peso_proprio:<objeto>`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub trace: Vec<String>,
}

impl LoadModelOptions {
    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }
}

fn default_self_weight_case() -> String {
    DEFAULT_SELF_WEIGHT_CASE.into()
}
fn default_down() -> V3 {
    [0.0, 0.0, -1.0]
}
fn default_area_origin() -> String {
    "carga de área".into()
}
fn default_line_origin() -> String {
    "carga de linha".into()
}
fn default_point_origin() -> String {
    "equipamento".into()
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct SelfWeightOptions {
    #[serde(default = "default_self_weight_case")]
    pub case_id: String,
    /// Direção unitária da gravidade nos eixos de engenharia (padrão −Z).
    #[serde(default = "default_down")]
    pub direction: V3,
}

impl Default for SelfWeightOptions {
    fn default() -> Self {
        Self {
            case_id: default_self_weight_case(),
            direction: default_down(),
        }
    }
}

/// Pressão uniforme sobre uma superfície analítica, em toda a área com
/// material ou numa região poligonal (coordenadas locais da superfície, m).
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct AreaLoad {
    pub id: String,
    pub case_id: String,
    #[serde(default = "default_area_origin")]
    pub origin: String,
    pub surface_id: Uuid,
    /// Pa (N/m²) de superfície média, ao longo de `direction`.
    pub pressure_pa: f64,
    #[serde(default = "default_down")]
    pub direction: V3,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub region: Option<Vec<LocalPoint>>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum LineTarget {
    /// Segmento no plano local da superfície.
    Surface {
        surface_id: Uuid,
        start: LocalPoint,
        end: LocalPoint,
    },
    /// Trecho do comprimento flexível da barra analítica, medido do início
    /// do trecho flexível (m); excentricidade do ponto real em relação ao eixo
    /// (eixos de engenharia, m), que gera binário.
    Member {
        member_id: Uuid,
        start_m: f64,
        end_m: f64,
        #[serde(default)]
        eccentricity_m: V3,
    },
}

/// Carga de linha linearmente variável (N/m, eixos de engenharia).
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct LineLoad {
    pub id: String,
    pub case_id: String,
    #[serde(default = "default_line_origin")]
    pub origin: String,
    pub target: LineTarget,
    pub start_n_per_m: V3,
    pub end_n_per_m: V3,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum PointTarget {
    Surface {
        surface_id: Uuid,
        point: LocalPoint,
    },
    Member {
        member_id: Uuid,
        distance_m: f64,
        #[serde(default)]
        eccentricity_m: V3,
    },
}

/// Força concentrada (equipamento) na posição real (N, eixos de engenharia).
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct PointLoad {
    pub id: String,
    pub case_id: String,
    #[serde(default = "default_point_origin")]
    pub origin: String,
    pub target: PointTarget,
    pub force_n: V3,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum WallTarget {
    Surface { surface_id: Uuid },
    Member { member_id: Uuid },
}

/// Peso de uma parede (superfície vertical com material) descarregado ao
/// longo da sua base sobre a laje ou viga declarada.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct WallLoad {
    pub id: String,
    pub case_id: String,
    pub wall_id: Uuid,
    pub target: WallTarget,
}

// ---------------------------------------------------------------- registros

/// Uma ação do livro de balanço: resultante declarada (geometria e valor do
/// pedido) e resultante das cargas em que foi distribuída.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct LoadRecord {
    pub id: String,
    pub case_id: String,
    /// `acao_nodal`, `peso_proprio`, `deducao_sobreposicao`, `carga_de_area`,
    /// `carga_de_linha`, `carga_pontual` ou `parede`.
    pub origin: String,
    pub label: String,
    pub source_ids: Vec<Uuid>,
    pub target_id: Option<Uuid>,
    /// `no`, `barra`, `casca` ou `area_tributaria`.
    pub transfer: String,
    pub declared_force_n: V3,
    pub declared_moment_nm: V3,
    pub distributed_force_n: V3,
    pub distributed_moment_nm: V3,
    /// Diferença de momento da regra tributária (a carga vai ao eixo da viga).
    pub moment_shift_nm: V3,
    pub solver_loads: usize,
    pub notes: Vec<String>,
}

/// Uma borda tributária: célula, viga e força transferida.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct TributaryEdge {
    pub edge: usize,
    pub support_object_id: Uuid,
    pub cell_area_m2: f64,
    pub member_ids: Vec<Uuid>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct TributarySummary {
    pub surface_id: Uuid,
    pub name: String,
    pub rule: String,
    pub area_m2: f64,
    pub edges: Vec<TributaryEdge>,
}

/// Alvo de uma carga do motor, para a atribuição a componentes e pavimentos.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Target {
    Node(String),
    Member(String),
    Shell(String),
}

/// Carga do motor com a ação que a originou e a sua resultante.
#[derive(Clone, Debug)]
pub(crate) struct Item {
    pub record: usize,
    pub load: solver::Load,
    pub case_id: String,
    pub target: Target,
    pub force: V3,
    pub moment: V3,
}

#[derive(Clone, Debug)]
pub(crate) struct LoadPlan {
    pub records: Vec<LoadRecord>,
    pub items: Vec<Item>,
    /// Casos de rastreio: (ação, caso).
    pub traces: Vec<(String, String)>,
    pub tributary: Vec<TributarySummary>,
    pub gravity_direction: V3,
    pub rules: Vec<String>,
    pub warnings: Vec<TranslationIssue>,
    pub storeys: Vec<crate::ledger::Storey>,
    pub components: Vec<crate::ledger::Component>,
    /// Barra ou casca do motor → componente.
    pub element_component: BTreeMap<String, usize>,
}

fn issue(code: &str, message: impl Into<String>, ids: &[Uuid]) -> TranslationIssue {
    TranslationIssue {
        code: code.into(),
        message: message.into(),
        entity_ids: ids.to_vec(),
    }
}

// ---------------------------------------------------------------- vetores

fn sub(a: V3, b: V3) -> V3 {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}
fn add(a: V3, b: V3) -> V3 {
    [a[0] + b[0], a[1] + b[1], a[2] + b[2]]
}
fn scale(a: V3, s: f64) -> V3 {
    [a[0] * s, a[1] * s, a[2] * s]
}
fn dot(a: V3, b: V3) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}
fn cross(a: V3, b: V3) -> V3 {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}
fn norm(a: V3) -> f64 {
    dot(a, a).sqrt()
}
fn finite3(a: &V3) -> bool {
    a.iter().all(|v| v.is_finite() && v.abs() <= 1.0e12)
}

// ---------------------------------------------------------------- geometria plana

pub(crate) fn area_centroid(poly: &[V2]) -> (f64, V2) {
    let mut a = 0.0;
    let mut cx = 0.0;
    let mut cy = 0.0;
    for i in 0..poly.len() {
        let p = poly[i];
        let q = poly[(i + 1) % poly.len()];
        let c = p[0] * q[1] - q[0] * p[1];
        a += c;
        cx += (p[0] + q[0]) * c;
        cy += (p[1] + q[1]) * c;
    }
    a *= 0.5;
    if a.abs() < 1e-300 {
        return (0.0, poly.first().copied().unwrap_or([0.0; 2]));
    }
    (a, [cx / (6.0 * a), cy / (6.0 * a)])
}

fn cross2(o: V2, a: V2, b: V2) -> f64 {
    (a[0] - o[0]) * (b[1] - o[1]) - (a[1] - o[1]) * (b[0] - o[0])
}

/// Recorte de um polígono qualquer por um semiplano n·x ≤ c (Sutherland-Hodgman).
fn clip_half_plane(subject: &[V2], n: V2, c: f64) -> Vec<V2> {
    let mut out = Vec::with_capacity(subject.len() + 2);
    for i in 0..subject.len() {
        let p = subject[i];
        let q = subject[(i + 1) % subject.len()];
        let dp = n[0] * p[0] + n[1] * p[1] - c;
        let dq = n[0] * q[0] + n[1] * q[1] - c;
        if dp <= 0.0 {
            out.push(p);
        }
        if (dp < 0.0 && dq > 0.0) || (dp > 0.0 && dq < 0.0) {
            let t = dp / (dp - dq);
            out.push([p[0] + t * (q[0] - p[0]), p[1] + t * (q[1] - p[1])]);
        }
    }
    out
}

/// Recorte de um polígono qualquer por um polígono convexo anti-horário. A
/// área e o primeiro momento do resultado são exatos mesmo quando ele se
/// divide (arestas degeneradas se cancelam).
pub(crate) fn clip_convex(subject: &[V2], convex_ccw: &[V2]) -> Vec<V2> {
    let mut out = subject.to_vec();
    for i in 0..convex_ccw.len() {
        if out.is_empty() {
            break;
        }
        let a = convex_ccw[i];
        let b = convex_ccw[(i + 1) % convex_ccw.len()];
        // Interior à esquerda de a→b: n = (dy, −dx) aponta para fora.
        let n = [b[1] - a[1], a[0] - b[0]];
        let c = n[0] * a[0] + n[1] * a[1];
        out = clip_half_plane(&out, n, c);
    }
    out
}

fn ccw(poly: &[V2]) -> Vec<V2> {
    let mut p = poly.to_vec();
    if area_centroid(&p).0 < 0.0 {
        p.reverse();
    }
    p
}

pub(crate) fn point_in_polygon(p: V2, poly: &[V2]) -> bool {
    let mut inside = false;
    for i in 0..poly.len() {
        let a = poly[i];
        let b = poly[(i + 1) % poly.len()];
        if (a[1] > p[1]) != (b[1] > p[1]) {
            let x = a[0] + (p[1] - a[1]) / (b[1] - a[1]) * (b[0] - a[0]);
            if p[0] < x {
                inside = !inside;
            }
        }
    }
    inside
}

fn distance_to_segment(p: V2, a: V2, b: V2) -> f64 {
    let d = [b[0] - a[0], b[1] - a[1]];
    let l2 = d[0] * d[0] + d[1] * d[1];
    let t = if l2 > 0.0 {
        (((p[0] - a[0]) * d[0] + (p[1] - a[1]) * d[1]) / l2).clamp(0.0, 1.0)
    } else {
        0.0
    };
    ((p[0] - a[0] - t * d[0]).powi(2) + (p[1] - a[1] - t * d[1]).powi(2)).sqrt()
}

fn near_boundary(p: V2, poly: &[V2], tol: f64) -> bool {
    (0..poly.len()).any(|i| distance_to_segment(p, poly[i], poly[(i + 1) % poly.len()]) <= tol)
}

/// Onde um ponto cai em relação ao material da superfície.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Place {
    Material,
    Opening,
    Outside,
}

fn place(p: V2, outline: &[V2], openings: &[Vec<V2>], tol: f64) -> Place {
    if !point_in_polygon(p, outline) && !near_boundary(p, outline, tol) {
        return Place::Outside;
    }
    for o in openings {
        if point_in_polygon(p, o) && !near_boundary(p, o, tol) {
            return Place::Opening;
        }
    }
    Place::Material
}

/// Parâmetros em [0, 1] onde o segmento a→b cruza ou toca arestas do anel.
fn crossings(a: V2, b: V2, ring: &[V2], out: &mut Vec<f64>) {
    let d = [b[0] - a[0], b[1] - a[1]];
    for i in 0..ring.len() {
        let p = ring[i];
        let q = ring[(i + 1) % ring.len()];
        let e = [q[0] - p[0], q[1] - p[1]];
        let den = d[0] * e[1] - d[1] * e[0];
        if den.abs() < 1e-300 {
            continue;
        }
        let w = [p[0] - a[0], p[1] - a[1]];
        let t = (w[0] * e[1] - w[1] * e[0]) / den;
        let u = (w[0] * d[1] - w[1] * d[0]) / den;
        if (-1e-12..=1.0 + 1e-12).contains(&t) && (-1e-12..=1.0 + 1e-12).contains(&u) {
            out.push(t.clamp(0.0, 1.0));
        }
    }
}

/// Primeiro lugar fora do material ao longo do segmento, se houver.
fn segment_place(a: V2, b: V2, outline: &[V2], openings: &[Vec<V2>], tol: f64) -> Place {
    let mut ts = vec![0.0, 1.0];
    crossings(a, b, outline, &mut ts);
    for o in openings {
        crossings(a, b, o, &mut ts);
    }
    ts.sort_by(f64::total_cmp);
    for k in 0..ts.len() {
        let mut probes = vec![ts[k]];
        if k + 1 < ts.len() && ts[k + 1] - ts[k] > 1e-12 {
            probes.push(0.5 * (ts[k] + ts[k + 1]));
        }
        for t in probes {
            let p = [a[0] + t * (b[0] - a[0]), a[1] + t * (b[1] - a[1])];
            let at = place(p, outline, openings, tol);
            if at != Place::Material {
                return at;
            }
        }
    }
    Place::Material
}

fn segments_cross_properly(a: V2, b: V2, c: V2, d: V2) -> bool {
    let d1 = cross2(a, b, c);
    let d2 = cross2(a, b, d);
    let d3 = cross2(c, d, a);
    let d4 = cross2(c, d, b);
    d1 * d2 < 0.0 && d3 * d4 < 0.0
}

fn polygon_is_simple(poly: &[V2]) -> bool {
    let n = poly.len();
    if n < 3 {
        return false;
    }
    for i in 0..n {
        for j in i + 1..n {
            if j == i + 1 || (i == 0 && j == n - 1) {
                continue;
            }
            if segments_cross_properly(poly[i], poly[(i + 1) % n], poly[j], poly[(j + 1) % n]) {
                return false;
            }
        }
    }
    area_centroid(poly).0.abs() > 1e-12
}

/// Polígono convexo (anti-horário ou horário), sem vértices colineares exigidos.
fn is_convex(poly: &[V2]) -> bool {
    let n = poly.len();
    let mut sign = 0.0_f64;
    for i in 0..n {
        let c = cross2(poly[i], poly[(i + 1) % n], poly[(i + 2) % n]);
        if c.abs() <= 1e-12 {
            continue;
        }
        if sign == 0.0 {
            sign = c.signum();
        } else if c.signum() != sign {
            return false;
        }
    }
    sign != 0.0
}

/// Interseção de um segmento com um polígono convexo anti-horário
/// (Cyrus-Beck): intervalo de parâmetros.
fn clip_segment_convex(a: V2, b: V2, convex_ccw: &[V2]) -> Option<(f64, f64)> {
    let (mut t0, mut t1) = (0.0_f64, 1.0_f64);
    let d = [b[0] - a[0], b[1] - a[1]];
    for i in 0..convex_ccw.len() {
        let p = convex_ccw[i];
        let q = convex_ccw[(i + 1) % convex_ccw.len()];
        // Interior: cross(q − p, x − p) ≥ 0.
        let e = [q[0] - p[0], q[1] - p[1]];
        let f0 = e[0] * (a[1] - p[1]) - e[1] * (a[0] - p[0]);
        let fd = e[0] * d[1] - e[1] * d[0];
        if fd.abs() < 1e-300 {
            if f0 < -1e-12 * (e[0].hypot(e[1])) {
                return None;
            }
            continue;
        }
        let t = -f0 / fd;
        if fd > 0.0 {
            t0 = t0.max(t);
        } else {
            t1 = t1.min(t);
        }
        if t0 > t1 {
            return None;
        }
    }
    (t1 - t0 > 1e-12).then_some((t0, t1))
}

/// Comprimento da interseção da reta s = cte com os polígonos (soma dos
/// trechos internos), para s interior a um intervalo sem vértices.
fn chord(polys: &[Vec<V2>], s: f64) -> f64 {
    let mut total = 0.0;
    for poly in polys {
        let mut hs = Vec::new();
        for i in 0..poly.len() {
            let p = poly[i];
            let q = poly[(i + 1) % poly.len()];
            if (p[0] - s) * (q[0] - s) < 0.0 {
                let t = (s - p[0]) / (q[0] - p[0]);
                hs.push(p[1] + t * (q[1] - p[1]));
            }
        }
        hs.sort_by(f64::total_cmp);
        for pair in hs.as_chunks::<2>().0 {
            total += pair[1] - pair[0];
        }
    }
    total
}

/// Função de faixa: polígonos em coordenadas (s, h) → trechos [a, b] com o
/// comprimento de corda linear entre c(a) e c(b). Exata para polígonos.
fn strips(polys: &[Vec<V2>]) -> Vec<(f64, f64, f64, f64)> {
    let mut breaks: Vec<f64> = polys.iter().flatten().map(|p| p[0]).collect();
    breaks.sort_by(f64::total_cmp);
    breaks.dedup_by(|x, y| (*x - *y).abs() <= 1e-12);
    let mut out = Vec::new();
    for w in breaks.windows(2) {
        let (a, b) = (w[0], w[1]);
        if b - a <= 1e-12 {
            continue;
        }
        let c1 = chord(polys, a + (b - a) / 3.0);
        let c2 = chord(polys, a + 2.0 * (b - a) / 3.0);
        let (ca, cb) = (2.0 * c1 - c2, 2.0 * c2 - c1);
        if ca.abs() + cb.abs() > 0.0 {
            out.push((a, b, ca, cb));
        }
    }
    out
}

/// Funções de forma bilineares no ponto p de um quadrilátero convexo.
fn shape_at(quad: &[V2; 4], p: V2) -> Option<[f64; 4]> {
    let (mut xi, mut eta) = (0.0_f64, 0.0_f64);
    let n = |xi: f64, eta: f64| {
        [
            0.25 * (1.0 - xi) * (1.0 - eta),
            0.25 * (1.0 + xi) * (1.0 - eta),
            0.25 * (1.0 + xi) * (1.0 + eta),
            0.25 * (1.0 - xi) * (1.0 + eta),
        ]
    };
    let size = (0..4)
        .map(|k| distance_to_segment(quad[k], quad[(k + 1) % 4], quad[(k + 1) % 4]))
        .fold(0.0_f64, f64::max)
        .max(f64::MIN_POSITIVE);
    for _ in 0..60 {
        let w = n(xi, eta);
        let x = [
            (0..4).map(|k| w[k] * quad[k][0]).sum::<f64>(),
            (0..4).map(|k| w[k] * quad[k][1]).sum::<f64>(),
        ];
        let r = [x[0] - p[0], x[1] - p[1]];
        if r[0].hypot(r[1]) <= 1e-13 * size {
            break;
        }
        let dxi = [
            -0.25 * (1.0 - eta),
            0.25 * (1.0 - eta),
            0.25 * (1.0 + eta),
            -0.25 * (1.0 + eta),
        ];
        let deta = [
            -0.25 * (1.0 - xi),
            -0.25 * (1.0 + xi),
            0.25 * (1.0 + xi),
            0.25 * (1.0 - xi),
        ];
        let j = [
            [
                (0..4).map(|k| dxi[k] * quad[k][0]).sum::<f64>(),
                (0..4).map(|k| deta[k] * quad[k][0]).sum::<f64>(),
            ],
            [
                (0..4).map(|k| dxi[k] * quad[k][1]).sum::<f64>(),
                (0..4).map(|k| deta[k] * quad[k][1]).sum::<f64>(),
            ],
        ];
        let det = j[0][0] * j[1][1] - j[0][1] * j[1][0];
        if det.abs() < 1e-300 {
            return None;
        }
        xi -= (j[1][1] * r[0] - j[0][1] * r[1]) / det;
        eta -= (-j[1][0] * r[0] + j[0][0] * r[1]) / det;
    }
    let w = n(xi, eta);
    let tol = 1e-9;
    (xi.abs() <= 1.0 + tol && eta.abs() <= 1.0 + tol).then_some(w)
}

// ---------------------------------------------------------------- contexto

struct MemberGeo {
    id: Uuid,
    label: String,
    object_id: Option<Uuid>,
    /// Nós analíticos e extremidades flexíveis.
    nodes: [V3; 2],
    ends: [V3; 2],
    node_ids: [String; 2],
    offsets: [V3; 2],
    axis: V3,
    local_y: V3,
    local_z: V3,
    length: f64,
    area: Option<f64>,
    shape: Option<SectionShape>,
    density: Option<(Uuid, String, f64)>,
}

impl MemberGeo {
    fn point_at(&self, distance: f64) -> V3 {
        add(self.ends[0], scale(self.axis, distance))
    }
}

struct Ctx<'a> {
    project: &'a Project,
    members: BTreeMap<Uuid, MemberGeo>,
    meshes: BTreeMap<Uuid, &'a SurfaceMesh>,
    reference: V3,
    issues: Vec<TranslationIssue>,
    records: Vec<LoadRecord>,
    generated: Vec<Vec<(solver::Load, Target)>>,
    tributary: Vec<TributarySummary>,
    cells: BTreeMap<Uuid, TributaryGeometry>,
    nodes: BTreeMap<String, V3>,
}

/// Geometria da regra tributária de uma laje.
struct TributaryGeometry {
    frame: surfaces::SurfaceFrame,
    outline: Vec<V2>,
    /// Por borda: célula convexa, origem e direção da borda, comprimento e
    /// trechos (início, fim ao longo da borda) de cada barra.
    edges: Vec<TributaryEdgeGeometry>,
}

struct TributaryEdgeGeometry {
    cell: Vec<V2>,
    origin: V2,
    direction: V2,
    length: f64,
    /// (barra, s no nó inicial, s no nó final).
    members: Vec<(Uuid, f64, f64)>,
}

fn local_to_world(frame: &surfaces::SurfaceFrame, p: V2) -> V3 {
    let o = frame.origin_m.as_array();
    add(add(o, scale(frame.u, p[0])), scale(frame.v, p[1]))
}

fn world_to_local(frame: &surfaces::SurfaceFrame, p: V3) -> (V2, f64) {
    let d = sub(p, frame.origin_m.as_array());
    ([dot(d, frame.u), dot(d, frame.v)], dot(d, frame.normal()))
}

fn valid_id(text: &str, allow_colon: bool) -> bool {
    !text.is_empty()
        && text.len() <= 64
        && text.chars().all(|c| {
            c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.') || (allow_colon && c == ':')
        })
}

fn valid_label(text: &str) -> bool {
    !text.trim().is_empty() && text.chars().count() <= 64 && !text.chars().any(char::is_control)
}

fn unit_direction(d: V3) -> Option<V3> {
    let n = norm(d);
    (finite3(&d) && (n - 1.0).abs() <= 1e-9).then_some(d)
}

/// Resultante de uma carga do motor em relação a `reference`.
fn resultant(
    load: &solver::Load,
    nodes: &BTreeMap<String, V3>,
    members: &BTreeMap<String, (V3, V3, f64, [V3; 3])>,
    shells: &BTreeMap<String, (f64, V3)>,
    reference: V3,
) -> (V3, V3) {
    let r = |p: V3| sub(p, reference);
    let to_global = |frame: solver::LoadFrame, axes: &[V3; 3], v: V3| match frame {
        solver::LoadFrame::Global => v,
        solver::LoadFrame::Local => add(
            add(scale(axes[0], v[0]), scale(axes[1], v[1])),
            scale(axes[2], v[2]),
        ),
    };
    match load {
        solver::Load::Nodal {
            node,
            force_n,
            moment_nm,
        } => {
            let p = nodes.get(node).copied().unwrap_or([0.0; 3]);
            (*force_n, add(cross(r(p), *force_n), *moment_nm))
        }
        solver::Load::Distributed {
            member,
            frame,
            start_n_per_m,
            end_n_per_m,
        } => {
            let Some((start, axis, l, axes)) = members.get(member) else {
                return ([0.0; 3], [0.0; 3]);
            };
            let w0 = to_global(*frame, axes, *start_n_per_m);
            let w1 = to_global(*frame, axes, *end_n_per_m);
            let f = scale(add(w0, w1), l / 2.0);
            let m = add(
                cross(r(*start), f),
                cross(
                    *axis,
                    scale(add(scale(w0, 1.0 / 6.0), scale(w1, 1.0 / 3.0)), l * l),
                ),
            );
            (f, m)
        }
        solver::Load::Point {
            member,
            frame,
            fraction,
            force_n,
            moment_nm,
        } => {
            let Some((start, axis, l, axes)) = members.get(member) else {
                return ([0.0; 3], [0.0; 3]);
            };
            let p = add(*start, scale(*axis, fraction * l));
            let f = to_global(*frame, axes, *force_n);
            (f, add(cross(r(p), f), to_global(*frame, axes, *moment_nm)))
        }
        solver::Load::ShellTraction { shell, traction_pa } => {
            let Some((area, centroid)) = shells.get(shell) else {
                return ([0.0; 3], [0.0; 3]);
            };
            let f = scale(*traction_pa, *area);
            (f, cross(r(*centroid), f))
        }
        _ => ([0.0; 3], [0.0; 3]),
    }
}

// ---------------------------------------------------------------- tradução

#[allow(clippy::too_many_lines)]
pub(crate) fn translate_loads(
    project: &Project,
    options: &LoadModelOptions,
    input: &mut solver::AnalysisInput,
    meshes: &[SurfaceMesh],
    sources: &mut BTreeSet<SourceKey>,
    issues: &mut Vec<TranslationIssue>,
) -> Result<LoadPlan, AppError> {
    let gravity_direction = options
        .self_weight
        .as_ref()
        .map_or(default_down(), |s| s.direction);
    let mut plan = LoadPlan {
        records: Vec::new(),
        items: Vec::new(),
        traces: Vec::new(),
        tributary: Vec::new(),
        gravity_direction,
        rules: rules_text(),
        warnings: Vec::new(),
        storeys: Vec::new(),
        components: Vec::new(),
        element_component: BTreeMap::new(),
    };
    // Limites conferidos antes de alocar.
    let requests = options.area_loads.len()
        + options.line_loads.len()
        + options.point_loads.len()
        + options.wall_loads.len();
    if requests > MAX_LOAD_REQUESTS
        || options.trace.len() > MAX_TRACES
        || options.tributary_surfaces.len() > 1_000
        || options.area_loads.iter().any(|a| {
            a.region
                .as_ref()
                .is_some_and(|r| r.len() > MAX_REGION_VERTICES)
        })
    {
        issues.push(issue("load_limits_exceeded", format!("Até {MAX_LOAD_REQUESTS} ações, {MAX_TRACES} rastreios, 1000 superfícies tributárias e {MAX_REGION_VERTICES} vértices por região."), &[]));
        return Ok(plan);
    }
    // Identificadores e casos.
    let mut ids = BTreeSet::new();
    let mut bad = Vec::new();
    let check_case = |case: &str, bad: &mut Vec<String>| {
        if !valid_id(case, false) {
            bad.push(format!("caso '{case}'"));
        }
    };
    for (id, case, origin) in options
        .area_loads
        .iter()
        .map(|a| (&a.id, &a.case_id, Some(&a.origin)))
        .chain(
            options
                .line_loads
                .iter()
                .map(|a| (&a.id, &a.case_id, Some(&a.origin))),
        )
        .chain(
            options
                .point_loads
                .iter()
                .map(|a| (&a.id, &a.case_id, Some(&a.origin))),
        )
        .chain(options.wall_loads.iter().map(|a| (&a.id, &a.case_id, None)))
    {
        if !valid_id(id, false) || !ids.insert(id.clone()) {
            bad.push(format!("identificador '{id}' inválido ou repetido"));
        }
        check_case(case, &mut bad);
        if origin.is_some_and(|o| !valid_label(o)) {
            bad.push(format!("origem da ação '{id}'"));
        }
    }
    if let Some(sw) = &options.self_weight {
        check_case(&sw.case_id, &mut bad);
        if unit_direction(sw.direction).is_none() {
            bad.push("direção da gravidade (vetor unitário)".into());
        }
    }
    if !bad.is_empty() {
        issues.push(issue(
            "invalid_load_request",
            format!(
                "Ações recusadas: {}. Identificadores e casos usam até 64 letras, algarismos, '_', '-' ou '.'.",
                bad.join("; ")
            ),
            &[],
        ));
        return Ok(plan);
    }

    let catalogue = project_catalogue(project).map_err(invalid_input)?;
    let nodes: BTreeMap<String, V3> = input
        .nodes
        .iter()
        .map(|n| (n.id.clone(), n.position_m))
        .collect();
    // Dono de cada barra (enquadramento) e seção.
    let mut owner: BTreeMap<Uuid, (Uuid, Option<Uuid>, Uuid)> = BTreeMap::new();
    for object in &project.objects {
        if let Some(record) = prumo_domain::framing::metadata(object).map_err(invalid_input)? {
            for member in &record.member_ids {
                owner.insert(
                    *member,
                    (
                        object.id,
                        record.input.sections.first().map(|s| s.section_id),
                        record.input.material_id,
                    ),
                );
            }
        }
    }
    let mut members = BTreeMap::new();
    for m in &input.members {
        let Ok(id) = Uuid::parse_str(&m.id) else {
            continue;
        };
        let (Some(a), Some(b)) = (nodes.get(&m.start_node), nodes.get(&m.end_node)) else {
            continue;
        };
        let e0 = add(*a, m.offsets_m[0]);
        let e1 = add(*b, m.offsets_m[1]);
        let length = norm(sub(e1, e0));
        if length <= 0.0 {
            continue;
        }
        let axis = scale(sub(e1, e0), 1.0 / length);
        let local_z = cross(axis, m.local_y);
        let area = match &m.section {
            solver::SectionDefinition::Constant { properties } => Some(properties.area_m2),
            solver::SectionDefinition::Variable { .. } => None,
        };
        let (object_id, section_id, material_id) = owner
            .get(&id)
            .map_or((None, None, None), |(o, s, mat)| (Some(*o), *s, Some(*mat)));
        let shape = section_id.and_then(|s| {
            catalogue.latest(s).ok().and_then(|e| match &e.payload {
                CatalogPayload::Section { shape } => Some(shape.clone()),
                _ => None,
            })
        });
        let density = material_id.and_then(|mid| {
            project
                .model
                .materials
                .iter()
                .find(|x| x.id == mid)
                .map(|x| (x.id, x.name.clone(), x.density.si()))
        });
        let label = project
            .model
            .analytical_members
            .iter()
            .find(|x| x.id == id)
            .map_or_else(|| m.id.clone(), |x| x.name.clone());
        members.insert(
            id,
            MemberGeo {
                id,
                label,
                object_id,
                nodes: [*a, *b],
                ends: [e0, e1],
                node_ids: [m.start_node.clone(), m.end_node.clone()],
                offsets: m.offsets_m,
                axis,
                local_y: m.local_y,
                local_z,
                length,
                area,
                shape,
                density,
            },
        );
    }
    let mut ctx = Ctx {
        project,
        members,
        meshes: meshes.iter().map(|m| (m.object_id, m)).collect(),
        reference: [0.0; 3],
        issues: Vec::new(),
        records: Vec::new(),
        generated: Vec::new(),
        tributary: Vec::new(),
        cells: BTreeMap::new(),
        nodes,
    };

    // Ações nodais do modelo: caso `acoes`, já traduzidas em ordem.
    let base = input
        .load_cases
        .iter()
        .position(|c| c.id == crate::analysis::ACTIONS_CASE_ID);
    if let Some(base) = base {
        for (action, load) in project
            .model
            .actions
            .iter()
            .zip(&input.load_cases[base].loads)
        {
            let solver::Load::Nodal {
                node,
                force_n,
                moment_nm,
            } = load
            else {
                continue;
            };
            let p = ctx.nodes.get(node).copied().unwrap_or([0.0; 3]);
            ctx.records.push(LoadRecord {
                id: action.id.to_string(),
                case_id: crate::analysis::ACTIONS_CASE_ID.into(),
                origin: "acao_nodal".into(),
                label: action.name.clone(),
                source_ids: vec![action.id],
                target_id: Some(action.application_node_id),
                transfer: "no".into(),
                declared_force_n: *force_n,
                declared_moment_nm: add(cross(p, *force_n), *moment_nm),
                distributed_force_n: [0.0; 3],
                distributed_moment_nm: [0.0; 3],
                moment_shift_nm: [0.0; 3],
                solver_loads: 0,
                notes: Vec::new(),
            });
            ctx.generated
                .push(vec![(load.clone(), Target::Node(node.clone()))]);
        }
    }
    // Lajes tributárias (antes das cargas que as usam).
    for surface_id in &options.tributary_surfaces {
        tributary_geometry(&mut ctx, *surface_id, sources)?;
    }
    if let Some(sw) = &options.self_weight {
        self_weight(&mut ctx, sw, sources)?;
    }
    for load in &options.area_loads {
        area_load(&mut ctx, load, sources)?;
    }
    for load in &options.line_loads {
        line_load(&mut ctx, load, sources)?;
    }
    for load in &options.point_loads {
        point_load(&mut ctx, load, sources)?;
    }
    for load in &options.wall_loads {
        wall_load(&mut ctx, load, gravity_direction, sources)?;
    }
    member_nodes_on_surfaces(&ctx, input, &mut plan.warnings);

    issues.append(&mut ctx.issues);
    if !issues.is_empty() {
        plan.records = ctx.records;
        plan.tributary = ctx.tributary;
        return Ok(plan);
    }

    // Casos: `acoes` primeiro, depois na ordem em que aparecem.
    let mut case_order: Vec<String> = input.load_cases.iter().map(|c| c.id.clone()).collect();
    for record in &ctx.records {
        if !case_order.contains(&record.case_id) {
            case_order.push(record.case_id.clone());
        }
    }
    // Rastreios.
    let mut traces = Vec::new();
    for id in &options.trace {
        let matching: Vec<usize> = ctx
            .records
            .iter()
            .enumerate()
            .filter(|(_, r)| &r.id == id)
            .map(|(k, _)| k)
            .collect();
        if matching.is_empty() || !valid_id(id, true) {
            issues.push(issue(
                "trace_unknown_load",
                format!("Não há ação '{id}' para rastrear."),
                &[],
            ));
            continue;
        }
        let case = format!("{TRACE_PREFIX}{id}");
        if !case_order.contains(&case) {
            case_order.push(case.clone());
            traces.push((id.clone(), case, matching));
        }
    }
    if case_order.len() > MAX_LOAD_CASES {
        issues.push(issue(
            "load_limits_exceeded",
            format!("Até {MAX_LOAD_CASES} casos de carga, incluídos os rastreios."),
            &[],
        ));
    }
    if !issues.is_empty() {
        plan.records = ctx.records;
        return Ok(plan);
    }
    for case in &case_order {
        if !input.load_cases.iter().any(|c| &c.id == case) {
            input.load_cases.push(solver::LoadCase {
                id: case.clone(),
                loads: Vec::new(),
            });
        }
    }
    let base_case = crate::analysis::ACTIONS_CASE_ID;
    for (k, record) in ctx.records.iter().enumerate() {
        if record.case_id == base_case && record.origin == "acao_nodal" {
            continue; // já presente no caso
        }
        let case = input
            .load_cases
            .iter_mut()
            .find(|c| c.id == record.case_id)
            .ok_or_else(|| AppError::InvalidInput("caso ausente".into()))?;
        case.loads
            .extend(ctx.generated[k].iter().map(|(l, _)| l.clone()));
    }
    for (_, case, matching) in &traces {
        let loads: Vec<solver::Load> = matching
            .iter()
            .flat_map(|k| ctx.generated[*k].iter().map(|(l, _)| l.clone()))
            .collect();
        if let Some(c) = input.load_cases.iter_mut().find(|c| &c.id == case) {
            c.loads = loads;
        }
    }

    // Resultantes distribuídas (geometria final da entrada).
    ctx.reference = solver::load_flow::moment_reference(input).into();
    let member_frames: BTreeMap<String, (V3, V3, f64, [V3; 3])> = ctx
        .members
        .values()
        .map(|m| {
            (
                m.id.to_string(),
                (m.ends[0], m.axis, m.length, [m.axis, m.local_y, m.local_z]),
            )
        })
        .collect();
    let mut shells: BTreeMap<String, (f64, V3)> = BTreeMap::new();
    for s in &input.shells {
        let p: Vec<V3> = s
            .nodes
            .iter()
            .map(|n| ctx.nodes.get(n).copied().unwrap_or([0.0; 3]))
            .collect();
        let mut area = 0.0;
        let mut first = [0.0; 3];
        for (a, b, c) in [(0, 1, 2), (0, 2, 3)] {
            let t = scale(cross(sub(p[b], p[a]), sub(p[c], p[a])), 0.5);
            let at = dot(t, s.normal);
            area += at;
            let centre = scale(add(add(p[a], p[b]), p[c]), 1.0 / 3.0);
            first = add(first, scale(centre, at));
        }
        shells.insert(s.id.clone(), (area, scale(first, 1.0 / area)));
    }
    let reference = ctx.reference;
    for (k, record) in ctx.records.iter_mut().enumerate() {
        let mut f = [0.0; 3];
        let mut m = [0.0; 3];
        for (load, target) in &ctx.generated[k] {
            let (lf, lm) = resultant(load, &ctx.nodes, &member_frames, &shells, reference);
            f = add(f, lf);
            m = add(m, lm);
            plan.items.push(Item {
                record: k,
                load: load.clone(),
                case_id: record.case_id.clone(),
                target: target.clone(),
                force: lf,
                moment: lm,
            });
        }
        record.declared_moment_nm = sub(
            record.declared_moment_nm,
            cross(reference, record.declared_force_n),
        );
        record.distributed_force_n = f;
        record.distributed_moment_nm = m;
        record.solver_loads = ctx.generated[k].len();
        if record.transfer == "area_tributaria" {
            record.moment_shift_nm = sub(m, record.declared_moment_nm);
        }
    }
    for (id, case, matching) in &traces {
        for k in matching {
            let items: Vec<Item> = plan
                .items
                .iter()
                .filter(|i| i.record == *k && i.case_id == ctx.records[*k].case_id)
                .cloned()
                .collect();
            for mut item in items {
                item.case_id = case.clone();
                plan.items.push(item);
            }
        }
        plan.traces.push((id.clone(), case.clone()));
    }
    components(&ctx, input, &mut plan, sources)?;
    plan.records = ctx.records;
    plan.tributary = ctx.tributary;
    Ok(plan)
}

/// Componentes do livro (objeto físico ou barra sem objeto) e pavimentos.
fn components(
    ctx: &Ctx<'_>,
    input: &solver::AnalysisInput,
    plan: &mut LoadPlan,
    sources: &mut BTreeSet<SourceKey>,
) -> Result<(), AppError> {
    let layout = prumo_domain::layout::state(ctx.project).map_err(invalid_input)?;
    let mut levels = layout.levels.clone();
    levels.sort_by(|a, b| a.elevation_m.total_cmp(&b.elevation_m));
    if levels.is_empty() {
        plan.storeys.push(crate::ledger::Storey {
            id: None,
            name: "Modelo".into(),
            elevation_m: 0.0,
        });
    } else {
        for level in &levels {
            sources.insert(SourceKey {
                kind: SourceKind::Layout,
                id: level.id,
            });
            plan.storeys.push(crate::ledger::Storey {
                id: Some(level.id),
                name: level.name.clone(),
                elevation_m: level.elevation_m,
            });
        }
    }
    let binding: BTreeMap<Uuid, usize> = layout
        .bindings
        .iter()
        .filter_map(|b| {
            levels
                .iter()
                .position(|l| l.id == b.level_id)
                .map(|k| (b.object_id, k))
        })
        .collect();
    // Peça horizontal de enquadramento: nível citado nos pontos do eixo.
    let mut framing_level: BTreeMap<Uuid, usize> = BTreeMap::new();
    for object in &ctx.project.objects {
        let Ok(Some(record)) = prumo_domain::framing::metadata(object) else {
            continue;
        };
        let points: Vec<&prumo_domain::layout::LayoutPoint> = match &record.input.path {
            prumo_domain::framing::MemberPath::Straight { start, end } => vec![start, end],
            prumo_domain::framing::MemberPath::CircularArc {
                start,
                through,
                end,
                ..
            } => vec![start, through, end],
        };
        let mut referenced = BTreeSet::new();
        for p in points {
            match p {
                prumo_domain::layout::LayoutPoint::AxisStation { level_id, .. }
                | prumo_domain::layout::LayoutPoint::GridIntersection { level_id, .. } => {
                    if let Some(k) = levels.iter().position(|l| l.id == *level_id) {
                        referenced.insert(k);
                    }
                }
                _ => {}
            }
        }
        if referenced.len() == 1 {
            framing_level.insert(object.id, referenced.into_iter().next().unwrap_or(0));
        }
    }
    let storey_by_z = |zmin: f64, zmax: f64| -> usize {
        let flat = zmax - zmin <= 1.0e-6;
        let mut best = 0;
        for (k, l) in levels.iter().enumerate() {
            let ok = if flat {
                l.elevation_m <= zmax + 1.0e-6
            } else {
                l.elevation_m < zmax - 1.0e-6
            };
            if ok {
                best = k;
            }
        }
        best
    };
    let mut index: BTreeMap<String, usize> = BTreeMap::new();
    let mut add_component = |plan: &mut LoadPlan,
                             key: String,
                             name: String,
                             kind: &str,
                             object: Option<Uuid>,
                             z: (f64, f64)|
     -> usize {
        if let Some(k) = index.get(&key) {
            return *k;
        }
        let flat = z.1 - z.0 <= 1.0e-6;
        let (storey, rule) = match (
            object.and_then(|o| binding.get(&o)),
            object.and_then(|o| framing_level.get(&o)).filter(|_| flat),
        ) {
            (Some(k), _) | (None, Some(k)) => (*k, "layout"),
            (None, None) => (storey_by_z(z.0, z.1), "cota"),
        };
        plan.components.push(crate::ledger::Component {
            id: key.clone(),
            name,
            kind: kind.into(),
            storey,
            storey_rule: rule.into(),
        });
        index.insert(key, plan.components.len() - 1);
        plan.components.len() - 1
    };
    // Faixa de cotas por componente, antes de decidir o pavimento.
    let mut zrange: BTreeMap<String, (f64, f64)> = BTreeMap::new();
    let mut widen = |key: &str, z: f64| {
        let e = zrange
            .entry(key.to_owned())
            .or_insert((f64::INFINITY, f64::NEG_INFINITY));
        e.0 = e.0.min(z);
        e.1 = e.1.max(z);
    };
    let member_key = |m: &MemberGeo| m.object_id.unwrap_or(m.id).to_string();
    for m in ctx.members.values() {
        for p in m.nodes {
            widen(&member_key(m), p[2]);
        }
    }
    for mesh in ctx.meshes.values() {
        for p in &mesh.local {
            widen(
                &mesh.object_id.to_string(),
                local_to_world(&mesh.frame, *p)[2],
            );
        }
    }
    for member in &input.members {
        let Ok(id) = Uuid::parse_str(&member.id) else {
            continue;
        };
        let Some(m) = ctx.members.get(&id) else {
            continue;
        };
        let key = member_key(m);
        let name = m
            .object_id
            .and_then(|o| ctx.project.objects.iter().find(|x| x.id == o))
            .map_or_else(|| m.label.clone(), |o| o.name.clone());
        let z = zrange.get(&key).copied().unwrap_or((0.0, 0.0));
        let c = add_component(plan, key, name, "barra", m.object_id, z);
        plan.element_component.insert(member.id.clone(), c);
    }
    for mesh in ctx.meshes.values() {
        let key = mesh.object_id.to_string();
        let z = zrange.get(&key).copied().unwrap_or((0.0, 0.0));
        let c = add_component(
            plan,
            key,
            mesh.name.clone(),
            "superficie",
            Some(mesh.object_id),
            z,
        );
        for shell in &mesh.shell_ids {
            plan.element_component.insert(shell.clone(), c);
        }
    }
    Ok(())
}

fn rules_text() -> Vec<String> {
    vec![
        "Peso próprio = densidade do material do projeto × gravidade padrão 9,80665 m/s² × volume; a densidade é a informada no material (origem registrada na ação).".into(),
        "Cada objeto físico conta uma vez: objeto com superfície analítica conta pela casca; barras ligadas a esse objeto não recebem peso próprio.".into(),
        "Barras: peso ao longo do trecho flexível; o trecho rígido (offset) pertence à região de ligação e não é contado pela barra.".into(),
        "Sobreposição pilar–laje: a laje conta o volume comum; o pilar declarado como apoio da casca deduz a seção dentro do material × meia espessura.".into(),
        "Sobreposição viga–laje tributária: a laje conta o volume comum; a viga de borda deduz a parte da seção dentro da espessura e do contorno da laje.".into(),
        "Cargas em cascas: pressão uniforme por elemento coberto; elemento parcialmente coberto, linha e ponto por forças nodais pelas funções de forma bilineares no ponto de aplicação (estaticamente exatas).".into(),
        "Cargas parciais em barras: oito subtrechos, cada um representado por duas forças nos terços (força e momento exatos); excentricidade em relação ao eixo vira binário.".into(),
        "Área tributária: laje convexa sem aberturas, todas as bordas apoiadas em vigas declaradas; células pela bissetriz das bordas (ponto vai à borda mais próxima); a carga vai ao eixo da viga e a diferença de momento é registrada.".into(),
    ]
}

fn push_record(ctx: &mut Ctx<'_>, record: LoadRecord, loads: Vec<(solver::Load, Target)>) {
    ctx.records.push(record);
    ctx.generated.push(loads);
}

fn new_record(
    id: String,
    case: &str,
    origin: &str,
    label: String,
    transfer: &str,
    target: Option<Uuid>,
) -> LoadRecord {
    LoadRecord {
        id,
        case_id: case.into(),
        origin: origin.into(),
        label,
        source_ids: Vec::new(),
        target_id: target,
        transfer: transfer.into(),
        declared_force_n: [0.0; 3],
        declared_moment_nm: [0.0; 3],
        distributed_force_n: [0.0; 3],
        distributed_moment_nm: [0.0; 3],
        moment_shift_nm: [0.0; 3],
        solver_loads: 0,
        notes: Vec::new(),
    }
}

// ---------------------------------------------------------------- cascas

fn quad_local(mesh: &SurfaceMesh, q: usize) -> [V2; 4] {
    mesh.quads[q].map(|i| mesh.local[i])
}

fn quad_area(quad: &[V2; 4]) -> f64 {
    area_centroid(quad).0.abs()
}

fn quad_contains(quad: &[V2; 4], p: V2, tol: f64) -> bool {
    (0..4).all(|k| {
        let a = quad[k];
        let b = quad[(k + 1) % 4];
        let l = (b[0] - a[0]).hypot(b[1] - a[1]);
        cross2(a, b, p) >= -tol * l
    })
}

/// Forças nodais estaticamente equivalentes a uma força no ponto p do
/// elemento q (funções de forma bilineares).
fn nodal_in_quad(
    mesh: &SurfaceMesh,
    q: usize,
    p: V2,
    force: V3,
    out: &mut Vec<(solver::Load, Target)>,
) -> bool {
    let quad = quad_local(mesh, q);
    let Some(w) = shape_at(&quad, p) else {
        return false;
    };
    for (k, weight) in w.iter().enumerate() {
        if weight.abs() <= 1e-15 {
            continue;
        }
        let node = mesh.names[mesh.quads[q][k]].clone();
        out.push((
            solver::Load::Nodal {
                node: node.clone(),
                force_n: scale(force, *weight),
                moment_nm: [0.0; 3],
            },
            Target::Shell(mesh.shell_ids[q].clone()),
        ));
    }
    true
}

fn find_quad(mesh: &SurfaceMesh, p: V2) -> Option<usize> {
    let size = mesh.net_area_m2.sqrt().max(1e-6);
    (0..mesh.quads.len()).find(|q| quad_contains(&quad_local(mesh, *q), p, 1e-9 * size))
}

fn shell_point(
    mesh: &SurfaceMesh,
    p: V2,
    force: V3,
    out: &mut Vec<(solver::Load, Target)>,
) -> bool {
    match find_quad(mesh, p) {
        Some(q) => nodal_in_quad(mesh, q, p, force, out),
        None => false,
    }
}

fn shell_area(
    mesh: &SurfaceMesh,
    region: Option<&[V2]>,
    traction: V3,
    out: &mut Vec<(solver::Load, Target)>,
) {
    for q in 0..mesh.quads.len() {
        let quad = quad_local(mesh, q);
        let full = quad_area(&quad);
        let (covered, centroid) = match region {
            None => (full, [0.0; 2]),
            Some(poly) => {
                let clipped = clip_convex(poly, &ccw(&quad));
                let (a, c) = area_centroid(&clipped);
                (a.abs(), c)
            }
        };
        if covered <= 1e-12 * full {
            continue;
        }
        if (covered - full).abs() <= 1e-9 * full {
            out.push((
                solver::Load::ShellTraction {
                    shell: mesh.shell_ids[q].clone(),
                    traction_pa: traction,
                },
                Target::Shell(mesh.shell_ids[q].clone()),
            ));
        } else {
            nodal_in_quad(mesh, q, centroid, scale(traction, covered), out);
        }
    }
}

/// Linha linearmente variável sobre a malha: cada trecho dentro de um
/// elemento vira duas forças nos terços, levadas aos nós.
fn shell_line(
    mesh: &SurfaceMesh,
    a: V2,
    b: V2,
    qa: V3,
    qb: V3,
    out: &mut Vec<(solver::Load, Target)>,
) -> f64 {
    let length = (b[0] - a[0]).hypot(b[1] - a[1]);
    let mut covered: Vec<(f64, f64)> = Vec::new();
    let mut total = 0.0;
    for q in 0..mesh.quads.len() {
        let quad = ccw(&quad_local(mesh, q));
        let Some((t0, t1)) = clip_segment_convex(a, b, &quad) else {
            continue;
        };
        // Partes ainda não atribuídas (segmento sobre aresta comum).
        let mut parts = vec![(t0, t1)];
        for (c0, c1) in &covered {
            parts = parts
                .into_iter()
                .flat_map(|(p0, p1)| {
                    let mut v = Vec::new();
                    if p0 < *c0 {
                        v.push((p0, p1.min(*c0)));
                    }
                    if p1 > *c1 {
                        v.push((p0.max(*c1), p1));
                    }
                    v.into_iter().filter(|(x, y)| y - x > 1e-12)
                })
                .collect();
        }
        for (p0, p1) in parts {
            covered.push((p0, p1));
            total += p1 - p0;
            let at = |t: f64| [a[0] + t * (b[0] - a[0]), a[1] + t * (b[1] - a[1])];
            let qat = |t: f64| add(scale(qa, 1.0 - t), scale(qb, t));
            let l = length * (p1 - p0);
            let f1 = scale(qat(p0), l / 2.0);
            let f2 = scale(qat(p1), l / 2.0);
            let quadq = q;
            nodal_in_quad(mesh, quadq, at(p0 + (p1 - p0) / 3.0), f1, out);
            nodal_in_quad(mesh, quadq, at(p0 + 2.0 * (p1 - p0) / 3.0), f2, out);
        }
    }
    total
}

// ---------------------------------------------------------------- barras

fn member_point(m: &MemberGeo, distance: f64, force: V3, ecc: V3) -> (solver::Load, Target) {
    (
        solver::Load::Point {
            member: m.id.to_string(),
            frame: solver::LoadFrame::Global,
            fraction: (distance / m.length).clamp(0.0, 1.0),
            force_n: force,
            moment_nm: cross(ecc, force),
        },
        Target::Member(m.id.to_string()),
    )
}

/// Trecho [s0, s1] do comprimento flexível com carga linear q0 → q1 (N/m).
fn member_line(
    m: &MemberGeo,
    s0: f64,
    s1: f64,
    q0: V3,
    q1: V3,
    ecc: V3,
) -> Vec<(solver::Load, Target)> {
    let (s0, s1, q0, q1) = if s0 <= s1 {
        (s0, s1, q0, q1)
    } else {
        (s1, s0, q1, q0)
    };
    let whole =
        s0.abs() <= GEOMETRY_EPS * m.length && (s1 - m.length).abs() <= GEOMETRY_EPS * m.length;
    if whole && norm(ecc) == 0.0 {
        return vec![(
            solver::Load::Distributed {
                member: m.id.to_string(),
                frame: solver::LoadFrame::Global,
                start_n_per_m: q0,
                end_n_per_m: q1,
            },
            Target::Member(m.id.to_string()),
        )];
    }
    let mut out = Vec::new();
    let n = MEMBER_SUBSEGMENTS;
    for k in 0..n {
        let a = s0 + (s1 - s0) * k as f64 / n as f64;
        let b = s0 + (s1 - s0) * (k + 1) as f64 / n as f64;
        let qa = add(
            scale(q0, 1.0 - k as f64 / n as f64),
            scale(q1, k as f64 / n as f64),
        );
        let qb = add(
            scale(q0, 1.0 - (k + 1) as f64 / n as f64),
            scale(q1, (k + 1) as f64 / n as f64),
        );
        let l = b - a;
        if l <= 0.0 {
            continue;
        }
        out.push(member_point(m, a + l / 3.0, scale(qa, l / 2.0), ecc));
        out.push(member_point(m, a + 2.0 * l / 3.0, scale(qb, l / 2.0), ecc));
    }
    out
}

// ---------------------------------------------------------------- superfícies alvo

enum SurfaceTarget<'a> {
    Shell(&'a SurfaceMesh),
    Tributary,
}

fn surface_target<'a>(
    ctx: &mut Ctx<'a>,
    surface_id: Uuid,
    load_id: &str,
) -> Option<SurfaceTarget<'a>> {
    let project = ctx.project;
    let Some(object) = project.objects.iter().find(|o| o.id == surface_id) else {
        ctx.issues.push(issue(
            "load_target_unknown",
            format!("A ação '{load_id}' cita uma superfície inexistente."),
            &[surface_id],
        ));
        return None;
    };
    let record = match surfaces::metadata(object) {
        Ok(Some(record)) => record,
        _ => {
            ctx.issues.push(issue(
                "load_target_not_surface",
                format!(
                    "A ação '{load_id}' cita '{}', que não é uma superfície.",
                    object.name
                ),
                &[surface_id],
            ));
            return None;
        }
    };
    if record.surface.role != PhysicalRole::AnalyticalSource || record.region.is_none() {
        ctx.issues.push(issue("load_on_non_analytical_surface", format!("A superfície '{}' não é analítica; a ação '{load_id}' não tem caminho até os apoios e não é transferida.", record.surface.name), &[surface_id]));
        return None;
    }
    if ctx.cells.contains_key(&surface_id) {
        return Some(SurfaceTarget::Tributary);
    }
    if let Some(mesh) = ctx.meshes.get(&surface_id) {
        return Some(SurfaceTarget::Shell(mesh));
    }
    ctx.issues.push(issue("load_target_not_translated", format!("A superfície '{}' não foi traduzida para o motor (veja as recusas); a ação '{load_id}' não é transferida.", record.surface.name), &[surface_id]));
    None
}

fn surface_rings(
    ctx: &Ctx<'_>,
    surface_id: Uuid,
) -> Option<(Vec<V2>, Vec<Vec<V2>>, surfaces::SurfaceFrame)> {
    let object = ctx.project.objects.iter().find(|o| o.id == surface_id)?;
    let record = surfaces::metadata(object).ok()??;
    let spec = record.surface;
    Some((
        spec.outline.iter().map(|p| [p.x_m, p.y_m]).collect(),
        spec.openings
            .iter()
            .map(|o| o.outline.iter().map(|p| [p.x_m, p.y_m]).collect())
            .collect(),
        spec.frame,
    ))
}

fn place_issue(ctx: &mut Ctx<'_>, at: Place, load_id: &str, surface_id: Uuid) {
    match at {
        Place::Opening => ctx.issues.push(issue(
            "load_on_opening",
            format!("A ação '{load_id}' cai sobre uma abertura; não há material para recebê-la."),
            &[surface_id],
        )),
        Place::Outside => ctx.issues.push(issue(
            "load_outside_surface",
            format!("A ação '{load_id}' cai fora do contorno da superfície."),
            &[surface_id],
        )),
        Place::Material => {}
    }
}

fn tol_for(outline: &[V2]) -> f64 {
    let (a, _) = area_centroid(outline);
    1e-9 * a.abs().sqrt().max(1e-3)
}

fn area_load(
    ctx: &mut Ctx<'_>,
    load: &AreaLoad,
    sources: &mut BTreeSet<SourceKey>,
) -> Result<(), AppError> {
    let ids = [load.surface_id];
    let Some(direction) = unit_direction(load.direction) else {
        ctx.issues.push(issue(
            "invalid_load_value",
            format!(
                "A direção da ação '{}' deve ser um vetor unitário.",
                load.id
            ),
            &ids,
        ));
        return Ok(());
    };
    if !(load.pressure_pa.is_finite() && load.pressure_pa.abs() <= 1.0e9) {
        ctx.issues.push(issue(
            "invalid_load_value",
            format!("Pressão inválida na ação '{}'.", load.id),
            &ids,
        ));
        return Ok(());
    }
    let Some(target) = surface_target(ctx, load.surface_id, &load.id) else {
        return Ok(());
    };
    sources.extend(surfaces::object_sources(ctx.project, load.surface_id).map_err(invalid_input)?);
    let Some((outline, openings, frame)) = surface_rings(ctx, load.surface_id) else {
        return Ok(());
    };
    let tol = tol_for(&outline);
    let region: Option<Vec<V2>> = load
        .region
        .as_ref()
        .map(|r| r.iter().map(|p| [p.x_m, p.y_m]).collect());
    if let Some(region) = &region {
        if !polygon_is_simple(region) || region.iter().flatten().any(|v| !v.is_finite()) {
            ctx.issues.push(issue(
                "invalid_load_region",
                format!("A região da ação '{}' não é um polígono simples.", load.id),
                &ids,
            ));
            return Ok(());
        }
        for i in 0..region.len() {
            let at = segment_place(
                region[i],
                region[(i + 1) % region.len()],
                &outline,
                &openings,
                tol,
            );
            if at != Place::Material {
                place_issue(ctx, at, &load.id, load.surface_id);
                return Ok(());
            }
        }
        if openings.iter().any(|o| {
            o.iter()
                .any(|v| point_in_polygon(*v, region) && !near_boundary(*v, region, tol))
        }) {
            place_issue(ctx, Place::Opening, &load.id, load.surface_id);
            return Ok(());
        }
    }
    // Resultante declarada: pressão × área do material carregado, no centroide.
    let (area, centroid) = match &region {
        Some(r) => {
            let (a, c) = area_centroid(r);
            (a.abs(), c)
        }
        None => {
            let (a0, c0) = area_centroid(&outline);
            let mut a = a0.abs();
            let mut m = [c0[0] * a, c0[1] * a];
            for o in &openings {
                let (ao, co) = area_centroid(o);
                a -= ao.abs();
                m[0] -= co[0] * ao.abs();
                m[1] -= co[1] * ao.abs();
            }
            (a, [m[0] / a, m[1] / a])
        }
    };
    let force = scale(direction, load.pressure_pa * area);
    let point = local_to_world(&frame, centroid);
    let mut record = new_record(
        load.id.clone(),
        &load.case_id,
        "carga_de_area",
        load.origin.clone(),
        "casca",
        Some(load.surface_id),
    );
    record.source_ids = vec![load.surface_id];
    record.declared_force_n = force;
    record.declared_moment_nm = cross(point, force);
    let mut out = Vec::new();
    match target {
        SurfaceTarget::Shell(mesh) => {
            shell_area(
                mesh,
                region.as_deref(),
                scale(direction, load.pressure_pa),
                &mut out,
            );
        }
        SurfaceTarget::Tributary => {
            record.transfer = "area_tributaria".into();
            let polys = match &region {
                Some(r) => vec![r.clone()],
                None => vec![outline.clone()],
            };
            if !tributary_normal(ctx, load.surface_id, direction, &load.id) {
                return Ok(());
            }
            out = tributary_area(ctx, load.surface_id, &polys, load.pressure_pa, direction);
        }
    }
    push_record(ctx, record, out);
    Ok(())
}

fn tributary_normal(ctx: &mut Ctx<'_>, surface_id: Uuid, direction: V3, load_id: &str) -> bool {
    let Some(geo) = ctx.cells.get(&surface_id) else {
        return false;
    };
    if (dot(direction, geo.frame.normal()).abs() - 1.0).abs() > 1e-9 {
        ctx.issues.push(issue("tributary_load_not_normal", format!("A regra tributária transfere só cargas normais à laje; a ação '{load_id}' tem outra direção."), &[surface_id]));
        return false;
    }
    true
}

fn point_load(
    ctx: &mut Ctx<'_>,
    load: &PointLoad,
    sources: &mut BTreeSet<SourceKey>,
) -> Result<(), AppError> {
    if !finite3(&load.force_n) {
        ctx.issues.push(issue(
            "invalid_load_value",
            format!("Força inválida na ação '{}'.", load.id),
            &[],
        ));
        return Ok(());
    }
    match &load.target {
        PointTarget::Surface { surface_id, point } => {
            let ids = [*surface_id];
            let Some(target) = surface_target(ctx, *surface_id, &load.id) else {
                return Ok(());
            };
            sources
                .extend(surfaces::object_sources(ctx.project, *surface_id).map_err(invalid_input)?);
            let Some((outline, openings, frame)) = surface_rings(ctx, *surface_id) else {
                return Ok(());
            };
            let p = [point.x_m, point.y_m];
            let at = place(p, &outline, &openings, tol_for(&outline));
            if at != Place::Material {
                place_issue(ctx, at, &load.id, *surface_id);
                return Ok(());
            }
            let world = local_to_world(&frame, p);
            let mut record = new_record(
                load.id.clone(),
                &load.case_id,
                "carga_pontual",
                load.origin.clone(),
                "casca",
                Some(*surface_id),
            );
            record.source_ids = ids.to_vec();
            record.declared_force_n = load.force_n;
            record.declared_moment_nm = cross(world, load.force_n);
            let mut out = Vec::new();
            match target {
                SurfaceTarget::Shell(mesh) => {
                    if !shell_point(mesh, p, load.force_n, &mut out) {
                        ctx.issues.push(issue(
                            "load_outside_mesh",
                            format!("A ação '{}' não caiu em nenhum elemento da malha.", load.id),
                            &ids,
                        ));
                        return Ok(());
                    }
                }
                SurfaceTarget::Tributary => {
                    record.transfer = "area_tributaria".into();
                    if !tributary_normal(ctx, *surface_id, unit_or_zero(load.force_n), &load.id) {
                        return Ok(());
                    }
                    out = tributary_point(ctx, *surface_id, p, load.force_n);
                }
            }
            push_record(ctx, record, out);
        }
        PointTarget::Member {
            member_id,
            distance_m,
            eccentricity_m,
        } => {
            let Some(m) = ctx.members.get(member_id) else {
                ctx.issues.push(issue(
                    "load_target_unknown",
                    format!("A ação '{}' cita uma barra inexistente.", load.id),
                    &[*member_id],
                ));
                return Ok(());
            };
            if !(distance_m.is_finite()
                && *distance_m >= 0.0
                && *distance_m <= m.length * (1.0 + GEOMETRY_EPS))
                || !finite3(eccentricity_m)
            {
                ctx.issues.push(issue(
                    "load_outside_member",
                    format!(
                        "A ação '{}' está fora do trecho flexível da barra '{}' (0 a {:.4} m).",
                        load.id, m.label, m.length
                    ),
                    &[*member_id],
                ));
                return Ok(());
            }
            let world = add(m.point_at(*distance_m), *eccentricity_m);
            let mut record = new_record(
                load.id.clone(),
                &load.case_id,
                "carga_pontual",
                load.origin.clone(),
                "barra",
                Some(*member_id),
            );
            record.source_ids = vec![*member_id];
            record.declared_force_n = load.force_n;
            record.declared_moment_nm = cross(world, load.force_n);
            if norm(*eccentricity_m) > 0.0 {
                record.notes.push(format!(
                    "Excentricidade de {:.4} m em relação ao eixo: binário aplicado à barra.",
                    norm(*eccentricity_m)
                ));
            }
            sources.insert(SourceKey {
                kind: SourceKind::AnalyticalMember,
                id: *member_id,
            });
            let out = vec![member_point(m, *distance_m, load.force_n, *eccentricity_m)];
            push_record(ctx, record, out);
        }
    }
    Ok(())
}

fn unit_or_zero(v: V3) -> V3 {
    let n = norm(v);
    if n > 0.0 {
        scale(v, 1.0 / n)
    } else {
        [0.0, 0.0, 1.0]
    }
}

fn line_load(
    ctx: &mut Ctx<'_>,
    load: &LineLoad,
    sources: &mut BTreeSet<SourceKey>,
) -> Result<(), AppError> {
    if !finite3(&load.start_n_per_m) || !finite3(&load.end_n_per_m) {
        ctx.issues.push(issue(
            "invalid_load_value",
            format!("Intensidade inválida na ação '{}'.", load.id),
            &[],
        ));
        return Ok(());
    }
    match &load.target {
        LineTarget::Surface {
            surface_id,
            start,
            end,
        } => {
            let Some(target) = surface_target(ctx, *surface_id, &load.id) else {
                return Ok(());
            };
            sources
                .extend(surfaces::object_sources(ctx.project, *surface_id).map_err(invalid_input)?);
            let Some((outline, openings, frame)) = surface_rings(ctx, *surface_id) else {
                return Ok(());
            };
            let (a, b) = ([start.x_m, start.y_m], [end.x_m, end.y_m]);
            let length = (b[0] - a[0]).hypot(b[1] - a[1]);
            if !(length.is_finite() && length > 0.0) {
                ctx.issues.push(issue(
                    "invalid_load_region",
                    format!("A linha da ação '{}' tem comprimento nulo.", load.id),
                    &[*surface_id],
                ));
                return Ok(());
            }
            let at = segment_place(a, b, &outline, &openings, tol_for(&outline));
            if at != Place::Material {
                place_issue(ctx, at, &load.id, *surface_id);
                return Ok(());
            }
            let mut record = new_record(
                load.id.clone(),
                &load.case_id,
                "carga_de_linha",
                load.origin.clone(),
                "casca",
                Some(*surface_id),
            );
            record.source_ids = vec![*surface_id];
            let (wa, wb) = (local_to_world(&frame, a), local_to_world(&frame, b));
            let f = scale(add(load.start_n_per_m, load.end_n_per_m), length / 2.0);
            // Duas forças nos terços: força e momento exatos da carga linear.
            let p1 = add(scale(wa, 2.0 / 3.0), scale(wb, 1.0 / 3.0));
            let p2 = add(scale(wa, 1.0 / 3.0), scale(wb, 2.0 / 3.0));
            record.declared_force_n = f;
            record.declared_moment_nm = add(
                cross(p1, scale(load.start_n_per_m, length / 2.0)),
                cross(p2, scale(load.end_n_per_m, length / 2.0)),
            );
            let mut out = Vec::new();
            match target {
                SurfaceTarget::Shell(mesh) => {
                    let covered =
                        shell_line(mesh, a, b, load.start_n_per_m, load.end_n_per_m, &mut out);
                    if (covered - 1.0).abs() > 1e-9 {
                        ctx.issues.push(issue(
                            "load_outside_mesh",
                            format!(
                                "A linha da ação '{}' não está inteiramente na malha.",
                                load.id
                            ),
                            &[*surface_id],
                        ));
                        return Ok(());
                    }
                }
                SurfaceTarget::Tributary => {
                    record.transfer = "area_tributaria".into();
                    if !tributary_normal(ctx, *surface_id, unit_or_zero(f), &load.id) {
                        return Ok(());
                    }
                    out = tributary_line(
                        ctx,
                        *surface_id,
                        a,
                        b,
                        load.start_n_per_m,
                        load.end_n_per_m,
                    );
                }
            }
            push_record(ctx, record, out);
        }
        LineTarget::Member {
            member_id,
            start_m,
            end_m,
            eccentricity_m,
        } => {
            let Some(m) = ctx.members.get(member_id) else {
                ctx.issues.push(issue(
                    "load_target_unknown",
                    format!("A ação '{}' cita uma barra inexistente.", load.id),
                    &[*member_id],
                ));
                return Ok(());
            };
            let inside = |s: f64| s.is_finite() && s >= 0.0 && s <= m.length * (1.0 + GEOMETRY_EPS);
            if !inside(*start_m)
                || !inside(*end_m)
                || (start_m - end_m).abs() <= 0.0
                || !finite3(eccentricity_m)
            {
                ctx.issues.push(issue("load_outside_member", format!("A ação '{}' está fora do trecho flexível da barra '{}' (0 a {:.4} m) ou tem comprimento nulo.", load.id, m.label, m.length), &[*member_id]));
                return Ok(());
            }
            let l = (end_m - start_m).abs();
            let (wa, wb) = (
                add(m.point_at(*start_m), *eccentricity_m),
                add(m.point_at(*end_m), *eccentricity_m),
            );
            let mut record = new_record(
                load.id.clone(),
                &load.case_id,
                "carga_de_linha",
                load.origin.clone(),
                "barra",
                Some(*member_id),
            );
            record.source_ids = vec![*member_id];
            record.declared_force_n = scale(add(load.start_n_per_m, load.end_n_per_m), l / 2.0);
            let p1 = add(scale(wa, 2.0 / 3.0), scale(wb, 1.0 / 3.0));
            let p2 = add(scale(wa, 1.0 / 3.0), scale(wb, 2.0 / 3.0));
            record.declared_moment_nm = add(
                cross(p1, scale(load.start_n_per_m, l / 2.0)),
                cross(p2, scale(load.end_n_per_m, l / 2.0)),
            );
            sources.insert(SourceKey {
                kind: SourceKind::AnalyticalMember,
                id: *member_id,
            });
            let out = member_line(
                m,
                *start_m,
                *end_m,
                load.start_n_per_m,
                load.end_n_per_m,
                *eccentricity_m,
            );
            push_record(ctx, record, out);
        }
    }
    Ok(())
}

// ---------------------------------------------------------------- paredes

#[allow(clippy::too_many_lines)]
fn wall_load(
    ctx: &mut Ctx<'_>,
    load: &WallLoad,
    gravity: V3,
    sources: &mut BTreeSet<SourceKey>,
) -> Result<(), AppError> {
    let project = ctx.project;
    let Some(object) = project.objects.iter().find(|o| o.id == load.wall_id) else {
        ctx.issues.push(issue(
            "load_target_unknown",
            format!("A parede da ação '{}' não existe.", load.id),
            &[load.wall_id],
        ));
        return Ok(());
    };
    let Ok(Some(record)) = surfaces::metadata(object) else {
        ctx.issues.push(issue(
            "wall_not_surface",
            format!(
                "'{}' não é uma superfície; a parede precisa de contorno e espessura.",
                object.name
            ),
            &[load.wall_id],
        ));
        return Ok(());
    };
    let spec = &record.surface;
    if spec.role == PhysicalRole::AnalyticalSource {
        ctx.issues.push(issue(
            "wall_is_analytical",
            format!("A parede '{}' é superfície analítica: o seu peso já entra como peso próprio da casca. Declarar também a carga de parede contaria o peso duas vezes.", spec.name),
            &[load.wall_id],
        ));
        return Ok(());
    }
    let Some(material) = spec
        .material_id
        .and_then(|id| project.model.materials.iter().find(|m| m.id == id))
    else {
        ctx.issues.push(issue(
            "wall_without_material",
            format!(
                "A parede '{}' não tem material; o peso não é presumido.",
                spec.name
            ),
            &[load.wall_id],
        ));
        return Ok(());
    };
    let density = material.density.si();
    if !(density.is_finite() && density > 0.0) {
        ctx.issues.push(issue(
            "self_weight_without_density",
            format!(
                "O material '{}' da parede não tem densidade positiva.",
                material.name
            ),
            &[load.wall_id, material.id],
        ));
        return Ok(());
    }
    let normal = spec.frame.normal();
    if dot(normal, gravity).abs() > 1e-9 {
        ctx.issues.push(issue(
            "wall_not_vertical",
            format!(
                "A parede '{}' não é vertical em relação à gravidade declarada.",
                spec.name
            ),
            &[load.wall_id],
        ));
        return Ok(());
    }
    let preview = surfaces::preview(project, spec).map_err(invalid_input)?;
    sources.extend(surfaces::object_sources(project, load.wall_id).map_err(invalid_input)?);
    // Eixos da faixa: s horizontal no plano da parede, h ao longo da gravidade.
    let es = cross(normal, gravity);
    let es = scale(es, 1.0 / norm(es));
    let origin = spec.frame.origin_m.as_array();
    let mut per_material: Vec<(f64, Vec<Vec<V2>>)> = Vec::new();
    let mut h_max = f64::NEG_INFINITY;
    let mut weight = 0.0;
    let mut first_moment = [0.0; 3];
    for patch in &preview.patches {
        let polys: Vec<Vec<V2>> = patch
            .triangles_m
            .iter()
            .map(|t| {
                t.iter()
                    .map(|p| {
                        let d = sub(*p, origin);
                        [dot(d, es), dot(d, gravity)]
                    })
                    .collect()
            })
            .collect();
        for t in &patch.triangles_m {
            for p in t {
                h_max = h_max.max(dot(sub(*p, origin), gravity));
            }
            let a = norm(cross(sub(t[1], t[0]), sub(t[2], t[0]))) / 2.0;
            let w = density * GRAVITY_M_S2 * patch.thickness_m * a;
            weight += w;
            first_moment = add(
                first_moment,
                scale(scale(add(add(t[0], t[1]), t[2]), 1.0 / 3.0), w),
            );
        }
        per_material.push((density * GRAVITY_M_S2 * patch.thickness_m, polys));
    }
    if weight <= 0.0 {
        ctx.issues.push(issue(
            "wall_without_material",
            format!("A parede '{}' não tem área com material.", spec.name),
            &[load.wall_id],
        ));
        return Ok(());
    }
    // Faixas: q(s) = Σ ρ·g·t·corda(s), N/m ao longo da base.
    let mut strips_all: Vec<(f64, f64, f64, f64)> = Vec::new();
    for (unit, polys) in &per_material {
        for (a, b, ca, cb) in strips(polys) {
            strips_all.push((a, b, ca * unit, cb * unit));
        }
    }
    let base_point = |s: f64| add(add(origin, scale(es, s)), scale(gravity, h_max));
    let centroid = scale(first_moment, 1.0 / weight);
    let mut rec = new_record(
        load.id.clone(),
        &load.case_id,
        "parede",
        spec.name.clone(),
        "casca",
        None,
    );
    rec.source_ids = vec![load.wall_id, material.id];
    rec.declared_force_n = scale(gravity, weight);
    rec.declared_moment_nm = cross(centroid, scale(gravity, weight));
    rec.notes.push(format!("Peso da parede {:.6e} N = densidade {} kg/m³ (material '{}') × g × volume; distribuído ao longo da base por faixas verticais.", weight, density, material.name));
    let mut out = Vec::new();
    match &load.target {
        WallTarget::Surface { surface_id } => {
            rec.target_id = Some(*surface_id);
            let Some(target) = surface_target(ctx, *surface_id, &load.id) else {
                return Ok(());
            };
            sources.extend(surfaces::object_sources(project, *surface_id).map_err(invalid_input)?);
            let Some((outline, openings, frame)) = surface_rings(ctx, *surface_id) else {
                return Ok(());
            };
            let thickness = surfaces::metadata(
                project
                    .objects
                    .iter()
                    .find(|o| o.id == *surface_id)
                    .unwrap_or(object),
            )
            .ok()
            .flatten()
            .map_or(0.0, |r| r.surface.thickness_m);
            // Base sobre a laje: dentro da espessura mais a folga declarada.
            let mut worst = 0.0_f64;
            for (a, b, _, _) in &strips_all {
                for s in [*a, *b] {
                    let (_, d) = world_to_local(&frame, base_point(s));
                    worst = worst.max(d.abs());
                }
            }
            if worst > thickness / 2.0 + WALL_CONTACT_TOLERANCE_M {
                ctx.issues.push(issue("wall_not_on_target", format!("A base da parede '{}' está a {:.4} m do plano médio da laje (limite: meia espessura + {WALL_CONTACT_TOLERANCE_M} m); a carga não é levada a outro elemento.", spec.name, worst), &[load.wall_id, *surface_id]));
                return Ok(());
            }
            for (a, b, _, _) in &strips_all {
                let (pa, _) = world_to_local(&frame, base_point(*a));
                let (pb, _) = world_to_local(&frame, base_point(*b));
                let at = segment_place(pa, pb, &outline, &openings, tol_for(&outline));
                if at != Place::Material {
                    place_issue(ctx, at, &load.id, *surface_id);
                    return Ok(());
                }
            }
            match target {
                SurfaceTarget::Shell(mesh) => {
                    for (a, b, ca, cb) in &strips_all {
                        let (pa, _) = world_to_local(&frame, base_point(*a));
                        let (pb, _) = world_to_local(&frame, base_point(*b));
                        let covered = shell_line(
                            mesh,
                            pa,
                            pb,
                            scale(gravity, *ca),
                            scale(gravity, *cb),
                            &mut out,
                        );
                        if (covered - 1.0).abs() > 1e-9 {
                            ctx.issues.push(issue(
                                "load_outside_mesh",
                                format!(
                                    "A base da parede '{}' não está inteiramente na malha.",
                                    spec.name
                                ),
                                &[load.wall_id, *surface_id],
                            ));
                            return Ok(());
                        }
                    }
                }
                SurfaceTarget::Tributary => {
                    rec.transfer = "area_tributaria".into();
                    if !tributary_normal(ctx, *surface_id, gravity, &load.id) {
                        return Ok(());
                    }
                    for (a, b, ca, cb) in &strips_all {
                        let (pa, _) = world_to_local(&frame, base_point(*a));
                        let (pb, _) = world_to_local(&frame, base_point(*b));
                        out.extend(tributary_line(
                            ctx,
                            *surface_id,
                            pa,
                            pb,
                            scale(gravity, *ca),
                            scale(gravity, *cb),
                        ));
                    }
                }
            }
        }
        WallTarget::Member { member_id } => {
            rec.target_id = Some(*member_id);
            rec.transfer = "barra".into();
            let Some(m) = ctx.members.get(member_id) else {
                ctx.issues.push(issue(
                    "load_target_unknown",
                    format!("A ação '{}' cita uma barra inexistente.", load.id),
                    &[*member_id],
                ));
                return Ok(());
            };
            if (dot(m.axis, es).abs() - 1.0).abs() > 1e-6 {
                ctx.issues.push(issue(
                    "wall_not_on_target",
                    format!(
                        "A base da parede '{}' não é paralela à barra '{}'.",
                        spec.name, m.label
                    ),
                    &[load.wall_id, *member_id],
                ));
                return Ok(());
            }
            // Excentricidade horizontal da base em relação ao eixo e alcance.
            let p0 = base_point(0.0);
            let rel = sub(p0, m.ends[0]);
            let along = dot(rel, m.axis);
            let off = sub(rel, scale(m.axis, along));
            let vertical = dot(off, gravity);
            let horizontal = sub(off, scale(gravity, vertical));
            let (half_w, half_h) = section_half_extents(m, gravity);
            if norm(horizontal) > half_w + WALL_CONTACT_TOLERANCE_M
                || vertical.abs() > half_h + WALL_CONTACT_TOLERANCE_M
            {
                ctx.issues.push(issue("wall_not_on_target", format!("A base da parede '{}' não se apoia na barra '{}' (afastamento horizontal {:.4} m, vertical {:.4} m).", spec.name, m.label, norm(horizontal), vertical), &[load.wall_id, *member_id]));
                return Ok(());
            }
            let sign = dot(m.axis, es).signum();
            let ecc = sub(horizontal, [0.0; 3]);
            if norm(ecc) > 0.0 {
                rec.notes.push(format!(
                    "Base da parede fora do eixo da barra em {:.4} m: binário de torção aplicado.",
                    norm(ecc)
                ));
            }
            for (a, b, ca, cb) in &strips_all {
                let sa = along + sign * a;
                let sb = along + sign * b;
                let lim = m.length * (1.0 + GEOMETRY_EPS);
                if sa < -GEOMETRY_EPS * m.length
                    || sb < -GEOMETRY_EPS * m.length
                    || sa > lim
                    || sb > lim
                {
                    ctx.issues.push(issue(
                        "load_outside_member",
                        format!(
                            "A base da parede '{}' passa do trecho flexível da barra '{}'.",
                            spec.name, m.label
                        ),
                        &[load.wall_id, *member_id],
                    ));
                    return Ok(());
                }
                out.extend(member_line(
                    m,
                    sa.clamp(0.0, m.length),
                    sb.clamp(0.0, m.length),
                    scale(gravity, *ca),
                    scale(gravity, *cb),
                    ecc,
                ));
            }
            sources.insert(SourceKey {
                kind: SourceKind::AnalyticalMember,
                id: *member_id,
            });
        }
    }
    push_record(ctx, rec, out);
    Ok(())
}

/// Meias dimensões da seção: horizontal perpendicular ao eixo e ao longo da
/// gravidade (caixa envolvente da seção retangular ou circular).
fn section_half_extents(m: &MemberGeo, gravity: V3) -> (f64, f64) {
    let (w, h) = match &m.shape {
        Some(SectionShape::Rectangle { width_m, height_m })
        | Some(SectionShape::ISection {
            width_m, height_m, ..
        })
        | Some(SectionShape::Box {
            width_m, height_m, ..
        }) => (*width_m, *height_m),
        Some(SectionShape::Circle { diameter_m }) => (*diameter_m, *diameter_m),
        _ => (0.0, 0.0),
    };
    let horizontal = cross(m.axis, gravity);
    let hn = norm(horizontal).max(f64::MIN_POSITIVE);
    let hz = scale(horizontal, 1.0 / hn);
    (
        0.5 * (w * dot(m.local_y, hz).abs() + h * dot(m.local_z, hz).abs()),
        0.5 * (w * dot(m.local_y, gravity).abs() + h * dot(m.local_z, gravity).abs()),
    )
}

// ---------------------------------------------------------------- área tributária

#[allow(clippy::too_many_lines)]
fn tributary_geometry(
    ctx: &mut Ctx<'_>,
    surface_id: Uuid,
    sources: &mut BTreeSet<SourceKey>,
) -> Result<(), AppError> {
    let project = ctx.project;
    let ids = [surface_id];
    let Some(object) = project.objects.iter().find(|o| o.id == surface_id) else {
        ctx.issues.push(issue(
            "load_target_unknown",
            "Superfície tributária inexistente.",
            &ids,
        ));
        return Ok(());
    };
    let Ok(Some(record)) = surfaces::metadata(object) else {
        ctx.issues.push(issue(
            "load_target_not_surface",
            format!("'{}' não é uma superfície.", object.name),
            &ids,
        ));
        return Ok(());
    };
    let spec = &record.surface;
    if spec.role != PhysicalRole::AnalyticalSource || record.region.is_none() {
        ctx.issues.push(issue(
            "load_on_non_analytical_surface",
            format!(
                "A superfície '{}' não é analítica; não há transferência tributária.",
                spec.name
            ),
            &ids,
        ));
        return Ok(());
    }
    sources.extend(surfaces::object_sources(project, surface_id).map_err(invalid_input)?);
    let outline: Vec<V2> = spec.outline.iter().map(|p| [p.x_m, p.y_m]).collect();
    let mut refuse = |code: &str, text: String, extra: &[Uuid]| {
        ctx.issues
            .push(issue(code, text, &[ids.as_slice(), extra].concat()));
    };
    if !is_convex(&outline) || !polygon_is_simple(&outline) {
        refuse(
            "tributary_requires_convex_outline",
            format!(
                "A regra tributária da laje '{}' exige contorno convexo; modele-a como casca.",
                spec.name
            ),
            &[],
        );
        return Ok(());
    }
    if !spec.openings.is_empty() || !spec.regions.is_empty() || !spec.supports.is_empty() {
        refuse(
            "tributary_outside_domain",
            format!(
                "A laje '{}' tem aberturas, regiões de espessura ou apoios pontuais; a regra tributária declarada não os representa. Modele-a como casca.",
                spec.name
            ),
            &[],
        );
        return Ok(());
    }
    let ccw_outline = area_centroid(&outline).0 > 0.0;
    let n = outline.len();
    let mut edges = Vec::new();
    let mut summary_edges = Vec::new();
    for e in 0..n {
        // Bordas na ordem anti-horária.
        let (i, j) = if ccw_outline {
            (e, (e + 1) % n)
        } else {
            ((e + 1) % n, e)
        };
        let (pa, pb) = (outline[i], outline[j]);
        let edge_index = e;
        let support = spec
            .edge_conditions
            .iter()
            .find(|c| c.edge == edge_index)
            .and_then(|c| match c.behavior {
                EdgeBehavior::CandidateSupport { object_id } => Some(object_id),
                EdgeBehavior::Free {} => None,
            });
        let Some(support) = support else {
            refuse(
                "tributary_free_edge",
                format!(
                    "A borda {edge_index} da laje '{}' não declara viga de apoio; a regra tributária exige todas as bordas apoiadas.",
                    spec.name
                ),
                &[],
            );
            return Ok(());
        };
        let length = (pb[0] - pa[0]).hypot(pb[1] - pa[1]);
        let direction = [(pb[0] - pa[0]) / length, (pb[1] - pa[1]) / length];
        // Barras da peça de apoio alinhadas com a borda.
        let mut on_edge = Vec::new();
        for m in ctx
            .members
            .values()
            .filter(|m| m.object_id == Some(support))
        {
            let (la, da) = world_to_local(&spec.frame, m.nodes[0]);
            let (lb, db) = world_to_local(&spec.frame, m.nodes[1]);
            let _ = (da, db);
            if distance_line(la, pa, direction) <= ALIGNMENT_TOLERANCE_M
                && distance_line(lb, pa, direction) <= ALIGNMENT_TOLERANCE_M
            {
                if norm(m.offsets[0]) > 0.0 || norm(m.offsets[1]) > 0.0 {
                    refuse(
                        "tributary_member_with_offset",
                        format!(
                            "A viga '{}' de borda tem trecho rígido; a regra tributária não distribui sobre offsets.",
                            m.label
                        ),
                        &[m.id],
                    );
                    return Ok(());
                }
                let s0 = (la[0] - pa[0]) * direction[0] + (la[1] - pa[1]) * direction[1];
                let s1 = (lb[0] - pa[0]) * direction[0] + (lb[1] - pa[1]) * direction[1];
                on_edge.push((m.id, s0, s1));
                sources.insert(SourceKey {
                    kind: SourceKind::AnalyticalMember,
                    id: m.id,
                });
            }
        }
        // Cobertura de [0, L] pelas barras.
        let mut spans: Vec<(f64, f64)> = on_edge
            .iter()
            .map(|(_, a, b)| (a.min(*b), a.max(*b)))
            .collect();
        spans.sort_by(|x, y| x.0.total_cmp(&y.0));
        let mut reach = 0.0_f64;
        let tol = ALIGNMENT_TOLERANCE_M;
        for (a, b) in &spans {
            if *a > reach + tol {
                break;
            }
            reach = reach.max(*b);
        }
        if on_edge.is_empty() || reach < length - tol || spans.first().is_some_and(|s| s.0 > tol) {
            refuse(
                "tributary_edge_not_covered",
                format!(
                    "A borda {edge_index} da laje '{}' não está coberta pelas barras da peça de apoio declarada (tolerância {ALIGNMENT_TOLERANCE_M} m em planta).",
                    spec.name
                ),
                &[support],
            );
            return Ok(());
        }
        edges.push((pa, direction, length, on_edge, support, edge_index));
    }
    // Células: x pertence à borda e quando a distância à reta de e é a menor.
    let poly = ccw(&outline);
    let mut geometry = TributaryGeometry {
        frame: spec.frame.clone(),
        outline: poly.clone(),
        edges: Vec::new(),
    };
    let mut total = 0.0;
    for (k, (pa, d, length, on_edge, support, edge_index)) in edges.iter().enumerate() {
        let ne = [-d[1], d[0]];
        let ce = ne[0] * pa[0] + ne[1] * pa[1];
        let mut cell = poly.clone();
        for (l, (pb, db, ..)) in edges.iter().enumerate() {
            if l == k {
                continue;
            }
            let nf = [-db[1], db[0]];
            let cf = nf[0] * pb[0] + nf[1] * pb[1];
            // δe ≤ δf  ⇔ (ne − nf)·x ≤ ce − cf
            cell = clip_half_plane(&cell, [ne[0] - nf[0], ne[1] - nf[1]], ce - cf);
        }
        let area = area_centroid(&cell).0.abs();
        total += area;
        summary_edges.push(TributaryEdge {
            edge: *edge_index,
            support_object_id: *support,
            cell_area_m2: area,
            member_ids: on_edge.iter().map(|(m, ..)| *m).collect(),
        });
        geometry.edges.push(TributaryEdgeGeometry {
            cell: ccw(&cell),
            origin: *pa,
            direction: *d,
            length: *length,
            members: on_edge.clone(),
        });
    }
    let area = area_centroid(&poly).0.abs();
    if (total - area).abs() > 1e-9 * area {
        refuse(
            "tributary_partition_failed",
            format!(
                "As células tributárias da laje '{}' não somam a área da laje.",
                spec.name
            ),
            &[],
        );
        return Ok(());
    }
    ctx.tributary.push(TributarySummary {
        surface_id,
        name: spec.name.clone(),
        rule: "Células pela bissetriz das bordas apoiadas (cada ponto vai à borda mais próxima); a carga é levada ao eixo da viga de borda sem momento de torção.".into(),
        area_m2: area,
        edges: summary_edges,
    });
    ctx.cells.insert(surface_id, geometry);
    Ok(())
}

fn distance_line(p: V2, a: V2, d: V2) -> f64 {
    ((p[0] - a[0]) * d[1] - (p[1] - a[1]) * d[0]).abs()
}

/// Leva uma força na posição s da borda à barra que a contém.
fn edge_point(
    ctx: &Ctx<'_>,
    edge: &TributaryEdgeGeometry,
    s: f64,
    force: V3,
) -> Option<(solver::Load, Target)> {
    for (id, s0, s1) in &edge.members {
        let (lo, hi) = (s0.min(*s1), s0.max(*s1));
        if s >= lo - 1e-9 && s <= hi + 1e-9 {
            let m = ctx.members.get(id)?;
            let distance = (s - s0).abs() / (s1 - s0).abs() * m.length;
            return Some(member_point(m, distance, force, [0.0; 3]));
        }
    }
    None
}

/// Faixa [a, b] da borda com intensidade linear (N/m) → barras da borda.
fn edge_strip(
    ctx: &Ctx<'_>,
    edge: &TributaryEdgeGeometry,
    a: f64,
    b: f64,
    qa: V3,
    qb: V3,
    out: &mut Vec<(solver::Load, Target)>,
) {
    let q = |s: f64| add(scale(qa, (b - s) / (b - a)), scale(qb, (s - a) / (b - a)));
    let mut cursor = a;
    let mut members = edge.members.clone();
    members.sort_by(|x, y| x.1.min(x.2).total_cmp(&y.1.min(y.2)));
    for (id, s0, s1) in &members {
        let (lo, hi) = (s0.min(*s1), s0.max(*s1));
        let from = cursor.max(lo);
        let to = b.min(hi);
        if to - from <= 1e-12 {
            continue;
        }
        let Some(m) = ctx.members.get(id) else {
            continue;
        };
        let dist = |s: f64| (s - s0) / (s1 - s0) * m.length;
        out.extend(member_line(
            m,
            dist(from),
            dist(to),
            q(from),
            q(to),
            [0.0; 3],
        ));
        cursor = to;
    }
}

fn tributary_area(
    ctx: &Ctx<'_>,
    surface_id: Uuid,
    polys: &[Vec<V2>],
    pressure: f64,
    direction: V3,
) -> Vec<(solver::Load, Target)> {
    let mut out = Vec::new();
    let Some(geo) = ctx.cells.get(&surface_id) else {
        return out;
    };
    for edge in &geo.edges {
        // Coordenadas da faixa: s ao longo da borda, h para dentro.
        let to_sh = |p: &V2| {
            let r = [p[0] - edge.origin[0], p[1] - edge.origin[1]];
            [
                r[0] * edge.direction[0] + r[1] * edge.direction[1],
                -r[0] * edge.direction[1] + r[1] * edge.direction[0],
            ]
        };
        let pieces: Vec<Vec<V2>> = polys
            .iter()
            .map(|p| clip_convex(p, &edge.cell))
            .filter(|p| p.len() >= 3)
            .map(|p| p.iter().map(to_sh).collect())
            .collect();
        for (a, b, ca, cb) in strips(&pieces) {
            edge_strip(
                ctx,
                edge,
                a,
                b,
                scale(direction, pressure * ca),
                scale(direction, pressure * cb),
                &mut out,
            );
        }
    }
    let _ = &geo.outline;
    out
}

fn tributary_point(
    ctx: &Ctx<'_>,
    surface_id: Uuid,
    p: V2,
    force: V3,
) -> Vec<(solver::Load, Target)> {
    let mut out = Vec::new();
    let Some(geo) = ctx.cells.get(&surface_id) else {
        return out;
    };
    for edge in &geo.edges {
        if quad_contains_poly(&edge.cell, p) {
            let s = (p[0] - edge.origin[0]) * edge.direction[0]
                + (p[1] - edge.origin[1]) * edge.direction[1];
            if let Some(load) = edge_point(ctx, edge, s.clamp(0.0, edge.length), force) {
                out.push(load);
            }
            break;
        }
    }
    out
}

fn quad_contains_poly(poly: &[V2], p: V2) -> bool {
    let size = area_centroid(poly).0.abs().sqrt().max(1e-6);
    (0..poly.len()).all(|k| {
        let a = poly[k];
        let b = poly[(k + 1) % poly.len()];
        let l = (b[0] - a[0]).hypot(b[1] - a[1]);
        l <= 1e-300 || cross2(a, b, p) >= -1e-9 * size * l
    })
}

fn tributary_line(
    ctx: &Ctx<'_>,
    surface_id: Uuid,
    a: V2,
    b: V2,
    qa: V3,
    qb: V3,
) -> Vec<(solver::Load, Target)> {
    let mut out = Vec::new();
    let Some(geo) = ctx.cells.get(&surface_id) else {
        return out;
    };
    let length = (b[0] - a[0]).hypot(b[1] - a[1]);
    let mut covered: Vec<(f64, f64)> = Vec::new();
    for edge in &geo.edges {
        let Some((t0, t1)) = clip_segment_convex(a, b, &edge.cell) else {
            continue;
        };
        let mut parts = vec![(t0, t1)];
        for (c0, c1) in &covered {
            parts = parts
                .into_iter()
                .flat_map(|(p0, p1)| {
                    let mut v = Vec::new();
                    if p0 < *c0 {
                        v.push((p0, p1.min(*c0)));
                    }
                    if p1 > *c1 {
                        v.push((p0.max(*c1), p1));
                    }
                    v.into_iter().filter(|(x, y)| y - x > 1e-12)
                })
                .collect();
        }
        for (p0, p1) in parts {
            covered.push((p0, p1));
            let n = MEMBER_SUBSEGMENTS;
            for k in 0..n {
                let u0 = p0 + (p1 - p0) * k as f64 / n as f64;
                let u1 = p0 + (p1 - p0) * (k + 1) as f64 / n as f64;
                let l = length * (u1 - u0);
                for (u, w) in [(u0 + (u1 - u0) / 3.0, u0), (u0 + 2.0 * (u1 - u0) / 3.0, u1)] {
                    let q = add(scale(qa, 1.0 - w), scale(qb, w));
                    let p = [a[0] + u * (b[0] - a[0]), a[1] + u * (b[1] - a[1])];
                    let s = (p[0] - edge.origin[0]) * edge.direction[0]
                        + (p[1] - edge.origin[1]) * edge.direction[1];
                    if let Some(load) =
                        edge_point(ctx, edge, s.clamp(0.0, edge.length), scale(q, l / 2.0))
                    {
                        out.push(load);
                    }
                }
            }
        }
    }
    out
}

// ---------------------------------------------------------------- peso próprio

#[allow(clippy::too_many_lines)]
fn self_weight(
    ctx: &mut Ctx<'_>,
    options: &SelfWeightOptions,
    sources: &mut BTreeSet<SourceKey>,
) -> Result<(), AppError> {
    let project = ctx.project;
    let g = options.direction;
    let case = options.case_id.as_str();
    // Representações analíticas por objeto físico (declaradas).
    let shell_objects: BTreeSet<Uuid> = ctx
        .meshes
        .keys()
        .copied()
        .chain(ctx.cells.keys().copied())
        .collect();
    let mut represented_by_surface: BTreeMap<Uuid, Uuid> = BTreeMap::new();
    for link in &project.model.links {
        if shell_objects.contains(&link.physical_id)
            && ctx.members.contains_key(&link.analytical_id)
        {
            represented_by_surface.insert(link.analytical_id, link.physical_id);
        }
    }
    // Superfícies (cascas e tributárias).
    let surface_ids: Vec<Uuid> = shell_objects.iter().copied().collect();
    for surface_id in surface_ids {
        let Some(object) = project.objects.iter().find(|o| o.id == surface_id) else {
            continue;
        };
        let Some(record) = surfaces::metadata(object).map_err(invalid_input)? else {
            continue;
        };
        let spec = &record.surface;
        let Some(material) = spec
            .material_id
            .and_then(|id| project.model.materials.iter().find(|m| m.id == id))
        else {
            ctx.issues.push(issue(
                "self_weight_without_density",
                format!(
                    "A superfície '{}' não tem material; o peso próprio não é presumido.",
                    spec.name
                ),
                &[surface_id],
            ));
            continue;
        };
        let density = material.density.si();
        if !(density.is_finite() && density > 0.0) {
            ctx.issues.push(issue("self_weight_without_density", format!("O material '{}' não tem densidade positiva; o peso próprio da superfície '{}' não é presumido.", material.name, spec.name), &[surface_id, material.id]));
            continue;
        }
        sources.insert(SourceKey {
            kind: SourceKind::Material,
            id: material.id,
        });
        let preview = surfaces::preview(project, spec).map_err(invalid_input)?;
        let mut rec = new_record(
            format!("peso_proprio:{surface_id}"),
            case,
            "peso_proprio",
            spec.name.clone(),
            "casca",
            Some(surface_id),
        );
        rec.source_ids = vec![surface_id, material.id];
        rec.notes.push(format!("Densidade {density} kg/m³ do material '{}' ({}), espessura {} m, área com material {:.6} m².", material.name, material.id, spec.thickness_m, preview.net_area_m2));
        let mut out = Vec::new();
        if let Some(mesh) = ctx.meshes.get(&surface_id).copied() {
            let traction = scale(g, density * GRAVITY_M_S2 * spec.thickness_m);
            let (a0, c0) = area_centroid(&mesh.outline);
            let mut a = a0.abs();
            let mut mm = [c0[0] * a, c0[1] * a];
            for o in &mesh.openings {
                let (ao, co) = area_centroid(o);
                a -= ao.abs();
                mm[0] -= co[0] * ao.abs();
                mm[1] -= co[1] * ao.abs();
            }
            let centroid = local_to_world(&mesh.frame, [mm[0] / a, mm[1] / a]);
            rec.declared_force_n = scale(traction, a);
            rec.declared_moment_nm = cross(centroid, rec.declared_force_n);
            shell_area(mesh, None, traction, &mut out);
        } else {
            // Tributária: peso pela quantidade da superfície (inclui nervuras).
            rec.transfer = "area_tributaria".into();
            let weight = preview.quantities.total_mass_kg.unwrap_or(0.0) * GRAVITY_M_S2;
            let outline: Vec<V2> = spec.outline.iter().map(|p| [p.x_m, p.y_m]).collect();
            let (area, centroid) = area_centroid(&outline);
            let pressure = weight / area.abs();
            rec.declared_force_n = scale(g, weight);
            rec.declared_moment_nm =
                cross(local_to_world(&spec.frame, centroid), rec.declared_force_n);
            if !tributary_normal(ctx, surface_id, g, &rec.id) {
                continue;
            }
            out = tributary_area(ctx, surface_id, &[outline], pressure, g);
            // Viga de borda sob a laje: a laje conta o volume comum.
            let edges: Vec<(usize, Vec<Uuid>)> = ctx
                .tributary
                .iter()
                .filter(|t| t.surface_id == surface_id)
                .flat_map(|t| t.edges.iter().map(|e| (e.edge, e.member_ids.clone())))
                .collect();
            for (_, member_ids) in edges {
                for id in member_ids {
                    beam_slab_overlap(ctx, id, surface_id, spec, case, g)?;
                }
            }
        }
        push_record(ctx, rec, out);
    }
    // Barras, por objeto de enquadramento.
    let mut by_object: BTreeMap<Uuid, Vec<Uuid>> = BTreeMap::new();
    for m in ctx.members.values() {
        if let Some(o) = m.object_id {
            by_object.entry(o).or_default().push(m.id);
        }
    }
    for (object_id, member_ids) in by_object {
        let Some(object) = project.objects.iter().find(|o| o.id == object_id) else {
            continue;
        };
        if shell_objects.contains(&object_id) {
            // Objeto com superfície analítica: conta só pela superfície.
            continue;
        }
        let mut rec = new_record(
            format!("peso_proprio:{object_id}"),
            case,
            "peso_proprio",
            object.name.clone(),
            "barra",
            Some(object_id),
        );
        rec.source_ids.push(object_id);
        let mut out = Vec::new();
        let mut declared_f = [0.0; 3];
        let mut declared_m = [0.0; 3];
        let mut rigid = 0.0;
        for id in member_ids {
            let m = &ctx.members[&id];
            if let Some(surface) = represented_by_surface.get(&id) {
                rec.notes.push(format!("Barra '{}' ligada ao objeto da superfície {surface}: componente equivalente, peso contado pela superfície.", m.label));
                continue;
            }
            let Some((material_id, material_name, density)) = m.density.clone() else {
                ctx.issues.push(issue(
                    "self_weight_without_density",
                    format!(
                        "A barra '{}' não tem material; o peso próprio não é presumido.",
                        m.label
                    ),
                    &[id],
                ));
                continue;
            };
            if !(density.is_finite() && density > 0.0) {
                ctx.issues.push(issue("self_weight_without_density", format!("O material '{material_name}' não tem densidade positiva; o peso próprio da barra '{}' não é presumido.", m.label), &[id, material_id]));
                continue;
            }
            let Some(area) = m.area else {
                ctx.issues.push(issue("self_weight_variable_section_pending", format!("A barra '{}' tem seção variável; o peso próprio por estações ainda não é calculado e não é presumido.", m.label), &[id]));
                continue;
            };
            if !rec.source_ids.contains(&material_id) {
                rec.source_ids.push(material_id);
                rec.notes.push(format!(
                    "Densidade {density} kg/m³ do material '{material_name}' ({material_id})."
                ));
            }
            sources.insert(SourceKey {
                kind: SourceKind::Material,
                id: material_id,
            });
            let q = scale(g, density * GRAVITY_M_S2 * area);
            let f = scale(q, m.length);
            declared_f = add(declared_f, f);
            declared_m = add(declared_m, cross(scale(add(m.ends[0], m.ends[1]), 0.5), f));
            rigid += density * GRAVITY_M_S2 * area * (norm(m.offsets[0]) + norm(m.offsets[1]));
            out.push((
                solver::Load::Distributed {
                    member: id.to_string(),
                    frame: solver::LoadFrame::Global,
                    start_n_per_m: q,
                    end_n_per_m: q,
                },
                Target::Member(id.to_string()),
            ));
        }
        if rigid > 0.0 {
            rec.notes.push(format!("Trechos rígidos (offsets) não contados pela barra: {rigid:.6e} N, pertencem à região de ligação."));
        }
        rec.declared_force_n = declared_f;
        rec.declared_moment_nm = declared_m;
        if !out.is_empty() {
            push_record(ctx, rec, out);
        }
    }
    // Pilares declarados como apoio de casca: dedução da seção dentro da laje.
    let meshes: Vec<&SurfaceMesh> = ctx.meshes.values().copied().collect();
    for mesh in meshes {
        column_slab_overlap(ctx, mesh, case, g)?;
        // Barras horizontais dentro da espessura da casca: a laje conta o
        // volume comum.
        let Some(object) = project.objects.iter().find(|o| o.id == mesh.object_id) else {
            continue;
        };
        let Some(record) = surfaces::metadata(object).map_err(invalid_input)? else {
            continue;
        };
        let counted: BTreeSet<Uuid> = ctx
            .generated
            .iter()
            .flatten()
            .filter_map(|(l, _)| match l {
                solver::Load::Distributed { member, .. } => Uuid::parse_str(member).ok(),
                _ => None,
            })
            .collect();
        let ids: Vec<Uuid> = ctx
            .members
            .keys()
            .copied()
            .filter(|id| counted.contains(id))
            .collect();
        for id in ids {
            beam_slab_overlap(ctx, id, mesh.object_id, &record.surface, case, g)?;
        }
    }
    Ok(())
}

fn column_slab_overlap(
    ctx: &mut Ctx<'_>,
    mesh: &SurfaceMesh,
    case: &str,
    g: V3,
) -> Result<(), AppError> {
    let normal = mesh.frame.normal();
    for (object_id, node_id) in mesh.supports.clone() {
        let node = node_id.to_string();
        let candidates: Vec<Uuid> = ctx
            .members
            .values()
            .filter(|m| {
                m.object_id == Some(object_id) && (m.node_ids[0] == node || m.node_ids[1] == node)
            })
            .map(|m| m.id)
            .collect();
        for id in candidates {
            let m = &ctx.members[&id];
            if (dot(m.axis, normal).abs() - 1.0).abs() > 1e-6 {
                continue;
            }
            let Some((material_id, _, density)) = m.density.clone() else {
                continue;
            };
            let Some(area) = m.area else { continue };
            let end = usize::from(m.node_ids[1] == node);
            let half = mesh.thickness_m / 2.0;
            let rigid = norm(m.offsets[end]);
            let overlap = (half - rigid).max(0.0).min(m.length);
            if overlap <= 0.0 {
                continue;
            }
            // Fração da seção dentro do material da laje.
            let (centre, _) = world_to_local(
                &mesh.frame,
                ctx.nodes.get(&node).copied().unwrap_or([0.0; 3]),
            );
            let footprint: Option<Vec<V2>> = match &m.shape {
                Some(SectionShape::Rectangle { width_m, height_m }) => {
                    let y = [dot(m.local_y, mesh.frame.u), dot(m.local_y, mesh.frame.v)];
                    let z = [dot(m.local_z, mesh.frame.u), dot(m.local_z, mesh.frame.v)];
                    Some(
                        [(-1.0, -1.0), (1.0, -1.0), (1.0, 1.0), (-1.0, 1.0)]
                            .iter()
                            .map(|(a, b)| {
                                [
                                    centre[0]
                                        + a * width_m / 2.0 * y[0]
                                        + b * height_m / 2.0 * z[0],
                                    centre[1]
                                        + a * width_m / 2.0 * y[1]
                                        + b * height_m / 2.0 * z[1],
                                ]
                            })
                            .collect(),
                    )
                }
                Some(SectionShape::Circle { diameter_m }) => Some(
                    (0..64)
                        .map(|k| {
                            let t = std::f64::consts::TAU * k as f64 / 64.0;
                            [
                                centre[0] + diameter_m / 2.0 * t.cos(),
                                centre[1] + diameter_m / 2.0 * t.sin(),
                            ]
                        })
                        .collect(),
                ),
                _ => None,
            };
            let Some(footprint) = footprint else {
                let note = format!(
                    "A seção do pilar '{}' não é retangular nem circular: a sobreposição com a laje '{}' não foi deduzida.",
                    m.label, mesh.name
                );
                if let Some(r) = ctx.records.iter_mut().find(|r| {
                    r.origin == "peso_proprio"
                        && m.object_id.is_some_and(|o| r.source_ids.contains(&o))
                }) {
                    r.notes.push(note);
                }
                continue;
            };
            let fp = ccw(&footprint);
            let fp_area = area_centroid(&fp).0.abs();
            let mut inside = area_centroid(&clip_convex(&mesh.outline, &fp)).0.abs();
            for o in &mesh.openings {
                inside -= area_centroid(&clip_convex(o, &fp)).0.abs();
            }
            let fraction = (inside / fp_area).clamp(0.0, 1.0);
            let volume = area * fraction * overlap;
            let weight = density * GRAVITY_M_S2 * volume;
            if weight <= 0.0 {
                continue;
            }
            let distance = if end == 0 {
                overlap / 2.0
            } else {
                m.length - overlap / 2.0
            };
            let force = scale(g, -weight);
            let mut rec = new_record(
                format!("deducao:{id}:{}", mesh.object_id),
                case,
                "deducao_sobreposicao",
                format!("{} dentro de {}", m.label, mesh.name),
                "barra",
                Some(id),
            );
            rec.source_ids = vec![id, mesh.object_id, material_id];
            rec.notes.push(format!("Volume comum {volume:.6e} m³ (fração da seção dentro do material {fraction:.4}, comprimento {overlap:.4} m) contado pela laje e deduzido do pilar."));
            let point = m.point_at(distance);
            rec.declared_force_n = force;
            rec.declared_moment_nm = cross(point, force);
            let load = member_point(m, distance, force, [0.0; 3]);
            push_record(ctx, rec, vec![load]);
        }
    }
    Ok(())
}

fn beam_slab_overlap(
    ctx: &mut Ctx<'_>,
    id: Uuid,
    surface_id: Uuid,
    spec: &surfaces::SurfaceSpec,
    case: &str,
    g: V3,
) -> Result<(), AppError> {
    let Some(m) = ctx.members.get(&id) else {
        return Ok(());
    };
    let Some((material_id, _, density)) = m.density.clone() else {
        return Ok(());
    };
    if !matches!(&m.shape, Some(SectionShape::Rectangle { .. })) {
        // Sem contorno retangular conhecido a sobreposição não é deduzida;
        // fica registrada como pendência na própria ação de peso próprio.
        let note = format!(
            "A seção da barra '{}' não é retangular: a sobreposição com a laje '{}' não foi deduzida.",
            m.label, spec.name
        );
        if let Some(r) = ctx.records.iter_mut().find(|r| {
            r.origin == "peso_proprio" && m.object_id.is_some_and(|o| r.source_ids.contains(&o))
        }) {
            r.notes.push(note);
        }
        return Ok(());
    }
    if dot(m.axis, spec.frame.normal()).abs() > 1.0e-6 {
        return Ok(());
    }
    let (half_w, half_h) = section_half_extents(m, g);
    // Faixa vertical comum (ao longo da normal da laje).
    let (_, d0) = world_to_local(&spec.frame, m.ends[0]);
    let t = spec.thickness_m;
    let h_ov = ((d0 + half_h).min(t / 2.0) - (d0 - half_h).max(-t / 2.0)).max(0.0);
    if h_ov <= 0.0 {
        return Ok(());
    }
    let (a, _) = world_to_local(&spec.frame, m.ends[0]);
    let (b, _) = world_to_local(&spec.frame, m.ends[1]);
    let d = [b[0] - a[0], b[1] - a[1]];
    let l = d[0].hypot(d[1]);
    let p = [-d[1] / l * half_w, d[0] / l * half_w];
    let rect = ccw(&[
        [a[0] - p[0], a[1] - p[1]],
        [b[0] - p[0], b[1] - p[1]],
        [b[0] + p[0], b[1] + p[1]],
        [a[0] + p[0], a[1] + p[1]],
    ]);
    let outline: Vec<V2> = spec
        .outline
        .iter()
        .map(|q| [q.x_m, q.y_m])
        .collect::<Vec<_>>();
    let mut inside = area_centroid(&clip_convex(&outline, &rect)).0.abs();
    for o in &spec.openings {
        let ring: Vec<V2> = o.outline.iter().map(|q| [q.x_m, q.y_m]).collect();
        inside -= area_centroid(&clip_convex(&ring, &rect)).0.abs();
    }
    let inside = inside.max(0.0);
    let volume = inside * h_ov;
    let weight = density * GRAVITY_M_S2 * volume;
    if weight <= 0.0 {
        return Ok(());
    }
    let q = scale(g, -weight / m.length);
    let mut rec = new_record(
        format!("deducao:{id}:{surface_id}"),
        case,
        "deducao_sobreposicao",
        format!("{} sob {}", m.label, spec.name),
        "barra",
        Some(id),
    );
    rec.source_ids = vec![id, surface_id, material_id];
    rec.notes.push(format!("Volume comum {volume:.6e} m³ (área em planta {inside:.6} m² × altura comum {h_ov:.4} m) contado pela laje e deduzido da viga, uniforme no trecho flexível."));
    rec.declared_force_n = scale(q, m.length);
    rec.declared_moment_nm = cross(scale(add(m.ends[0], m.ends[1]), 0.5), rec.declared_force_n);
    let load = (
        solver::Load::Distributed {
            member: id.to_string(),
            frame: solver::LoadFrame::Global,
            start_n_per_m: q,
            end_n_per_m: q,
        },
        Target::Member(id.to_string()),
    );
    push_record(ctx, rec, vec![load]);
    Ok(())
}

// ---------------------------------------------------------------- diagnóstico

/// Nó de barra sobre o material de uma casca sem ligação declarada: aviso
/// localizado. Coincidência não liga; o motor indicará o mecanismo, se houver.
fn member_nodes_on_surfaces(
    ctx: &Ctx<'_>,
    input: &solver::AnalysisInput,
    warnings: &mut Vec<TranslationIssue>,
) {
    let mut coupled: BTreeSet<&str> = BTreeSet::new();
    for l in &input.coupling.rigid_links {
        coupled.insert(&l.master_node);
        coupled.insert(&l.slave_node);
    }
    for e in &input.coupling.equations {
        for t in &e.terms {
            coupled.insert(&t.node);
        }
    }
    for mesh in ctx.meshes.values() {
        let names: BTreeSet<&str> = mesh.names.iter().map(String::as_str).collect();
        let tol = tol_for(&mesh.outline).max(1e-6);
        let mut reported = BTreeSet::new();
        for m in ctx.members.values() {
            for (k, node) in m.node_ids.iter().enumerate() {
                if names.contains(node.as_str())
                    || coupled.contains(node.as_str())
                    || !reported.insert(node.clone())
                {
                    continue;
                }
                let (p, d) = world_to_local(&mesh.frame, m.nodes[k]);
                if d.abs() <= 1e-6
                    && place(p, &mesh.outline, &mesh.openings, tol) == Place::Material
                {
                    let node_id = Uuid::parse_str(node).ok();
                    warnings.push(issue(
                        "member_node_on_surface_without_connection",
                        format!("O nó da barra '{}' está no plano e dentro do material da superfície '{}', mas não há ligação declarada (apoio da superfície, vínculo ou ligação pela seção). A coincidência não liga os elementos; a carga não passa por esse ponto.", m.label, mesh.name),
                        &[Some(m.id), node_id, Some(mesh.object_id)].into_iter().flatten().collect::<Vec<_>>(),
                    ));
                }
            }
        }
    }
}
