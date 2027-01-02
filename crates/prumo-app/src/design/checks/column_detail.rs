//! PRU-052: detalhamento de armaduras de uma prumada de pilares. As barras
//! verticais são declaradas na posição real da seção e ao longo da prumada,
//! medidas da base do primeiro trecho; podem começar abaixo dela (arranques
//! na fundação). As da mesma posição que se sobrepõem formam emendas. Cada
//! seção fora dos nós é verificada à flexocompressão oblíqua com a área que
//! cada cadeia desenvolve ali. Na base e nas faces dos nós, as barras que
//! chegam precisam entrar ancoradas no nó ou na fundação. Nos nós, as
//! barras das vigas são conferidas em três dimensões contra as do pilar e
//! entre si, e as que terminam no nó precisam caber ancoradas nele.
//! Estribos, travamento, taxas, quantitativos, sequência executiva e desenho
//! das seções saem do mesmo dado.
use super::beam_detail::{
    BarMark, DetailSection, LapReport, PlacedBar, centroid, edge_distance, escape, inside, range,
    schedule,
};
use super::concrete::{
    ConcreteBasis, basis, bending, design_forces, matches_model, section, strength_hypotheses,
};
use super::context::{Context, Step, refused, stop};
use super::{Body, CheckDetail};
use prumo_domain::checks::{ColumnDetailingInput, ColumnSegment, SectionAxis};
use prumo_mechanics::concrete::{Bar, Forces, SectionCapacity};
use prumo_mechanics::detailing::{Anchorage, Chain, Piece, chains, uncovered};
use prumo_mechanics::verification::{CheckState, Verification};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::f64::consts::PI;
use std::fmt::Write as _;

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub struct ColumnSegmentReport {
    pub name: String,
    pub member_id: String,
    pub start_m: f64,
    pub end_m: f64,
}

/// Estribos iguais (bitola e comprimento de corte) levam a mesma marca.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub struct TieMark {
    pub mark: String,
    pub diameter_m: f64,
    pub cut_length_m: f64,
    pub quantity: usize,
    pub mass_kg: f64,
}

/// Etapa de concretagem: um trecho até a face inferior do nó do topo (ou
/// até o topo), as barras colocadas nela e as esperas que atravessam a
/// junta e precisam estar posicionadas antes da concretagem.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub struct ColumnStage {
    pub name: String,
    pub up_to_m: f64,
    /// Índices em `bars`.
    pub placed: Vec<usize>,
    pub starters: Vec<usize>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub struct ColumnDetailingDetail {
    pub basis: ConcreteBasis,
    pub length_m: f64,
    pub segments: Vec<ColumnSegmentReport>,
    pub bars: Vec<PlacedBar>,
    pub marks: Vec<BarMark>,
    pub ties: Vec<TieMark>,
    pub total_mass_kg: f64,
    pub laps: Vec<LapReport>,
    /// Trechos em que cada posição está inteiramente ancorada.
    pub effective: BTreeMap<String, Vec<[f64; 2]>>,
    pub stages: Vec<ColumnStage>,
    pub governing: Option<DetailSection>,
    /// Seções de cada trecho em SVG: contorno, barras e estribos.
    pub drawing_svg: String,
}

const EPS: f64 = 1.0e-9;

struct Segment<'a> {
    name: String,
    input: &'a ColumnSegment,
    bar: &'a super::context::Bar,
    offset: f64,
    /// Faixa em que as posições das barras são conferidas contra este
    /// contorno: do topo do nó da base ao topo do nó do topo.
    reach: [f64; 2],
}

impl Segment<'_> {
    fn end(&self) -> f64 {
        self.offset + self.bar.length
    }
}

struct Joint {
    node: String,
    at: f64,
    low: f64,
    high: f64,
    /// Índice do trecho abaixo do nó.
    below: usize,
    index: usize,
}

fn perimeter(path: &[[f64; 2]]) -> f64 {
    (0..path.len())
        .map(|i| {
            let (a, b) = (path[i], path[(i + 1) % path.len()]);
            (b[0] - a[0]).hypot(b[1] - a[1])
        })
        .sum()
}

/// Vértices em que o estribo muda de direção de pelo menos 45°: só eles
/// travam barras; vértices quase alinhados não são cantos.
fn corners(path: &[[f64; 2]]) -> Vec<[f64; 2]> {
    let n = path.len();
    (0..n)
        .filter(|&i| {
            let (a, b, c) = (path[(i + n - 1) % n], path[i], path[(i + 1) % n]);
            let (u, w) = ([b[0] - a[0], b[1] - a[1]], [c[0] - b[0], c[1] - b[1]]);
            let cos = (u[0] * w[0] + u[1] * w[1]) / (u[0].hypot(u[1]) * w[0].hypot(w[1]));
            cos <= std::f64::consts::FRAC_1_SQRT_2 + 1.0e-12
        })
        .map(|i| path[i])
        .collect()
}

fn area(d: f64) -> f64 {
    PI * d * d / 4.0
}

