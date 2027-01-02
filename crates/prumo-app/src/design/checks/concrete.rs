//! PRU-041 a PRU-045: concreto armado. Materiais e limites vêm do cadastro,
//! com norma, edição e item; aqui só há equilíbrio e comparação.
use super::context::{Bar as ModelBar, Combined, Context, Response, Step, refused, stop};
use super::stability::amplify;
use super::{Body, CheckDetail};
use prumo_domain::checks::{
    BeamInput, BeamStretch, CodeEdition, ColumnInput, ColumnRestraint, ConcreteInput,
    ReinforcedSection, SectionInput,
};
use prumo_mechanics::combinations::CombinationKind;
use prumo_mechanics::concrete::{
    Bar, ConcreteStrengths, Durability, Forces, Section, SectionCapacity, SectionGeometry,
};
use prumo_mechanics::concrete_beam::{ShearTorsion, Web, opening_error, resolve, verify};
use prumo_mechanics::concrete_column::{RefinedState, between, mirrored, refined};
use prumo_mechanics::verification::{CheckState, Verification};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::rc::Rc;
use uuid::Uuid;

/// Diferença relativa admitida entre a seção verificada e a do modelo.
pub const SECTION_MATCH: f64 = 0.02;
pub(super) const ULTIMATE: [CombinationKind; 3] = [
    CombinationKind::UltimateNormal,
    CombinationKind::UltimateTransient,
    CombinationKind::UltimateExceptional,
];

/// Materiais usados, com as três resistências separadas e a durabilidade.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ConcreteBasis {
    pub name: String,
    pub code: CodeEdition,
    pub strengths: ConcreteStrengths,
    pub age_days: f64,
    pub steel_characteristic_pa: f64,
    pub steel_design_pa: f64,
    pub durability: Durability,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct SectionResult {
    /// Trecho ou solicitação.
    pub place: String,
    pub combination: String,
    pub x_m: Option<f64>,
    pub capacity: SectionCapacity,
}

/// Uma escolha de barras, já com a altura útil real.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct BarAlternative {
    pub stretch: String,
    /// `inferior` ou `superior`.
    pub face: String,
    pub count: u32,
    pub diameter_m: f64,
    pub layers: u32,
    pub area_m2: f64,
    pub effective_depth_m: f64,
    pub utilisation: f64,
    /// Atende à flexão, à armadura mínima e máxima e à ductilidade.
    pub satisfies: bool,
    /// Menor área entre as que atendem.
    pub lightest: bool,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ShearResult {
    pub stretch: String,
    pub combination: String,
    pub x_m: f64,
    pub shear_n: f64,
    pub torsion_nm: f64,
    pub result: ShearTorsion,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ColumnState {
    pub combination: String,
    /// Compressão positiva (N).
    pub axial_n: f64,
    /// Momentos de primeira ordem no início e no fim, em y e em z.
    pub start_nm: [f64; 2],
    pub end_nm: [f64; 2],
    /// Parcela dos esforços de montagem somada, quando há sequência.
    pub locked_in: Option<[Forces; 2]>,
    pub simplified: Option<Forces>,
    pub refined: Option<RefinedState>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ColumnReport {
    /// Comprimento equivalente, hipótese e esbeltez em y e em z.
    pub length_m: [f64; 2],
    pub hypothesis: [String; 2],
    pub slenderness: [f64; 2],
    pub global_effects: String,
    pub states: Vec<ColumnState>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ConcreteDetail {
    pub basis: ConcreteBasis,
    /// Governante de cada trecho.
    pub sections: Vec<SectionResult>,
    pub shear: Vec<ShearResult>,
    pub alternatives: Vec<BarAlternative>,
    pub column: Option<ColumnReport>,
}

pub(super) fn basis<'a>(cx: &'a Context<'_>, id: Uuid) -> Step<(&'a ConcreteInput, ConcreteBasis)> {
    let Some(c) = cx.state.concretes.iter().find(|c| c.id == id) else {
        return stop(CheckState::IncompleteData, "Concreto não cadastrado.");
    };
    let c = &c.spec;
    Ok((
        c,
        ConcreteBasis {
            name: c.name.clone(),
            code: c.code.clone(),
            strengths: c.concrete.strengths(),
            age_days: c.concrete.age_days,
            steel_characteristic_pa: c.steel.fyk_pa,
            steel_design_pa: c.steel.design_pa(),
            durability: c.durability.clone(),
        },
    ))
}

pub(super) fn section<'m>(
    c: &'m ConcreteInput,
    outline: &[[f64; 2]],
    openings: &[Vec<[f64; 2]>],
    bars: &[Bar],
) -> Step<Section<'m>> {
    Section::new(
        SectionGeometry {
            outline_m: outline.to_vec(),
            openings_m: openings.to_vec(),
            bars: bars.to_vec(),
            deduct_bar_area: true,
        },
        &c.concrete,
        &c.steel,
    )
    .map_err(|e| refused(&e))
}
fn reinforced<'m>(c: &'m ConcreteInput, r: &ReinforcedSection) -> Step<Section<'m>> {
    section(c, &r.outline_m, &r.openings_m, &r.bars)
}

fn extent(s: &Section<'_>) -> [f64; 2] {
    let side = |k: usize| {
        let (a, b) = s
            .geometry()
            .outline_m
            .iter()
            .map(|v| v[k])
            .fold((f64::INFINITY, f64::NEG_INFINITY), |(a, b), v| {
                (a.min(v), b.max(v))
            });
        b - a
    };
    [side(0), side(1)]
}

