//! PRU-037 e PRU-038: deslocamentos no tempo, vibração e fadiga.
use super::context::{Context, Response, Step, dot, refused, stop};
use super::{Body, CheckDetail};
use prumo_domain::checks::{DeflectionInput, DeflectionKind, FatigueInput, VibrationInput};
use prumo_mechanics::concrete::{Section, SectionGeometry, ServiceInertias};
use prumo_mechanics::deflection::{SpanSupport, integrate, refine};
use prumo_mechanics::repeated::{Cycle, ModeAt, rainflow, sweep};
use prumo_mechanics::verification::{CheckState, Verification};
use serde::{Deserialize, Serialize};

const PARTS: usize = 16;
/// Os modos precisam ir até esta razão da maior frequência da ação.
pub const MODE_COVERAGE: f64 = 1.5;

/// Deslocamentos num instante, para baixo positivos, no ponto da maior flecha.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct DeflectionMoment {
    pub step: String,
    pub time_days: f64,
    pub instantaneous_m: f64,
    /// Fluência das cargas mantidas.
    pub creep_m: f64,
    pub shrinkage_m: f64,
    pub total_m: f64,
    /// Inércia usada no cálculo instantâneo da seção crítica.
    pub inertia_m4: f64,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct DeflectionDetail {
    pub span_m: f64,
    /// Posição da maior flecha no vão.
    pub x_m: f64,
    pub history: Vec<DeflectionMoment>,
    pub camber_m: f64,
    /// Seção de concreto em serviço, quando a fissuração é considerada.
    pub section: Option<ServiceInertias>,
    pub end_displacements_m: [f64; 2],
}

struct Curve {
    x: Vec<f64>,
    /// Momento que traciona a face de baixo (N·m).
    sag: Vec<f64>,
}

