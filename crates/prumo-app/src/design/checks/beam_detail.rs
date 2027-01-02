//! PRU-051: detalhamento de armaduras de uma linha de vigas. As barras são
//! declaradas na posição real da seção e ao longo da linha; as que se
//! sobrepõem na mesma posição formam emendas. Cada seção é verificada com a
//! bitola presente ali e com a força que cada cadeia consegue desenvolver
//! (linear ao longo do comprimento de ancoragem a partir de cada ponta
//! livre), com o momento deslocado e a altura útil das barras que existem
//! ali. Cobrimento, colisão, emendas, ancoragem nos apoios e estribos são
//! verificados; a lista de barras com marcas e o desenho da elevação saem do
//! mesmo dado.
use super::concrete::{
    ConcreteBasis, basis, bending, design_forces, matches_model, section, strength_hypotheses,
};
use super::context::{Context, Step, refused, stop};
use super::{Body, CheckDetail};
use prumo_domain::checks::BeamDetailingInput;
use prumo_mechanics::concrete::{Bar, Forces};
use prumo_mechanics::concrete_beam::{Web, resolve, verify};
use prumo_mechanics::declared::Coefficient;
use prumo_mechanics::detailing::{Anchorage, Chain, Piece, chains, cut, uncovered};
use prumo_mechanics::verification::{CheckState, Verification};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::f64::consts::PI;
use std::fmt::Write as _;

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub struct DetailSpanReport {
    pub name: String,
    pub member_id: String,
    pub start_m: f64,
    pub end_m: f64,
}

/// Barras iguais (bitola, comprimento de corte e ganchos, em qualquer
/// sentido) levam a mesma marca.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub struct BarMark {
    pub mark: String,
    pub diameter_m: f64,
    pub hooks_m: [f64; 2],
    pub cut_length_m: f64,
    pub quantity: usize,
    pub mass_kg: f64,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub struct PlacedBar {
    pub mark: String,
    pub line: String,
    pub start_m: f64,
    pub end_m: f64,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub struct LapReport {
    pub line: String,
    pub start_m: f64,
    pub end_m: f64,
    pub required_m: f64,
}

/// Seção governante: posições presentes e altura útil usadas ali.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub struct DetailSection {
    pub combination: String,
    pub position_m: f64,
    pub effective_lines: Vec<String>,
    pub effective_depth_m: f64,
    pub utilisation: f64,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub struct BeamDetailingDetail {
    pub basis: ConcreteBasis,
    pub length_m: f64,
    pub spans: Vec<DetailSpanReport>,
    pub bars: Vec<PlacedBar>,
    pub marks: Vec<BarMark>,
    pub total_mass_kg: f64,
    pub laps: Vec<LapReport>,
    /// Trechos em que cada posição está inteiramente ancorada.
    pub effective: BTreeMap<String, Vec<[f64; 2]>>,
    pub governing: Option<DetailSection>,
    /// Elevação em SVG: contorno, apoios, barras com marcas e estribos.
    pub drawing_svg: String,
}

const EPS: f64 = 1.0e-9;
/// Esforço abaixo do qual a estação não pede armadura tracionada.
const NEGLIGIBLE: f64 = 1.0;

pub(super) fn edge_distance(ring: &[[f64; 2]], p: [f64; 2]) -> f64 {
    (0..ring.len())
        .map(|i| {
            let (a, b) = (ring[i], ring[(i + 1) % ring.len()]);
            let d = [b[0] - a[0], b[1] - a[1]];
            let l2 = d[0] * d[0] + d[1] * d[1];
            let t = if l2 > 0.0 {
                (((p[0] - a[0]) * d[0] + (p[1] - a[1]) * d[1]) / l2).clamp(0.0, 1.0)
            } else {
                0.0
            };
            (p[0] - a[0] - t * d[0]).hypot(p[1] - a[1] - t * d[1])
        })
        .fold(f64::INFINITY, f64::min)
}

pub(super) fn inside(ring: &[[f64; 2]], p: [f64; 2]) -> bool {
    let mut c = false;
    for i in 0..ring.len() {
        let (a, b) = (ring[i], ring[(i + 1) % ring.len()]);
        if (a[1] > p[1]) != (b[1] > p[1])
            && p[0] < a[0] + (p[1] - a[1]) / (b[1] - a[1]) * (b[0] - a[0])
        {
            c = !c;
        }
    }
    c
}

/// Centroide do contorno: o lado de cada barra (tracionado ou comprimido)
/// vem da cota relativa a ele.
pub(super) fn centroid(ring: &[[f64; 2]]) -> [f64; 2] {
    let (mut a, mut y, mut z) = (0.0, 0.0, 0.0);
    for i in 0..ring.len() {
        let (p, q) = (ring[i], ring[(i + 1) % ring.len()]);
        let k = p[0] * q[1] - q[0] * p[1];
        a += k;
        y += (p[0] + q[0]) * k;
        z += (p[1] + q[1]) * k;
    }
    if a.abs() < 1.0e-12 {
        return [0.0, 0.0];
    }
    [y / (3.0 * a), z / (3.0 * a)]
}

pub(super) fn range(ring: &[[f64; 2]], k: usize) -> (f64, f64) {
    ring.iter()
        .fold((f64::INFINITY, f64::NEG_INFINITY), |(l, h), p| {
            (l.min(p[k]), h.max(p[k]))
        })
}

/// Altura útil do lado `side` (+1 acima do centroide, −1 abaixo) pelas
/// barras dadas (cota relativa ao centroide, área).
fn depth(ring: &[[f64; 2]], zc: f64, side: f64, bars: &[(f64, f64)]) -> f64 {
    let steel: Vec<&(f64, f64)> = bars.iter().filter(|b| (b.0 - zc) * side > 0.0).collect();
    let area: f64 = steel.iter().map(|b| b.1).sum();
    if area <= 0.0 {
        return 0.0;
    }
    let top = ring
        .iter()
        .map(|p| -side * (p[1] - zc))
        .fold(f64::NEG_INFINITY, f64::max);
    steel.iter().map(|b| b.1 * (b.0 - zc) * side).sum::<f64>() / area + top
}

struct Span<'a> {
    name: String,
    input: &'a prumo_domain::checks::DetailSpan,
    bar: &'a super::context::Bar,
    offset: f64,
}