/// A seção de concreto precisa ser a do modelo que gerou os esforços.
pub(super) fn matches_model(bar: &ModelBar, s: &Section<'_>) -> Step<()> {
    let Some(p) = bar.section else {
        return stop(
            CheckState::OutOfDomain,
            "A barra do modelo tem seção variável.",
        );
    };
    let gross = |y: bool| {
        s.service_inertias(y, true)
            .map(|i| i.gross_m4)
            .map_err(|e| refused(&e))
    };
    let pairs = [
        ("área", s.area_m2, p.area_m2),
        ("inércia em y", gross(true)?, p.iy_m4),
        ("inércia em z", gross(false)?, p.iz_m4),
    ];
    match pairs
        .iter()
        .find(|(_, a, b)| (a - b).abs() > SECTION_MATCH * b)
    {
        Some((what, a, b)) => stop(
            CheckState::IncompleteData,
            format!(
                "A {what} da seção verificada ({a:.5e}) difere da do modelo ({b:.5e}); use a mesma seção nos dois."
            ),
        ),
        None => Ok(()),
    }
}

fn cover(s: &Section<'_>, stirrup: f64, c: &ConcreteInput, element: &str) -> Verification {
    let limit = &c.durability.nominal_cover_m;
    Verification::at_least(
        "cobrimento",
        element,
        "",
        s.cover(stirrup),
        limit.value,
        "m",
        "menor distância da face ao estribo",
    )
    .by(limit)
    .noted(format!(
        "classe ambiental {}",
        c.durability.environment_class
    ))
}

pub(super) fn bending(
    name: &str,
    element: &str,
    combination: &str,
    c: &SectionCapacity,
) -> Verification {
    let m = c.demand.my.hypot(c.demand.mz);
    let (demand, limit, unit) = if c.resistance.my == 0.0 && c.resistance.mz == 0.0 {
        (c.demand.n, c.resistance.n.abs(), "N")
    } else {
        (m, c.resistance.my.hypot(c.resistance.mz), "N·m")
    };
    let mut v = Verification::at_most(
        name,
        element,
        combination,
        demand,
        limit,
        unit,
        "compatibilidade de deformações com N, My e Mz da mesma combinação",
    );
    v.utilisation = Some(c.utilisation);
    v.state = if c.utilisation <= 1.0 {
        CheckState::Satisfies
    } else {
        CheckState::DoesNotSatisfy
    };
    v
}

pub(super) fn strength_hypotheses(basis: &ConcreteBasis) -> Vec<String> {
    vec![
        format!(
            "Regras de {} {}, emendas: {}; conferidas por {}.",
            basis.code.norm, basis.code.edition, basis.code.amendments, basis.code.verified_by
        ),
        format!(
            "fck {:.2} MPa, fcm {:.2} MPa e fcd {:.2} MPa aos {} dias; a resistência usa só o valor de cálculo.",
            basis.strengths.characteristic_pa / 1e6,
            basis.strengths.mean_pa / 1e6,
            basis.strengths.design_pa / 1e6,
            basis.age_days
        ),
        "Seções planas, aderência perfeita e concreto sem tração no estado limite último.".into(),
    ]
}

pub(super) fn isolated(cx: &Context<'_>, c: &SectionInput) -> Step<Body> {
    let (input, basis) = basis(cx, c.concrete_id)?;
    let s = reinforced(input, &c.section)?;
    let mut v = vec![cover(&s, c.stirrup_diameter_m, input, "seção isolada")];
    let mut sections = Vec::new();
    for d in &c.demands {
        let capacity = s.capacity(d.forces).map_err(|e| refused(&e))?;
        v.push(
            bending("N-Mx-My", "seção isolada", &d.combination, &capacity)
                .noted(format!("esforços externos: {}", d.provenance.source)),
        );
        sections.push(SectionResult {
            place: "seção isolada".into(),
            combination: d.combination.clone(),
            x_m: None,
            capacity,
        });
    }
    let mut hypotheses = strength_hypotheses(&basis);
    hypotheses.push("Vale só para esta seção e para os esforços externos informados, em N e N·m. A superestrutura não foi modelada nem aprovada; instabilidade, cortante, torção, ancoragem e serviço não estão incluídos.".into());
    Ok(Body {
        verifications: v,
        hypotheses,
        rules: Vec::new(),
        detail: CheckDetail::Concrete(Box::new(ConcreteDetail {
            basis,
            sections,
            shear: vec![],
            alternatives: vec![],
            column: None,
        })),
    })
}

/// Esforços de cálculo: segunda ordem direta, ou combinação majorada pela
/// verificação de estabilidade da mesma regra.
pub(super) fn design_forces(
    cx: &Context<'_>,
    rule: Uuid,
) -> Step<(Rc<Combined>, Vec<Response>, String, bool)> {
    cx.requires(rule, &ULTIMATE, "de estado limite último")?;
    if cx.second_order.is_some() {
        let r = cx.responses(rule, true)?;
        let own = r.responses.clone();
        return Ok((
            r,
            own,
            "segunda ordem direta na análise; o efeito local usa só os momentos das extremidades"
                .into(),
            true,
        ));
    }
    let r = cx.responses(rule, false)?;
    let verdict = super::verdict(cx, rule)?;
    match verdict.as_deref() {
        None => Ok((
            Rc::clone(&r),
            r.responses.clone(),
            "primeira ordem, sem verificação de estabilidade global para esta regra".into(),
            false,
        )),
        Some(v) if v.factors.is_none() => stop(
            CheckState::OutOfDomain,
            "A verificação de estabilidade global desta regra não autoriza a análise de primeira ordem; use a segunda ordem direta.",
        ),
        Some(v) => {
            let own = cx.superpose(&amplify(&r.usage.combinations, v))?;
            Ok((r, own, "primeira ordem, com as ações horizontais majoradas pela verificação de estabilidade quando deslocável".into(), true))
        }
    }
}