#[allow(clippy::too_many_lines)]
pub(super) fn run(cx: &Context<'_>, c: &ColumnDetailingInput) -> Step<Body> {
    let (input, basis) = basis(cx, c.concrete_id)?;
    let (combined, responses, global, covered) = design_forces(cx, c.rule_id)?;
    let mut v = Vec::new();
    if !covered {
        v.push(Verification::blocked(
            "efeitos globais",
            "prumada",
            "",
            CheckState::IncompleteData,
            "Os esforços são de primeira ordem e nenhuma verificação de estabilidade global usa esta regra. Cadastre a verificação ou use a segunda ordem direta.",
        ));
    }
    let cover = input.durability.nominal_cover_m.value;
    // Trechos em sequência, da base para o topo.
    let mut segments: Vec<Segment> = Vec::new();
    let mut at = 0.0;
    for (k, x) in c.segments.iter().enumerate() {
        let bar = cx.bar(x.member_id)?;
        // Trecho vertical, subindo, com os mesmos eixos da seção: as
        // posições, os estribos e as barras das vigas estão num só
        // referencial (y, z).
        let rise = [
            (bar.end[0] - bar.start[0]) / bar.length,
            (bar.end[1] - bar.start[1]) / bar.length,
            (bar.end[2] - bar.start[2]) / bar.length,
        ];
        if rise[2] < 1.0 - 1.0e-9 {
            return stop(
                CheckState::OutOfDomain,
                format!(
                    "O trecho {} não é vertical e orientado da base para o topo.",
                    k + 1
                ),
            );
        }
        if let Some(first) = segments.first() {
            let dot = |a: [f64; 3], b: [f64; 3]| a[0] * b[0] + a[1] * b[1] + a[2] * b[2];
            if dot(first.bar.axes[1], bar.axes[1]) < 1.0 - 1.0e-9
                || dot(first.bar.axes[2], bar.axes[2]) < 1.0 - 1.0e-9
            {
                return stop(
                    CheckState::OutOfDomain,
                    format!(
                        "O trecho {} tem eixos da seção diferentes dos do primeiro trecho.",
                        k + 1
                    ),
                );
            }
        }
        if let Some(previous) = segments.last()
            && previous.bar.nodes[1] != bar.nodes[0]
        {
            return stop(
                CheckState::IncompleteData,
                format!(
                    "O trecho {} não começa no fim do anterior: a prumada precisa ser contínua e orientada da base para o topo.",
                    k + 1
                ),
            );
        }
        segments.push(Segment {
            name: format!("trecho {}", k + 1),
            input: x,
            bar,
            offset: at,
            reach: [at, at + bar.length],
        });
        at += bar.length;
    }
    let length = at;
    // Nós: só nas ligações entre trechos e no topo.
    let mut joints: Vec<Joint> = Vec::new();
    for (index, j) in c.joints.iter().enumerate() {
        let node = j.node_id.to_string();
        let Some(below) = segments.iter().position(|s| s.bar.nodes[1] == node) else {
            return stop(
                CheckState::IncompleteData,
                format!("O nó {node} não é uma ligação entre trechos nem o topo da prumada."),
            );
        };
        let s0 = segments[below].end();
        if j.below_m > segments[below].bar.length / 2.0 {
            return stop(
                CheckState::IncompleteData,
                format!("A altura do nó {node} abaixo dele passa da metade do trecho."),
            );
        }
        if let Some(above) = segments.get(below + 1)
            && j.above_m > above.bar.length / 2.0
        {
            return stop(
                CheckState::IncompleteData,
                format!("A altura do nó {node} acima dele passa da metade do trecho."),
            );
        }
        joints.push(Joint {
            node,
            at: s0,
            low: s0 - j.below_m,
            high: s0 + j.above_m,
            below,
            index,
        });
    }
    // Ligação ou topo com outras barras do modelo (vigas) exige os dados
    // do nó.
    for (k, s) in segments.iter().enumerate() {
        let node = &s.bar.nodes[1];
        let own = |id: &String| {
            segments
                .iter()
                .any(|x| x.input.member_id.to_string() == *id)
        };
        let others = cx
            .bars
            .iter()
            .any(|(id, b)| !own(id) && b.nodes.contains(node));
        if others && !joints.iter().any(|j| j.below == k) {
            v.push(Verification::blocked(
                "dados do nó",
                &format!("nó {node}"),
                "",
                CheckState::IncompleteData,
                "Outras barras chegam a este nó e ele não foi declarado: as barras das vigas, as folgas e a ancoragem no nó não foram conferidas.",
            ));
        }
    }
    for j in &joints {
        segments[j.below].reach[1] = j.high;
        if let Some(s) = segments.get_mut(j.below + 1) {
            s.reach[0] = j.high;
        }
    }
    let top = segments.last().map_or(length, |s| s.reach[1]);
    if c.ties.iter().any(|z| z.end_m > top * (1.0 + EPS) + EPS) {
        return stop(
            CheckState::IncompleteData,
            "Trecho de estribos além do topo da prumada.",
        );
    }
    let position = |line: &str| {
        c.lines
            .iter()
            .find(|l| l.name == line)
            .map(|l| l.position_m)
            .unwrap_or_default()
    };
    // Maior bitola de cada posição presente em (a, b).
    let present = |a: f64, b: f64| -> Vec<(&str, f64)> {
        let mut out: Vec<(&str, f64)> = Vec::new();
        for l in &c.lines {
            if let Some(d) = c
                .bars
                .iter()
                .filter(|x| x.line == l.name && x.end_m > a + EPS && x.start_m < b - EPS)
                .map(|x| x.diameter_m)
                .reduce(f64::max)
            {
                out.push((l.name.as_str(), d));
            }
        }
        out
    };
    // Barras das vigas que terminam no nó: tracionadas, com gancho.
    let anchorage = Anchorage {
        steel_pa: basis.steel_design_pa,
        bond_pa: c.bond_strength_pa.value,
        hook_factor: c.hook_factor.value,
        lap_factor: c.lap_factor.value,
        minimum_hook_diameters: c.minimum_hook_diameters.value,
    };
    // Barras do pilar: podem estar comprimidas, e o gancho não reduz a
    // ancoragem de barra comprimida.
    let straight = Anchorage {
        hook_factor: 1.0,
        ..anchorage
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
    let mut laps = Vec::new();
    let mut runs: Vec<(String, Chain)> = Vec::new();
    for l in &c.lines {
        let own: Vec<Piece> = pieces
            .iter()
            .filter(|p| c.bars[p.index].line == l.name)
            .cloned()
            .collect();
        if own.is_empty() {
            continue;
        }
        let (chained, own_laps) = chains(&own, &straight);
        for lap in own_laps {
            v.push(
                Verification::at_least(
                    &format!("emenda {}", l.name),
                    &format!("x = {:.3} m", lap.middle()),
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
    // Área que cada posição desenvolve num ponto, com a bitola presente.
    let developed = |s: f64| -> Vec<(String, f64)> {
        let mut by_line: BTreeMap<&str, f64> = BTreeMap::new();
        for (line, ch) in &runs {
            if let Some(d) = ch.diameter_at(&pieces, s) {
                *by_line.entry(line.as_str()).or_default() += area(d) * ch.developed(s);
            }
        }
        by_line
            .into_iter()
            .map(|(l, a)| (l.to_string(), a))
            .collect()
    };
    // Continuidade: as cadeias que chegam a uma face vindas do pilar
    // precisam entrar no nó (ou na fundação) pelo comprimento de ancoragem.
    // `up`: o nó fica acima da face (o pilar chega por baixo).
    let continuity = |element: &str, face: f64, up: bool, out: &mut Vec<Verification>| {
        for (line, ch) in &runs {
            let arrives = if up {
                ch.start_m < face - EPS && ch.end_m > face - EPS
            } else {
                ch.end_m > face + EPS && ch.start_m < face + EPS
            };
            if !arrives {
                continue;
            }
            let (inside_m, needed) = if up {
                (ch.end_m - face, ch.anchor_m[1])
            } else {
                (face - ch.start_m, ch.anchor_m[0])
            };
            out.push(
                Verification::at_least(
                    &format!("continuidade {line}"),
                    element,
                    "",
                    inside_m,
                    needed,
                    "m",
                    "prolongamento da barra além da face, dentro do nó ou da fundação, contra o comprimento de ancoragem da ponta (φ/4·fyd/fbd, com o fator de gancho quando couber)",
                )
                .by(&c.bond_strength_pa)
                .at(face),
            );
        }
    };
    continuity("base", 0.0, false, &mut v);
    let mut faces: Vec<f64> = vec![0.0];
    for j in &joints {
        faces.push(j.low);
        continuity(
            &format!("nó {}, face inferior", j.node),
            j.low,
            true,
            &mut v,
        );
        if j.below + 1 < segments.len() {
            faces.push(j.high);
            continuity(
                &format!("nó {}, face superior", j.node),
                j.high,
                false,
                &mut v,
            );
        }
    }
    // Topo: barras que chegam ao último trecho ficam dentro do concreto.
    let last = segments.last().map_or(0.0, |s| s.reach[0]);
    for l in &c.lines {
        if let Some((end, d)) = c
            .bars
            .iter()
            .filter(|b| b.line == l.name && b.end_m > last + EPS)
            .map(|b| (b.end_m, b.diameter_m))
            .reduce(|x, y| if y.0 > x.0 { y } else { x })
        {
            v.push(
                Verification::at_least(
                    &format!("cobrimento de topo {}", l.name),
                    "topo",
                    "",
                    top - end - d / 2.0,
                    cover,
                    "m",
                    "do fim da barra (perna do gancho incluída) ao topo do pilar ou do nó de cobertura",
                )
                .by(&input.durability.nominal_cover_m)
                .at(end),
            );
        }
    }
    let tie_at = |a: f64, b: f64| {
        c.ties
            .iter()
            .filter(|z| z.end_m > a - EPS && z.start_m < b + EPS)
            .map(|z| z.diameter_m)
            .fold(0.0, f64::max)
    };
    // Nós: compatibilização das barras das vigas com as do pilar.
    for j in &joints {
        let element = format!("nó {}", j.node);
        let outline = &segments[j.below].input.outline_m;
        let tie = tie_at(j.low, j.high);
        let bars = &c.joints[j.index].bars;
        for (i, b) in bars.iter().enumerate() {
            let height = j.at + b.elevation_m;
            let (across, along) = match b.axis {
                SectionAxis::Y => (1, 0),
                SectionAxis::Z => (0, 1),
            };
            let (lo, hi) = range(outline, across);
            v.push(
                Verification::at_least(
                    &format!("cobrimento {}", b.name),
                    &element,
                    "",
                    (b.lateral_m - lo).min(hi - b.lateral_m) - b.diameter_m / 2.0 - tie,
                    cover,
                    "m",
                    "da face do pilar ao estribo, pela posição lateral da barra da viga",
                )
                .by(&input.durability.nominal_cover_m)
                .at(height),
            );
            if j.below + 1 == segments.len() {
                v.push(
                    Verification::at_least(
                        &format!("cobrimento superior {}", b.name),
                        &element,
                        "",
                        top - height - b.diameter_m / 2.0,
                        cover,
                        "m",
                        "do eixo da barra da viga ao topo do nó de cobertura, menos meia bitola",
                    )
                    .by(&input.durability.nominal_cover_m)
                    .at(height),
                );
            }
            for (line, d) in present(height - b.diameter_m / 2.0, height + b.diameter_m / 2.0) {
                let p = position(line);
                v.push(
                    Verification::at_least(
                        &format!("folga {}/{line}", b.name),
                        &element,
                        "",
                        (b.lateral_m - p[across]).abs() - (b.diameter_m + d) / 2.0,
                        c.clear_spacing_m.value,
                        "m",
                        "distância livre entre a barra da viga e a barra do pilar que ela cruza",
                    )
                    .by(&c.clear_spacing_m)
                    .at(height),
                );
            }
            for o in &bars[i + 1..] {
                let parallel = o.axis == b.axis;
                let clear = if parallel {
                    (b.lateral_m - o.lateral_m).hypot(b.elevation_m - o.elevation_m)
                } else {
                    (b.elevation_m - o.elevation_m).abs()
                } - (b.diameter_m + o.diameter_m) / 2.0;
                v.push(
                    Verification::at_least(
                        &format!("folga {}/{}", b.name, o.name),
                        &element,
                        "",
                        clear,
                        c.clear_spacing_m.value,
                        "m",
                        if parallel {
                            "distância livre entre barras paralelas das vigas"
                        } else {
                            "distância vertical livre entre barras das vigas que se cruzam"
                        },
                    )
                    .by(&c.clear_spacing_m)
                    .at(height),
                );
            }
            if b.ends_in_joint {
                let (lo, hi) = range(outline, along);
                let hooked = anchorage.hooked(b.diameter_m, b.hook_m);
                v.push(
                    Verification::at_least(
                        &format!("ancoragem no nó {}", b.name),
                        &element,
                        "",
                        hi - lo - cover - tie,
                        anchorage.at_end(b.diameter_m, b.hook_m),
                        "m",
                        if hooked {
                            "largura do nó menos cobrimento e estribo, contra o fator de gancho vezes φ/4·fyd/fbd"
                        } else {
                            "largura do nó menos cobrimento e estribo, contra φ/4·fyd/fbd"
                        },
                    )
                    .by(if hooked {
                        &c.hook_factor
                    } else {
                        &c.bond_strength_pa
                    })
                    .at(height),
                );
            }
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
    // Estribos: cobertura da prumada, espaçamento, bitola, cobrimento e
    // travamento das barras.
    let zones: Vec<[f64; 2]> = c.ties.iter().map(|z| [z.start_m, z.end_m]).collect();
    if let Some(x) = uncovered(&zones, &[], 0.0, top) {
        v.push(
            Verification::blocked(
                "estribos",
                "prumada",
                "",
                CheckState::IncompleteData,
                format!("Trecho sem estribos a partir de x = {x:.3} m."),
            )
            .at(x),
        );
    }
    for (k, z) in c.ties.iter().enumerate() {
        let element = format!("estribos {}", k + 1);
        let here = present(z.start_m, z.end_m);
        let largest = here.iter().map(|x| x.1).fold(0.0, f64::max);
        // Menor bitola de todas as barras na zona, emendas incluídas.
        let smallest = c
            .bars
            .iter()
            .filter(|b| b.end_m > z.start_m + EPS && b.start_m < z.end_m - EPS)
            .map(|b| b.diameter_m)
            .fold(f64::INFINITY, f64::min);
        let side = segments
            .iter()
            .filter(|s| s.reach[0] < z.end_m && s.reach[1] > z.start_m)
            .map(|s| {
                let (a, b) = range(&s.input.outline_m, 0);
                let (p, q) = range(&s.input.outline_m, 1);
                (b - a).min(q - p)
            })
            .fold(f64::INFINITY, f64::min);
        let limit = c
            .maximum_tie_spacing_m
            .value
            .min(c.tie_spacing_side_factor.value * side)
            .min(c.tie_spacing_bar_factor.value * smallest);
        let governs = if limit == c.maximum_tie_spacing_m.value {
            &c.maximum_tie_spacing_m
        } else if limit == c.tie_spacing_side_factor.value * side {
            &c.tie_spacing_side_factor
        } else {
            &c.tie_spacing_bar_factor
        };
        v.push(
            Verification::at_most(
                "espaçamento dos estribos",
                &element,
                "",
                z.spacing_m,
                limit,
                "m",
                "o menor entre o máximo absoluto, o fator vezes o menor lado e o fator vezes a menor bitola longitudinal",
            )
            .by(governs)
            .at(z.start_m),
        );
        if largest > 0.0 {
            v.push(
                Verification::at_least(
                    "bitola dos estribos",
                    &element,
                    "",
                    z.diameter_m,
                    c.minimum_tie_ratio.value * largest,
                    "m",
                    "fração declarada da maior bitola longitudinal",
                )
                .by(&c.minimum_tie_ratio)
                .at(z.start_m),
            );
        }
        for s in segments
            .iter()
            .filter(|s| s.reach[0] < z.end_m - EPS && s.reach[1] > z.start_m + EPS)
        {
            let outline = &s.input.outline_m;
            let room = z
                .path_m
                .iter()
                .map(|p| {
                    let d = edge_distance(outline, *p);
                    if inside(outline, *p) { d } else { -d }
                })
                .fold(f64::INFINITY, f64::min)
                - z.diameter_m / 2.0;
            v.push(
                Verification::at_least(
                    &format!("cobrimento dos estribos, {}", s.name),
                    &element,
                    "",
                    room,
                    cover,
                    "m",
                    "menor distância da face ao estribo, pelos vértices do estribo (contorno convexo)",
                )
                .by(&input.durability.nominal_cover_m)
                .at(z.start_m.max(s.reach[0])),
            );
        }
        for (line, _) in &here {
            let p = position(line);
            if !inside(&z.path_m, p) {
                v.push(
                    Verification::blocked(
                        &format!("travamento {line}"),
                        &element,
                        "",
                        CheckState::DoesNotSatisfy,
                        "A barra fica fora do estribo.",
                    )
                    .at(z.start_m),
                );
                continue;
            }
            let d = c
                .bars
                .iter()
                .filter(|b| {
                    b.line == *line && b.end_m > z.start_m + EPS && b.start_m < z.end_m - EPS
                })
                .map(|b| b.diameter_m)
                .fold(0.0, f64::max);
            v.push(
                Verification::at_least(
                    &format!("folga ao estribo {line}"),
                    &element,
                    "",
                    edge_distance(&z.path_m, p) - (d + z.diameter_m) / 2.0,
                    0.0,
                    "m",
                    "distância do eixo da barra ao eixo do estribo menos as meias bitolas: a barra não atravessa o estribo",
                )
                .at(z.start_m),
            );
            let corner = corners(&z.path_m)
                .into_iter()
                .chain(z.cross_ties_m.iter().flatten().copied())
                .map(|q| (q[0] - p[0]).hypot(q[1] - p[1]))
                .fold(f64::INFINITY, f64::min);
            v.push(
                Verification::at_most(
                    &format!("travamento {line}"),
                    &element,
                    "",
                    corner,
                    c.restrained_distance_m.value,
                    "m",
                    "distância da barra ao canto do estribo (vértice com desvio de pelo menos 45°) ou à ponta de grampo mais próxima",
                )
                .by(&c.restrained_distance_m)
                .at(z.start_m),
            );
        }
    }
    // Dentro dos nós não há seção de pilar; no nó de cobertura, tudo acima
    // da face inferior é nó.
    let interior = |x: f64| {
        joints
            .iter()
            .any(|j| x > j.low + EPS && (x < j.high - EPS || j.below + 1 == segments.len()))
    };
    let mut governing: Option<DetailSection> = None;
    for segment in &segments {
        cx.alive()?;
        let name = &segment.name;
        let outline = &segment.input.outline_m;
        let id = segment.input.member_id.to_string();
        let (a, b) = (segment.offset, segment.end());
        let [ra, rb] = segment.reach;
        let here = present(ra, rb);
        if here.is_empty() {
            return stop(
                CheckState::IncompleteData,
                format!("O {name} não tem barra longitudinal."),
            );
        }
        let tie = tie_at(ra, rb);
        let mut blocked = false;
        for (line, d) in &here {
            let p = position(line);
            let edge = edge_distance(outline, p);
            if !inside(outline, p) || edge < d / 2.0 {
                blocked = true;
                v.push(
                    Verification::blocked(
                        &format!("posição {line}"),
                        name,
                        "",
                        CheckState::DoesNotSatisfy,
                        "A barra não cabe no concreto deste trecho: na mudança de seção ela precisa terminar ancorada no nó e ser substituída por arranques.",
                    )
                    .at(ra),
                );
                continue;
            }
            v.push(
                Verification::at_least(
                    &format!("cobrimento {line}"),
                    name,
                    "",
                    edge - d / 2.0 - tie,
                    cover,
                    "m",
                    "da face ao estribo, pela posição real da barra",
                )
                .by(&input.durability.nominal_cover_m)
                .at(ra),
            );
        }
        for (i, (l1, d1)) in here.iter().enumerate() {
            for (l2, d2) in &here[i + 1..] {
                let together = c.bars.iter().any(|x| {
                    x.line == *l1
                        && c.bars.iter().any(|y| {
                            y.line == *l2
                                && x.start_m.max(y.start_m).max(ra) < x.end_m.min(y.end_m).min(rb)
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
                        "distância livre entre barras que coexistem no trecho",
                    )
                    .by(&c.clear_spacing_m)
                    .at(ra),
                );
            }
        }
        if blocked {
            continue;
        }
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
        matches_model(segment.bar, &probe)?;
        let concrete_area = probe.area_m2;
        // Esbeltez local: acima do limite de dispensa, a segunda ordem local
        // pede a verificação de pilar; este detalhamento não conclui.
        let mut radius = f64::INFINITY;
        for about_y in [true, false] {
            let i = probe
                .service_inertias(about_y, true)
                .map_err(|e| refused(&e))?
                .gross_m4;
            radius = radius.min((i / concrete_area).sqrt());
        }
        let slenderness = segment.input.effective_length_m / radius;
        if slenderness > c.neglect_slenderness.value {
            v.push(
                Verification::blocked(
                    "esbeltez local",
                    name,
                    "",
                    CheckState::OutOfDomain,
                    format!(
                        "Esbeltez {slenderness:.1} acima do limite de dispensa: a segunda ordem local não está neste detalhamento; use a verificação de pilar com as barras efetivas."
                    ),
                )
                .by(&c.neglect_slenderness),
            );
        } else {
            v.push(
                Verification::at_most(
                    "esbeltez local",
                    name,
                    "",
                    slenderness,
                    c.neglect_slenderness.value,
                    "1",
                    "comprimento equivalente sobre o menor raio de giração da seção bruta",
                )
                .by(&c.neglect_slenderness),
            );
        }
        let (ylo, yhi) = range(outline, 0);
        let (zlo, zhi) = range(outline, 1);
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
        stations.extend(
            joints
                .iter()
                .filter(|j| j.below + 1 < segments.len())
                .map(|j| j.high),
        );
        stations.retain(|x| *x >= a - EPS && *x <= b + EPS && !interior(*x));
        stations.sort_by(f64::total_cmp);
        stations.dedup_by(|x, y| (*x - *y).abs() < 1.0e-6);
        // Taxas: mínima em cada seção com uma barra por posição (a menor
        // bitola presente), máxima no ponto de maior área (emendas
        // incluídas).
        let lined = |s: f64| -> f64 {
            c.lines
                .iter()
                .filter_map(|l| {
                    c.bars
                        .iter()
                        .filter(|x| x.line == l.name && x.start_m < s + EPS && x.end_m > s - EPS)
                        .map(|x| x.diameter_m)
                        .reduce(f64::min)
                })
                .map(area)
                .sum()
        };
        let nominal = |s: f64| -> f64 {
            c.bars
                .iter()
                .filter(|x| x.start_m < s + EPS && x.end_m > s - EPS)
                .map(|x| area(x.diameter_m))
                .sum()
        };
        let (least_steel, least_at) = stations
            .iter()
            .map(|s| (lined(*s), *s))
            .fold((f64::INFINITY, a), |x, y| if y.0 < x.0 { y } else { x });
        v.push(
            Verification::at_least(
                "taxa mínima",
                name,
                "",
                least_steel / concrete_area,
                c.minimum_steel_ratio.value,
                "1",
                "menor área das posições presentes nas seções do trecho (uma barra por posição, a menor bitola) sobre a área de concreto",
            )
            .by(&c.minimum_steel_ratio)
            .at(least_at),
        );
        let (peak, peak_at) = stations
            .iter()
            .map(|s| (nominal(*s), *s))
            .fold((0.0, a), |x, y| if y.0 > x.0 { y } else { x });
        v.push(
            Verification::at_most(
                "taxa máxima",
                name,
                "",
                peak / concrete_area,
                c.maximum_steel_ratio.value,
                "1",
                "maior área de barras no trecho (emendas incluídas) sobre a área de concreto",
            )
            .by(&c.maximum_steel_ratio)
            .at(peak_at),
        );
        let (e1, e2) = (
            c.minimum_eccentricity_m.value,
            c.minimum_eccentricity_factor.value,
        );
        let mut flexure = 0;
        for (combination, r) in combined.usage.combinations.iter().zip(&responses) {
            for &sx in &stations {
                let x = (sx - a).clamp(0.0, segment.bar.length);
                let Some(f) = r.at_integrated(&id, x) else {
                    continue;
                };
                let mut used = Vec::new();
                let mut bars = Vec::new();
                for (line, steel) in developed(sx) {
                    let scaled = (4.0 * steel / PI).sqrt();
                    if scaled < 1.0e-3 {
                        continue;
                    }
                    let p = position(&line);
                    used.push(line);
                    bars.push(Bar {
                        y_m: p[0],
                        z_m: p[1],
                        diameter_m: scaled,
                    });
                }
                flexure += 1;
                if bars.is_empty() {
                    v.push(
                        Verification::blocked(
                            "flexocompressão com barras efetivas",
                            name,
                            &combination.id,
                            CheckState::DoesNotSatisfy,
                            "Não há barra ancorada nesta seção.",
                        )
                        .at(sx),
                    );
                    continue;
                }
                let here = section(input, outline, &[], &bars)?;
                // Esforços da combinação e, com compressão, o momento mínimo
                // da excentricidade acidental sozinho em cada direção.
                let squeeze = (-f[0]).max(0.0);
                let least = [
                    squeeze * (e1 + e2 * (zhi - zlo)),
                    squeeze * (e1 + e2 * (yhi - ylo)),
                ];
                let mut worst: Option<SectionCapacity> = None;
                for (my, mz) in [
                    (f[4], f[5]),
                    (least[0], 0.0),
                    (-least[0], 0.0),
                    (0.0, least[1]),
                    (0.0, -least[1]),
                ] {
                    let capacity = here
                        .capacity(Forces { n: f[0], my, mz })
                        .map_err(|e| refused(&e))?;
                    if worst
                        .as_ref()
                        .is_none_or(|w| capacity.utilisation > w.utilisation)
                    {
                        worst = Some(capacity);
                    }
                }
                let capacity = worst.expect("dois casos");
                v.push(
                    bending(
                        "flexocompressão com barras efetivas",
                        name,
                        &combination.id,
                        &capacity,
                    )
                    .at(sx),
                );
                if governing
                    .as_ref()
                    .is_none_or(|g| capacity.utilisation > g.utilisation)
                {
                    governing = Some(DetailSection {
                        combination: combination.id.clone(),
                        position_m: sx,
                        effective_lines: used,
                        effective_depth_m: capacity.effective_depth_m,
                        utilisation: capacity.utilisation,
                    });
                }
            }
        }
        if flexure == 0 {
            v.push(Verification::blocked(
                "flexocompressão com barras efetivas",
                name,
                "",
                CheckState::IncompleteData,
                "Nenhuma seção do trecho foi verificada.",
            ));
        }
    }
    // Quantitativos das barras detalhadas e dos estribos.
    let density = c.steel_density_kg_m3.value;
    let lined: Vec<(Piece, String)> = pieces
        .iter()
        .zip(&c.bars)
        .map(|(p, b)| (p.clone(), b.line.clone()))
        .collect();
    let (marks, placed) = schedule(&lined, density);
    let mut ties: Vec<TieMark> = Vec::new();
    for z in &c.ties {
        // O estribo na fronteira com a zona de baixo já foi contado nela.
        let shared = c.ties.iter().any(|o| (o.end_m - z.start_m).abs() < 1.0e-9);
        let count = ((z.end_m - z.start_m) / z.spacing_m + 1.0e-9).floor() as usize + 1
            - usize::from(shared);
        let pieces = std::iter::once(perimeter(&z.path_m)).chain(
            z.cross_ties_m
                .iter()
                .map(|t| (t[1][0] - t[0][0]).hypot(t[1][1] - t[0][1])),
        );
        for length in pieces {
            let cut_length = length + z.hooks_m;
            let mass = count as f64 * cut_length * area(z.diameter_m) * density;
            match ties.iter_mut().find(|m| {
                (m.diameter_m - z.diameter_m).abs() < 1.0e-6
                    && (m.cut_length_m - cut_length).abs() < 1.0e-6
            }) {
                Some(m) => {
                    m.quantity += count;
                    m.mass_kg += mass;
                }
                None => ties.push(TieMark {
                    mark: format!("E{}", ties.len() + 1),
                    diameter_m: z.diameter_m,
                    cut_length_m: cut_length,
                    quantity: count,
                    mass_kg: mass,
                }),
            }
        }
    }
    let total_mass_kg =
        marks.iter().map(|m| m.mass_kg).sum::<f64>() + ties.iter().map(|m| m.mass_kg).sum::<f64>();
    // Sequência executiva: cada trecho concretado até a face inferior do
    // nó do topo; as barras que atravessam essa junta são esperas.
    // Etapas: cada trecho até a face inferior do nó do topo (ou até o
    // topo) e cada nó até a sua face superior.
    let mut limits: Vec<(String, f64)> = Vec::new();
    for (k, s) in segments.iter().enumerate() {
        match joints.iter().find(|j| j.below == k) {
            Some(j) => {
                limits.push((s.name.clone(), j.low));
                limits.push((format!("nó {}", j.node), j.high));
            }
            None => limits.push((s.name.clone(), s.end())),
        }
    }
    let mut stages = Vec::new();
    let mut from = f64::NEG_INFINITY;
    let count = limits.len();
    for (k, (name, up_to)) in limits.into_iter().enumerate() {
        let last = k + 1 == count;
        stages.push(ColumnStage {
            name,
            up_to_m: up_to,
            placed: c
                .bars
                .iter()
                .enumerate()
                .filter(|(_, b)| b.start_m >= from - EPS && (last || b.start_m < up_to - EPS))
                .map(|(i, _)| i)
                .collect(),
            starters: c
                .bars
                .iter()
                .enumerate()
                .filter(|(_, b)| !last && b.start_m < up_to - EPS && b.end_m > up_to + EPS)
                .map(|(i, _)| i)
                .collect(),
        });
        from = up_to;
    }
    let reports: Vec<ColumnSegmentReport> = segments
        .iter()
        .map(|s| ColumnSegmentReport {
            name: s.name.clone(),
            member_id: s.input.member_id.to_string(),
            start_m: s.offset,
            end_m: s.end(),
        })
        .collect();
    let drawing_svg = drawing(c, &segments);
    let mut hypotheses = strength_hypotheses(&basis);
    hypotheses.extend([
        format!("Efeito global: {global}."),
        "Flexocompressão oblíqua em cada seção fora dos nós, com a bitola presente e a força que cada cadeia desenvolve ali (linear de zero em cada ponta livre até o fim de φ/4·fyd/fbd, reduzido pelo fator de gancho quando o gancho tem a extensão mínima); com compressão, também o momento mínimo da excentricidade acidental declarada, sozinho em cada direção; entre estações o momento vem da integral do cortante.".into(),
        "A segunda ordem local não está incluída: com esbeltez acima do limite de dispensa declarado o trecho fica fora do domínio e pede a verificação de pilar (concrete_column) com as barras efetivas.".into(),
        "O gancho não reduz a ancoragem das barras do pilar, que podem estar comprimidas; reduz a das barras das vigas que terminam no nó.".into(),
        "Os trechos precisam ser verticais, orientados da base para o topo e com os mesmos eixos da seção; ligação ou topo com outras barras do modelo exige os dados do nó.".into(),
        "Na base e nas faces dos nós, toda cadeia que chega vinda do pilar precisa entrar na fundação ou no nó pelo comprimento de ancoragem da ponta.".into(),
        "Nos nós, as barras das vigas são conferidas contra as barras do pilar na mesma altura (distância lateral) e entre si (paralelas pela distância no plano, cruzadas pela diferença de altura), com o contorno do trecho abaixo do nó; as que terminam no nó precisam do comprimento de ancoragem integral dentro da largura do nó menos cobrimento e estribo.".into(),
        "Estribos: cobrimento pelos vértices (contorno e estribo convexos, conferidos na gravação); travamento pela distância ao canto (vértice com desvio de pelo menos 45°) ou à ponta de grampo; a barra não pode atravessar o estribo.".into(),
        "Sequência executiva: cada trecho é concretado até a face inferior do nó do topo e o nó até a sua face superior; as barras que atravessam cada junta precisam estar posicionadas antes.".into(),
        "Barras emendadas ficam na mesma posição declarada; a segunda barra da emenda não entra nas folgas. A aderência é a mesma para todas as barras.".into(),
        "Cortante do pilar, dobramento, barras dobradas de uma posição para outra e confinamento sísmico não são verificados.".into(),
    ]);
    Ok(Body {
        verifications: v,
        hypotheses,
        rules: vec![combined.usage.clone()],
        detail: CheckDetail::ColumnDetailing(Box::new(ColumnDetailingDetail {
            basis,
            length_m: length,
            segments: reports,
            bars: placed,
            marks,
            ties,
            total_mass_kg,
            laps,
            effective,
            stages,
            governing,
            drawing_svg,
        })),
    })
}

/// Seção de cada trecho, lado a lado, na mesma escala.
fn drawing(c: &ColumnDetailingInput, segments: &[Segment]) -> String {
    let scale = 400.0;
    let pad = 20.0;
    let mut body = String::new();
    let mut x0 = pad;
    let mut height: f64 = 0.0;
    for s in segments {
        let outline = &s.input.outline_m;
        let (ylo, yhi) = range(outline, 0);
        let (zlo, zhi) = range(outline, 1);
        let px = |p: [f64; 2]| (x0 + (p[0] - ylo) * scale, pad + (zhi - p[1]) * scale);
        let ring = |points: &[[f64; 2]]| -> String {
            points
                .iter()
                .map(|p| {
                    let (x, y) = px(*p);
                    format!("{x:.1},{y:.1}")
                })
                .collect::<Vec<_>>()
                .join(" ")
        };
        let _ = write!(
            body,
            "<polygon points=\"{}\" fill=\"none\" stroke=\"#555\"/>",
            ring(outline)
        );
        for z in c
            .ties
            .iter()
            .filter(|z| z.start_m < s.reach[1] && z.end_m > s.reach[0])
        {
            let _ = write!(
                body,
                "<polygon points=\"{}\" fill=\"none\" stroke=\"#06c\"/>",
                ring(&z.path_m)
            );
        }
        for l in &c.lines {
            let Some(d) = c
                .bars
                .iter()
                .filter(|b| b.line == l.name && b.start_m < s.reach[1] && b.end_m > s.reach[0])
                .map(|b| b.diameter_m)
                .reduce(f64::max)
            else {
                continue;
            };
            let (x, y) = px(l.position_m);
            let _ = write!(
                body,
                "<circle cx=\"{x:.1}\" cy=\"{y:.1}\" r=\"{:.1}\" fill=\"#c00\"/><text x=\"{:.1}\" y=\"{:.1}\" font-size=\"8\">{} ø{:.0}</text>",
                d / 2.0 * scale,
                x + 4.0,
                y - 4.0,
                escape(&l.name),
                d * 1000.0
            );
        }
        let _ = write!(
            body,
            "<text x=\"{x0:.1}\" y=\"{:.1}\" font-size=\"10\">{}</text>",
            pad + (zhi - zlo) * scale + 14.0,
            escape(&s.name)
        );
        height = height.max((zhi - zlo) * scale);
        x0 += (yhi - ylo) * scale + 2.0 * pad;
    }
    format!(
        "<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"0 0 {x0:.1} {:.1}\">{body}</svg>",
        height + 2.0 * pad + 20.0
    )
}