impl Span<'_> {
    fn end(&self) -> f64 {
        self.offset + self.bar.length
    }
}

/// Pior caso de uma ancoragem entre combinações e barras.
struct Worst {
    line: String,
    combination: String,
    available: f64,
    need: f64,
    by_minimum: bool,
}

fn keep(worst: &mut Option<Worst>, w: Worst) {
    if worst
        .as_ref()
        .is_none_or(|x| w.available - w.need < x.available - x.need)
    {
        *worst = Some(w);
    }
}

fn face_name(side: f64) -> &'static str {
    if side > 0.0 {
        "face superior"
    } else {
        "face inferior"
    }
}

fn anchorage_check(
    name: &str,
    element: &str,
    at: f64,
    worst: Option<Worst>,
    blocked: Option<String>,
    [minimum, bond]: [&Coefficient; 2],
    out: &mut Vec<Verification>,
) {
    if let Some(combination) = blocked {
        out.push(
            Verification::blocked(
                name,
                element,
                &combination,
                CheckState::DoesNotSatisfy,
                "Há força a ancorar nesta face e nenhuma barra dela chega à face interna do apoio.",
            )
            .at(at),
        );
        return;
    }
    let Some(w) = worst else { return };
    let v = Verification::at_least(
        name,
        &w.line,
        &w.combination,
        w.available,
        w.need,
        "m",
        "comprimento reto além da face interna contra o maior entre o mínimo declarado e φ/4·fyd/fbd·Fs/(As·fyd), com o fator de gancho quando há gancho com a extensão mínima",
    )
    .by(if w.by_minimum { minimum } else { bond })
    .at(at);
    out.push(v);
}