struct Demand {
    combination: String,
    x: f64,
    forces: Forces,
}

/// Área das barras tracionadas na seção resistente.
fn tension(s: &Section<'_>, c: &SectionCapacity) -> f64 {
    s.geometry()
        .bars
        .iter()
        .filter(|b| c.strain.at(b.y_m, b.z_m) > 0.0)
        .map(Bar::area)
        .sum()
}

/// Armadura mínima, máxima e ductilidade da seção resistente.
fn detailing(
    c: &BeamInput,
    s: &Section<'_>,
    capacity: &SectionCapacity,
    element: &str,
    combination: &str,
    x: f64,
) -> Vec<Verification> {
    let mut v = vec![
        Verification::at_most(
            "armadura máxima",
            element,
            combination,
            s.steel_area() / s.area_m2,
            c.maximum_steel_ratio.value,
            "1",
            "armadura total sobre a seção bruta",
        )
        .by(&c.maximum_steel_ratio)
        .at(x),
        Verification::at_least(
            "armadura mínima",
            element,
            combination,
            tension(s, capacity) / s.area_m2,
            c.minimum_steel_ratio.value,
            "1",
            "barras tracionadas sobre a seção bruta",
        )
        .by(&c.minimum_steel_ratio)
        .at(x),
    ];
    if let Some(r) = capacity.neutral_axis_ratio {
        v.push(
            Verification::at_most(
                "ductilidade",
                element,
                combination,
                r,
                c.maximum_neutral_axis.value,
                "1",
                "x/d no estado limite último",
            )
            .by(&c.maximum_neutral_axis)
            .at(x),
        );
    }
    v
}

/// Largura de concreto numa cota, no trecho que contém `y`.
fn chord(outline: &[[f64; 2]], z: f64) -> Option<[f64; 2]> {
    let mut y: Vec<f64> = (0..outline.len())
        .filter_map(|i| {
            let (a, b) = (outline[i], outline[(i + 1) % outline.len()]);
            ((a[1] > z) != (b[1] > z)).then(|| a[0] + (z - a[1]) / (b[1] - a[1]) * (b[0] - a[0]))
        })
        .collect();
    y.sort_by(f64::total_cmp);
    y.as_chunks::<2>()
        .0
        .iter()
        .copied()
        .max_by(|a, b| (a[1] - a[0]).total_cmp(&(b[1] - b[0])))
}

/// Barras iguais em até duas camadas, dentro da largura da alma.
#[allow(clippy::too_many_arguments)]
fn place(
    outline: &[[f64; 2]],
    web: f64,
    top: bool,
    count: u32,
    diameter: f64,
    edge: f64,
    clear: f64,
) -> Option<(Vec<Bar>, u32)> {
    let (low, high) = outline
        .iter()
        .map(|v| v[1])
        .fold((f64::INFINITY, f64::NEG_INFINITY), |(a, b), v| {
            (a.min(v), b.max(v))
        });
    let mut bars = Vec::new();
    let mut left = count;
    for layer in 0..2_u32 {
        let offset = edge + diameter / 2.0 + f64::from(layer) * (diameter + clear);
        let z = if top { high - offset } else { low + offset };
        let [a, b] = chord(outline, z)?;
        let (middle, half) = (
            (a + b) / 2.0,
            ((b - a).min(web)) / 2.0 - edge - diameter / 2.0,
        );
        if half < 0.0 {
            return None;
        }
        let fits = (2.0 * half / (diameter + clear)).floor() as u32 + 1;
        // Uma camada nunca fica com uma barra só.
        let own = if left <= fits {
            left
        } else if left - fits == 1 {
            fits - 1
        } else {
            fits
        };
        if own < 2 {
            return None;
        }
        for i in 0..own {
            bars.push(Bar {
                y_m: middle - half + 2.0 * half * f64::from(i) / f64::from(own - 1),
                z_m: z,
                diameter_m: diameter,
            });
        }
        left -= own;
        if left == 0 {
            return Some((bars, layer + 1));
        }
    }
    None
}

fn alternatives(
    c: &BeamInput,
    input: &ConcreteInput,
    t: &BeamStretch,
    demands: &[(f64, &Demand)],
) -> Step<Vec<BarAlternative>> {
    let Some(choice) = &c.choice else {
        return Ok(Vec::new());
    };
    let mut out = Vec::new();
    for (top, face) in [(false, "inferior"), (true, "superior")] {
        // As piores solicitações do sinal; a escolhida é conferida em todas.
        let mut own: Vec<&(f64, &Demand)> = demands
            .iter()
            .filter(|(_, d)| {
                if top {
                    d.forces.my > 0.0
                } else {
                    d.forces.my < 0.0
                }
            })
            .collect();
        own.sort_by(|a, b| b.0.total_cmp(&a.0));
        if own.is_empty() {
            continue;
        }
        let middle = section(input, &c.outline_m, &[], &t.bars)?.centroid_m[1];
        let kept: Vec<Bar> = t
            .bars
            .iter()
            .filter(|b| (b.z_m > middle) != top)
            .copied()
            .collect();
        let edge = input.durability.nominal_cover_m.value + t.stirrups.diameter_m;
        let first = out.len();
        for &diameter in &choice.diameters_m {
            for count in 2..=choice.maximum_count {
                let clear = choice.clear_spacing_m.value.max(diameter);
                let Some((mut bars, layers)) = place(
                    &c.outline_m,
                    c.web_width_m,
                    top,
                    count,
                    diameter,
                    edge,
                    clear,
                ) else {
                    break;
                };
                let area = bars.iter().map(Bar::area).sum();
                bars.extend(&kept);
                let Ok(s) = section(input, &c.outline_m, &[], &bars) else {
                    break;
                };
                let judge = |d: &Demand| -> Step<(SectionCapacity, bool)> {
                    let r = s.capacity(d.forces).map_err(|e| refused(&e))?;
                    let ok = r.utilisation <= 1.0
                        && detailing(c, &s, &r, "", "", d.x)
                            .iter()
                            .all(|v| v.state == CheckState::Satisfies);
                    Ok((r, ok))
                };
                let (r, mut ok) = judge(own[0].1)?;
                let mut utilisation = r.utilisation;
                if ok {
                    for (_, d) in &own[1..] {
                        let (r, fine) = judge(d)?;
                        utilisation = utilisation.max(r.utilisation);
                        ok &= fine;
                    }
                }
                out.push(BarAlternative {
                    stretch: t.name.clone(),
                    face: face.into(),
                    count,
                    diameter_m: diameter,
                    layers,
                    area_m2: area,
                    effective_depth_m: r.effective_depth_m,
                    utilisation,
                    satisfies: ok,
                    lightest: false,
                });
                // Com mais barras iguais a área só cresce.
                if ok {
                    break;
                }
            }
        }
        if let Some(best) = out[first..]
            .iter_mut()
            .filter(|a| a.satisfies)
            .min_by(|a, b| a.area_m2.total_cmp(&b.area_m2))
        {
            best.lightest = true;
        }
    }
    Ok(out)
}