#[allow(clippy::too_many_lines)]
pub(super) fn deflection(cx: &Context<'_>, c: &DeflectionInput) -> Step<Body> {
    let bars = c
        .member_ids
        .iter()
        .map(|id| cx.bar(*id))
        .collect::<Step<Vec<_>>>()?;
    if bars.windows(2).any(|w| {
        w[0].nodes[1] != w[1].nodes[0]
            || dot(w[0].axes[0], w[1].axes[0]) < 1.0 - 1.0e-6
            || dot(w[0].axes[2], w[1].axes[2]) < 1.0 - 1.0e-6
    }) {
        return stop(
            CheckState::IncompleteData,
            "As barras do vão precisam estar em sequência, alinhadas e com os mesmos eixos locais.",
        );
    }
    if bars[0].axes[0][2].abs() > 0.5 {
        return stop(
            CheckState::OutOfDomain,
            "A verificação de flecha é de barras com inclinação de até 30°.",
        );
    }
    let span: f64 = bars.iter().map(|b| b.length).sum();
    // Flexão no plano vertical: momento em y quando z local é o mais vertical.
    let about_y = bars[0].axes[2][2].abs() >= bars[0].axes[1][2].abs();
    let up = if about_y {
        bars[0].axes[2][2]
    } else {
        bars[0].axes[1][2]
    }
    .signum();
    // My > 0 traciona +z; Mz > 0 traciona −y.
    let sense = if about_y { -up } else { up };
    let responses = cx.action_responses()?;
    let curve = |r: &Response| -> Curve {
        let mut out = Curve {
            x: vec![],
            sag: vec![],
        };
        let mut origin = 0.0;
        for (id, b) in c.member_ids.iter().zip(&bars) {
            let s = r.members.get(&id.to_string()).cloned().unwrap_or_default();
            let x: Vec<f64> = s.iter().map(|p| origin + p.0).collect();
            let (m, v): (Vec<f64>, Vec<f64>) = s
                .iter()
                .map(|(_, f)| {
                    if about_y {
                        (sense * f[4], sense * f[2])
                    } else {
                        (sense * f[5], -sense * f[1])
                    }
                })
                .unzip();
            let (x, m) = refine(&x, &m, &v, PARTS);
            let skip = usize::from(!out.x.is_empty());
            out.x.extend(x.into_iter().skip(skip));
            out.sag.extend(m.into_iter().skip(skip));
            origin += b.length;
        }
        out
    };
    let concrete = match &c.cracked {
        None => None,
        Some(m) => {
            let record = cx.state.concretes.iter().find(|x| x.id == m.concrete_id);
            let Some(record) = record else {
                return stop(CheckState::IncompleteData, "Concreto não cadastrado.");
            };
            let geometry = SectionGeometry {
                outline_m: m.section.outline_m.clone(),
                openings_m: m.section.openings_m.clone(),
                bars: m.section.bars.clone(),
                deduct_bar_area: false,
            };
            let section = Section::new(geometry, &record.spec.concrete, &record.spec.steel)
                .map_err(|e| refused(&e))?;
            super::concrete::matches_model(bars[0], &section)?;
            // `sagging` do serviço é o sinal do momento local.
            let sag = section
                .service_inertias(about_y, sense > 0.0)
                .map_err(|e| refused(&e))?;
            let hog = section
                .service_inertias(about_y, sense < 0.0)
                .map_err(|e| refused(&e))?;
            Some((m, record.spec.concrete.service_modulus_pa.value, sag, hog))
        }
    };
    let elastic = match (&concrete, bars[0].section) {
        (None, None) => {
            return stop(
                CheckState::OutOfDomain,
                "A barra tem seção variável; a flecha elástica exige seção constante.",
            );
        }
        (_, Some(p)) => {
            if about_y {
                p.iy_m4
            } else {
                p.iz_m4
            }
        }
        (Some(_), None) => 0.0,
    };
    if concrete.is_none()
        && bars
            .iter()
            .any(|b| b.section != bars[0].section || b.modulus != bars[0].modulus)
    {
        return stop(
            CheckState::OutOfDomain,
            "As barras do vão têm seções ou módulos diferentes.",
        );
    }
    let modulus = concrete.as_ref().map_or(bars[0].modulus, |x| x.1);
    // Inércia da combinação acumulada; a fissuração não se desfaz.
    let mut reached: Vec<f64> = Vec::new();
    let deflect = |sag: &[f64], inertia: &[f64], x: &[f64]| {
        let k: Vec<f64> = sag
            .iter()
            .zip(inertia)
            .map(|(m, i)| m / (modulus * i))
            .collect();
        integrate(x, &k, c.support)
    };
    let (mut all, mut sustained) = (Response::default(), Response::default());
    struct State {
        time: f64,
        instant: Vec<f64>,
        kept: Vec<f64>,
        inertia: f64,
    }
    let mut states: Vec<State> = Vec::new();
    let mut x = Vec::new();
    let mut critical = 0.0;
    for s in &c.steps {
        for l in &s.loads {
            let Some(r) = responses.get(&l.action_id) else {
                return stop(
                    CheckState::IncompleteData,
                    format!("Ação {} sem resposta.", l.action_id),
                );
            };
            all.add(l.factor.value, r);
            if l.sustained {
                sustained.add(l.factor.value, r);
            }
        }
        if all.members.is_empty() {
            // Etapa sem carga: nada se deforma ainda.
            let any = responses.values().next().cloned().unwrap_or_default();
            all.add(0.0, &any);
        }
        if sustained.members.is_empty() {
            sustained.add(0.0, &all);
        }
        let (total, kept) = (curve(&all), curve(&sustained));
        x.clone_from(&total.x);
        reached.resize(x.len(), 0.0);
        for (r, m) in reached.iter_mut().zip(&total.sag) {
            if m.abs() > r.abs() {
                *r = *m;
            }
        }
        critical = reached
            .iter()
            .fold(0.0_f64, |a, m| if m.abs() > a.abs() { *m } else { a });
        let effective = |m: f64| match &concrete {
            None => elastic,
            Some((model, _, sag, hog)) => {
                let i = if m >= 0.0 { sag } else { hog };
                if m == 0.0 {
                    i.gross_m4
                } else {
                    i.effective(m, model.inertia_exponent.value)
                }
            }
        };
        let inertia: Vec<f64> = if concrete.as_ref().is_some_and(|x| x.0.by_section) {
            reached.iter().map(|m| effective(*m)).collect()
        } else {
            vec![effective(critical); x.len()]
        };
        states.push(State {
            time: s.time_days,
            instant: deflect(&total.sag, &inertia, &x),
            kept: deflect(&kept.sag, &inertia, &x),
            inertia: effective(critical),
        });
    }
    let law = match &c.deferred {
        None => None,
        Some(d) => match cx.state.laws.iter().find(|l| l.id == d.law_id) {
            Some(l) => Some((d, &l.spec)),
            None => return stop(CheckState::IncompleteData, "Lei no tempo inexistente."),
        },
    };
    let shape = integrate(&x, &vec![1.0; x.len()], c.support);
    let bend = if critical < 0.0 { -1.0 } else { 1.0 };
    // (instantânea, fluência, retração) em cada ponto, na etapa e no tempo.
    let at = |k: usize, time: f64, i: usize| -> (f64, f64, f64) {
        let (mut creep, mut shrinkage) = (0.0, 0.0);
        if let Some((d, law)) = law {
            for j in 0..=k {
                let own = states[j].kept[i] - if j > 0 { states[j - 1].kept[i] } else { 0.0 };
                let age = states[j].time - d.casting_day;
                let phi = (law.compliance(time - d.casting_day, age) - 1.0 / law.modulus_at(age))
                    * modulus;
                creep += own * d.creep_factor.value * phi;
            }
            let strain = law.shrinkage_at(time - d.casting_day)
                - law.shrinkage_at(states[0].time - d.casting_day);
            shrinkage = bend * shape[i] * d.shrinkage_curvature.value * strain.abs();
        }
        (states[k].instant[i], creep, shrinkage)
    };
    let last = states.len() - 1;
    let total = |i: usize| {
        let (a, b, s) = at(last, c.end_time_days, i);
        a + b + s
    };
    let peak = (0..x.len())
        .max_by(|a, b| total(*a).abs().total_cmp(&total(*b).abs()))
        .unwrap_or(0);
    let moment = |name: &str, k: usize, time: f64| {
        let (instantaneous_m, creep_m, shrinkage_m) = at(k, time, peak);
        DeflectionMoment {
            step: name.into(),
            time_days: time,
            instantaneous_m,
            creep_m,
            shrinkage_m,
            total_m: instantaneous_m + creep_m + shrinkage_m,
            inertia_m4: states[k].inertia,
        }
    };
    let mut history: Vec<DeflectionMoment> = c
        .steps
        .iter()
        .enumerate()
        .map(|(k, s)| moment(&s.name, k, s.time_days))
        .collect();
    history.push(moment("fim", last, c.end_time_days));
    let end = history[history.len() - 1].clone();
    let displacement = |node: &str| -all.nodes.get(node).map_or(0.0, |v| v[2]);
    let ends = [
        displacement(&bars[0].nodes[0]),
        displacement(&bars[bars.len() - 1].nodes[1]),
    ];
    let element = c.member_ids[0].to_string();
    let mut v = Vec::new();
    for l in &c.limits {
        let options = [
            l.span_ratio.as_ref().map(|r| (span / r.value, r)),
            l.absolute_m.as_ref().map(|r| (r.value, r)),
        ];
        let Some((limit, source)) = options
            .into_iter()
            .flatten()
            .min_by(|a, b| a.0.total_cmp(&b.0))
        else {
            continue;
        };
        let (demand, name, method) = match l.kind {
            DeflectionKind::Total => (
                end.total_m,
                "flecha total",
                "instantânea, fluência e retração, sem a contraflecha",
            ),
            DeflectionKind::TotalLessCamber => (
                end.total_m - c.camber_m,
                "flecha total menos a contraflecha",
                "só aparência: a contraflecha não reduz esforço nem vibração",
            ),
            DeflectionKind::Variable => (
                states[last].instant[peak] - states[last].kept[peak],
                "flecha das cargas não mantidas",
                "parcela instantânea",
            ),
            DeflectionKind::Incremental => {
                let k = c
                    .steps
                    .iter()
                    .position(|s| Some(&s.name) == l.after_step.as_ref())
                    .unwrap_or(last);
                (
                    end.total_m - history[k].total_m,
                    "flecha incremental",
                    "o que ocorre depois da etapa indicada",
                )
            }
            DeflectionKind::Differential => (
                ends[1] - ends[0],
                "deslocamento diferencial dos apoios",
                "deslocamentos verticais do modelo nas pontas do vão",
            ),
            DeflectionKind::Camber => (c.camber_m, "contraflecha", "valor declarado"),
        };
        v.push(
            Verification::at_most(
                &format!("{name}: {}", l.purpose),
                &element,
                "história de serviço",
                demand,
                limit,
                "m",
                method,
            )
            .by(source)
            .at(x[peak]),
        );
    }
    let mut hypotheses = vec![
        "Flechas medidas em relação à corda entre as pontas, ou à tangente do engaste no balanço; positivas para baixo.".to_owned(),
        "As cargas de cada etapa entram com os fatores de serviço declarados; a primeira etapa é a retirada do escoramento.".into(),
        "A contraflecha não entra nos esforços, na resistência nem na vibração.".into(),
    ];
    if concrete.is_some() {
        hypotheses.push("Inércia efetiva pela interpolação de Branson com o expoente declarado; a fissuração alcançada não se desfaz.".into());
    } else if cx
        .bars
        .get(&element)
        .is_some_and(|b| b.material == prumo_mechanics::stability::StructuralMaterial::Concrete)
    {
        hypotheses
            .push("Barra de concreto calculada com a rigidez do modelo, sem fissuração.".into());
        v.push(Verification::blocked(
            "fissuração",
            &element,
            "história de serviço",
            CheckState::IncompleteData,
            "Informe a seção armada para considerar a fissuração do concreto.",
        ));
    }
    if c.deferred.is_none() {
        hypotheses.push(
            "Sem lei no tempo: as parcelas de fluência e retração não foram calculadas.".into(),
        );
    }
    if c.support != SpanSupport::BothEnds {
        hypotheses.push(
            "Balanço: o giro do engaste no modelo não está incluído; confira o deslocamento do nó."
                .into(),
        );
    }
    Ok(Body {
        verifications: v,
        hypotheses,
        rules: Vec::new(),
        detail: CheckDetail::Deflection(Box::new(DeflectionDetail {
            span_m: span,
            x_m: x[peak],
            history,
            camber_m: c.camber_m,
            section: concrete.map(|x| if critical >= 0.0 { x.2 } else { x.3 }),
            end_displacements_m: ends,
        })),
    })
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct VibrationDetail {
    pub use_description: String,
    pub modes: Vec<ModeAt>,
    pub acceleration_m_per_s2: f64,
    /// Frequência fundamental da ação no pior caso.
    pub action_frequency_hz: f64,
}

pub(super) fn vibration(cx: &Context<'_>, c: &VibrationInput) -> Step<Body> {
    let report = match &cx.modal {
        None => {
            return stop(
                CheckState::IncompleteData,
                "A vibração usa os modos próprios: informe `base.modal`.",
            );
        }
        Some(Err(m)) => return stop(CheckState::NotConverged, format!("Modos próprios: {m}")),
        Some(Ok(r)) => r,
    };
    let modes: Vec<ModeAt> = report
        .modes
        .iter()
        .map(|m| {
            let at = |id: uuid::Uuid| {
                let id = id.to_string();
                m.shape
                    .iter()
                    .find(|n| n.node == id)
                    .and_then(|n| n.translation)
                    .map_or(0.0, |t| dot(t, c.direction))
            };
            ModeAt {
                frequency_hz: m.frequency_hz,
                excited: at(c.excited_node_id),
                measured: at(c.measured_node_id),
            }
        })
        .collect();
    let order = c.harmonics.iter().map(|h| h.order).max().unwrap_or(1);
    let highest = f64::from(order) * c.frequency_range_hz[1];
    let covered = modes.iter().map(|m| m.frequency_hz).fold(0.0, f64::max);
    if covered < MODE_COVERAGE * highest {
        return stop(
            CheckState::IncompleteData,
            format!(
                "Os modos vão até {covered:.2} Hz e a ação até {highest:.2} Hz; peça modos até {:.2} Hz.",
                MODE_COVERAGE * highest
            ),
        );
    }
    let largest = modes
        .iter()
        .map(|m| (m.excited * m.measured).abs())
        .fold(0.0, f64::max);
    let active: Vec<&ModeAt> = modes
        .iter()
        .filter(|m| (m.excited * m.measured).abs() > 1.0e-6 * largest)
        .collect();
    if active.is_empty() {
        return stop(
            CheckState::IncompleteData,
            "Nenhum modo move os nós indicados na direção pedida.",
        );
    }
    let element = c.measured_node_id.to_string();
    let xi = c.damping_ratio.value;
    let (a, f) = sweep(&modes, &c.harmonics, c.frequency_range_hz, xi);
    let mut v = vec![
        Verification::at_most(
            "aceleração",
            &element,
            "ação periódica",
            a,
            c.maximum_acceleration_m_per_s2.value,
            "m/s²",
            "regime permanente nos modos, soma dos picos dos harmônicos",
        )
        .by(&c.maximum_acceleration_m_per_s2),
    ];
    if let Some(m) = &c.minimum_frequency_hz {
        let lowest = active
            .iter()
            .map(|m| m.frequency_hz)
            .fold(f64::INFINITY, f64::min);
        v.push(
            Verification::at_least(
                "frequência própria",
                &element,
                "",
                lowest,
                m.value,
                "Hz",
                "menor modo que move os nós indicados",
            )
            .by(m),
        );
    }
    if let Some(limit) = &c.resonance_separation {
        let separation = |m: &ModeAt, order: u32| {
            let [a, b] = c.frequency_range_hz.map(|f| f * f64::from(order));
            if (a..=b).contains(&m.frequency_hz) {
                0.0
            } else {
                (m.frequency_hz / a - 1.0)
                    .abs()
                    .min((m.frequency_hz / b - 1.0).abs())
            }
        };
        let least = active
            .iter()
            .flat_map(|m| c.harmonics.iter().map(move |h| separation(m, h.order)))
            .fold(f64::INFINITY, f64::min);
        let mut check = Verification::at_least(
            "afastamento da ressonância",
            &element,
            "",
            least,
            limit.value,
            "1",
            "menor |fn/f − 1| entre modos e harmônicos",
        )
        .by(limit);
        if check.state == CheckState::DoesNotSatisfy {
            check = check.noted("há harmônico em ressonância ou perto dela");
        }
        v.push(check);
    }
    Ok(Body {
        verifications: v,
        hypotheses: vec![
            format!("Uso: {}", c.use_description),
            format!("Amortecimento de {xi} da crítica, declarado; a resposta em ressonância é inversamente proporcional a ele."),
            "Ação fixa no nó indicado, em regime permanente; ação móvel e transitória não estão incluídas.".into(),
            "Nenhuma contraflecha entra nesta verificação.".into(),
        ],
        rules: Vec::new(),
        detail: CheckDetail::Vibration(Box::new(VibrationDetail { use_description: c.use_description.clone(), modes, acceleration_m_per_s2: a, action_frequency_hz: f })),
    })
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct StressState {
    pub name: String,
    /// N, Vy, Vz, T, My, Mz do mesmo instante.
    pub concurrent: [f64; 6],
    pub stress_pa: f64,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct FatigueReport {
    pub history: Vec<StressState>,
    pub cycles: Vec<Cycle>,
    pub damage: f64,
}

pub(super) fn fatigue(cx: &Context<'_>, c: &FatigueInput) -> Step<Body> {
    let bar = cx.bar(c.member_id)?;
    if bar.material != c.detail.material {
        return stop(
            CheckState::OutOfDomain,
            format!(
                "O detalhe '{}' é de {:?} e a barra é de {:?}; a regra de um material não vale para outro.",
                c.detail.category, c.detail.material, bar.material
            ),
        );
    }
    let Some(p) = bar.section else {
        return stop(
            CheckState::OutOfDomain,
            "A fadiga exige seção constante na barra.",
        );
    };
    if c.position_m > bar.length {
        return stop(
            CheckState::IncompleteData,
            format!(
                "Posição de {} m além da barra, que tem {:.3} m.",
                c.position_m, bar.length
            ),
        );
    }
    let responses = cx.action_responses()?;
    let member = c.member_id.to_string();
    let history: Vec<StressState> = c
        .history
        .iter()
        .map(|s| {
            let mut r = Response::default();
            for t in &s.actions {
                if let Some(a) = responses.get(&t.action_id) {
                    r.add(t.factor, a);
                }
            }
            let f = r.at(&member, c.position_m).unwrap_or_default();
            let [y, z] = c.point_m;
            StressState {
                name: s.name.clone(),
                concurrent: f,
                stress_pa: f[0] / p.area_m2 + f[4] * z / p.iy_m4 - f[5] * y / p.iz_m4,
            }
        })
        .collect();
    let cycles = rainflow(&history.iter().map(|s| s.stress_pa).collect::<Vec<_>>());
    let damage = c.detail.damage(&cycles, c.repetitions);
    let mut v = Verification::at_most(
        "dano por fadiga",
        &member,
        "história declarada",
        damage,
        c.detail.damage_limit.value,
        "1",
        "contagem rainflow e soma linear do dano",
    )
    .by(&c.detail.reference_range_pa)
    .at(c.position_m);
    if cycles.is_empty() {
        v = Verification::blocked(
            "dano por fadiga",
            &member,
            "história declarada",
            CheckState::NotApplicable,
            "A tensão não varia na história declarada.",
        );
    }
    Ok(Body {
        verifications: vec![v],
        hypotheses: vec![
            "Tensão normal elástica N/A + My·z/Iy − Mz·y/Iz com os esforços do mesmo instante.".into(),
            "A tensão no concreto fissurado, na armadura e na ligação reais depende das verificações de cada material.".into(),
        ],
        rules: Vec::new(),
        detail: CheckDetail::Fatigue(Box::new(FatigueReport { history, cycles, damage })),
    })
}