pub(super) fn run(cx: &Context<'_>, c: &BeamDetailingInput) -> Step<Body> {
    let (input, basis) = basis(cx, c.concrete_id)?;
    let (combined, responses, global, _) = design_forces(cx, c.rule_id)?;
    // Vãos em sequência, pela ligação dos nós.
    let mut spans: Vec<Span> = Vec::new();
    let mut at = 0.0;
    for (k, x) in c.spans.iter().enumerate() {
        let bar = cx.bar(x.member_id)?;
        if let Some(previous) = spans.last()
            && previous.bar.nodes[1] != bar.nodes[0]
        {
            return stop(
                CheckState::IncompleteData,
                format!(
                    "O vão {} não começa no fim do vão anterior: a linha de vigas precisa ser contínua e orientada.",
                    k + 1
                ),
            );
        }
        let (low, high) = range(&x.outline_m, 0);
        if x.web_width_m > high - low + EPS {
            return stop(
                CheckState::IncompleteData,
                format!(
                    "A largura da alma do vão {} passa da largura do contorno.",
                    k + 1
                ),
            );
        }
        let length = bar.length;
        spans.push(Span {
            name: format!("vão {}", k + 1),
            input: x,
            bar,
            offset: at,
        });
        at += length;
    }
    let length = at;
    if let Some(b) = c.bars.iter().find(|b| b.end_m > length * (1.0 + EPS)) {
        return stop(
            CheckState::IncompleteData,
            format!(
                "A barra da posição '{}' passa do fim da linha de vigas, de {length:.3} m.",
                b.line
            ),
        );
    }
    if c.stirrups.iter().any(|z| z.end_m > length * (1.0 + EPS)) {
        return stop(
            CheckState::IncompleteData,
            "Trecho de estribos além do fim da linha de vigas.",
        );
    }
    // Apoios: os declarados precisam ser apoios do modelo, e todo apoio do
    // modelo na linha precisa de largura declarada.
    let supported: BTreeSet<&String> = responses
        .first()
        .map(|r| r.reactions.keys().collect())
        .unwrap_or_default();
    let declared: BTreeSet<String> = c.supports.iter().map(|s| s.node_id.to_string()).collect();
    for s in &declared {
        if !supported.contains(s) {
            return stop(
                CheckState::IncompleteData,
                format!("O nó {s} tem largura de apoio declarada, mas não é apoio no modelo."),
            );
        }
    }
    let line_nodes: Vec<&String> = spans
        .iter()
        .map(|s| &s.bar.nodes[0])
        .chain(spans.last().map(|s| &s.bar.nodes[1]))
        .collect();
    if let Some(n) = line_nodes
        .iter()
        .find(|n| supported.contains(**n) && !declared.contains(**n))
    {
        return stop(
            CheckState::IncompleteData,
            format!("O apoio do nó {n} está na linha de vigas sem largura declarada."),
        );
    }
    let position = |line: &str| {
        c.lines
            .iter()
            .find(|l| l.name == line)
            .map(|l| l.position_m)
            .unwrap_or_default()
    };
    let span_at = |s: f64| {
        spans
            .iter()
            .find(|x| s <= x.end() + EPS)
            .or(spans.last())
            .expect("linha com vãos")
    };
    let centre = |s: f64| centroid(&span_at(s).input.outline_m)[1];
    let fyd = basis.steel_design_pa;
    let anchorage = Anchorage {
        steel_pa: fyd,
        bond_pa: c.bond_strength_pa.value,
        hook_factor: c.hook_factor.value,
        lap_factor: c.lap_factor.value,
        minimum_hook_diameters: c.minimum_hook_diameters.value,
    };
    let pieces: Vec<Piece> = c
        .bars
        .iter()
        .enumerate()
        .map(|(i, b)| Piece {
            index: i,
            diameter_m: b.diameter_m,
            start_m: b.start_m,
            end_m: b.end_m,
            hooks_m: b.hooks_m,
        })
        .collect();
    let mut v = Vec::new();
    // Cadeias e emendas por posição.
    let mut laps = Vec::new();
    let mut runs: Vec<(String, Chain)> = Vec::new();
    for l in &c.lines {
        let own: Vec<Piece> = pieces
            .iter()
            .filter(|p| c.bars[p.index].line == l.name)
            .cloned()
            .collect();
        let (chained, own_laps) = chains(&own, &anchorage);
        for lap in own_laps {
            v.push(
                Verification::at_least(
                    &format!("emenda {}", l.name),
                    &l.name,
                    "",
                    lap.length(),
                    lap.required_m,
                    "m",
                    "transpasse contra o fator declarado vezes φ/4·fyd/fbd da maior bitola",
                )
                .by(&c.lap_factor)
                .at(lap.middle()),
            );
            laps.push(LapReport {
                line: l.name.clone(),
                start_m: lap.start_m,
                end_m: lap.end_m,
                required_m: lap.required_m,
            });
        }
        runs.extend(chained.into_iter().map(|ch| (l.name.clone(), ch)));
    }
    // Fração emendada: posições da mesma face com emenda cujo centro fica a
    // menos do alcance declarado vezes o comprimento da emenda, sobre as
    // posições da face com barra naquele ponto.
    let reach = |x: &LapReport| c.lap_region_factor.value * (x.end_m - x.start_m).max(x.required_m);
    for a in &laps {
        let middle = (a.start_m + a.end_m) / 2.0;
        let zc = centre(middle);
        let upper = |line: &str| position(line)[1] > zc;
        let together = laps
            .iter()
            .filter(|b| {
                upper(&b.line) == upper(&a.line)
                    && ((b.start_m + b.end_m) / 2.0 - middle).abs() < reach(a).max(reach(b))
            })
            .map(|b| b.line.as_str())
            .collect::<BTreeSet<_>>()
            .len();
        let present = c
            .lines
            .iter()
            .filter(|l| {
                upper(&l.name) == upper(&a.line)
                    && c.bars
                        .iter()
                        .any(|b| b.line == l.name && b.start_m <= middle && b.end_m >= middle)
            })
            .count()
            .max(1);
        v.push(
            Verification::at_most(
                &format!("emendas na mesma região {}", a.line),
                &a.line,
                "",
                together as f64 / present as f64,
                c.maximum_lapped_fraction.value,
                "1",
                "posições emendadas na mesma região sobre as posições da face",
            )
            .by(&c.maximum_lapped_fraction)
            .at(middle),
        );
    }
    // Apoios.
    let first = spans[0].bar.nodes[0].clone();
    let last = spans[spans.len() - 1].bar.nodes[1].clone();
    let mut excused: Vec<[f64; 2]> = Vec::new();
    // Regiões de extremidade (sem verificação de seção) e sua face interna.
    let mut ends: Vec<([f64; 2], f64)> = Vec::new();
    let mut faces: Vec<f64> = Vec::new();
    let mut marks_at: Vec<f64> = Vec::new();
    let bars_of = |side: f64, zc: f64, reaches: &dyn Fn(&Piece) -> bool| -> Vec<&Piece> {
        pieces
            .iter()
            .filter(|p| (position(&c.bars[p.index].line)[1] - zc) * side > 0.0 && reaches(p))
            .collect()
    };
    for sup in &c.supports {
        let node = sup.node_id.to_string();
        let half = sup.width_m / 2.0;
        let s0 = if node == first {
            0.0
        } else {
            match spans.iter().find(|s| s.bar.nodes[1] == node) {
                Some(s) => s.end(),
                None => {
                    return stop(
                        CheckState::IncompleteData,
                        format!("O apoio do nó {node} não fica na linha de vigas."),
                    );
                }
            }
        };
        // Meia largura até metade de cada vão vizinho.
        let neighbours: Vec<&Span> = spans
            .iter()
            .filter(|s| s.bar.nodes[0] == node || s.bar.nodes[1] == node)
            .collect();
        if neighbours.iter().any(|s| half > s.bar.length / 2.0) {
            return stop(
                CheckState::IncompleteData,
                format!(
                    "A largura do apoio do nó {node} passa do vão vizinho: a meia largura precisa ficar abaixo da metade do vão."
                ),
            );
        }
        marks_at.push(s0);
        if node != first && node != last {
            // Apoio intermediário: em cada vão vizinho, as barras do lado
            // tracionado no meio do vão que chegam à face precisam passar
            // dela pelo mínimo declarado.
            excused.push([s0 - half, s0 + half]);
            faces.extend([s0 - half, s0 + half]);
            for span in &neighbours {
                let from_left = span.end() <= s0 + EPS;
                let face = if from_left { s0 - half } else { s0 + half };
                let id = span.input.member_id.to_string();
                let zc = centroid(&span.input.outline_m)[1];
                let reaches = |p: &Piece| {
                    if from_left {
                        p.start_m < face && p.end_m >= face - EPS
                    } else {
                        p.end_m > face && p.start_m <= face + EPS
                    }
                };
                let mut worst: [Option<Worst>; 2] = [None, None];
                let mut blocked: [Option<String>; 2] = [None, None];
                for (combination, r) in combined.usage.combinations.iter().zip(&responses) {
                    let Some(mid) = r.at_integrated(&id, span.bar.length / 2.0) else {
                        continue;
                    };
                    if mid[4].abs() <= NEGLIGIBLE {
                        continue;
                    }
                    let side = mid[4].signum();
                    let k = usize::from(side > 0.0);
                    let found = bars_of(side, zc, &reaches);
                    if found.is_empty() {
                        blocked[k] = Some(combination.id.clone());
                    }
                    for p in found {
                        let available = if from_left {
                            p.end_m - face
                        } else {
                            face - p.start_m
                        };
                        keep(
                            &mut worst[k],
                            Worst {
                                line: c.bars[p.index].line.clone(),
                                combination: combination.id.clone(),
                                available,
                                need: c.minimum_support_anchorage_m.value,
                                by_minimum: true,
                            },
                        );
                    }
                }
                for (k, side) in [-1.0, 1.0].into_iter().enumerate() {
                    anchorage_check(
                        &format!(
                            "ancoragem no apoio intermediário, {}, {}",
                            span.name,
                            face_name(side)
                        ),
                        &node,
                        face,
                        worst[k].take(),
                        blocked[k].take(),
                        [&c.minimum_support_anchorage_m, &c.bond_strength_pa],
                        &mut v,
                    );
                }
            }
            continue;
        }
        let start = node == first;
        let inner = if start { s0 + half } else { s0 - half };
        let region = if start { [0.0, inner] } else { [inner, length] };
        excused.push(region);
        ends.push((region, inner));
        faces.push(inner);
        let span = if start {
            &spans[0]
        } else {
            &spans[spans.len() - 1]
        };
        let id = span.input.member_id.to_string();
        let local = (inner - span.offset).clamp(0.0, span.bar.length);
        let zc = centroid(&span.input.outline_m)[1];
        let reaches = |p: &Piece| {
            if start {
                p.start_m <= inner + EPS && p.end_m > inner
            } else {
                p.end_m >= inner - EPS && p.start_m < inner
            }
        };
        let mut worst: [Option<Worst>; 2] = [None, None];
        let mut blocked: [Option<String>; 2] = [None, None];
        for (combination, r) in combined.usage.combinations.iter().zip(&responses) {
            let Some(f) = r.at_integrated(&id, local) else {
                blocked = [Some(combination.id.clone()), Some(combination.id.clone())];
                continue;
            };
            // Lado tracionado no vão, a um quarto do vão a partir da face.
            let probe = if start {
                (local + span.bar.length / 4.0).min(span.bar.length)
            } else {
                (local - span.bar.length / 4.0).max(0.0)
            };
            let in_span = r.at_integrated(&id, probe).unwrap_or_default()[4].signum();
            for (k, side) in [-1.0, 1.0].into_iter().enumerate() {
                let found = bars_of(side, zc, &reaches);
                let rows: Vec<(f64, f64)> = found
                    .iter()
                    .map(|p| {
                        (
                            position(&c.bars[p.index].line)[1],
                            PI * p.diameter_m * p.diameter_m / 4.0,
                        )
                    })
                    .collect();
                let d = depth(&span.input.outline_m, zc, side, &rows);
                let moment = (side * f[4]).max(0.0);
                let shear_side = side == in_span || in_span == 0.0;
                if moment <= NEGLIGIBLE && !shear_side {
                    continue;
                }
                if found.is_empty() {
                    if moment > NEGLIGIBLE || f[2].abs() > NEGLIGIBLE || f[0] > NEGLIGIBLE {
                        blocked[k] = Some(combination.id.clone());
                    }
                    continue;
                }
                let web = Web {
                    width_m: span.input.web_width_m,
                    height_m: d,
                    effective_depth_m: d,
                    corner_distance_m: 0.0,
                    concrete_pa: basis.strengths.design_pa,
                    steel_pa: fyd,
                };
                let truss = resolve(&web, &c.shear, c.torsion.as_ref(), f[2], f[3]);
                let lever = c.shear.lever_arm_ratio.value * d;
                // Força na face: momento da face, cortante pelo deslocamento
                // do momento (lado tracionado no vão), tração normal e metade
                // da tração longitudinal da torção.
                let force = moment / lever
                    + if shear_side {
                        f[2].abs() * truss.moment_shift_m / lever
                    } else {
                        0.0
                    }
                    + f[0].max(0.0)
                    + truss.torsion_tension_n / 2.0;
                let area: f64 = rows.iter().map(|r| r.1).sum();
                for p in found {
                    let hook = p.hooks_m[usize::from(!start)];
                    let development = anchorage.at_end(p.diameter_m, hook);
                    let by_force = development * force / (area * fyd);
                    let minimum = c.minimum_support_anchorage_m.value;
                    let available = if start {
                        p.end_m.min(inner) - p.start_m
                    } else {
                        p.end_m - p.start_m.max(inner)
                    };
                    keep(
                        &mut worst[k],
                        Worst {
                            line: c.bars[p.index].line.clone(),
                            combination: combination.id.clone(),
                            available,
                            need: by_force.max(minimum),
                            by_minimum: minimum >= by_force,
                        },
                    );
                }
            }
        }
        let which = if start { "inicial" } else { "final" };
        for (k, side) in [-1.0, 1.0].into_iter().enumerate() {
            anchorage_check(
                &format!("ancoragem no apoio {which}, {}", face_name(side)),
                &node,
                inner,
                worst[k].take(),
                blocked[k].take(),
                [&c.minimum_support_anchorage_m, &c.bond_strength_pa],
                &mut v,
            );
        }
    }
    let effective: BTreeMap<String, Vec<[f64; 2]>> = c
        .lines
        .iter()
        .map(|l| {
            (
                l.name.clone(),
                runs.iter()
                    .filter(|(n, _)| *n == l.name)
                    .filter_map(|(_, ch)| ch.effective)
                    .collect(),
            )
        })
        .collect();
    // Estribos: cobertura e espaçamento.
    let zones: Vec<[f64; 2]> = c.stirrups.iter().map(|z| [z.start_m, z.end_m]).collect();
    if let Some(x) = uncovered(&zones, &excused, 0.0, length) {
        v.push(
            Verification::blocked(
                "estribos",
                "",
                "",
                CheckState::IncompleteData,
                format!("Trecho sem estribos a partir de x = {x:.3} m."),
            )
            .at(x),
        );
    }
    for z in &c.stirrups {
        v.push(
            Verification::at_most(
                "espaçamento dos estribos",
                "",
                "",
                z.stirrups.spacing_m,
                c.maximum_stirrup_spacing_m.value,
                "m",
                "espaçamento declarado contra o máximo",
            )
            .by(&c.maximum_stirrup_spacing_m)
            .at(z.start_m),
        );
    }
    let mut governing: Option<DetailSection> = None;
    for span in &spans {
        cx.alive()?;
        let name = &span.name;
        let outline = &span.input.outline_m;
        let id = span.input.member_id.to_string();
        let (a, b) = (span.offset, span.end());
        let zc = centroid(outline)[1];
        let overlaps = |s: f64, e: f64| e > a + EPS && s < b - EPS;
        // Posições com barra no vão, com a maior bitola.
        let present: Vec<(&str, f64)> = c
            .lines
            .iter()
            .filter_map(|l| {
                c.bars
                    .iter()
                    .filter(|x| x.line == l.name && overlaps(x.start_m, x.end_m))
                    .map(|x| x.diameter_m)
                    .reduce(f64::max)
                    .map(|d| (l.name.as_str(), d))
            })
            .collect();
        if present.is_empty() {
            return stop(
                CheckState::IncompleteData,
                format!("O {name} não tem barra longitudinal."),
            );
        }
        let stirrup = c
            .stirrups
            .iter()
            .filter(|z| overlaps(z.start_m, z.end_m))
            .map(|z| z.stirrups.diameter_m)
            .fold(0.0, f64::max);
        // Impedimentos localizados: barra que não cabe no concreto do vão e
        // barras que se sobrepõem. Com eles, o vão não tem seção a verificar.
        let mut blocked = false;
        for (l, d) in &present {
            let p = position(l);
            let edge = edge_distance(outline, p);
            if !inside(outline, p) || edge < d / 2.0 {
                blocked = true;
                v.push(
                    Verification::blocked(
                        &format!("posição {l}"),
                        name,
                        "",
                        CheckState::DoesNotSatisfy,
                        "A barra não cabe no concreto deste vão.",
                    )
                    .at(a),
                );
                continue;
            }
            v.push(
                Verification::at_least(
                    &format!("cobrimento {l}"),
                    name,
                    "",
                    edge - d / 2.0 - stirrup,
                    input.durability.nominal_cover_m.value,
                    "m",
                    "da face ao estribo, pela posição real da barra",
                )
                .by(&input.durability.nominal_cover_m)
                .at(a),
            );
        }
        for (i, (l1, d1)) in present.iter().enumerate() {
            for (l2, d2) in &present[i + 1..] {
                // Só barras que coexistem ao longo do vão.
                let together = c.bars.iter().any(|x| {
                    x.line == *l1
                        && c.bars.iter().any(|y| {
                            y.line == *l2
                                && x.start_m.max(y.start_m).max(a) < x.end_m.min(y.end_m).min(b)
                        })
                });
                if !together {
                    continue;
                }
                let (p, q) = (position(l1), position(l2));
                let clear = (p[0] - q[0]).hypot(p[1] - q[1]) - (d1 + d2) / 2.0;
                if clear < 0.0 {
                    blocked = true;
                }
                v.push(
                    Verification::at_least(
                        &format!("espaçamento {l1}/{l2}"),
                        name,
                        "",
                        clear,
                        c.clear_spacing_m.value,
                        "m",
                        "distância livre entre barras de posições diferentes que coexistem no vão",
                    )
                    .by(&c.clear_spacing_m)
                    .at(a),
                );
            }
        }
        // Ganchos: precisam caber na altura, da posição até a face oposta
        // menos o cobrimento.
        let (low, high) = range(outline, 1);
        for x in c.bars.iter() {
            for (k, at_x) in [(0, x.start_m), (1, x.end_m)] {
                if x.hooks_m[k] <= 0.0 || at_x < a - EPS || at_x > b + EPS {
                    continue;
                }
                let z = position(&x.line)[1];
                let room = if z > zc { z - low } else { high - z }
                    - input.durability.nominal_cover_m.value
                    - stirrup;
                v.push(
                    Verification::at_most(
                        &format!("gancho {}", x.line),
                        name,
                        "",
                        x.hooks_m[k],
                        room,
                        "m",
                        "extensão do gancho contra a altura até a face oposta menos o cobrimento",
                    )
                    .by(&input.durability.nominal_cover_m)
                    .at(at_x),
                );
            }
        }
        if blocked {
            continue;
        }
        // A seção do modelo precisa ser a do vão.
        let c0 = centroid(outline);
        let probe = section(
            input,
            outline,
            &[],
            &[Bar {
                y_m: c0[0],
                z_m: c0[1],
                diameter_m: 0.005,
            }],
        )?;
        matches_model(span.bar, &probe)?;
        // Estações: as da análise, pontas de barras, fins dos trechos de
        // ancoragem das cadeias e faces dos apoios.
        let mut stations: Vec<f64> = responses
            .first()
            .and_then(|r| r.members.get(&id))
            .into_iter()
            .flatten()
            .map(|p| p.0 + a)
            .collect();
        stations.extend(c.bars.iter().flat_map(|x| [x.start_m, x.end_m]));
        stations.extend(
            runs.iter()
                .flat_map(|(_, ch)| [ch.start_m + ch.anchor_m[0], ch.end_m - ch.anchor_m[1]]),
        );
        stations.extend(faces.iter().copied());
        stations.retain(|x| *x >= a - EPS && *x <= b + EPS);
        stations.sort_by(f64::total_cmp);
        stations.dedup_by(|x, y| (*x - *y).abs() < 1.0e-6);
        let height = high - low;
        let mut flexure = 0;
        for (combination, r) in combined.usage.combinations.iter().zip(&responses) {
            let moments: Vec<f64> = r
                .members
                .get(&id)
                .into_iter()
                .flatten()
                .map(|p| r.at_integrated(&id, p.0).unwrap_or_default()[4])
                .collect();
            let (least, most) = moments
                .iter()
                .fold((0.0_f64, 0.0_f64), |(l, h), m| (l.min(*m), h.max(*m)));
            for &sx in &stations {
                if ends.iter().any(|(e, inner)| {
                    sx >= e[0] - EPS && sx <= e[1] + EPS && (sx - inner).abs() > EPS
                }) {
                    continue;
                }
                let x = (sx - a).clamp(0.0, span.bar.length);
                let Some(f) = r.at_integrated(&id, x) else {
                    continue;
                };
                // Barras presentes com a bitola do ponto e a fração que a
                // cadeia desenvolve ali (área proporcional).
                // Cadeias da mesma posição (emenda curta) somam as áreas.
                let mut by_line: BTreeMap<&str, f64> = BTreeMap::new();
                for (line, ch) in &runs {
                    if let Some(d) = ch.diameter_at(&pieces, sx) {
                        *by_line.entry(line.as_str()).or_default() +=
                            PI * d * d / 4.0 * ch.developed(sx);
                    }
                }
                let mut lines = Vec::new();
                let mut bars = Vec::new();
                for (line, steel) in by_line {
                    let scaled = (4.0 * steel / PI).sqrt();
                    if scaled < 1.0e-3 {
                        continue;
                    }
                    let p = position(line);
                    lines.push(line.to_string());
                    bars.push(Bar {
                        y_m: p[0],
                        z_m: p[1],
                        diameter_m: scaled,
                    });
                }
                let rows: Vec<(f64, f64)> = bars.iter().map(|b| (b.z_m, b.area())).collect();
                let mut side = if f[4] >= 0.0 { 1.0 } else { -1.0 };
                let mut d = depth(outline, zc, side, &rows);
                if d <= 0.0 {
                    if f[4].abs() > NEGLIGIBLE {
                        v.push(
                            Verification::blocked(
                                "flexão com barras efetivas",
                                name,
                                &combination.id,
                                CheckState::DoesNotSatisfy,
                                "Não há barra ancorada no lado tracionado.",
                            )
                            .at(sx),
                        );
                        flexure += 1;
                        continue;
                    }
                    // Sem momento: altura útil pelas barras do outro lado.
                    side = -side;
                    d = depth(outline, zc, side, &rows);
                    if d <= 0.0 {
                        if f[2].abs() > NEGLIGIBLE || f[0].abs() > NEGLIGIBLE {
                            v.push(
                                Verification::blocked(
                                    "flexão com barras efetivas",
                                    name,
                                    &combination.id,
                                    CheckState::DoesNotSatisfy,
                                    "Não há barra ancorada nesta seção.",
                                )
                                .at(sx),
                            );
                            flexure += 1;
                        }
                        continue;
                    }
                }
                let smallest = bars
                    .iter()
                    .map(|b| b.diameter_m)
                    .fold(f64::INFINITY, f64::min);
                let here = section(input, outline, &[], &bars)?;
                let web = Web {
                    width_m: span.input.web_width_m,
                    height_m: height,
                    effective_depth_m: d,
                    corner_distance_m: here.cover(0.0) + smallest / 2.0,
                    concrete_pa: basis.strengths.design_pa,
                    steel_pa: fyd,
                };
                let truss = resolve(&web, &c.shear, c.torsion.as_ref(), f[2], f[3]);
                if let Some(z) = c
                    .stirrups
                    .iter()
                    .find(|z| sx >= z.start_m - EPS && sx <= z.end_m + EPS)
                {
                    let (_, checks) = verify(
                        &web,
                        &c.shear,
                        c.torsion.as_ref(),
                        &z.stirrups,
                        f[2],
                        f[3],
                        name,
                        &combination.id,
                        sx,
                    );
                    v.extend(checks);
                }
                let limit = if side > 0.0 { most } else { -least };
                let shifted =
                    (f[4].abs() + f[2].abs() * truss.moment_shift_m).min(limit.max(f[4].abs()));
                let capacity = here
                    .capacity(Forces {
                        n: f[0] + truss.torsion_tension_n,
                        my: side * shifted,
                        mz: f[5],
                    })
                    .map_err(|e| refused(&e))?;
                v.push(
                    bending(
                        "flexão com barras efetivas",
                        name,
                        &combination.id,
                        &capacity,
                    )
                    .at(sx),
                );
                flexure += 1;
                if governing
                    .as_ref()
                    .is_none_or(|g| capacity.utilisation > g.utilisation)
                {
                    governing = Some(DetailSection {
                        combination: combination.id.clone(),
                        position_m: sx,
                        effective_lines: lines.clone(),
                        effective_depth_m: capacity.effective_depth_m,
                        utilisation: capacity.utilisation,
                    });
                }
            }
        }
        if flexure == 0 {
            v.push(Verification::blocked(
                "flexão com barras efetivas",
                name,
                "",
                CheckState::IncompleteData,
                "Nenhuma seção do vão foi verificada.",
            ));
        }
    }
    // Lista de barras: marcas por bitola, corte e ganchos.
    let density = c.steel_density_kg_m3.value;
    let lined: Vec<(Piece, String)> = pieces
        .iter()
        .zip(&c.bars)
        .map(|(p, b)| (p.clone(), b.line.clone()))
        .collect();
    let (marks, placed) = schedule(&lined, density);
    let total_mass_kg = marks.iter().map(|m| m.mass_kg).sum();
    let reports: Vec<DetailSpanReport> = spans
        .iter()
        .map(|s| DetailSpanReport {
            name: s.name.clone(),
            member_id: s.input.member_id.to_string(),
            start_m: s.offset,
            end_m: s.end(),
        })
        .collect();
    let drawing_svg = drawing(c, &reports, &placed, &marks, &marks_at, length);
    let mut hypotheses = strength_hypotheses(&basis);
    hypotheses.extend([
        format!("Efeito global: {global}."),
        "Cada seção usa a bitola presente no ponto (na emenda, a menor das duas) e a força que a cadeia desenvolve ali: linear de zero em cada ponta livre até o fim de φ/4·fyd/fbd, reduzido pelo fator de gancho quando o gancho tem a extensão mínima declarada. Emenda curta interrompe a cadeia.".into(),
        "Nos apoios de extremidade, cada face com força a ancorar é verificada: momento na face sobre o braço de alavanca, cortante pelo deslocamento do momento no lado tracionado do vão, tração normal e metade da tração longitudinal da torção.".into(),
        "Nos apoios intermediários, as barras do lado tracionado no meio de cada vão vizinho que chegam à face precisam passar dela pelo mínimo declarado.".into(),
        "O momento de cada seção é deslocado pela treliça do cortante, sem passar do máximo do mesmo sinal na barra e na mesma combinação; entre estações o momento vem da integral do cortante interpolado.".into(),
        "Cobrimento medido da face ao estribo, com a maior bitola de estribo do vão; barras emendadas ficam na mesma posição declarada.".into(),
        "Cobrimento de ponta, raio de dobra, armadura de pele e armadura de suspensão não são verificados.".into(),
    ]);
    Ok(Body {
        verifications: v,
        hypotheses,
        rules: vec![combined.usage.clone()],
        detail: CheckDetail::BeamDetailing(Box::new(BeamDetailingDetail {
            basis,
            length_m: length,
            spans: reports,
            bars: placed,
            marks,
            total_mass_kg,
            laps,
            effective,
            governing,
            drawing_svg,
        })),
    })
}