/// Momento em y e cortante em z depois da redistribuição nos nós indicados.
fn redistribute(
    c: &BeamInput,
    bar: &ModelBar,
    r: &Response,
    member: &str,
    x: f64,
    f: &mut [f64; 6],
) {
    let ends = [0.0, bar.length].map(|x| r.at(member, x).map_or(0.0, |f| f[4]));
    let change = [0, 1].map(|i| {
        c.redistribution
            .iter()
            .find(|k| k.node_id.to_string() == bar.nodes[i])
            .map_or(0.0, |k| (k.factor - 1.0) * ends[i])
    });
    f[4] += change[0] + (change[1] - change[0]) * x / bar.length;
    f[2] += (change[1] - change[0]) / bar.length;
}

#[allow(clippy::too_many_lines)]
pub(super) fn beam(cx: &Context<'_>, c: &BeamInput) -> Step<Body> {
    let (input, basis) = basis(cx, c.concrete_id)?;
    if !c.redistribution.is_empty() && cx.second_order.is_some() {
        return stop(
            CheckState::OutOfDomain,
            "A redistribuição de momentos só é aceita com a análise de primeira ordem.",
        );
    }
    let (combined, responses, global, _) = design_forces(cx, c.rule_id)?;
    let members: BTreeMap<String, &ModelBar> = c
        .stretches
        .iter()
        .map(|t| Ok((t.member_id.to_string(), cx.bar(t.member_id)?)))
        .collect::<Step<_>>()?;
    for r in &c.redistribution {
        let node = r.node_id.to_string();
        let outside = cx
            .bars
            .iter()
            .any(|(id, b)| b.nodes.contains(&node) && !members.contains_key(id));
        if outside || !members.values().any(|b| b.nodes.contains(&node)) {
            return stop(
                CheckState::OutOfDomain,
                format!(
                    "O nó {node} liga barras fora desta verificação; o momento redistribuído ficaria sem equilíbrio."
                ),
            );
        }
    }
    let mut v = Vec::new();
    let (mut sections, mut shear, mut alternative) = (Vec::new(), Vec::new(), Vec::new());
    for t in &c.stretches {
        cx.alive()?;
        let id = t.member_id.to_string();
        let bar = members[&id];
        if t.end_m > bar.length * (1.0 + 1.0e-9) {
            return stop(
                CheckState::IncompleteData,
                format!(
                    "O trecho '{}' passa do fim da barra, de {:.3} m.",
                    t.name, bar.length
                ),
            );
        }
        let s = section(input, &c.outline_m, &[], &t.bars)?;
        matches_model(bar, &s)?;
        let [width, depth] = extent(&s);
        if bar.length / depth < c.minimum_span_depth.value {
            v.push(
                Verification::blocked(
                    "modelo de viga",
                    &t.name,
                    "",
                    CheckState::OutOfDomain,
                    format!(
                        "vão sobre altura de {:.2}, abaixo de {}",
                        bar.length / depth,
                        c.minimum_span_depth.value
                    ),
                )
                .by(&c.minimum_span_depth),
            );
            continue;
        }
        match &c.effective_flange_m {
            Some(f) => v.push(
                Verification::at_most(
                    "largura colaborante",
                    &t.name,
                    "",
                    width,
                    f.value,
                    "m",
                    "largura da mesa considerada",
                )
                .by(f),
            ),
            None if width > c.web_width_m * (1.0 + 1.0e-9) => v.push(Verification::blocked(
                "largura colaborante",
                &t.name,
                "",
                CheckState::IncompleteData,
                "A seção tem mesa; declare a largura colaborante máxima.",
            )),
            None => {}
        }
        v.push(cover(&s, t.stirrups.diameter_m, input, &t.name));
        let smallest = t
            .bars
            .iter()
            .map(|b| b.diameter_m)
            .fold(f64::INFINITY, f64::min);
        let corner = s.cover(0.0) + smallest / 2.0;
        let web = |d: f64| Web {
            width_m: c.web_width_m,
            height_m: depth,
            effective_depth_m: d,
            corner_distance_m: corner,
            concrete_pa: basis.strengths.design_pa,
            steel_pa: basis.steel_design_pa,
        };
        let mut demands = Vec::new();
        let mut positions: Vec<f64> = responses
            .first()
            .and_then(|r| r.members.get(&id))
            .into_iter()
            .flatten()
            .map(|p| p.0)
            .filter(|x| *x > t.start_m && *x < t.end_m)
            .collect();
        positions.insert(0, t.start_m);
        positions.push(t.end_m.min(bar.length));
        let regions: Vec<(f64, f64, Option<String>)> = c
            .openings
            .iter()
            .filter(|o| o.member_id == id)
            .map(|o| {
                let reach = o.width_m / 2.0 + depth;
                let reason = match &c.opening_limits {
                    None => Some(format!(
                        "abertura em x = {:.3} m sem limites declarados",
                        o.centre_m
                    )),
                    Some(l) => opening_error(o, l, depth, bar.length),
                };
                (o.centre_m - reach, o.centre_m + reach, reason)
            })
            .collect();
        for (a, b, reason) in regions
            .iter()
            .filter_map(|(a, b, r)| r.as_ref().map(|r| (a, b, r)))
        {
            if *b > t.start_m && *a < t.end_m {
                v.push(Verification::blocked("região de abertura", &t.name, "", CheckState::OutOfDomain, format!("{reason}. De x = {:.3} a {:.3} m o modelo de viga não vale; use bielas e tirantes ou outro método específico.", a.max(0.0), b)));
            }
        }
        let blocked = |x: f64| {
            regions
                .iter()
                .any(|(a, b, r)| r.is_some() && x > *a && x < *b)
        };
        for (combination, r) in combined.usage.combinations.iter().zip(&responses) {
            let at = |x: f64| {
                let mut f = r.at(&id, x).unwrap_or_default();
                redistribute(c, bar, r, &id, x, &mut f);
                f
            };
            let all: Vec<f64> = r
                .members
                .get(&id)
                .into_iter()
                .flatten()
                .map(|p| at(p.0)[4])
                .collect();
            let (low, high) = all
                .iter()
                .fold((0.0_f64, 0.0_f64), |(a, b), m| (a.min(*m), b.max(*m)));
            for &x in &positions {
                if blocked(x) {
                    continue;
                }
                let f = at(x);
                // Altura útil do lado tracionado pelo momento desta seção.
                let side = if f[4] >= 0.0 { 1.0 } else { -1.0 };
                let steel: Vec<&Bar> = s
                    .geometry()
                    .bars
                    .iter()
                    .filter(|b| b.z_m * side > 0.0)
                    .collect();
                let area: f64 = steel.iter().map(|b| b.area()).sum();
                let face = s
                    .geometry()
                    .outline_m
                    .iter()
                    .map(|p| -side * p[1])
                    .fold(f64::NEG_INFINITY, f64::max);
                let d = if area > 0.0 {
                    steel.iter().map(|b| b.area() * b.z_m * side).sum::<f64>() / area + face
                } else {
                    0.0
                };
                if d <= 0.0 {
                    v.push(
                        Verification::blocked(
                            "flexão",
                            &t.name,
                            &combination.id,
                            CheckState::DoesNotSatisfy,
                            "Não há barra no lado tracionado.",
                        )
                        .at(x),
                    );
                    continue;
                }
                let web = web(d);
                let truss = resolve(&web, &c.shear, c.torsion.as_ref(), f[2], f[3]);
                let (_, checks) = verify(
                    &web,
                    &c.shear,
                    c.torsion.as_ref(),
                    &t.stirrups,
                    f[2],
                    f[3],
                    &t.name,
                    &combination.id,
                    x,
                );
                v.extend(checks);
                shear.push(ShearResult {
                    stretch: t.name.clone(),
                    combination: combination.id.clone(),
                    x_m: x,
                    shear_n: f[2],
                    torsion_nm: f[3],
                    result: truss,
                });
                // Deslocamento do diagrama e tração longitudinal da torção.
                let limit = if side > 0.0 { high } else { -low };
                let shifted =
                    (f[4].abs() + f[2].abs() * truss.moment_shift_m).min(limit.max(f[4].abs()));
                demands.push(Demand {
                    combination: combination.id.clone(),
                    x,
                    forces: Forces {
                        n: f[0] + truss.torsion_tension_n,
                        my: side * shifted,
                        mz: f[5],
                    },
                });
            }
        }
        let mut judged = Vec::new();
        let mut worst: Option<(f64, SectionResult)> = None;
        for d in &demands {
            cx.alive()?;
            let capacity = s.capacity(d.forces).map_err(|e| refused(&e))?;
            v.push(
                bending(
                    "flexão com força normal",
                    &t.name,
                    &d.combination,
                    &capacity,
                )
                .at(d.x),
            );
            if d.forces.my != 0.0 {
                v.extend(detailing(c, &s, &capacity, &t.name, &d.combination, d.x));
            }
            if let Some(l) = &c.redistribution_limits {
                for r in &c.redistribution {
                    let node = r.node_id.to_string();
                    let here = (bar.nodes[0] == node && d.x == 0.0)
                        || (bar.nodes[1] == node && d.x >= bar.length * (1.0 - 1.0e-12));
                    if here {
                        let ratio = capacity.neutral_axis_ratio.unwrap_or(1.0);
                        let least = l.ductility[0].value + l.ductility[1].value * ratio;
                        let (least, source) = if least > l.minimum_factor.value {
                            (least, &l.ductility[0])
                        } else {
                            (l.minimum_factor.value, &l.minimum_factor)
                        };
                        v.push(
                            Verification::at_least(
                                "redistribuição de momentos",
                                &t.name,
                                &d.combination,
                                r.factor,
                                least,
                                "1",
                                "fator mínimo pela posição da linha neutra",
                            )
                            .by(source)
                            .at(d.x),
                        );
                    }
                }
            }
            if worst.as_ref().is_none_or(|w| capacity.utilisation > w.0) {
                worst = Some((
                    capacity.utilisation,
                    SectionResult {
                        place: t.name.clone(),
                        combination: d.combination.clone(),
                        x_m: Some(d.x),
                        capacity: capacity.clone(),
                    },
                ));
            }
            judged.push((capacity.utilisation, d));
        }
        sections.extend(worst.map(|w| w.1));
        alternative.extend(alternatives(c, input, t, &judged)?);
    }
    // Só o maior cortante e a maior torção de cada trecho ficam no relatório.
    let mut kept: Vec<ShearResult> = Vec::new();
    for t in &c.stretches {
        let own = || shear.iter().filter(|s| s.stretch == t.name);
        for best in [
            own().max_by(|a, b| a.shear_n.abs().total_cmp(&b.shear_n.abs())),
            own().max_by(|a, b| a.torsion_nm.abs().total_cmp(&b.torsion_nm.abs())),
        ]
        .into_iter()
        .flatten()
        {
            if !kept.contains(best) {
                kept.push(best.clone());
            }
        }
    }
    let mut hypotheses = strength_hypotheses(&basis);
    hypotheses.extend([
        format!("Efeito global: {global}."),
        "O momento de cada seção é deslocado pela treliça do cortante, sem passar do máximo do mesmo sinal na barra e na mesma combinação.".into(),
        "Ancoragem, emendas, decalagem das barras e detalhamento executivo não estão incluídos.".into(),
    ]);
    if !c.redistribution.is_empty() {
        hypotheses.push("Redistribuição: o diagrama de cada vão foi corrigido em equilíbrio com o fator declarado no apoio.".into());
    }
    Ok(Body {
        verifications: v,
        hypotheses,
        rules: vec![combined.usage.clone()],
        detail: CheckDetail::Concrete(Box::new(ConcreteDetail {
            basis,
            sections,
            shear: kept,
            alternatives: alternative,
            column: None,
        })),
    })
}

