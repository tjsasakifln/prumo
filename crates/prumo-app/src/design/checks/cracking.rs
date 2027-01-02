//! PRU-048: fissuração e tensões em serviço. Seção fissurada elástica
//! (concreto sem tração), abertura pelas duas formas declaradas, longo prazo
//! com módulo efetivo e retração declarados. Nada aqui depende do
//! dimensionamento no ELU: as barras adotadas são as declaradas.
use super::concrete::{ConcreteBasis, basis, matches_model, strength_hypotheses};
use super::context::{Context, Step, dot, refused, stop};
use super::slab::strip_means;
use super::{Body, CheckDetail};
use prumo_domain::checks::{CrackingInput, CrackingTarget};
use prumo_mechanics::combinations::CombinationKind;
use prumo_mechanics::concrete::{Section, SectionGeometry};
use prumo_mechanics::cracking::{Layered, Moduli, ServiceBar, Width, WidthModel, solve, width};
use prumo_mechanics::verification::{CheckState, Verification};
use serde::{Deserialize, Serialize};

/// Fração do momento principal admitida no outro plano.
const OBLIQUE: f64 = 0.05;

const SERVICE: [CombinationKind; 3] = [
    CombinationKind::ServiceQuasiPermanent,
    CombinationKind::ServiceFrequent,
    CombinationKind::ServiceRare,
];

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ServicePoint {
    /// Barra e posição (m), ou faixa e face.
    pub place: String,
    pub combination: String,
    /// Compressão positiva (N) e momento que encurta o lado comprimido
    /// adotado (N·m).
    pub axial_n: f64,
    pub moment_nm: f64,
    pub concrete_pa: f64,
    /// Maior tração nas barras (Pa).
    pub steel_pa: f64,
    pub neutral_axis_m: Option<f64>,
    pub width: Option<Width>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct CrackingDetail {
    pub basis: ConcreteBasis,
    pub element: String,
    /// Regra de serviço: abertura e tensões de curta duração.
    pub short_term: Vec<ServicePoint>,
    /// Regra quase permanente com o módulo do concreto, para separar a
    /// parcela de longo prazo.
    pub sustained_initial: Vec<ServicePoint>,
    /// A mesma regra com Ec/(1 + φ) e a retração livre.
    pub long_term: Vec<ServicePoint>,
    /// Acréscimo de longo prazo da maior tensão (Pa): concreto e aço.
    pub long_term_increment_pa: [f64; 2],
}

/// Uma seção de cálculo: camadas, barras e o contorno para a abertura; o
/// momento positivo encurta o topo, o negativo a base.
struct Cut {
    layered: Layered,
    outline: Vec<[f64; 2]>,
    /// (posição no plano, barra da solução).
    bars: Vec<([f64; 2], ServiceBar)>,
    reference: f64,
}

/// Demanda num ponto: compressão positiva e momento na orientação do corte.
struct Demand {
    place: String,
    cut: usize,
    values: Vec<(f64, f64)>,
}

fn maximum(points: &[ServicePoint], f: impl Fn(&ServicePoint) -> f64) -> Option<&ServicePoint> {
    points.iter().max_by(|a, b| f(a).total_cmp(&f(b)))
}

pub(super) fn run(cx: &Context<'_>, c: &CrackingInput) -> Step<Body> {
    let (input, basis) = basis(cx, c.concrete_id)?;
    cx.requires(c.rule_id, &SERVICE, "de serviço")?;
    cx.requires(
        c.sustained_rule_id,
        &[CombinationKind::ServiceQuasiPermanent],
        "quase permanente",
    )?;
    let short = cx.responses(c.rule_id, false)?;
    let sustained = cx.responses(c.sustained_rule_id, false)?;
    let ec = input.concrete.service_modulus_pa.value;
    let es = input.steel.modulus_pa.value;
    let fct = input.concrete.tensile_strength_pa.value;
    let model = WidthModel {
        c1: c.width.c1.value,
        c2: c.width.c2.value,
        c3: c.width.c3.value,
        c4: c.width.c4.value,
        bond: c.width.bond.value,
        region_diameters: c.width.region_diameters.value,
    };
    let mut cuts = Vec::new();
    // Demandas por ponto: (regra de serviço, regra quase permanente).
    let mut demands: Vec<(Demand, Demand)> = Vec::new();
    let mut hypotheses = strength_hypotheses(&basis);
    let element = match &c.target {
        CrackingTarget::Members {
            member_ids,
            section,
        } => {
            let bars = member_ids
                .iter()
                .map(|id| cx.bar(*id))
                .collect::<Step<Vec<_>>>()?;
            let geometry = SectionGeometry {
                outline_m: section.outline_m.clone(),
                openings_m: section.openings_m.clone(),
                bars: section.bars.clone(),
                deduct_bar_area: false,
            };
            let model_section =
                Section::new(geometry, &input.concrete, &input.steel).map_err(|e| refused(&e))?;
            for b in &bars {
                matches_model(b, &model_section)?;
            }
            // Flexão no plano mais vertical, como na flecha: My quando o
            // eixo local z é o mais vertical.
            let about_y = bars[0].axes[2][2].abs() >= bars[0].axes[1][2].abs();
            // Altura do corte: z local (My > 0 traciona +z: encurta −z, o
            // momento do corte é −My) ou y local (Mz > 0 traciona −y: o
            // momento do corte é Mz). Duas orientações, uma por sinal.
            // Coordenadas a partir do centróide: o eixo da barra do modelo.
            let centre = model_section.centroid_m;
            let map = |p: [f64; 2], flip: bool| {
                let p = [p[0] - centre[0], p[1] - centre[1]];
                let (w, h) = if about_y { (p[0], p[1]) } else { (-p[1], p[0]) };
                if flip { [-w, -h] } else { [w, h] }
            };
            {
                let flip = false;
                let outline: Vec<[f64; 2]> =
                    section.outline_m.iter().map(|p| map(*p, flip)).collect();
                let openings: Vec<Vec<[f64; 2]>> = section
                    .openings_m
                    .iter()
                    .map(|o| o.iter().map(|p| map(*p, flip)).collect())
                    .collect();
                let layered = Layered::new(&outline, &openings).map_err(|e| refused(&e))?;
                cuts.push(Cut {
                    layered,
                    outline,
                    bars: section
                        .bars
                        .iter()
                        .map(|b| {
                            let p = map([b.y_m, b.z_m], flip);
                            (
                                p,
                                ServiceBar {
                                    z_m: p[1],
                                    area_m2: b.area(),
                                    diameter_m: b.diameter_m,
                                },
                            )
                        })
                        .collect(),
                    reference: 0.0,
                });
            }
            if bars.iter().any(|b| {
                dot(b.axes[1], bars[0].axes[1]) < 0.999 || dot(b.axes[2], bars[0].axes[2]) < 0.999
            }) {
                return stop(
                    CheckState::IncompleteData,
                    "As barras verificadas precisam ter os mesmos eixos locais.",
                );
            }
            let moment = |f: &[f64; 6]| if about_y { -f[4] } else { f[5] };
            let other = |f: &[f64; 6]| if about_y { f[5] } else { f[4] };
            // Flexão oblíqua não é resolvida: o momento do outro plano acima
            // de 5 % do principal tira a verificação do domínio.
            let (mut main_max, mut other_max) = (0.0_f64, 0.0_f64);
            for r in short.responses.iter().chain(&sustained.responses) {
                for id in member_ids {
                    for (_, f) in r.members.get(&id.to_string()).into_iter().flatten() {
                        main_max = main_max.max(moment(f).abs());
                        other_max = other_max.max(other(f).abs());
                    }
                }
            }
            if other_max > OBLIQUE * main_max && other_max > 1.0 {
                return stop(
                    CheckState::OutOfDomain,
                    format!(
                        "Momento no outro plano de {:.1} N·m contra {:.1} N·m no plano verificado: flexão oblíqua em serviço não está implementada.",
                        other_max, main_max
                    ),
                );
            }
            for id in member_ids {
                let key = id.to_string();
                let stations =
                    |responses: &[super::context::Response]| -> Step<Vec<Vec<(f64, f64, f64)>>> {
                        responses
                            .iter()
                            .map(|r| {
                                let Some(s) = r.members.get(&key) else {
                                    return stop(CheckState::IncompleteData, "Barra sem esforços.");
                                };
                                Ok(s.iter().map(|(x, f)| (*x, -f[0], moment(f))).collect())
                            })
                            .collect()
                    };
                let (a, q) = (stations(&short.responses)?, stations(&sustained.responses)?);
                let count = a.first().map_or(0, Vec::len);
                for k in 0..count {
                    let x = a[0][k].0;
                    let place = format!("barra {id} x = {x:.3} m");
                    // O equilíbrio da seção aceita os dois sinais do
                    // momento: um só corte por estação.
                    let pick = |v: &Vec<Vec<(f64, f64, f64)>>| {
                        v.iter().map(|s| (s[k].1, s[k].2)).collect::<Vec<_>>()
                    };
                    demands.push((
                        Demand {
                            place: place.clone(),
                            cut: 0,
                            values: pick(&a),
                        },
                        Demand {
                            place: place.clone(),
                            cut: 0,
                            values: pick(&q),
                        },
                    ));
                }
            }
            hypotheses.push(format!(
                "Barras {}: flexão em torno do eixo local {} com a força normal, no eixo da barra; momento no outro plano acima de 5 % do principal deixa a verificação fora do domínio.",
                member_ids.len(),
                if about_y { "y" } else { "z" }
            ));
            format!("{} barra(s)", member_ids.len())
        }
        CrackingTarget::SlabStrip {
            surface_id,
            reinforcement_angle_deg,
            strip,
            positive_z,
            negative_z,
        } => {
            let a = strip_means(
                cx,
                *surface_id,
                *reinforcement_angle_deg,
                strip,
                &short.responses,
            )?;
            let q = strip_means(
                cx,
                *surface_id,
                *reinforcement_angle_deg,
                strip,
                &sustained.responses,
            )?;
            let h = a.thickness_m;
            // Uma barra por espaçamento, face tracionada embaixo do corte.
            for (cut, layer) in [positive_z, negative_z].iter().enumerate() {
                let Some(b) = layer.provided else {
                    return stop(CheckState::IncompleteData, "Faixa sem barras adotadas.");
                };
                if layer.effective_depth_m >= h {
                    return stop(
                        CheckState::IncompleteData,
                        "Altura útil maior que a espessura.",
                    );
                }
                let s = b.spacing_m;
                let outline = vec![[0.0, 0.0], [s, 0.0], [s, h], [0.0, h]];
                let layered = Layered::new(&outline, &[]).map_err(|e| refused(&e))?;
                let z = h - layer.effective_depth_m;
                let area = std::f64::consts::PI * b.diameter_m * b.diameter_m / 4.0;
                cuts.push(Cut {
                    layered,
                    outline,
                    bars: vec![(
                        [s / 2.0, z],
                        ServiceBar {
                            z_m: z,
                            area_m2: area,
                            diameter_m: b.diameter_m,
                        },
                    )],
                    reference: h / 2.0,
                });
                let face = if cut == 0 { "+z" } else { "-z" };
                let values =
                    |m: &[f64]| m.iter().map(|m| (0.0, m.max(0.0) * s)).collect::<Vec<_>>();
                demands.push((
                    Demand {
                        place: format!("{} face {face}", strip.name),
                        cut,
                        values: values(&a.means[cut]),
                    },
                    Demand {
                        place: format!("{} face {face}", strip.name),
                        cut,
                        values: values(&q.means[cut]),
                    },
                ));
            }
            hypotheses.push(format!(
                "Faixa '{}' da laje '{}': momento médio de Wood–Armer na direção {} das barras (o mesmo da verificação de laje), seção de largura igual ao espaçamento com uma barra; forças de membrana desprezadas.",
                strip.name,
                a.surface,
                if a.x_bars { "x" } else { "y" }
            ));
            format!("{} / {}", a.surface, strip.name)
        }
    };
    let evaluate = |d: &Demand,
                    combos: &[String],
                    moduli: Moduli,
                    with_width: bool|
     -> Step<Vec<ServicePoint>> {
        let k = &cuts[d.cut];
        let bars: Vec<ServiceBar> = k.bars.iter().map(|b| b.1).collect();
        let mut out = Vec::new();
        for (i, (n, m)) in d.values.iter().enumerate() {
            cx.alive()?;
            let s =
                solve(&k.layered, &bars, moduli, *n, *m, k.reference).map_err(|e| refused(&e))?;
            let steel = s.bars_pa.iter().copied().fold(f64::NEG_INFINITY, f64::max);
            let width = with_width.then(|| {
                k.bars
                    .iter()
                    .zip(&s.bars_pa)
                    .map(|((p, b), sigma)| {
                        width(&model, &k.outline, *p, b.diameter_m, *sigma, es, fct)
                    })
                    .max_by(|a, b| a.width_m.total_cmp(&b.width_m))
            });
            out.push(ServicePoint {
                place: d.place.clone(),
                combination: combos[i].clone(),
                axial_n: *n,
                moment_nm: *m,
                concrete_pa: s.concrete_pa,
                steel_pa: steel,
                neutral_axis_m: s.neutral_axis_m,
                width: width.flatten(),
            });
        }
        Ok(out)
    };
    let ids = |u: &crate::design::RuleUse| -> Vec<String> {
        u.combinations.iter().map(|c| c.id.clone()).collect()
    };
    let (short_ids, sustained_ids) = (ids(&short.usage), ids(&sustained.usage));
    let initial = Moduli {
        concrete_pa: ec,
        steel_pa: es,
        shrinkage: 0.0,
    };
    let creep = c.creep_coefficient.value;
    let long = Moduli {
        concrete_pa: ec / (1.0 + creep),
        steel_pa: es,
        shrinkage: c.shrinkage_strain.value,
    };
    let (mut short_points, mut initial_points, mut long_points) =
        (Vec::new(), Vec::new(), Vec::new());
    for (a, q) in &demands {
        short_points.extend(evaluate(a, &short_ids, initial, true)?);
        initial_points.extend(evaluate(q, &sustained_ids, initial, false)?);
        long_points.extend(evaluate(q, &sustained_ids, long, false)?);
    }
    let fck = input.concrete.fck_pa;
    let fyk = input.steel.fyk_pa;
    let concrete_limit = c.concrete_stress_factor.value * fck;
    let steel_limit = c.steel_stress_factor.value * fyk;
    let mut verifications = Vec::new();
    let mut push = |name: &str,
                    p: Option<&ServicePoint>,
                    demand: f64,
                    limit: f64,
                    unit: &str,
                    method: &str,
                    by: &prumo_mechanics::declared::Coefficient| {
        if let Some(p) = p {
            verifications.push(
                Verification::at_most(
                    name,
                    &format!("{element} / {}", p.place),
                    &p.combination,
                    demand,
                    limit,
                    unit,
                    method,
                )
                .by(by),
            );
        }
    };
    let w = maximum(&short_points, |p| p.width.map_or(0.0, |w| w.width_m));
    push(
        "abertura de fissura",
        w,
        w.and_then(|p| p.width).map_or(0.0, |w| w.width_m),
        c.width_limit_m.value,
        "m",
        "menor das duas formas declaradas, tensão da barra na seção fissurada",
        &c.width_limit_m,
    );
    for (points, suffix) in [(&short_points, ""), (&long_points, " (longo prazo)")] {
        let p = maximum(points, |p| p.concrete_pa);
        push(
            &format!("tensão no concreto{suffix}"),
            p,
            p.map_or(0.0, |p| p.concrete_pa),
            concrete_limit,
            "Pa",
            "seção fissurada elástica, concreto sem tração",
            &c.concrete_stress_factor,
        );
        let p = maximum(points, |p| p.steel_pa);
        push(
            &format!("tensão na armadura{suffix}"),
            p,
            p.map_or(0.0, |p| p.steel_pa),
            steel_limit,
            "Pa",
            "seção fissurada elástica, concreto sem tração",
            &c.steel_stress_factor,
        );
    }
    let top = |v: &[ServicePoint], f: fn(&ServicePoint) -> f64| v.iter().map(f).fold(0.0, f64::max);
    let increment = [
        top(&long_points, |p| p.concrete_pa) - top(&initial_points, |p| p.concrete_pa),
        top(&long_points, |p| p.steel_pa) - top(&initial_points, |p| p.steel_pa),
    ];
    hypotheses.extend([
        "Seção fissurada elástica: concreto linear sem tração com o módulo de serviço declarado, aço linear, seções planas; concreto em 4000 camadas.".into(),
        format!("Abertura: w = φ/(c₁·η)·(σs/Es)·min(c₂·σs/fct; c₃/ρr + c₄), ρr na área de concreto do quadrado de meio lado {:.2}·φ em torno da barra, cortado pela seção; a sobreposição entre barras vizinhas não é descontada (ρr menor, abertura maior).", model.region_diameters),
        format!("Longo prazo: regra quase permanente com Ec/(1 + φ), φ = {creep}, e retração livre {:.2e} imposta ao concreto; o acréscimo em relação à mesma regra com Ec é informado à parte.", c.shrinkage_strain.value),
        "As barras são as declaradas; o dimensionamento no estado limite último não aprova o serviço.".into(),
        "Não incluídos: tensões de tração no concreto não fissurado, fissuração por restrição, cortante e torção em serviço, efeito da retração sem carga.".into(),
    ]);
    Ok(Body {
        verifications,
        hypotheses,
        rules: vec![short.usage.clone(), sustained.usage.clone()],
        detail: CheckDetail::Cracking(Box::new(CrackingDetail {
            basis,
            element,
            short_term: short_points,
            sustained_initial: initial_points,
            long_term: long_points,
            long_term_increment_pa: increment,
        })),
    })
}