/// Lista de barras: barras iguais (bitola, comprimento de corte e ganchos,
/// em qualquer sentido) levam a mesma marca.
pub(super) fn schedule(bars: &[(Piece, String)], density: f64) -> (Vec<BarMark>, Vec<PlacedBar>) {
    let mut marks: Vec<BarMark> = Vec::new();
    let mut placed = Vec::new();
    for (p, line) in bars {
        let (cut_length, mass) = cut(p, density);
        let hooks = [
            p.hooks_m[0].min(p.hooks_m[1]),
            p.hooks_m[0].max(p.hooks_m[1]),
        ];
        let same = |m: &BarMark| {
            (m.diameter_m - p.diameter_m).abs() < 1.0e-6
                && (m.cut_length_m - cut_length).abs() < 1.0e-6
                && (m.hooks_m[0] - hooks[0]).abs() < 1.0e-6
                && (m.hooks_m[1] - hooks[1]).abs() < 1.0e-6
        };
        let mark = match marks.iter_mut().find(|m| same(m)) {
            Some(m) => {
                m.quantity += 1;
                m.mass_kg += mass;
                m.mark.clone()
            }
            None => {
                let mark = format!("N{}", marks.len() + 1);
                marks.push(BarMark {
                    mark: mark.clone(),
                    diameter_m: p.diameter_m,
                    hooks_m: hooks,
                    cut_length_m: cut_length,
                    quantity: 1,
                    mass_kg: mass,
                });
                mark
            }
        };
        placed.push(PlacedBar {
            mark,
            line: line.clone(),
            start_m: p.start_m,
            end_m: p.end_m,
        });
    }
    (marks, placed)
}