/// Diferença entre a sequência construtiva e a carga aplicada de uma vez.
fn locked(
    cx: &Context<'_>,
    plan: Uuid,
    member: &str,
    base: &crate::LinearAnalysisOptions,
) -> Step<[[f64; 6]; 2]> {
    let mut base = base.clone();
    (base.second_order, base.modal) = (None, None);
    let run = super::super::staged::run(
        cx.project,
        &super::super::StageOptions {
            base,
            plan_id: plan,
        },
        cx.solve,
        cx.cancel,
    )?;
    let Some(super::super::DesignOutcome::Stages(r)) = run.outcome else {
        return stop(
            CheckState::NotConverged,
            format!(
                "Etapas construtivas: {}",
                run.issues
                    .iter()
                    .map(|i| i.message.as_str())
                    .collect::<Vec<_>>()
                    .join(" ")
            ),
        );
    };
    let (Some(last), Some(instant)) = (r.states.last(), &r.instant) else {
        return stop(
            CheckState::NotCalculated,
            "A sequência não tem comparação com a carga aplicada de uma vez.",
        );
    };
    let mut diff = Response::new(&last.members, &[], &[]);
    diff.add(-1.0, &Response::of(&instant.result));
    let Some(s) = diff.members.get(member) else {
        return stop(
            CheckState::IncompleteData,
            "O pilar não está ativo no fim da sequência.",
        );
    };
    Ok([
        s.first().map_or([0.0; 6], |p| p.1),
        s.last().map_or([0.0; 6], |p| p.1),
    ])
}

#[allow(clippy::too_many_lines)]
pub(super) fn column(
    cx: &Context<'_>,
    c: &ColumnInput,
    base: &crate::LinearAnalysisOptions,
) -> Step<Body> {
    let (input, basis) = basis(cx, c.concrete_id)?;
    let bar = cx.bar(c.member_id)?;
    let id = c.member_id.to_string();
    let cantilever = c.restraint != ColumnRestraint::BetweenNodes;
    let longest = c.length_y.length_m.max(c.length_z.length_m);
    let shortest = c.length_y.length_m.min(c.length_z.length_m);
    let (combined, responses, global, covered) = if cantilever {
        cx.requires(c.rule_id, &ULTIMATE, "de estado limite último")?;
        if cx.second_order.is_some() {
            return stop(
                CheckState::OutOfDomain,
                "O método local do balanço cobre todo o efeito de segunda ordem; com `base.second_order` ele contaria duas vezes. Use a primeira ordem, ou trate o pilar como preso entre os nós.",
            );
        }
        if shortest < 2.0 * bar.length * (1.0 - 1.0e-6) {
            return stop(
                CheckState::IncompleteData,
                format!(
                    "O comprimento equivalente de um balanço é de pelo menos o dobro da barra, de {:.3} m.",
                    bar.length
                ),
            );
        }
        let r = cx.responses(c.rule_id, false)?;
        (
            Rc::clone(&r),
            r.responses.clone(),
            "balanço isolado em primeira ordem; o método local traz todo o efeito".to_owned(),
            true,
        )
    } else {
        if longest > bar.length * (1.0 + 1.0e-6) {
            return stop(
                CheckState::OutOfDomain,
                format!(
                    "Comprimento equivalente de {longest:.3} m maior que a barra, de {:.3} m: a análise já traz o efeito global e ele seria contado duas vezes.",
                    bar.length
                ),
            );
        }
        design_forces(cx, c.rule_id)?
    };
    let mut parts = Vec::new();
    for t in &c.stretches {
        let mut s = reinforced(input, &t.section)?;
        s.creep = 1.0 + c.creep.as_ref().map_or(0.0, |k| k.coefficient.value);
        parts.push((t.end_fraction, s));
    }
    if c.stretches.len() == 1 && bar.section.is_some() {
        matches_model(bar, &parts[0].1)?;
    }
    let mut v = Vec::new();
    if !covered {
        v.push(Verification::blocked("efeitos globais", &id, "", CheckState::IncompleteData, "Os esforços são de primeira ordem e nenhuma verificação de estabilidade global usa esta regra. Cadastre a verificação ou use a segunda ordem direta."));
    }
    let lengths = [c.length_y.length_m, c.length_z.length_m];
    let mut slenderness = [0.0_f64; 2];
    let mut depths = [f64::INFINITY; 2];
    for (k, (_, s)) in parts.iter().enumerate() {
        let name = format!("{id}, trecho {}", k + 1);
        let e = extent(s);
        for (a, about_y) in [true, false].into_iter().enumerate() {
            let i = s
                .service_inertias(about_y, true)
                .map_err(|e| refused(&e))?
                .gross_m4;
            slenderness[a] = slenderness[a].max(lengths[a] / (i / s.area_m2).sqrt());
            depths[a] = depths[a].min(e[1 - a]);
        }
        let ratio = s.steel_area() / s.area_m2;
        let l = &c.limits;
        v.push(
            Verification::at_least(
                "armadura mínima",
                &name,
                "",
                ratio,
                l.minimum_steel_ratio.value,
                "1",
                "armadura total sobre a seção bruta",
            )
            .by(&l.minimum_steel_ratio),
        );
        v.push(
            Verification::at_most(
                "armadura máxima",
                &name,
                "",
                ratio,
                l.maximum_steel_ratio.value,
                "1",
                "armadura total sobre a seção bruta",
            )
            .by(&l.maximum_steel_ratio),
        );
        v.push(cover(s, c.stirrup_diameter_m, input, &name));
    }
    let largest = slenderness[0].max(slenderness[1]);
    v.push(
        Verification::at_most(
            "esbeltez máxima",
            &id,
            "",
            largest,
            c.limits.maximum_slenderness.value,
            "1",
            "comprimento equivalente sobre o raio de giração",
        )
        .by(&c.limits.maximum_slenderness),
    );
    let beyond = largest > c.limits.maximum_slenderness.value;
    let slender = slenderness.map(|s| s > c.limits.neglect_slenderness.value);
    let simplified = c
        .curvature_method
        .as_ref()
        .filter(|m| parts.len() == 1 && largest <= m.maximum_slenderness.value);
    if !beyond && slender.contains(&true) && simplified.is_none() && !c.refined {
        let m = c.curvature_method.as_ref();
        let mut block = Verification::blocked(
            "segunda ordem local",
            &id,
            "",
            CheckState::OutOfDomain,
            format!(
                "Esbeltez de {largest:.1} ou seção variável fora do método simplificado; use a análise refinada."
            ),
        );
        if let Some(m) = m {
            block = block.by(&m.maximum_slenderness);
        }
        v.push(block);
    }
    let montage = match &c.locked_in {
        None => None,
        Some(l) => {
            Some(locked(cx, l.stage_plan_id, &id, base)?.map(|f| f.map(|x| x * l.factor.value)))
        }
    };
    let at = |fraction: f64| -> &Section<'_> {
        parts
            .iter()
            .find(|p| fraction <= p.0 + 1.0e-12)
            .map_or(&parts[parts.len() - 1].1, |p| &p.1)
    };
    let mut states = Vec::new();
    let mut worst: Option<(f64, SectionResult)> = None;
    let mut uniform = false;
    for (combination, r) in combined.usage.combinations.iter().zip(&responses) {
        cx.alive()?;
        if beyond {
            break;
        }
        let mut ends = [
            r.at(&id, 0.0).unwrap_or_default(),
            r.at(&id, bar.length).unwrap_or_default(),
        ];
        let inside = r.members.get(&id).cloned().unwrap_or_default();
        if let Some(m) = &montage {
            for (e, m) in ends.iter_mut().zip(m) {
                e.iter_mut().zip(m).for_each(|(a, b)| *a += b);
            }
        }
        // Força normal de maior compressão no pilar, da mesma combinação.
        let n = ends[0][0].min(ends[1][0]);
        let (mut a, mut b) = ([ends[0][4], ends[0][5]], [ends[1][4], ends[1][5]]);
        for k in 0..2 {
            let shift = montage
                .as_ref()
                .map_or([0.0; 2], |m| [m[0][4 + k], m[1][4 + k]]);
            let peak = inside
                .iter()
                .map(|(x, f)| f[4 + k] + shift[0] + (shift[1] - shift[0]) * x / bar.length)
                .fold(0.0_f64, |p, m| if m.abs() > p.abs() { m } else { p });
            if peak.abs() > a[k].abs().max(b[k].abs()) * (1.0 + 1.0e-6) + 1.0e-9 {
                // Carga entre as extremidades: o maior momento em todo o pilar.
                (a[k], b[k]) = (peak, peak);
                uniform = true;
            }
        }
        let compression = (-n).max(0.0);
        let mut judge = |place: &str,
                         name: &str,
                         s: &Section<'_>,
                         f: Forces,
                         x: Option<f64>,
                         v: &mut Vec<Verification>|
         -> Step<()> {
            let capacity = s.capacity(f).map_err(|e| refused(&e))?;
            let mut check = bending(name, &id, &combination.id, &capacity).noted(place);
            check.x_m = x;
            v.push(check);
            if worst.as_ref().is_none_or(|w| capacity.utilisation > w.0) {
                worst = Some((
                    capacity.utilisation,
                    SectionResult {
                        place: format!("{name}, {place}"),
                        combination: combination.id.clone(),
                        x_m: x,
                        capacity,
                    },
                ));
            }
            Ok(())
        };
        let least = [0, 1].map(|k| {
            compression
                * (c.limits.minimum_eccentricity[0].value
                    + c.limits.minimum_eccentricity[1].value * depths[k])
        });
        judge(
            "início",
            "seção de extremidade",
            at(0.0),
            Forces {
                n,
                my: a[0],
                mz: a[1],
            },
            Some(0.0),
            &mut v,
        )?;
        judge(
            "fim",
            "seção de extremidade",
            at(1.0),
            Forces {
                n,
                my: b[0],
                mz: b[1],
            },
            Some(bar.length),
            &mut v,
        )?;
        // No balanço a seção crítica é a base e a outra ponta está no meio da
        // coluna equivalente.
        let (fixed, free) = if c.restraint == ColumnRestraint::FixedAtEnd {
            (b, a)
        } else {
            (a, b)
        };
        let position = |t: f64| match c.restraint {
            ColumnRestraint::BetweenNodes => t,
            ColumnRestraint::FixedAtStart => mirrored(t),
            ColumnRestraint::FixedAtEnd => 1.0 - mirrored(t),
        };
        let critical = position(0.5);
        let mut second = [0.0; 2];
        let mut state = ColumnState {
            combination: combination.id.clone(),
            axial_n: compression,
            start_nm: a,
            end_nm: b,
            locked_in: montage.map(|m| {
                m.map(|f| Forces {
                    n: f[0],
                    my: f[4],
                    mz: f[5],
                })
            }),
            simplified: None,
            refined: None,
        };
        if let Some(m) = simplified {
            let concrete = at(critical).area_m2 * basis.strengths.design_pa;
            let mut total = [0.0; 2];
            for k in 0..2 {
                let (big, small) = if cantilever {
                    // Momento na base e no meio do balanço.
                    (fixed[k], (fixed[k] + free[k]) / 2.0)
                } else if a[k].abs() >= b[k].abs() {
                    (a[k], b[k])
                } else {
                    (b[k], a[k])
                };
                if slender[k] {
                    second[k] = m.second_order(compression, lengths[k], depths[k], concrete);
                }
                let sign = if big < 0.0 { -1.0 } else { 1.0 };
                total[k] = m.equivalent(big, small) + sign * second[k];
            }
            let f = Forces {
                n,
                my: total[0],
                mz: total[1],
            };
            judge(
                "curvatura declarada, seção intermediária",
                "método simplificado",
                at(critical),
                f,
                None,
                &mut v,
            )?;
            state.simplified = Some(f);
        }
        let needed = simplified.is_some() || !slender.contains(&true);
        for k in 0..2 {
            if compression > 0.0 && needed {
                let mut m = [0.0; 2];
                m[k] = least[k] + second[k];
                judge(
                    if k == 0 {
                        "excentricidade mínima em y"
                    } else {
                        "excentricidade mínima em z"
                    },
                    "momento mínimo",
                    at(critical),
                    Forces {
                        n,
                        my: m[0],
                        mz: m[1],
                    },
                    None,
                    &mut v,
                )?;
            }
        }
        if c.refined {
            let mut run = |first: &dyn Fn(f64) -> [f64; 2],
                           place: &str,
                           v: &mut Vec<Verification>|
             -> Step<Option<RefinedState>> {
                match refined(&|t| at(position(t)), n, first, lengths) {
                    Ok(s) => {
                        judge(
                            place,
                            "análise refinada",
                            at(position(s.fraction)),
                            s.forces,
                            Some(position(s.fraction) * bar.length),
                            v,
                        )?;
                        Ok(Some(s))
                    }
                    Err(e) => {
                        v.push(Verification::blocked(
                            "análise refinada",
                            &id,
                            &combination.id,
                            CheckState::DoesNotSatisfy,
                            format!("{place}: {}", e.message),
                        ));
                        Ok(None)
                    }
                }
            };
            let own = between(a, b);
            state.refined = run(&|t| own(position(t)), "momentos da análise", &mut v)?;
            if compression > 0.0 {
                run(&|_| [least[0], 0.0], "excentricidade mínima em y", &mut v)?;
                run(&|_| [0.0, least[1]], "excentricidade mínima em z", &mut v)?;
            }
        }
        states.push(state);
    }
    let mut hypotheses = strength_hypotheses(&basis);
    hypotheses.extend([
        format!("Efeito global: {global}. O mesmo efeito não é somado duas vezes."),
        format!(
            "Comprimento equivalente em y: {} m, {}.",
            lengths[0], c.length_y.hypothesis
        ),
        format!(
            "Comprimento equivalente em z: {} m, {}.",
            lengths[1], c.length_z.hypothesis
        ),
    ]);
    if uniform {
        hypotheses.push(
            "Há carga entre as extremidades: o maior momento foi aplicado em todo o comprimento."
                .into(),
        );
    }
    if c.creep.is_none() {
        hypotheses.push("Fluência não considerada no efeito local.".into());
    }
    if montage.is_some() {
        hypotheses.push("Esforços de montagem: diferença entre a sequência e a carga de uma vez, com o fator declarado, somada a todas as combinações.".into());
    }
    Ok(Body {
        verifications: v,
        hypotheses,
        rules: vec![combined.usage.clone()],
        detail: CheckDetail::Concrete(Box::new(ConcreteDetail {
            basis,
            sections: worst.into_iter().map(|w| w.1).collect(),
            shear: vec![],
            alternatives: vec![],
            column: Some(ColumnReport {
                length_m: lengths,
                hypothesis: [c.length_y.hypothesis.clone(), c.length_z.hypothesis.clone()],
                slenderness,
                global_effects: global,
                states,
            }),
        })),
    })
}