pub(super) fn escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

/// Elevação: x ao longo da linha, z vertical, mesma escala.
fn drawing(
    c: &BeamDetailingInput,
    spans: &[DetailSpanReport],
    bars: &[PlacedBar],
    marks: &[BarMark],
    supports: &[f64],
    length: f64,
) -> String {
    let scale = 1000.0 / length.max(1.0e-3);
    let (low, high) = c
        .spans
        .iter()
        .flat_map(|s| s.outline_m.iter().map(|p| p[1]))
        .fold((f64::INFINITY, f64::NEG_INFINITY), |(l, h), z| {
            (l.min(z), h.max(z))
        });
    let pad = 30.0;
    let x = |s: f64| pad + s * scale;
    let y = |z: f64| pad + (high - z) * scale;
    let height = 2.0 * pad + (high - low) * scale + 40.0;
    // Centroide do vão que contém o ponto s da linha.
    let centre = |s: f64| {
        spans
            .iter()
            .zip(&c.spans)
            .find(|(r, _)| s <= r.end_m + EPS)
            .or(spans.iter().zip(&c.spans).next_back())
            .map_or(0.0, |(_, i)| centroid(&i.outline_m)[1])
    };
    let mut out = String::new();
    let _ = write!(
        out,
        "<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"0 0 {:.1} {height:.1}\">",
        1000.0 + 2.0 * pad
    );
    for (s, input) in spans.iter().zip(&c.spans) {
        let (l, h) = range(&input.outline_m, 1);
        let _ = write!(
            out,
            "<rect x=\"{:.1}\" y=\"{:.1}\" width=\"{:.1}\" height=\"{:.1}\" fill=\"none\" stroke=\"#555\"/>",
            x(s.start_m),
            y(h),
            (s.end_m - s.start_m) * scale,
            (h - l) * scale
        );
    }
    for s in supports {
        let (px, py) = (x(*s), y(low));
        let _ = write!(
            out,
            "<polygon points=\"{px:.1},{py:.1} {:.1},{:.1} {:.1},{:.1}\" fill=\"#999\"/>",
            px - 8.0,
            py + 12.0,
            px + 8.0,
            py + 12.0
        );
    }
    for (b, d) in bars.iter().zip(&c.bars) {
        let z = c
            .lines
            .iter()
            .find(|l| l.name == b.line)
            .map(|l| l.position_m[1])
            .unwrap_or(0.0);
        // O gancho volta para dentro da seção: para baixo nas barras de
        // cima do centroide, para cima nas de baixo.
        let inward = |s: f64| if z > centre(s) { -1.0 } else { 1.0 };
        let (a, e, yy) = (x(b.start_m), x(b.end_m), y(z));
        let _ = write!(
            out,
            "<polyline points=\"{a:.1},{:.1} {a:.1},{yy:.1} {e:.1},{yy:.1} {e:.1},{:.1}\" fill=\"none\" stroke=\"#c00\" stroke-width=\"1.5\"/>",
            y(z + inward(b.start_m) * d.hooks_m[0]),
            y(z + inward(b.end_m) * d.hooks_m[1])
        );
        let phi = marks
            .iter()
            .find(|m| m.mark == b.mark)
            .map_or(0.0, |m| m.diameter_m * 1000.0);
        let _ = write!(
            out,
            "<text x=\"{:.1}\" y=\"{:.1}\" font-size=\"9\" text-anchor=\"middle\">{} ø{phi:.0} {}</text>",
            (a + e) / 2.0,
            yy - 3.0,
            escape(&b.mark),
            escape(&b.line)
        );
    }
    for z in &c.stirrups {
        let (a, e) = (x(z.start_m), x(z.end_m));
        let base = y(low) + 26.0;
        let _ = write!(
            out,
            "<line x1=\"{a:.1}\" y1=\"{base:.1}\" x2=\"{e:.1}\" y2=\"{base:.1}\" stroke=\"#06c\"/><text x=\"{:.1}\" y=\"{:.1}\" font-size=\"9\" text-anchor=\"middle\">estribos ø{:.0} c/{:.0} cm</text>",
            (a + e) / 2.0,
            base + 10.0,
            z.stirrups.diameter_m * 1000.0,
            z.stirrups.spacing_m * 100.0
        );
    }
    out.push_str("</svg>");
    out
}
